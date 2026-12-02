//! Tests for the bounded syntax-note worker.

use std::collections::BTreeSet;
use std::fs::{self, OpenOptions};
use std::io::Write as _;
use std::path::PathBuf;
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use rocky_facts::SyntaxConceptId;
use rocky_proto::paths::{canonical_path, listening_store_dir, repo_id};
use rocky_proto::pipe::{AgentKey, ClientMsg, ServerMsg};
use rocky_proto::syntax::{NoteEvent, NoteMode, RelationOutcome, SyntaxNote};

use super::exposure::{ExposureKind, ExposureLine};
use super::{
    EditSeen, MAX_KEPT_VERSIONS, PANIC_TARGET, QUEUE_CAP, RECALL_AFTER_MS, SyntaxNotes, TestGate,
};
use crate::capture::CaptureResult;
use crate::cards::WINDOW_CAP_MS;
use crate::cards::card_id;
use crate::cards::store::MAX_OBJECT_BYTES;
use crate::syntax_pack::{InstalledPacks, PackCoverage};

/// One UTC day in Unix milliseconds.
const DAY_MS: u64 = 86_400_000;

/// A created file whose added line carries the optional-property and unknown-type concepts.
const CONCEPT_FILE: &str = "type Hooks = {\n    matcher?: unknown;\n};\n";

/// The same file with one more concept-bearing line after it.
const CONCEPT_FILE_GROWN: &str =
    "type Hooks = {\n    matcher?: unknown;\n    extra?: unknown;\n};\n";

/// A Rust crate root that declares the modules the path fixtures resolve through.
const RUST_LIB: &str = "mod card;\nmod theme;\n\npub fn build() {\n    let _ = 1;\n}\n";

/// The same crate root with one added path line.
const RUST_LIB_PALETTE: &str = "mod card;\nmod theme;\n\npub fn build() {\n    let _ = 1;\n    let _ = theme::Palette::dark();\n}\n";

/// The same crate root with one added `?` line, whose concept id is 20.
const RUST_LIB_TRY: &str = "mod card;\nmod theme;\n\npub fn build() {\n    let _ = 1;\n    let value = input.parse()?;\n}\n";

/// A later edit that repeats the rendered path and adds a second, different one.
const RUST_LIB_PALETTE_AGAIN_AND_CARD: &str = "mod card;\nmod theme;\n\npub fn build() {\n    let _ = 1;\n    let _ = theme::Palette::dark();\n    let _ = theme::Palette::dark();\n    let _ = card::Card::new();\n}\n";

/// The next UTC day's edit: the same path again, which the cap no longer hides.
const RUST_LIB_NEXT_DAY: &str = "mod card;\nmod theme;\n\npub fn build() {\n    let _ = 1;\n    let _ = theme::Palette::dark();\n    let _ = theme::Palette::dark();\n    let _ = card::Card::new();\n    let _ = theme::Palette::dark();\n}\n";

/// A path line with an `unwrap`, so one occurrence can be capped while the other survives.
const RUST_LIB_PALETTE_UNWRAP: &str = "mod card;\nmod theme;\n\npub fn build() {\n    let _ = 1;\n    let _ = theme::Palette::dark().unwrap();\n}\n";

/// The same crate root with a second path line whose own relation must survive the drain.
const RUST_LIB_PALETTE_UNWRAP_AND_CARD_UNWRAP: &str = "mod card;\nmod theme;\n\npub fn build() {\n    let _ = 1;\n    let _ = theme::Palette::dark().unwrap();\n    let _ = card::Card::new().unwrap();\n}\n";

/// An edit that adds an unsupported `use` line before a supported `unwrap` line.
const RUST_LIB_USE_THEN_UNWRAP: &str = "mod card;\nmod theme;\n\npub fn build() {\n    let _ = 1;\n    use std::fmt::Debug;\n    let _ = theme::Palette::dark().unwrap();\n}\n";

const RUST_THEME: &str = "pub struct Palette;\n\nimpl Palette {\n    /// Builds the dark palette.\n    pub fn dark() -> Palette {\n        Palette\n    }\n}\n";

const RUST_CARD: &str =
    "pub struct Card;\n\nimpl Card {\n    pub fn new() -> Card {\n        Card\n    }\n}\n";

const POST_MS: u64 = 200_000;
const RECEIPT_STARTED_MS: u64 = 200_050;
const RECEIPT_AT_MS: u64 = 200_500;
const CAPTURE_NOW_MS: u64 = 200_501;
/// The daemon drains this long after the capture, so the two clocks stay distinguishable.
const DRAIN_MS: u64 = CAPTURE_NOW_MS + 250;

/// A listening store under a temporary rocky home, the way `cards::store` tests build one.
struct Fixture {
    home: tempfile::TempDir,
    root: String,
    store: PathBuf,
    agent: AgentKey,
    started_ms: u64,
    writes: u64,
    /// Last object written per file, so a later version names the content it replaced.
    last_sha: std::collections::HashMap<String, String>,
}

impl Fixture {
    fn new() -> Self {
        let home = tempfile::tempdir().unwrap();
        let root = canonical_path(&home.path().join("repo").to_string_lossy(), cfg!(windows));
        let store = listening_store_dir(home.path(), &repo_id(&root, cfg!(windows)));
        fs::create_dir_all(store.join("objects")).unwrap();
        Fixture {
            home,
            root,
            store,
            agent: AgentKey {
                session_id: "sess-live".to_string(),
                agent_id: String::new(),
            },
            started_ms: 1_000_000,
            writes: 0,
            last_sha: std::collections::HashMap::new(),
        }
    }

    fn home_path(&self) -> PathBuf {
        self.home.path().to_path_buf()
    }

    fn card(&self) -> String {
        card_id(
            &self.agent.session_id,
            &self.agent.agent_id,
            self.started_ms,
        )
    }

    fn sha(&mut self) -> String {
        self.writes += 1;
        format!("{:064x}", self.writes)
    }

    /// Appends one `file_version` event and writes its object.
    ///
    /// The first version of a file is recorded as created and every later one names the object
    /// it replaced, so the worker sees a real before-content instead of `Before::Unknown`.
    fn version(&mut self, file_rel: &str, ts: u64, text: &str) -> String {
        let refs = match self.last_sha.get(file_rel) {
            Some(prev) => format!(",\"prev\":\"{prev}\""),
            None => ",\"created\":true".to_string(),
        };
        let sha = self.version_with_refs(file_rel, ts, text, &refs);
        self.last_sha.insert(file_rel.to_string(), sha.clone());
        sha
    }

    /// Appends one version whose before-content is unknown, the way a first capture after a
    /// restart reports it.
    fn unknown_version(&mut self, file_rel: &str, ts: u64, text: &str) -> String {
        self.version_with_refs(file_rel, ts, text, "")
    }

    /// Appends one `file_version` event with extra `refs` fields and writes its object.
    fn version_with_refs(
        &mut self,
        file_rel: &str,
        ts: u64,
        text: &str,
        extra_refs: &str,
    ) -> String {
        let sha = self.sha();
        fs::write(self.store.join("objects").join(&sha), text).unwrap();
        self.event_with_refs(file_rel, ts, &sha, extra_refs);
        sha
    }

    /// Appends one `file_version` event without writing an object.
    fn event(&mut self, file_rel: &str, ts: u64, sha: &str) {
        self.event_with_refs(file_rel, ts, sha, "");
    }

    fn event_with_refs(&mut self, file_rel: &str, ts: u64, sha: &str, extra_refs: &str) {
        let line = event_json(file_rel, ts, sha, extra_refs);
        self.append(&line);
    }

    /// Appends `count` unrelated single-file events in one write.
    fn bulk_versions(&mut self, count: usize, first_ts: u64) {
        let mut buf = String::new();
        for index in 0..count {
            let sha = self.sha();
            buf.push_str(&event_json(
                &format!("src/bulk{index}.ts"),
                first_ts + index as u64,
                &sha,
                "",
            ));
        }
        self.append(&buf);
    }

    fn append(&self, text: &str) {
        let mut events = OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.store.join("events.jsonl"))
            .unwrap();
        events.write_all(text.as_bytes()).unwrap();
    }

    fn edit(&self, post_ms: u64, file_rel: &str) -> EditSeen {
        self.edit_at(post_ms, post_ms, file_rel)
    }

    fn edit_at(&self, pre_ms: u64, post_ms: u64, file_rel: &str) -> EditSeen {
        EditSeen {
            agent: self.agent.clone(),
            card_id: self.card(),
            root: self.root.clone(),
            pre_ms,
            post_ms,
            file_rel: file_rel.to_string(),
        }
    }

    /// Writes one working-tree file under the fixture repo root.
    fn repo_file(&self, rel: &str, text: &str) {
        let path = PathBuf::from(&self.root).join(rel);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(path, text).unwrap();
    }

    /// Writes the Rust crate the relation fixtures resolve against.
    fn rust_repo(&self) {
        self.repo_file(
            "Cargo.toml",
            "[package]\nname = \"app\"\nversion = \"0.1.0\"\n",
        );
        self.repo_file("src/lib.rs", RUST_LIB);
        self.repo_file("src/theme.rs", RUST_THEME);
        self.repo_file("src/card.rs", RUST_CARD);
    }

    fn notes(&self) -> SyntaxNotes {
        SyntaxNotes::new(self.home_path())
    }

    /// Every root this fixture consents to, as the daemon would after capture lists it.
    fn allowed(&self) -> BTreeSet<String> {
        BTreeSet::from([self.root.clone()])
    }

    /// The installed pack languages the daemon would pass for this home.
    fn coverage(&self) -> PackCoverage {
        PackCoverage::all()
    }

    /// A set that holds some other root, so nothing here is allowed.
    fn other_root(&self) -> BTreeSet<String> {
        BTreeSet::from([format!("{}-other", self.root)])
    }
}

fn event_json(file_rel: &str, ts: u64, sha: &str, extra_refs: &str) -> String {
    format!(
        "{{\"v\":1,\"node\":\"file_version\",\"ts\":{ts},\"refs\":{{\"fileRel\":\"{file_rel}\",\"version\":\"{sha}\"{extra_refs}}}}}\n"
    )
}

/// The served pack label for a concept in these fixtures.
fn pack_of(concept: u8) -> Option<String> {
    match concept {
        0 | 1 => Some("typescript@1.1.0".to_string()),
        20 | 30 | 35 => Some("rust@1.2.0".to_string()),
        _ => None,
    }
}

/// One live ack for a note in these fixtures.
fn ack(
    note_id: &str,
    event: NoteEvent,
    at_ms: u64,
    concepts: Option<Vec<u8>>,
    mode: NoteMode,
) -> ClientMsg {
    ClientMsg::SyntaxNoteAck {
        note_id: note_id.to_string(),
        event,
        at_ms,
        live: true,
        concepts,
        mode,
    }
}

fn exposure_path(fx: &Fixture) -> PathBuf {
    fx.home_path().join("syntax").join("exposure.jsonl")
}

fn shown_line(ts: u64, concepts: &[u8]) -> ExposureLine {
    ExposureLine {
        v: 1,
        ts,
        kind: ExposureKind::Shown,
        mode: NoteMode::Explain,
        pack: "rust@1.2.0".to_string(),
        concepts: concepts.to_vec(),
    }
}

fn write_exposure(fx: &Fixture, lines: &[ExposureLine]) {
    let path = exposure_path(fx);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let mut text = String::new();
    for line in lines {
        text.push_str(&serde_json::to_string(line).unwrap());
        text.push('\n');
    }
    fs::write(path, text).unwrap();
}

fn exposure_text(fx: &Fixture) -> String {
    fs::read_to_string(exposure_path(fx)).unwrap_or_default()
}

/// Emits one Rust `?` note (concept 20) at `now` under `covered`.
fn try_note_at(
    fx: &mut Fixture,
    covered: PackCoverage,
    now: u64,
) -> (SyntaxNotes, Vec<SyntaxNote>) {
    fx.version("src/lib.rs", now - 300, RUST_LIB);
    fx.version("src/lib.rs", now - 200, RUST_LIB_TRY);
    let mut notes = fx.notes();
    notes.on_edit(fx.edit(now - 500, "src/lib.rs"));
    notes.on_capture(
        &[receipt(&fx.root, now - 450, now - 100)],
        covered,
        now - 90,
    );
    let got = wait_notes(&mut notes, &fx.allowed(), covered, 1, now);
    (notes, got)
}

/// Emits one TypeScript note (concepts 0 and 1) at `now`.
fn concept_note_at(fx: &mut Fixture, now: u64) -> (SyntaxNotes, Vec<SyntaxNote>) {
    let covered = fx.coverage();
    fx.version("src/a.ts", now - 200, CONCEPT_FILE);
    let mut notes = fx.notes();
    notes.on_edit(fx.edit(now - 500, "src/a.ts"));
    notes.on_capture(
        &[receipt(&fx.root, now - 450, now - 100)],
        covered,
        now - 90,
    );
    let got = wait_notes(&mut notes, &fx.allowed(), covered, 1, now);
    (notes, got)
}

fn receipt(root: &str, started_ms: u64, at_ms: u64) -> CaptureResult {
    CaptureResult {
        root: root.to_string(),
        started_ms,
        at_ms,
        coverage: "complete".to_string(),
    }
}

/// Polls `service()` at `drain_ms` for `want` notes, the way the daemon loop would.
fn wait_notes(
    notes: &mut SyntaxNotes,
    allowed: &BTreeSet<String>,
    covered: PackCoverage,
    want: usize,
    drain_ms: u64,
) -> Vec<SyntaxNote> {
    let deadline = Instant::now() + Duration::from_secs(2);
    let mut got = Vec::new();
    loop {
        for msg in notes.service(allowed, covered, true, drain_ms) {
            match msg {
                ServerMsg::SyntaxNote { note } => got.push(note),
                other => panic!("unexpected daemon message: {other:?}"),
            }
        }
        if got.len() >= want {
            return got;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for {want} notes, got {}",
            got.len()
        );
        thread::sleep(Duration::from_millis(10));
    }
}

/// Polls for a log line while leaving notes available to the caller's assertions.
fn wait_for_log(notes: &mut SyntaxNotes, needle: &str) -> Vec<String> {
    let deadline = Instant::now() + Duration::from_secs(2);
    let mut logs = Vec::new();
    loop {
        logs.extend(notes.drain_log());
        if logs.iter().any(|line| line.contains(needle)) {
            return logs;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for log {needle}, got {logs:?}"
        );
        thread::sleep(Duration::from_millis(10));
    }
}

fn assert_no_note_arrives(
    notes: &mut SyntaxNotes,
    allowed: &BTreeSet<String>,
    covered: PackCoverage,
    drain_ms: u64,
    reason: &str,
) {
    thread::sleep(Duration::from_millis(50));
    let got = notes.service(allowed, covered, true, drain_ms);
    assert!(got.is_empty(), "{reason}: {got:?}");
}

fn note_ids(notes: &[SyntaxNote]) -> Vec<String> {
    notes.iter().map(|note| note.note_id.clone()).collect()
}

fn concepts(note: &SyntaxNote) -> Vec<u8> {
    note.notes.iter().map(|note| note.concept).collect()
}

/// Copies the bundled `rust@1.0.0` pack into the fixture home and loads its coverage.
fn rust_1_0_0_coverage(fx: &Fixture) -> PackCoverage {
    let home = fx.home_path();
    let source = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../packs/rust/1.0.0");
    let destination = home.join("packs").join("rust").join("1.0.0");
    fs::create_dir_all(&destination).unwrap();
    for name in ["manifest.json", "concepts.json"] {
        fs::copy(source.join(name), destination.join(name)).unwrap();
    }
    fs::write(
        home.join("packs").join("installed.json"),
        r#"{"schema":1,"packs":{"rust":{"version":"1.0.0","pinned":true}}}"#,
    )
    .unwrap();
    let (packs, logs) = InstalledPacks::load(&home);
    assert!(logs.is_empty(), "{logs:?}");
    packs.coverage()
}

/// Releases the worker gate even when an assertion fails.
struct GateGuard(Arc<TestGate>);

impl Drop for GateGuard {
    fn drop(&mut self) {
        self.0.release();
    }
}

#[test]
fn emits_concept_note_for_covered_edit() {
    let mut fx = Fixture::new();
    fx.version("src/a.ts", 100_000, "type Hooks = {\n};\n");
    fx.version("src/a.ts", 200_300, CONCEPT_FILE);

    let mut notes = fx.notes();
    let card = fx.card();
    notes.on_edit(fx.edit(POST_MS, "src/a.ts"));
    notes.on_capture(
        &[receipt(&fx.root, RECEIPT_STARTED_MS, RECEIPT_AT_MS)],
        fx.coverage(),
        CAPTURE_NOW_MS,
    );

    let got = wait_notes(&mut notes, &fx.allowed(), fx.coverage(), 1, DRAIN_MS);
    assert_eq!(note_ids(&got), vec![format!("{card}:src/a.ts:200300")]);
    assert_eq!(got[0].line_no, 2);
    assert_eq!(got[0].line, "matcher?: unknown;");
    assert_eq!(concepts(&got[0]), vec![0, 1]);
    assert_eq!(got[0].file_rel, "src/a.ts");
}

#[test]
fn unknown_before_emits_nothing() {
    let mut fx = Fixture::new();
    fx.unknown_version("src/a.ts", 200_200, CONCEPT_FILE);
    fx.version("src/b.ts", 200_250, CONCEPT_FILE);

    let mut notes = fx.notes();
    let card = fx.card();
    notes.on_edit(fx.edit(POST_MS, "src/a.ts"));
    notes.on_capture(
        &[receipt(&fx.root, RECEIPT_STARTED_MS, RECEIPT_AT_MS)],
        fx.coverage(),
        CAPTURE_NOW_MS,
    );
    // The barrier job is queued behind the unknown-before job, so its note proves both ran.
    notes.on_edit(fx.edit(POST_MS, "src/b.ts"));
    notes.on_capture(
        &[receipt(&fx.root, RECEIPT_STARTED_MS, RECEIPT_AT_MS)],
        fx.coverage(),
        CAPTURE_NOW_MS,
    );

    let got = wait_notes(&mut notes, &fx.allowed(), fx.coverage(), 1, DRAIN_MS);
    assert_eq!(note_ids(&got), vec![format!("{card}:src/b.ts:200250")]);
}

#[test]
fn unknown_before_reads_neither_object() {
    let mut fx = Fixture::new();
    // The baseline is unknown and the after object is missing. The worker must reject the
    // unknown before-content before it opens the after object, so nothing is read or logged.
    fx.event("src/a.ts", 200_200, &format!("{:064x}", 92));
    fx.version("src/b.ts", 200_250, CONCEPT_FILE);

    let mut notes = fx.notes();
    let card = fx.card();
    notes.on_edit(fx.edit(POST_MS, "src/a.ts"));
    notes.on_capture(
        &[receipt(&fx.root, RECEIPT_STARTED_MS, RECEIPT_AT_MS)],
        fx.coverage(),
        CAPTURE_NOW_MS,
    );
    // The barrier job is queued behind the unknown-before job, so its note proves both ran.
    notes.on_edit(fx.edit(POST_MS, "src/b.ts"));
    notes.on_capture(
        &[receipt(&fx.root, RECEIPT_STARTED_MS, RECEIPT_AT_MS)],
        fx.coverage(),
        CAPTURE_NOW_MS,
    );

    let got = wait_notes(&mut notes, &fx.allowed(), fx.coverage(), 1, DRAIN_MS);
    assert_eq!(note_ids(&got), vec![format!("{card}:src/b.ts:200250")]);
    let logs = notes.drain_log();
    assert!(
        !logs.iter().any(|line| line.contains("object")),
        "an unknown baseline must not open an object: {logs:?}"
    );
}

#[test]
fn absent_before_treats_file_as_new() {
    let mut fx = Fixture::new();
    fx.version("src/a.ts", 200_200, CONCEPT_FILE);

    let mut notes = fx.notes();
    let card = fx.card();
    notes.on_edit(fx.edit(POST_MS, "src/a.ts"));
    notes.on_capture(
        &[receipt(&fx.root, RECEIPT_STARTED_MS, RECEIPT_AT_MS)],
        fx.coverage(),
        CAPTURE_NOW_MS,
    );

    let got = wait_notes(&mut notes, &fx.allowed(), fx.coverage(), 1, DRAIN_MS);
    assert_eq!(note_ids(&got), vec![format!("{card}:src/a.ts:200200")]);
    assert_eq!(got[0].line_no, 2);
    assert_eq!(got[0].line, "matcher?: unknown;");
}

#[test]
fn rendered_concept_skipped_same_utc_day_and_returns_next_day() {
    let mut fx = Fixture::new();
    // Near the end of a UTC day, so the same concepts can cross the boundary below.
    let boundary = 3 * DAY_MS;
    let mut notes = fx.notes();
    let card = fx.card();

    fx.version("src/a.ts", boundary - 1_350, CONCEPT_FILE);
    notes.on_edit(fx.edit(boundary - 1_400, "src/a.ts"));
    notes.on_capture(
        &[receipt(&fx.root, boundary - 1_390, boundary - 1_300)],
        fx.coverage(),
        boundary - 1_290,
    );
    let first = wait_notes(
        &mut notes,
        &fx.allowed(),
        fx.coverage(),
        1,
        boundary - 1_250,
    );
    assert_eq!(concepts(&first[0]), vec![0, 1]);
    notes.on_ack(
        &ClientMsg::SyntaxNoteAck {
            note_id: first[0].note_id.clone(),
            event: NoteEvent::Rendered,
            at_ms: boundary - 1_200,
            live: true,
            concepts: None,
            mode: NoteMode::Explain,
        },
        &pack_of,
        boundary - 1_200,
    );
    notes.drain_log();

    // Same UTC day: every concept on the one new line was already rendered.
    fx.version("src/a.ts", boundary - 900, CONCEPT_FILE_GROWN);
    notes.on_edit(fx.edit(boundary - 1_000, "src/a.ts"));
    notes.on_capture(
        &[receipt(&fx.root, boundary - 950, boundary - 800)],
        fx.coverage(),
        boundary - 790,
    );
    assert_no_note_arrives(
        &mut notes,
        &fx.allowed(),
        fx.coverage(),
        boundary - 750,
        "a concept rendered on the same UTC day must not be sent again",
    );

    // The next UTC day clears the per-day cap.
    let next =
        "type Hooks = {\n    matcher?: unknown;\n    extra?: unknown;\n    last?: unknown;\n};\n";
    fx.version("src/a.ts", boundary + 100, next);
    notes.on_edit(fx.edit(boundary + 50, "src/a.ts"));
    notes.on_capture(
        &[receipt(&fx.root, boundary + 100, boundary + 200)],
        fx.coverage(),
        boundary + 210,
    );
    let third = wait_notes(&mut notes, &fx.allowed(), fx.coverage(), 1, boundary + 250);
    assert_eq!(
        note_ids(&third),
        vec![format!("{card}:src/a.ts:{}", boundary + 100)]
    );
    assert_eq!(concepts(&third[0]), vec![0, 1]);
}

#[test]
fn rendered_ack_charges_only_the_concepts_the_desk_drew() {
    let mut fx = Fixture::new();
    fx.version("src/a.ts", 1_000_200, CONCEPT_FILE);
    let mut notes = fx.notes();
    notes.on_edit(fx.edit(1_000_000, "src/a.ts"));
    notes.on_capture(
        &[receipt(&fx.root, 1_000_050, 1_000_500)],
        fx.coverage(),
        1_000_501,
    );
    let first = wait_notes(&mut notes, &fx.allowed(), fx.coverage(), 1, 1_000_700);
    assert_eq!(concepts(&first[0]), vec![0, 1]);

    notes.on_ack(
        &ClientMsg::SyntaxNoteAck {
            note_id: first[0].note_id.clone(),
            event: NoteEvent::Rendered,
            at_ms: 1_001_200,
            live: true,
            concepts: Some(vec![0]),
            mode: NoteMode::Explain,
        },
        &pack_of,
        1_001_201,
    );
    let today = 1_001_201 / DAY_MS;
    assert_eq!(
        notes.days.get(&(0, None)),
        Some(&today),
        "the concept the panel drew is charged"
    );
    assert!(
        !notes.days.contains_key(&(1, None)),
        "a concept the panel could not explain is not charged"
    );
    notes.drain_log();

    // The next edit may still explain the concept the desk never drew.
    fx.version("src/a.ts", 1_100_200, CONCEPT_FILE_GROWN);
    notes.on_edit(fx.edit(1_100_000, "src/a.ts"));
    notes.on_capture(
        &[receipt(&fx.root, 1_100_050, 1_100_500)],
        fx.coverage(),
        1_100_501,
    );
    let second = wait_notes(&mut notes, &fx.allowed(), fx.coverage(), 1, 1_100_700);
    assert_eq!(second[0].line, "extra?: unknown;");
    assert_eq!(concepts(&second[0]), vec![1]);

    // An older desk omits the field: the whole emitted note is charged, as before.
    notes.on_ack(
        &ClientMsg::SyntaxNoteAck {
            note_id: second[0].note_id.clone(),
            event: NoteEvent::Rendered,
            at_ms: 1_100_900,
            live: true,
            concepts: None,
            mode: NoteMode::Explain,
        },
        &pack_of,
        1_100_901,
    );
    assert!(notes.days.contains_key(&(1, None)));
}

/// The wire id of the Rust path concept every relation fixture adds.
fn path_concept() -> u8 {
    SyntaxConceptId::TypePath.wire_id()
}

#[test]
fn recall_after_a_day_with_question() {
    let mut fx = Fixture::new();
    let now = 12 * DAY_MS;
    write_exposure(&fx, &[shown_line(now - RECALL_AFTER_MS, &[20])]);
    let covered = fx.coverage();
    let (_notes, got) = try_note_at(&mut fx, covered, now);
    assert_eq!(concepts(&got[0]), vec![20]);
    assert_eq!(got[0].recall, Some(20));
}

#[test]
fn explain_within_a_day() {
    let mut fx = Fixture::new();
    let now = 12 * DAY_MS;
    write_exposure(&fx, &[shown_line(now - RECALL_AFTER_MS + 1, &[20])]);
    let covered = fx.coverage();
    let (_notes, got) = try_note_at(&mut fx, covered, now);
    assert_eq!(got[0].recall, None);
}

#[test]
fn explain_without_pack_question() {
    let mut fx = Fixture::new();
    let now = 12 * DAY_MS;
    write_exposure(&fx, &[shown_line(now - RECALL_AFTER_MS, &[20])]);
    let covered = rust_1_0_0_coverage(&fx);
    assert!(
        covered.covers_concept(20),
        "the 1.0.0 pack carries the try-operator concept"
    );
    assert!(
        !covered.has_recall(20),
        "the 1.0.0 pack predates recall questions"
    );
    let (_notes, got) = try_note_at(&mut fx, covered, now);
    assert_eq!(got[0].recall, None);
}

#[test]
fn future_timestamp_never_recalls() {
    let mut fx = Fixture::new();
    let now = 12 * DAY_MS;
    write_exposure(&fx, &[shown_line(now + 1, &[20])]);
    let covered = fx.coverage();
    let (_notes, got) = try_note_at(&mut fx, covered, now);
    assert_eq!(got[0].recall, None);
}

#[test]
fn recall_asks_the_first_eligible_concept_in_note_order() {
    // Concept 0 is fresh, concept 1 is a day old: the note asks about 1.
    let mut fresh_first = Fixture::new();
    let now = 13 * DAY_MS;
    write_exposure(&fresh_first, &[shown_line(now - RECALL_AFTER_MS, &[1])]);
    let (_notes, got) = concept_note_at(&mut fresh_first, now);
    assert_eq!(concepts(&got[0]), vec![0, 1]);
    assert_eq!(got[0].recall, Some(1));

    // Both are a day old: note order picks 0.
    let mut both_old = Fixture::new();
    write_exposure(&both_old, &[shown_line(now - RECALL_AFTER_MS, &[0, 1])]);
    let covered = both_old.coverage();
    let (_notes, got) = concept_note_at(&mut both_old, now);
    assert_eq!(got[0].recall, Some(0));
    assert_eq!(
        concepts(&got[0]),
        vec![0, 1],
        "the fixture must stay valid: {covered:?}"
    );
}

#[test]
fn rendered_ack_appends_shown_line() {
    let mut fx = Fixture::new();
    let now = 7 * DAY_MS;
    let (mut notes, got) = concept_note_at(&mut fx, now);
    notes.on_ack(
        &ClientMsg::SyntaxNoteAck {
            note_id: got[0].note_id.clone(),
            event: NoteEvent::Rendered,
            at_ms: now + 50,
            live: true,
            concepts: Some(vec![0]),
            mode: NoteMode::Explain,
        },
        &pack_of,
        now + 51,
    );
    assert_eq!(
        exposure_text(&fx).lines().last().unwrap(),
        format!(
            r#"{{"v":1,"ts":{},"kind":"shown","mode":"explain","pack":"typescript@1.1.0","concepts":[0]}}"#,
            now + 50
        )
    );
}

#[test]
fn revealed_once_per_note() {
    let mut fx = Fixture::new();
    let now = 12 * DAY_MS;
    write_exposure(&fx, &[shown_line(now - RECALL_AFTER_MS, &[20])]);
    let covered = fx.coverage();
    let (mut notes, got) = try_note_at(&mut fx, covered, now);
    assert_eq!(got[0].recall, Some(20));
    let note_id = got[0].note_id.clone();

    notes.on_ack(
        &ClientMsg::SyntaxNoteAck {
            note_id: note_id.clone(),
            event: NoteEvent::Rendered,
            at_ms: now + 10,
            live: true,
            concepts: Some(vec![20]),
            mode: NoteMode::Recall,
        },
        &pack_of,
        now + 11,
    );
    for at_ms in [now + 20, now + 30] {
        notes.on_ack(
            &ClientMsg::SyntaxNoteAck {
                note_id: note_id.clone(),
                event: NoteEvent::AnswerRevealed,
                at_ms,
                live: true,
                concepts: Some(vec![20]),
                mode: NoteMode::Recall,
            },
            &pack_of,
            at_ms + 1,
        );
    }

    let text = exposure_text(&fx);
    let shown: Vec<&str> = text
        .lines()
        .filter(|line| line.contains(r#""kind":"shown""#))
        .collect();
    assert_eq!(shown.len(), 2, "the seed plus the ack: {text}");
    assert_eq!(
        *shown.last().unwrap(),
        format!(
            r#"{{"v":1,"ts":{},"kind":"shown","mode":"recall","pack":"rust@1.2.0","concepts":[20]}}"#,
            now + 10
        ),
        "the shown line records the mode the desk drew"
    );
    let revealed: Vec<&str> = text
        .lines()
        .filter(|line| line.contains(r#""kind":"revealed""#))
        .collect();
    assert_eq!(revealed.len(), 1, "{text}");
    assert_eq!(
        revealed[0],
        format!(
            r#"{{"v":1,"ts":{},"kind":"revealed","mode":"recall","pack":"rust@1.2.0","concepts":[20]}}"#,
            now + 20
        )
    );
}

#[test]
fn reveal_without_recall_presentation_writes_nothing() {
    let mut fx = Fixture::new();
    let now = 8 * DAY_MS;
    let (mut notes, got) = concept_note_at(&mut fx, now);
    assert_eq!(got[0].recall, None);
    notes.on_ack(
        &ClientMsg::SyntaxNoteAck {
            note_id: got[0].note_id.clone(),
            event: NoteEvent::Rendered,
            at_ms: now + 10,
            live: true,
            concepts: None,
            mode: NoteMode::Explain,
        },
        &pack_of,
        now + 11,
    );
    notes.on_ack(
        &ClientMsg::SyntaxNoteAck {
            note_id: got[0].note_id.clone(),
            event: NoteEvent::AnswerRevealed,
            at_ms: now + 20,
            live: true,
            concepts: None,
            mode: NoteMode::Recall,
        },
        &pack_of,
        now + 21,
    );
    let text = exposure_text(&fx);
    assert!(!text.contains(r#""kind":"revealed""#), "{text}");
}

#[test]
fn reveal_after_explain_render_writes_nothing() {
    let mut fx = Fixture::new();
    let now = 12 * DAY_MS;
    write_exposure(&fx, &[shown_line(now - RECALL_AFTER_MS, &[20])]);
    let covered = fx.coverage();
    let (mut notes, got) = try_note_at(&mut fx, covered, now);
    assert_eq!(got[0].recall, Some(20), "the daemon intended a recall note");
    let note_id = got[0].note_id.clone();

    // The desk's glossary no longer carries the question, so the frame explained instead.
    notes.on_ack(
        &ClientMsg::SyntaxNoteAck {
            note_id: note_id.clone(),
            event: NoteEvent::Rendered,
            at_ms: now + 10,
            live: true,
            concepts: Some(vec![20]),
            mode: NoteMode::Explain,
        },
        &pack_of,
        now + 11,
    );
    notes.on_ack(
        &ClientMsg::SyntaxNoteAck {
            note_id,
            event: NoteEvent::AnswerRevealed,
            at_ms: now + 20,
            live: true,
            concepts: Some(vec![20]),
            mode: NoteMode::Recall,
        },
        &pack_of,
        now + 21,
    );
    let text = exposure_text(&fx);
    assert!(!text.contains(r#""kind":"revealed""#), "{text}");
    let shown: Vec<&str> = text
        .lines()
        .filter(|line| line.contains(r#""kind":"shown""#))
        .collect();
    assert_eq!(shown.len(), 2, "the seed plus the ack: {text}");
    assert!(
        shown[1].contains(&format!(r#""ts":{}"#, now + 10))
            && shown[1].contains(r#""mode":"explain""#),
        "the shown line records the mode the desk actually drew: {text}"
    );
}

#[test]
fn reveal_without_a_render_writes_nothing() {
    let mut fx = Fixture::new();
    let now = 12 * DAY_MS;
    write_exposure(&fx, &[shown_line(now - RECALL_AFTER_MS, &[20])]);
    let covered = fx.coverage();
    let (mut notes, got) = try_note_at(&mut fx, covered, now);
    assert_eq!(got[0].recall, Some(20), "the daemon intended a recall note");
    notes.on_ack(
        &ack(
            &got[0].note_id,
            NoteEvent::AnswerRevealed,
            now + 20,
            Some(vec![20]),
            NoteMode::Recall,
        ),
        &pack_of,
        now + 21,
    );
    let text = exposure_text(&fx);
    assert!(
        !text.contains(r#""kind":"revealed""#),
        "a reveal without a rendered presentation must not be recorded: {text}"
    );
}

#[test]
fn close_without_a_render_writes_nothing() {
    let mut fx = Fixture::new();
    let now = 8 * DAY_MS;
    let (mut notes, got) = concept_note_at(&mut fx, now);
    notes.on_ack(
        &ack(
            &got[0].note_id,
            NoteEvent::Closed,
            now + 30,
            None,
            NoteMode::Explain,
        ),
        &pack_of,
        now + 31,
    );
    let text = exposure_text(&fx);
    assert!(
        !text.contains(r#""kind":"closed""#),
        "a close without a rendered presentation must not be recorded: {text}"
    );
    let logs = notes.drain_log();
    assert!(
        logs.iter()
            .any(|line| line.contains("closed edit_to_close_ms=")),
        "the close diagnostic stays: {logs:?}"
    );
    assert!(
        !logs.iter().any(|line| line.contains("syntax-exposure:")),
        "no exposure line is invented: {logs:?}"
    );
}

#[test]
fn empty_render_writes_nothing_and_follow_ups_stay_silent() {
    let mut fx = Fixture::new();
    let now = 12 * DAY_MS;
    write_exposure(&fx, &[shown_line(now - RECALL_AFTER_MS, &[20])]);
    let covered = fx.coverage();
    let (mut notes, got) = try_note_at(&mut fx, covered, now);
    let note_id = got[0].note_id.clone();
    notes.on_ack(
        &ack(
            &note_id,
            NoteEvent::Rendered,
            now + 10,
            Some(vec![]),
            NoteMode::Recall,
        ),
        &pack_of,
        now + 11,
    );
    notes.on_ack(
        &ack(
            &note_id,
            NoteEvent::AnswerRevealed,
            now + 20,
            Some(vec![20]),
            NoteMode::Recall,
        ),
        &pack_of,
        now + 21,
    );
    notes.on_ack(
        &ack(
            &note_id,
            NoteEvent::Closed,
            now + 30,
            None,
            NoteMode::Explain,
        ),
        &pack_of,
        now + 31,
    );

    let text = exposure_text(&fx);
    assert_eq!(
        text.lines()
            .filter(|line| line.contains(r#""kind":"shown""#))
            .count(),
        1,
        "only the seed line exists: {text}"
    );
    assert!(!text.contains(r#""kind":"revealed""#), "{text}");
    assert!(!text.contains(r#""kind":"closed""#), "{text}");

    let logs = notes.drain_log();
    assert!(
        logs.iter().any(|line| line.contains("edit_to_render_ms=")),
        "the render diagnostic stays: {logs:?}"
    );
    assert!(
        logs.iter()
            .any(|line| line.contains("closed edit_to_close_ms=")),
        "the close diagnostic stays: {logs:?}"
    );
    assert!(
        !logs.iter().any(|line| line.contains("syntax-exposure:")),
        "an empty render must not log a spurious exposure skip: {logs:?}"
    );
}

#[test]
fn subset_render_missing_the_asked_concept_records_explain() {
    let mut fx = Fixture::new();
    let now = 12 * DAY_MS;
    // Concept 0 is old enough to ask, but the frame draws only concept 1.
    write_exposure(&fx, &[shown_line(now - RECALL_AFTER_MS, &[0])]);
    let (mut notes, got) = concept_note_at(&mut fx, now);
    assert_eq!(got[0].recall, Some(0));
    let note_id = got[0].note_id.clone();
    notes.on_ack(
        &ack(
            &note_id,
            NoteEvent::Rendered,
            now + 10,
            Some(vec![1]),
            NoteMode::Recall,
        ),
        &pack_of,
        now + 11,
    );
    notes.on_ack(
        &ack(
            &note_id,
            NoteEvent::AnswerRevealed,
            now + 20,
            Some(vec![0]),
            NoteMode::Recall,
        ),
        &pack_of,
        now + 21,
    );
    notes.on_ack(
        &ack(
            &note_id,
            NoteEvent::Closed,
            now + 30,
            None,
            NoteMode::Explain,
        ),
        &pack_of,
        now + 31,
    );

    let text = exposure_text(&fx);
    let shown: Vec<&str> = text
        .lines()
        .filter(|line| line.contains(r#""kind":"shown""#))
        .collect();
    assert_eq!(shown.len(), 2, "the seed plus the ack: {text}");
    assert_eq!(
        shown[1],
        format!(
            r#"{{"v":1,"ts":{},"kind":"shown","mode":"explain","pack":"typescript@1.1.0","concepts":[1]}}"#,
            now + 10
        ),
        "a recall claim that did not draw the asked concept is an explain frame"
    );
    assert!(
        !text.contains(r#""kind":"revealed""#),
        "the undrawn asked concept must not be revealed: {text}"
    );
    let closed: Vec<&str> = text
        .lines()
        .filter(|line| line.contains(r#""kind":"closed""#))
        .collect();
    assert_eq!(closed.len(), 1, "{text}");
    assert!(
        closed[0].contains(r#""mode":"explain""#) && closed[0].contains(r#""concepts":[1]"#),
        "the close follows the render evidence: {text}"
    );
}

#[test]
fn recall_claim_on_an_explain_note_records_explain() {
    let mut fx = Fixture::new();
    let now = 8 * DAY_MS;
    let (mut notes, got) = concept_note_at(&mut fx, now);
    assert_eq!(got[0].recall, None);
    let note_id = got[0].note_id.clone();
    notes.on_ack(
        &ack(
            &note_id,
            NoteEvent::Rendered,
            now + 10,
            Some(vec![0, 1]),
            NoteMode::Recall,
        ),
        &pack_of,
        now + 11,
    );
    notes.on_ack(
        &ack(
            &note_id,
            NoteEvent::AnswerRevealed,
            now + 20,
            Some(vec![0]),
            NoteMode::Recall,
        ),
        &pack_of,
        now + 21,
    );

    let text = exposure_text(&fx);
    let shown: Vec<&str> = text
        .lines()
        .filter(|line| line.contains(r#""kind":"shown""#))
        .collect();
    assert_eq!(shown.len(), 1, "{text}");
    assert_eq!(
        shown[0],
        format!(
            r#"{{"v":1,"ts":{},"kind":"shown","mode":"explain","pack":"typescript@1.1.0","concepts":[0,1]}}"#,
            now + 10
        ),
        "an explain-only note cannot claim a recall presentation"
    );
    assert!(!text.contains(r#""kind":"revealed""#), "{text}");
}

#[test]
fn closed_uses_the_remembered_render_mode() {
    // A recall render with a contradictory explain close keeps the rendered mode.
    let mut recall = Fixture::new();
    let now = 12 * DAY_MS;
    write_exposure(&recall, &[shown_line(now - RECALL_AFTER_MS, &[20])]);
    let covered = recall.coverage();
    let (mut notes, got) = try_note_at(&mut recall, covered, now);
    let note_id = got[0].note_id.clone();
    notes.on_ack(
        &ack(
            &note_id,
            NoteEvent::Rendered,
            now + 10,
            Some(vec![20]),
            NoteMode::Recall,
        ),
        &pack_of,
        now + 11,
    );
    notes.on_ack(
        &ack(
            &note_id,
            NoteEvent::Closed,
            now + 30,
            None,
            NoteMode::Explain,
        ),
        &pack_of,
        now + 31,
    );
    let text = exposure_text(&recall);
    let closed: Vec<&str> = text
        .lines()
        .filter(|line| line.contains(r#""kind":"closed""#))
        .collect();
    assert_eq!(closed.len(), 1, "{text}");
    assert!(
        closed[0].contains(r#""mode":"recall""#) && closed[0].contains(r#""concepts":[20]"#),
        "the close follows the rendered recall mode: {text}"
    );

    // An explain render with a contradictory recall close keeps the rendered mode.
    let mut explain = Fixture::new();
    let now = 8 * DAY_MS;
    let (mut notes, got) = concept_note_at(&mut explain, now);
    let note_id = got[0].note_id.clone();
    notes.on_ack(
        &ack(
            &note_id,
            NoteEvent::Rendered,
            now + 10,
            Some(vec![0, 1]),
            NoteMode::Explain,
        ),
        &pack_of,
        now + 11,
    );
    notes.on_ack(
        &ack(
            &note_id,
            NoteEvent::Closed,
            now + 30,
            None,
            NoteMode::Recall,
        ),
        &pack_of,
        now + 31,
    );
    let text = exposure_text(&explain);
    let closed: Vec<&str> = text
        .lines()
        .filter(|line| line.contains(r#""kind":"closed""#))
        .collect();
    assert_eq!(closed.len(), 1, "{text}");
    assert!(
        closed[0].contains(r#""mode":"explain""#) && closed[0].contains(r#""concepts":[0,1]"#),
        "the close follows the rendered explain mode: {text}"
    );
}

#[test]
fn rendered_charge_and_restart_agree_across_midnight() {
    let mut fx = Fixture::new();
    let midnight = 12 * DAY_MS;
    let covered = fx.coverage();
    let (mut notes, got) = try_note_at(&mut fx, covered, midnight - 1_000);
    let note_id = got[0].note_id.clone();

    // The frame happened before midnight; the daemon receives the ack after it.
    notes.on_ack(
        &ack(
            &note_id,
            NoteEvent::Rendered,
            midnight - 1,
            Some(vec![20]),
            NoteMode::Explain,
        ),
        &pack_of,
        midnight + 1,
    );
    assert_eq!(
        notes.days.get(&(20, None)),
        Some(&((midnight - 1) / DAY_MS)),
        "the charge follows the frame day, not the receipt day"
    );

    // A later frame on the new day charges the new day.
    notes.on_ack(
        &ack(
            &note_id,
            NoteEvent::Rendered,
            midnight + 2,
            Some(vec![20]),
            NoteMode::Explain,
        ),
        &pack_of,
        midnight + 3,
    );
    assert_eq!(notes.days.get(&(20, None)), Some(&(midnight / DAY_MS)));

    // An older late ack must not move the charge backwards.
    notes.on_ack(
        &ack(
            &note_id,
            NoteEvent::Rendered,
            midnight - 1,
            Some(vec![20]),
            NoteMode::Explain,
        ),
        &pack_of,
        midnight + 4,
    );
    assert_eq!(
        notes.days.get(&(20, None)),
        Some(&(midnight / DAY_MS)),
        "an older observation cannot uncap today"
    );

    let text = exposure_text(&fx);
    assert_eq!(
        text.lines()
            .filter(|line| line.contains(r#""kind":"shown""#))
            .count(),
        3,
        "three real rendered writes: {text}"
    );

    // Restart reads the same log: the latest shown is on the new day, so the concept is capped.
    let restarted = SyntaxNotes::new_at(fx.home_path(), midnight + 5);
    assert_eq!(
        restarted.days.get(&(20, None)),
        Some(&(midnight / DAY_MS)),
        "restart agrees with the in-memory charge"
    );
}

#[test]
fn daily_cap_survives_restart() {
    let mut fx = Fixture::new();
    fx.rust_repo();
    let now = 20 * DAY_MS + 1_234;
    write_exposure(
        &fx,
        &[shown_line(now, &[30]), shown_line(now, &[path_concept()])],
    );
    let mut notes = SyntaxNotes::new_at(fx.home_path(), now);
    assert_eq!(
        notes.days.get(&(30, None)),
        Some(&(now / DAY_MS)),
        "a non-path concept shown today is charged at startup"
    );
    assert!(
        !notes.days.contains_key(&(path_concept(), None)),
        "path concepts are never seeded"
    );

    fx.version("src/lib.rs", now - 400, RUST_LIB);
    fx.version("src/lib.rs", now - 200, RUST_LIB_PALETTE_UNWRAP);
    notes.on_edit(fx.edit(now - 500, "src/lib.rs"));
    notes.on_capture(
        &[receipt(&fx.root, now - 450, now - 100)],
        fx.coverage(),
        now - 90,
    );
    let got = wait_notes(&mut notes, &fx.allowed(), fx.coverage(), 1, now);
    assert_eq!(
        concepts(&got[0]),
        vec![path_concept()],
        "the seeded concept stays capped; the path concept still goes out"
    );
    assert_eq!(got[0].relations.len(), 1);
}

#[test]
fn log_holds_no_code_or_paths() {
    let mut fx = Fixture::new();
    fx.rust_repo();
    let now = 15 * DAY_MS;
    write_exposure(&fx, &[shown_line(now - RECALL_AFTER_MS, &[path_concept()])]);
    let covered = fx.coverage();
    fx.version("src/lib.rs", now - 300, RUST_LIB);
    fx.version("src/lib.rs", now - 200, RUST_LIB_PALETTE);
    let mut notes = fx.notes();
    notes.on_edit(fx.edit(now - 500, "src/lib.rs"));
    notes.on_capture(
        &[receipt(&fx.root, now - 450, now - 100)],
        covered,
        now - 90,
    );
    let got = wait_notes(&mut notes, &fx.allowed(), covered, 1, now);
    let note = &got[0];
    assert_eq!(note.recall, Some(path_concept()));
    assert_eq!(note.relations.len(), 1, "{:?}", note.relations);

    for (event, at_ms) in [
        (NoteEvent::Rendered, now + 10),
        (NoteEvent::AnswerRevealed, now + 20),
        (NoteEvent::Closed, now + 30),
    ] {
        notes.on_ack(
            &ClientMsg::SyntaxNoteAck {
                note_id: note.note_id.clone(),
                event,
                at_ms,
                live: true,
                concepts: Some(vec![path_concept()]),
                mode: NoteMode::Recall,
            },
            &pack_of,
            at_ms + 1,
        );
    }

    let text = exposure_text(&fx);
    for needle in [
        &note.file_rel,
        &note.line,
        &note.relations[0].path,
        &note.card_id,
        &note.note_id,
    ] {
        assert!(!text.contains(needle), "{needle} leaked into {text}");
    }
    assert_eq!(
        text.lines()
            .filter(|line| line.contains(r#""kind":"revealed""#))
            .count(),
        1,
        "{text}"
    );
}

#[test]
fn unwritable_log_still_serves_notes() {
    let mut fx = Fixture::new();
    let now = 9 * DAY_MS;
    // A file where the log directory belongs makes every append fail.
    fs::write(fx.home_path().join("syntax"), b"not a directory").unwrap();
    let mut notes = SyntaxNotes::new_at(fx.home_path(), now);
    notes.drain_log();

    fx.version("src/a.ts", now - 200, CONCEPT_FILE);
    notes.on_edit(fx.edit(now - 500, "src/a.ts"));
    notes.on_capture(
        &[receipt(&fx.root, now - 450, now - 100)],
        fx.coverage(),
        now - 90,
    );
    let got = wait_notes(&mut notes, &fx.allowed(), fx.coverage(), 1, now);
    assert_eq!(got.len(), 1, "a broken log must not stop notes");

    notes.on_ack(
        &ClientMsg::SyntaxNoteAck {
            note_id: got[0].note_id.clone(),
            event: NoteEvent::Rendered,
            at_ms: now + 10,
            live: true,
            concepts: None,
            mode: NoteMode::Explain,
        },
        &pack_of,
        now + 11,
    );
    let logs = notes.drain_log();
    assert_eq!(
        logs.iter()
            .filter(|line| line.contains("syntax-exposure:"))
            .count(),
        1,
        "one bounded line reports the write failure: {logs:?}"
    );
}

#[test]
fn rust_path_edit_carries_relation() {
    let mut fx = Fixture::new();
    fx.rust_repo();
    fx.version("src/lib.rs", 200_200, RUST_LIB);
    fx.version("src/lib.rs", 200_300, RUST_LIB_PALETTE);

    let mut notes = fx.notes();
    notes.on_edit(fx.edit(200_000, "src/lib.rs"));
    notes.on_capture(
        &[receipt(&fx.root, 200_050, 200_500)],
        fx.coverage(),
        200_501,
    );

    let got = wait_notes(&mut notes, &fx.allowed(), fx.coverage(), 1, 200_700);
    assert_eq!(got[0].line, "let _ = theme::Palette::dark();");
    assert_eq!(concepts(&got[0]), vec![path_concept()]);
    assert_eq!(got[0].relations.len(), 1, "{:?}", got[0].relations);
    let relation = &got[0].relations[0];
    assert_eq!(relation.path, "theme::Palette::dark");
    assert_eq!(relation.span, [8, 28], "the span is relative to the line");
    let RelationOutcome::Resolved {
        target,
        item_name,
        item,
        possible,
    } = &relation.outcome
    else {
        panic!("expected resolved, got {:?}", relation.outcome);
    };
    assert_eq!(target.name, "Palette");
    assert_eq!(target.kind, rocky_proto::syntax::ItemKind::Struct);
    assert_eq!(target.file_rel, "src/theme.rs");
    assert!(
        target.working_tree,
        "another file is read from the working tree"
    );
    assert_eq!(item_name.as_deref(), Some("dark"));
    assert!(!possible);
    let item = item.as_ref().expect("the impl item is found");
    assert_eq!(item.name, "dark");
    assert_eq!(
        item.owner.as_deref(),
        Some("impl Palette"),
        "the item keeps its owner"
    );
    assert_eq!(item.file_rel, "src/theme.rs");
    assert!(item.working_tree);
}

#[test]
fn rust_1_0_0_skips_unsupported_use_line_for_unwrap_note() {
    let mut fx = Fixture::new();
    fx.rust_repo();
    fx.version("src/lib.rs", 200_200, RUST_LIB);
    fx.version("src/lib.rs", 200_300, RUST_LIB_USE_THEN_UNWRAP);
    let covered = rust_1_0_0_coverage(&fx);
    assert!(
        covered.covers_concept(SyntaxConceptId::Unwrap.wire_id()),
        "the 1.0.0 pack carries the unwrap concept"
    );
    assert!(
        !covered.covers_concept(SyntaxConceptId::UseImport.wire_id()),
        "the 1.0.0 pack predates the use concepts"
    );

    let mut notes = fx.notes();
    notes.on_edit(fx.edit(200_000, "src/lib.rs"));
    notes.on_capture(&[receipt(&fx.root, 200_050, 200_500)], covered, 200_501);

    let got = wait_notes(&mut notes, &fx.allowed(), covered, 1, 200_700);
    assert_eq!(
        got[0].line, "let _ = theme::Palette::dark().unwrap();",
        "the unsupported use line must not crowd out the supported unwrap line"
    );
    assert_eq!(concepts(&got[0]), vec![SyntaxConceptId::Unwrap.wire_id()]);
    assert!(
        got[0].relations.is_empty(),
        "no path relation survives when the path concept is unsupported: {:?}",
        got[0].relations
    );
}

#[test]
fn drain_drops_concepts_missing_from_the_current_pack() {
    let mut fx = Fixture::new();
    fx.version("src/lib.rs", 200_200, RUST_LIB);
    fx.version("src/lib.rs", 200_300, RUST_LIB_USE_THEN_UNWRAP);
    let covered = rust_1_0_0_coverage(&fx);

    // Dispatch under full coverage, so the note the worker builds is the unsupported use line.
    let mut notes = fx.notes();
    notes.on_edit(fx.edit(200_000, "src/lib.rs"));
    notes.on_capture(
        &[receipt(&fx.root, 200_050, 200_500)],
        PackCoverage::all(),
        200_501,
    );
    let deadline = Instant::now() + Duration::from_secs(2);
    while notes.pending_notes() == 0 {
        assert!(
            Instant::now() < deadline,
            "the dispatch produced no pending note"
        );
        thread::sleep(Duration::from_millis(10));
    }

    let got = notes.service(&fx.allowed(), covered, true, 200_700);
    assert!(
        got.is_empty(),
        "a concept the current pack lacks must not drain: {got:?}"
    );
}

#[test]
fn relation_phase_out_of_time_still_sends_note() {
    let mut fx = Fixture::new();
    fx.rust_repo();
    fx.version("src/lib.rs", 200_200, RUST_LIB);
    fx.version("src/lib.rs", 200_300, RUST_LIB_PALETTE);

    let mut notes = SyntaxNotes::new_with_relation_budget(fx.home_path(), 0);
    notes.on_edit(fx.edit(200_000, "src/lib.rs"));
    notes.on_capture(
        &[receipt(&fx.root, 200_050, 200_500)],
        fx.coverage(),
        200_501,
    );

    let got = wait_notes(&mut notes, &fx.allowed(), fx.coverage(), 1, 200_700);
    assert_eq!(
        got[0].line, "let _ = theme::Palette::dark();",
        "the note still arrives when the relation phase is out of time"
    );
    assert_eq!(got[0].relations.len(), 1);
    assert_eq!(got[0].relations[0].path, "theme::Palette::dark");
    assert!(
        matches!(
            got[0].relations[0].outcome,
            RelationOutcome::Partial { files_checked: 0 }
        ),
        "{:?}",
        got[0].relations[0].outcome
    );
}

#[test]
fn path_concept_capped_per_path_not_per_concept() {
    let mut fx = Fixture::new();
    fx.rust_repo();
    let day = 4 * DAY_MS;

    fx.version("src/lib.rs", day + 200_200, RUST_LIB_PALETTE);
    let mut notes = fx.notes();
    notes.on_edit(fx.edit(day + 200_000, "src/lib.rs"));
    notes.on_capture(
        &[receipt(&fx.root, day + 200_050, day + 200_500)],
        fx.coverage(),
        day + 200_501,
    );
    let first = wait_notes(&mut notes, &fx.allowed(), fx.coverage(), 1, day + 200_700);
    assert_eq!(first[0].line, "let _ = theme::Palette::dark();");

    notes.on_ack(
        &ClientMsg::SyntaxNoteAck {
            note_id: first[0].note_id.clone(),
            event: NoteEvent::Rendered,
            at_ms: day + 200_800,
            live: true,
            concepts: Some(vec![path_concept()]),
            mode: NoteMode::Explain,
        },
        &pack_of,
        day + 200_801,
    );
    assert_eq!(
        notes
            .days
            .get(&(path_concept(), Some("theme::Palette::dark".to_string()))),
        Some(&(day / DAY_MS)),
        "the rendered path is charged by its written text"
    );
    notes.drain_log();

    // Same UTC day: the rendered occurrence is skipped, but the other path is still sent.
    fx.version("src/lib.rs", day + 201_200, RUST_LIB_PALETTE_AGAIN_AND_CARD);
    notes.on_edit(fx.edit(day + 201_000, "src/lib.rs"));
    notes.on_capture(
        &[receipt(&fx.root, day + 201_050, day + 201_500)],
        fx.coverage(),
        day + 201_501,
    );
    let second = wait_notes(&mut notes, &fx.allowed(), fx.coverage(), 1, day + 201_700);
    assert_eq!(
        second[0].line, "let _ = card::Card::new();",
        "a different path on the same concept is not crowded out"
    );

    // The next UTC day clears the path cap.
    fx.version("src/lib.rs", day + DAY_MS + 1_200, RUST_LIB_NEXT_DAY);
    notes.on_edit(fx.edit(day + DAY_MS + 1_000, "src/lib.rs"));
    notes.on_capture(
        &[receipt(
            &fx.root,
            day + DAY_MS + 1_050,
            day + DAY_MS + 1_500,
        )],
        fx.coverage(),
        day + DAY_MS + 1_501,
    );
    let third = wait_notes(
        &mut notes,
        &fx.allowed(),
        fx.coverage(),
        1,
        day + DAY_MS + 1_700,
    );
    assert_eq!(third[0].line, "let _ = theme::Palette::dark();");
    assert_eq!(third[0].relations.len(), 1);
}

#[test]
fn drain_drops_relations_of_path_notes_capped_in_flight() {
    let mut fx = Fixture::new();
    fx.rust_repo();
    let day = 5 * DAY_MS;

    fx.version("src/lib.rs", day + 200_200, RUST_LIB);
    fx.version("src/lib.rs", day + 200_300, RUST_LIB_PALETTE_UNWRAP);
    let mut notes = fx.notes();
    notes.on_edit(fx.edit(day + 200_000, "src/lib.rs"));
    notes.on_capture(
        &[receipt(&fx.root, day + 200_050, day + 200_500)],
        fx.coverage(),
        day + 200_501,
    );
    // The worker builds the note while the path is still uncapped.
    wait_pending(&mut notes, 1);
    // A rendered ack for the same path arrives before the drain.
    notes.days.insert(
        (path_concept(), Some("theme::Palette::dark".to_string())),
        day / DAY_MS,
    );

    let first = notes.service(&fx.allowed(), fx.coverage(), true, day + 200_700);
    assert_eq!(first.len(), 1);
    let ServerMsg::SyntaxNote { note } = &first[0] else {
        panic!("expected a syntax note, got {:?}", first[0]);
    };
    assert_eq!(
        concepts(note),
        vec![SyntaxConceptId::Unwrap.wire_id()],
        "the capped path note is dropped and its sibling concept survives"
    );
    assert!(
        note.relations.is_empty(),
        "no relation may outlive the path note it belonged to: {:?}",
        note.relations
    );

    // A later path that is not capped keeps its own relation through the drain.
    fx.version(
        "src/lib.rs",
        day + 201_300,
        RUST_LIB_PALETTE_UNWRAP_AND_CARD_UNWRAP,
    );
    notes.on_edit(fx.edit(day + 201_000, "src/lib.rs"));
    notes.on_capture(
        &[receipt(&fx.root, day + 201_050, day + 201_500)],
        fx.coverage(),
        day + 201_501,
    );
    let second = wait_notes(&mut notes, &fx.allowed(), fx.coverage(), 1, day + 201_700);
    assert_eq!(
        concepts(&second[0]),
        vec![path_concept(), SyntaxConceptId::Unwrap.wire_id()]
    );
    assert_eq!(second[0].relations.len(), 1);
    assert_eq!(second[0].relations[0].path, "card::Card::new");
}

#[test]
fn typescript_edit_has_no_relations() {
    let mut fx = Fixture::new();
    fx.version("src/a.ts", 200_200, CONCEPT_FILE);

    let mut notes = fx.notes();
    notes.on_edit(fx.edit(POST_MS, "src/a.ts"));
    notes.on_capture(
        &[receipt(&fx.root, RECEIPT_STARTED_MS, RECEIPT_AT_MS)],
        fx.coverage(),
        CAPTURE_NOW_MS,
    );

    let got = wait_notes(&mut notes, &fx.allowed(), fx.coverage(), 1, DRAIN_MS);
    assert_eq!(concepts(&got[0]), vec![0, 1]);
    assert!(
        got[0].relations.is_empty(),
        "only a Rust path concept carries relations: {:?}",
        got[0].relations
    );
}

#[test]
fn removed_pack_stops_notes() {
    let mut fx = Fixture::new();
    fx.version("src/a.ts", 200_200, CONCEPT_FILE);
    let mut notes = fx.notes();

    // No pack installed when the job is dispatched: the worker selects nothing.
    notes.on_edit(fx.edit(POST_MS, "src/a.ts"));
    notes.on_capture(
        &[receipt(&fx.root, RECEIPT_STARTED_MS, RECEIPT_AT_MS)],
        PackCoverage::default(),
        CAPTURE_NOW_MS,
    );
    assert_no_note_arrives(
        &mut notes,
        &fx.allowed(),
        PackCoverage::default(),
        DRAIN_MS,
        "an uncovered language has no live note",
    );

    // The pack goes away while a job is in flight: the drain rechecks coverage.
    fx.version("src/a.ts", 300_200, CONCEPT_FILE_GROWN);
    notes.on_edit(fx.edit(300_000, "src/a.ts"));
    notes.on_capture(
        &[receipt(&fx.root, 300_050, 300_500)],
        fx.coverage(),
        300_501,
    );
    wait_pending(&mut notes, 1);
    assert!(
        notes
            .service(&fx.allowed(), PackCoverage::default(), true, 300_750)
            .is_empty(),
        "a note whose pack was removed must not be broadcast"
    );
    assert!(
        notes
            .drain_log()
            .iter()
            .any(|line| line.contains("notes dropped not_covered=1")),
        "the coverage drop is disclosed"
    );
}

#[test]
fn uncovered_edit_is_never_queued_or_read() {
    let mut fx = Fixture::new();
    // A Markdown target has no pack and its object is missing. It must not take a queue slot,
    // so the worker never opens the store and no object diagnostic appears.
    fx.event("docs/notes.md", 200_200, &format!("{:064x}", 93));

    let mut notes = fx.notes();
    notes.on_edit(fx.edit(POST_MS, "docs/notes.md"));
    notes.on_capture(
        &[receipt(&fx.root, RECEIPT_STARTED_MS, RECEIPT_AT_MS)],
        fx.coverage(),
        CAPTURE_NOW_MS,
    );

    assert_eq!(
        notes.dispatched_jobs(),
        0,
        "an uncovered language spends no queue slot"
    );
    assert_eq!(notes.held_edits(), 0, "the dead edit is not kept");
    assert_no_note_arrives(
        &mut notes,
        &fx.allowed(),
        fx.coverage(),
        DRAIN_MS,
        "an uncovered language has no live note",
    );
    let logs = notes.drain_log();
    assert!(
        !logs.iter().any(|line| line.contains("object")),
        "an uncovered edit must not read an object: {logs:?}"
    );
}

#[test]
fn live_setting_off_emits_nothing() {
    let mut fx = Fixture::new();
    fx.version("src/a.ts", 200_200, CONCEPT_FILE);
    let gate = Arc::new(TestGate::closed());
    let _guard = GateGuard(Arc::clone(&gate));
    let mut notes = SyntaxNotes::new_with_gate(fx.home_path(), Arc::clone(&gate));

    notes.on_edit(fx.edit(POST_MS, "src/a.ts"));
    notes.on_capture(
        &[receipt(&fx.root, RECEIPT_STARTED_MS, RECEIPT_AT_MS)],
        fx.coverage(),
        CAPTURE_NOW_MS,
    );
    // This edit is still awaited when the setting goes off.
    notes.on_edit(fx.edit(POST_MS, "src/b.ts"));

    assert!(
        notes
            .service(&fx.allowed(), fx.coverage(), false, DRAIN_MS)
            .is_empty(),
        "the live setting is off"
    );
    assert_eq!(notes.held_edits(), 0, "the held edit is discarded");
    let logs = notes.drain_log();
    assert!(
        logs.iter()
            .any(|line| line.contains("edits dropped live_off=1")),
        "{logs:?}"
    );

    // The gated job finishes after the setting went off. Re-enabling must not pop its note up.
    gate.release();
    wait_pending(&mut notes, 1);
    assert!(
        notes
            .service(&fx.allowed(), fx.coverage(), true, DRAIN_MS + 1)
            .is_empty(),
        "a note computed before the setting went off must not surface after re-enable"
    );
    assert!(
        notes
            .drain_log()
            .iter()
            .any(|line| line.contains("notes dropped live_off=1")),
        "the stale drop is disclosed"
    );

    // A new edit after re-enable still emits.
    fx.version("src/a.ts", 300_200, CONCEPT_FILE_GROWN);
    notes.on_edit(fx.edit(300_000, "src/a.ts"));
    notes.on_capture(
        &[receipt(&fx.root, 300_050, 300_500)],
        fx.coverage(),
        300_501,
    );
    let got = wait_notes(&mut notes, &fx.allowed(), fx.coverage(), 1, 300_750);
    assert_eq!(got.len(), 1);
}

#[test]
fn same_millisecond_re_enable_still_emits_the_new_edit() {
    let mut fx = Fixture::new();
    fx.version("src/a.ts", 200_200, CONCEPT_FILE);
    let gate = Arc::new(TestGate::closed());
    let _guard = GateGuard(Arc::clone(&gate));
    let mut notes = SyntaxNotes::new_with_gate(fx.home_path(), Arc::clone(&gate));
    let card = fx.card();

    // One job is in flight when the setting goes off.
    notes.on_edit(fx.edit(POST_MS, "src/a.ts"));
    notes.on_capture(
        &[receipt(&fx.root, RECEIPT_STARTED_MS, RECEIPT_AT_MS)],
        fx.coverage(),
        CAPTURE_NOW_MS,
    );
    let off_ms = DRAIN_MS;
    assert!(
        notes
            .service(&fx.allowed(), fx.coverage(), false, off_ms)
            .is_empty()
    );

    // The setting is back on and the next edit is dispatched in that same millisecond. The
    // stale job must go, and the new one must not be mistaken for it.
    fx.version("src/b.ts", 300_200, CONCEPT_FILE);
    notes.on_edit(fx.edit(300_000, "src/b.ts"));
    notes.on_capture(
        &[receipt(&fx.root, 300_050, 300_500)],
        fx.coverage(),
        off_ms,
    );

    gate.release();
    let got = wait_notes(&mut notes, &fx.allowed(), fx.coverage(), 1, off_ms);
    assert_eq!(
        note_ids(&got),
        vec![format!("{card}:src/b.ts:300200")],
        "a new edit at the disable timestamp is not stale"
    );
}

#[test]
fn emits_one_note_per_captured_version() {
    let mut fx = Fixture::new();
    fx.version("src/a.ts", 100_000, "type Hooks = {\n};\n");
    fx.version("src/a.ts", 200_100, CONCEPT_FILE);
    fx.version("src/other.ts", 200_300, CONCEPT_FILE);
    fx.version("src/a.ts", 200_400, CONCEPT_FILE_GROWN);
    fx.version("src/a.ts", 200_600, "late\n");

    let mut notes = fx.notes();
    let wanted = fx.edit(POST_MS, "src/a.ts");
    let expected_card = wanted.card_id.clone();
    notes.on_edit(wanted);
    notes.on_capture(
        &[receipt(&fx.root, RECEIPT_STARTED_MS, RECEIPT_AT_MS)],
        fx.coverage(),
        CAPTURE_NOW_MS,
    );

    let got = wait_notes(&mut notes, &fx.allowed(), fx.coverage(), 2, DRAIN_MS);
    assert_no_note_arrives(
        &mut notes,
        &fx.allowed(),
        fx.coverage(),
        DRAIN_MS,
        "only the two matching versions emit",
    );
    assert_eq!(got.len(), 2, "got {:?}", note_ids(&got));

    let mut ids = note_ids(&got);
    ids.sort();
    assert_eq!(
        ids,
        vec![
            format!("{expected_card}:src/a.ts:200100"),
            format!("{expected_card}:src/a.ts:200400"),
        ]
    );
    for note in &got {
        assert_eq!(note.key, fx.agent);
        assert_eq!(note.card_id, expected_card);
        assert_eq!(note.file_rel, "src/a.ts");
        assert_eq!(note.edit_ms, POST_MS);
        assert_eq!(note.emitted_ms, DRAIN_MS, "stamped once at drain");
    }
    let mut lines: Vec<(u32, &str)> = got
        .iter()
        .map(|note| (note.line_no, note.line.as_str()))
        .collect();
    lines.sort();
    assert_eq!(
        lines,
        vec![(2, "matcher?: unknown;"), (3, "extra?: unknown;")]
    );
}

#[test]
fn ignores_capture_before_edit() {
    let mut fx = Fixture::new();
    fx.version("src/a.ts", 200_100, CONCEPT_FILE);

    let mut notes = fx.notes();
    notes.on_edit(fx.edit(POST_MS, "src/a.ts"));
    notes.on_capture(
        &[receipt(&fx.root, POST_MS - 500, POST_MS + 300)],
        fx.coverage(),
        POST_MS + 301,
    );

    assert_no_note_arrives(
        &mut notes,
        &fx.allowed(),
        fx.coverage(),
        DRAIN_MS,
        "a capture that began before the edit must not emit",
    );
}

#[test]
fn later_capture_still_sees_versions_read_ahead() {
    let mut fx = Fixture::new();
    fx.version("src/a.ts", 200_200, CONCEPT_FILE);
    fx.version("src/a.ts", 200_700, CONCEPT_FILE_GROWN);

    let mut notes = fx.notes();
    let card = fx.card();
    notes.on_edit(fx.edit(200_000, "src/a.ts"));
    notes.on_capture(
        &[receipt(&fx.root, 200_050, 200_500)],
        fx.coverage(),
        200_501,
    );
    let first = wait_notes(&mut notes, &fx.allowed(), fx.coverage(), 1, 200_750);
    assert_eq!(note_ids(&first), vec![format!("{card}:src/a.ts:200200")]);

    // The first job read past its window; the later capture must still see 200_700.
    notes.on_edit(fx.edit(200_600, "src/a.ts"));
    notes.on_capture(
        &[receipt(&fx.root, 200_650, 200_900)],
        fx.coverage(),
        200_901,
    );
    let second = wait_notes(&mut notes, &fx.allowed(), fx.coverage(), 1, 201_000);
    assert_eq!(note_ids(&second), vec![format!("{card}:src/a.ts:200700")]);
    assert_eq!(second[0].edit_ms, 200_600);
}

#[test]
fn content_between_edit_and_receipt_start_emits() {
    let mut fx = Fixture::new();
    fx.version("src/a.ts", 200_300, CONCEPT_FILE);

    let mut notes = fx.notes();
    let card = fx.card();
    notes.on_edit(fx.edit(POST_MS, "src/a.ts"));
    // The receipt starts 600 ms after the edit; its version is older than that start.
    notes.on_capture(
        &[receipt(&fx.root, 200_600, 200_900)],
        fx.coverage(),
        200_901,
    );

    let got = wait_notes(&mut notes, &fx.allowed(), fx.coverage(), 1, 201_000);
    assert_eq!(note_ids(&got), vec![format!("{card}:src/a.ts:200300")]);
}

#[test]
fn version_between_pre_and_post_emits_with_post_latency() {
    let mut fx = Fixture::new();
    // The write lands after the tool started but before its PostToolUse was observed.
    fx.version("src/a.ts", 200_300, CONCEPT_FILE);

    let mut notes = fx.notes();
    let card = fx.card();
    notes.on_edit(fx.edit_at(200_000, 200_500, "src/a.ts"));
    notes.on_capture(
        &[receipt(&fx.root, 200_550, 200_900)],
        fx.coverage(),
        200_901,
    );

    let got = wait_notes(&mut notes, &fx.allowed(), fx.coverage(), 1, 200_950);
    assert_eq!(note_ids(&got), vec![format!("{card}:src/a.ts:200300")]);
    assert_eq!(
        got[0].edit_ms, 200_500,
        "the post boundary stays the latency origin"
    );
}

#[test]
fn duplicate_version_timestamp_in_one_job_yields_one_note() {
    let mut fx = Fixture::new();
    fx.version("src/a.ts", 200_300, CONCEPT_FILE);
    fx.version("src/a.ts", 200_300, CONCEPT_FILE_GROWN);
    fx.version(
        "src/a.ts",
        200_400,
        "type Hooks = {\n    matcher?: unknown;\n    extra?: unknown;\n    more?: unknown;\n};\n",
    );

    let mut notes = fx.notes();
    let card = fx.card();
    notes.on_edit(fx.edit(POST_MS, "src/a.ts"));
    notes.on_capture(
        &[receipt(&fx.root, RECEIPT_STARTED_MS, RECEIPT_AT_MS)],
        fx.coverage(),
        CAPTURE_NOW_MS,
    );

    let got = wait_notes(&mut notes, &fx.allowed(), fx.coverage(), 2, DRAIN_MS);
    let mut ids = note_ids(&got);
    ids.sort();
    assert_eq!(
        ids,
        vec![
            format!("{card}:src/a.ts:200300"),
            format!("{card}:src/a.ts:200400"),
        ],
        "the duplicate id collapses; the distinct version still emits"
    );
    assert_no_note_arrives(
        &mut notes,
        &fx.allowed(),
        fx.coverage(),
        DRAIN_MS,
        "a duplicate timestamp must not emit twice",
    );
}

#[test]
fn baseline_and_deleted_versions_do_not_fill_the_cache() {
    let mut fx = Fixture::new();
    let sha = format!("{:064x}", 7);
    let mut noise = String::new();
    for index in 0..MAX_KEPT_VERSIONS + 5 {
        noise.push_str(&event_json(
            &format!("src/baseline{index}.ts"),
            100_000 + index as u64,
            &sha,
            ",\"baseline\":true",
        ));
        noise.push_str(&event_json(
            &format!("src/deleted{index}.ts"),
            200_000 + index as u64,
            &sha,
            ",\"deleted\":true",
        ));
    }
    fx.append(&noise);
    fx.version("src/a.ts", 300_400, CONCEPT_FILE);

    let mut notes = fx.notes();
    let card = fx.card();
    notes.on_edit(fx.edit_at(300_000, 300_300, "src/a.ts"));
    notes.on_capture(
        &[receipt(&fx.root, 300_350, 300_800)],
        fx.coverage(),
        300_801,
    );

    let got = wait_notes(&mut notes, &fx.allowed(), fx.coverage(), 1, 300_900);
    assert_eq!(note_ids(&got), vec![format!("{card}:src/a.ts:300400")]);
    let logs = notes.drain_log();
    assert!(
        !logs.iter().any(|line| line.contains("coverage lost")),
        "baseline and deleted rows must not consume the cache: {logs:?}"
    );
}

#[test]
fn equal_timestamp_is_served_once() {
    let mut fx = Fixture::new();
    fx.version("src/a.ts", 1_000_500, CONCEPT_FILE);
    fx.version("src/b.ts", 1_000_550, CONCEPT_FILE);

    let mut notes = fx.notes();
    let card = fx.card();
    notes.on_edit(fx.edit(1_000_000, "src/a.ts"));
    notes.on_capture(
        &[receipt(&fx.root, 1_000_050, 1_000_500)],
        fx.coverage(),
        1_000_501,
    );
    let first = wait_notes(&mut notes, &fx.allowed(), fx.coverage(), 1, 1_000_900);
    assert_eq!(note_ids(&first), vec![format!("{card}:src/a.ts:1000500")]);

    // A later window that starts at the previous end still covers the same timestamp.
    notes.on_edit(fx.edit(1_000_400, "src/a.ts"));
    notes.on_capture(
        &[receipt(&fx.root, 1_000_550, 1_000_900)],
        fx.coverage(),
        1_000_901,
    );
    // Barrier: this job is queued after the repeat window and must still emit.
    notes.on_edit(fx.edit(1_000_400, "src/b.ts"));
    notes.on_capture(
        &[receipt(&fx.root, 1_000_550, 1_000_900)],
        fx.coverage(),
        1_000_901,
    );
    let barrier = wait_notes(&mut notes, &fx.allowed(), fx.coverage(), 1, 1_001_200);
    assert_eq!(
        note_ids(&barrier),
        vec![format!("{card}:src/b.ts:1000550")],
        "a served timestamp must not be emitted twice"
    );
    assert!(
        notes
            .service(&fx.allowed(), fx.coverage(), true, 1_001_300)
            .is_empty(),
        "the repeat window must not emit after its barrier"
    );
}

#[test]
fn interleaved_files_in_one_root_both_emit() {
    let mut fx = Fixture::new();
    fx.version("src/a.ts", 200_300, CONCEPT_FILE);
    fx.version("src/b.ts", 200_350, CONCEPT_FILE);

    let mut notes = fx.notes();
    let card = fx.card();
    notes.on_edit(fx.edit(200_000, "src/a.ts"));
    notes.on_capture(
        &[receipt(&fx.root, 200_050, 200_500)],
        fx.coverage(),
        200_501,
    );
    let first = wait_notes(&mut notes, &fx.allowed(), fx.coverage(), 1, 200_750);
    assert_eq!(note_ids(&first), vec![format!("{card}:src/a.ts:200300")]);

    // b.ts was recorded inside the first capture but its receipt is the second one.
    notes.on_edit(fx.edit(200_200, "src/b.ts"));
    notes.on_capture(
        &[receipt(&fx.root, 200_600, 200_900)],
        fx.coverage(),
        200_901,
    );
    let second = wait_notes(&mut notes, &fx.allowed(), fx.coverage(), 1, 201_000);
    assert_eq!(
        note_ids(&second),
        vec![format!("{card}:src/b.ts:200350")],
        "another target in the same root must not be dropped"
    );
}

#[test]
fn reordered_windows_keep_the_earlier_version() {
    let mut fx = Fixture::new();
    fx.version("src/a.ts", 200_200, CONCEPT_FILE);
    fx.version("src/a.ts", 200_700, CONCEPT_FILE_GROWN);

    let mut notes = fx.notes();
    let card = fx.card();
    // The later window is handled first.
    notes.on_edit(fx.edit(200_600, "src/a.ts"));
    notes.on_capture(
        &[receipt(&fx.root, 200_650, 200_900)],
        fx.coverage(),
        200_901,
    );
    let first = wait_notes(&mut notes, &fx.allowed(), fx.coverage(), 1, 201_000);
    assert_eq!(note_ids(&first), vec![format!("{card}:src/a.ts:200700")]);

    // The earlier window arrives after it and must still serve its own version.
    notes.on_edit(fx.edit(200_100, "src/a.ts"));
    notes.on_capture(
        &[receipt(&fx.root, 200_150, 200_500)],
        fx.coverage(),
        200_501,
    );
    let second = wait_notes(&mut notes, &fx.allowed(), fx.coverage(), 1, 201_100);
    assert_eq!(
        note_ids(&second),
        vec![format!("{card}:src/a.ts:200200")],
        "a later window must not consume an earlier valid version"
    );
}

#[test]
fn cache_eviction_is_disclosed_without_dropping_the_target() {
    let mut fx = Fixture::new();
    fx.bulk_versions(MAX_KEPT_VERSIONS + 5, 100_000);
    fx.version("src/a.ts", 200_200, CONCEPT_FILE);

    let mut notes = fx.notes();
    let card = fx.card();
    notes.on_edit(fx.edit(POST_MS, "src/a.ts"));
    notes.on_capture(
        &[receipt(&fx.root, RECEIPT_STARTED_MS, RECEIPT_AT_MS)],
        fx.coverage(),
        CAPTURE_NOW_MS,
    );

    let got = wait_notes(&mut notes, &fx.allowed(), fx.coverage(), 1, DRAIN_MS);
    assert_eq!(note_ids(&got), vec![format!("{card}:src/a.ts:200200")]);
    let logs = notes.drain_log();
    assert!(
        logs.iter()
            .any(|line| line.contains("syntax-note: coverage lost versions=6")),
        "cache eviction must disclose what it dropped: {logs:?}"
    );
}

#[test]
fn expired_edit_is_dropped_and_disclosed() {
    let mut fx = Fixture::new();
    fx.version("src/a.ts", 200_200, CONCEPT_FILE);

    let mut notes = fx.notes();
    notes.on_edit(fx.edit(POST_MS, "src/a.ts"));
    // No receipt can match an edit this old, so the job must never be queued.
    let late = POST_MS + 2 * WINDOW_CAP_MS + 1;
    notes.on_capture(
        &[receipt(&fx.root, RECEIPT_STARTED_MS, RECEIPT_AT_MS)],
        fx.coverage(),
        late,
    );

    assert!(
        notes
            .service(&fx.allowed(), fx.coverage(), true, late + 1)
            .is_empty()
    );
    let logs = notes.drain_log();
    assert!(
        logs.iter()
            .any(|line| line.contains("syntax-note: edit expired")),
        "{logs:?}"
    );
}

#[test]
fn zero_budget_abandons_with_log_and_no_note() {
    let mut fx = Fixture::new();
    fx.version("src/a.ts", 200_200, CONCEPT_FILE);

    let mut notes = SyntaxNotes::new_with_budget(fx.home_path(), 0);
    notes.on_edit(fx.edit(POST_MS, "src/a.ts"));
    notes.on_capture(
        &[receipt(&fx.root, RECEIPT_STARTED_MS, RECEIPT_AT_MS)],
        fx.coverage(),
        CAPTURE_NOW_MS,
    );

    let logs = wait_for_log(&mut notes, "syntax-note: job abandoned budget_ms=0");
    assert!(
        notes
            .service(&fx.allowed(), fx.coverage(), true, DRAIN_MS)
            .is_empty(),
        "an abandoned job must not emit"
    );
    assert!(
        !logs.iter().any(|line| line.contains("object ")),
        "an abandoned job must not read objects: {logs:?}"
    );
}

#[test]
fn panic_in_one_job_does_not_stop_the_worker() {
    let mut fx = Fixture::new();
    fx.version("src/a.ts", 200_200, CONCEPT_FILE);

    let mut notes = fx.notes();
    let card = fx.card();
    notes.on_edit(fx.edit(POST_MS, PANIC_TARGET));
    notes.on_capture(
        &[receipt(&fx.root, RECEIPT_STARTED_MS, RECEIPT_AT_MS)],
        fx.coverage(),
        CAPTURE_NOW_MS,
    );

    notes.on_edit(fx.edit(POST_MS, "src/a.ts"));
    notes.on_capture(
        &[receipt(&fx.root, RECEIPT_STARTED_MS, RECEIPT_AT_MS)],
        fx.coverage(),
        CAPTURE_NOW_MS,
    );

    let got = wait_notes(&mut notes, &fx.allowed(), fx.coverage(), 1, DRAIN_MS);
    assert_eq!(
        note_ids(&got),
        vec![format!("{card}:src/a.ts:200200")],
        "the worker must keep serving after a contained panic"
    );
    let logs = notes.drain_log();
    assert!(
        logs.iter()
            .any(|line| line.contains("syntax-note: test panic armed")),
        "the panic job must actually have run: {logs:?}"
    );
}

#[test]
fn baseline_snapshot_is_skipped() {
    let mut fx = Fixture::new();
    fx.version_with_refs("src/a.ts", 200_200, "baseline\n", ",\"baseline\":true");
    fx.version("src/b.ts", 200_250, CONCEPT_FILE);

    let mut notes = fx.notes();
    let card = fx.card();
    notes.on_edit(fx.edit(POST_MS, "src/a.ts"));
    notes.on_capture(
        &[receipt(&fx.root, RECEIPT_STARTED_MS, RECEIPT_AT_MS)],
        fx.coverage(),
        CAPTURE_NOW_MS,
    );
    // The barrier job is queued behind the baseline job, so its note proves both finished.
    notes.on_edit(fx.edit(POST_MS, "src/b.ts"));
    notes.on_capture(
        &[receipt(&fx.root, RECEIPT_STARTED_MS, RECEIPT_AT_MS)],
        fx.coverage(),
        CAPTURE_NOW_MS,
    );

    let got = wait_notes(&mut notes, &fx.allowed(), fx.coverage(), 1, DRAIN_MS);
    assert_eq!(note_ids(&got), vec![format!("{card}:src/b.ts:200250")]);
}

#[test]
fn path_spellings_share_one_target() {
    let mut fx = Fixture::new();
    fx.version("src/a.ts", 200_200, CONCEPT_FILE);

    let mut notes = fx.notes();
    let card = fx.card();
    notes.on_edit(fx.edit(POST_MS, ".\\src\\a.ts"));
    notes.on_capture(
        &[receipt(&fx.root, RECEIPT_STARTED_MS, RECEIPT_AT_MS)],
        fx.coverage(),
        CAPTURE_NOW_MS,
    );

    let got = wait_notes(&mut notes, &fx.allowed(), fx.coverage(), 1, DRAIN_MS);
    assert_eq!(note_ids(&got), vec![format!("{card}:src/a.ts:200200")]);
}

#[test]
fn drops_jobs_when_queue_full() {
    let fx = Fixture::new();
    let gate = Arc::new(TestGate::closed());
    let _guard = GateGuard(Arc::clone(&gate));
    let mut notes = SyntaxNotes::new_with_gate(fx.home_path(), Arc::clone(&gate));

    for step in 0..QUEUE_CAP + 5 {
        let post_ms = 1_000 + step as u64;
        notes.on_edit(fx.edit(post_ms, "src/a.ts"));
        let started = Instant::now();
        notes.on_capture(
            &[receipt(&fx.root, post_ms + 1, post_ms + 100)],
            fx.coverage(),
            post_ms + 101,
        );
        assert!(
            started.elapsed() < Duration::from_millis(50),
            "on_capture blocked on step {step}"
        );
    }

    assert_eq!(notes.dropped(), 5);
    let logs = notes.drain_log();
    assert_eq!(
        logs.iter()
            .filter(|line| line.contains("syntax-note: job dropped queue_full"))
            .count(),
        5,
        "{logs:?}"
    );
}

#[test]
fn missing_object_yields_log_not_note() {
    let mut fx = Fixture::new();
    fx.event_with_refs(
        "src/a.ts",
        200_200,
        &format!("{:064x}", 99),
        ",\"created\":true",
    );

    let mut notes = fx.notes();
    notes.on_edit(fx.edit(POST_MS, "src/a.ts"));
    notes.on_capture(
        &[receipt(&fx.root, RECEIPT_STARTED_MS, RECEIPT_AT_MS)],
        fx.coverage(),
        CAPTURE_NOW_MS,
    );

    let logs = wait_for_log(&mut notes, "syntax-note: object missing");
    assert!(
        notes
            .service(&fx.allowed(), fx.coverage(), true, DRAIN_MS)
            .is_empty(),
        "a missing object must not emit"
    );
    assert!(
        logs.iter()
            .any(|line| line.contains("syntax-note: object missing")),
        "{logs:?}"
    );
}

#[test]
fn oversized_object_yields_log_not_note() {
    let mut fx = Fixture::new();
    let sha = fx.sha();
    fs::write(
        fx.store.join("objects").join(&sha),
        vec![b'x'; MAX_OBJECT_BYTES as usize + 1],
    )
    .unwrap();
    fx.event_with_refs("src/a.ts", 200_200, &sha, ",\"created\":true");

    let mut notes = fx.notes();
    notes.on_edit(fx.edit(POST_MS, "src/a.ts"));
    notes.on_capture(
        &[receipt(&fx.root, RECEIPT_STARTED_MS, RECEIPT_AT_MS)],
        fx.coverage(),
        CAPTURE_NOW_MS,
    );

    let logs = wait_for_log(&mut notes, "syntax-note: object too large");
    assert!(
        notes
            .service(&fx.allowed(), fx.coverage(), true, DRAIN_MS)
            .is_empty(),
        "an oversized object must not emit"
    );
    assert!(
        logs.iter()
            .any(|line| line.contains("syntax-note: object too large")),
        "{logs:?}"
    );
}

#[test]
fn ack_logs_latency_line() {
    let mut fx = Fixture::new();
    fx.version("src/a.ts", 1_000_200, CONCEPT_FILE);

    let mut notes = fx.notes();
    notes.on_edit(fx.edit(1_000_000, "src/a.ts"));
    notes.on_capture(
        &[receipt(&fx.root, 1_000_050, 1_000_500)],
        fx.coverage(),
        1_000_501,
    );
    let got = wait_notes(&mut notes, &fx.allowed(), fx.coverage(), 1, 1_000_700);
    let id = got[0].note_id.clone();
    assert_eq!(got[0].emitted_ms, 1_000_700);
    assert!(notes.drain_log().is_empty());

    notes.on_ack(
        &ClientMsg::SyntaxNoteAck {
            note_id: id.clone(),
            event: NoteEvent::Rendered,
            at_ms: 1_001_200,
            live: true,
            concepts: None,
            mode: NoteMode::Explain,
        },
        &pack_of,
        1_001_201,
    );
    assert_eq!(
        notes.drain_log(),
        vec![format!(
            "syntax-note: id={id} edit_to_emit_ms=700 edit_to_render_ms=1200 live=true"
        )]
    );

    notes.on_ack(
        &ClientMsg::SyntaxNoteAck {
            note_id: id.clone(),
            event: NoteEvent::Closed,
            at_ms: 1_002_000,
            live: true,
            concepts: None,
            mode: NoteMode::Explain,
        },
        &pack_of,
        1_002_001,
    );
    assert_eq!(
        notes.drain_log(),
        vec![format!(
            "syntax-note: id={id} closed edit_to_close_ms=2000 live=true"
        )]
    );
}

#[test]
fn emit_stamp_includes_capture_to_drain_gap() {
    let mut fx = Fixture::new();
    fx.version("src/a.ts", 1_000_200, CONCEPT_FILE);

    let mut notes = fx.notes();
    notes.on_edit(fx.edit(1_000_000, "src/a.ts"));
    notes.on_capture(
        &[receipt(&fx.root, 1_000_050, 1_000_500)],
        fx.coverage(),
        1_000_501,
    );

    // The daemon drains 599 ms after it handed the capture over.
    let got = wait_notes(&mut notes, &fx.allowed(), fx.coverage(), 1, 1_001_100);
    let note = &got[0];
    assert_eq!(
        note.emitted_ms, 1_001_100,
        "the public stamp is the drain time"
    );
    let edit_to_emit = note.emitted_ms - note.edit_ms;
    assert_eq!(edit_to_emit, 1_100, "the capture-to-drain gap is included");

    notes.on_ack(
        &ClientMsg::SyntaxNoteAck {
            note_id: note.note_id.clone(),
            event: NoteEvent::Rendered,
            at_ms: 1_001_700,
            live: true,
            concepts: None,
            mode: NoteMode::Explain,
        },
        &pack_of,
        1_001_701,
    );
    assert_eq!(
        notes.drain_log(),
        vec![format!(
            "syntax-note: id={} edit_to_emit_ms=1100 edit_to_render_ms=1700 live=true",
            note.note_id
        )],
        "the ack line agrees with the public note timestamp"
    );
}

#[test]
fn unknown_ack_logs_nothing() {
    let fx = Fixture::new();
    let mut notes = fx.notes();
    notes.on_ack(
        &ClientMsg::SyntaxNoteAck {
            note_id: "never-emitted".to_string(),
            event: NoteEvent::Rendered,
            at_ms: 10,
            live: false,
            concepts: None,
            mode: NoteMode::Explain,
        },
        &pack_of,
        11,
    );
    assert!(notes.drain_log().is_empty());
}

#[test]
fn service_gate_drops_a_pending_note_for_a_root_that_is_no_longer_allowed() {
    let mut fx = Fixture::new();
    fx.version("src/a.ts", 200_100, CONCEPT_FILE);
    let mut notes = fx.notes();
    notes.on_edit(fx.edit(POST_MS, "src/a.ts"));
    notes.on_capture(
        &[receipt(&fx.root, RECEIPT_STARTED_MS, RECEIPT_AT_MS)],
        fx.coverage(),
        CAPTURE_NOW_MS,
    );

    // The worker finishes after the last pass's gate: the result sits in pending, unpumped by
    // any consent check, exactly the window the old retain-then-service split left open.
    wait_pending(&mut notes, 1);
    assert_eq!(
        notes.service(&fx.other_root(), fx.coverage(), true, DRAIN_MS),
        Vec::new(),
        "a note that arrived for an ended root must not be stamped or broadcast"
    );
    assert_eq!(notes.pending_notes(), 0, "the pending note is discarded");
    assert!(
        notes
            .drain_log()
            .iter()
            .any(|line| line.contains("notes dropped not_allowed=1")),
        "the drop is disclosed"
    );

    // The same pump-and-drain serves a still allowed root's note.
    fx.version("src/b.ts", 300_100, CONCEPT_FILE);
    notes.on_edit(fx.edit(300_000, "src/b.ts"));
    notes.on_capture(
        &[receipt(&fx.root, 300_050, 300_500)],
        fx.coverage(),
        300_501,
    );
    wait_pending(&mut notes, 1);
    let got = wait_notes(&mut notes, &fx.allowed(), fx.coverage(), 1, 400_000);
    assert_eq!(got.len(), 1);
}

#[test]
fn service_gate_drops_awaited_edits_for_ended_consent() {
    let fx = Fixture::new();
    let mut notes = fx.notes();
    notes.on_edit(fx.edit(POST_MS, "src/a.ts"));
    assert_eq!(notes.held_edits(), 1, "the edit is awaited");

    assert!(
        notes
            .service(&fx.other_root(), fx.coverage(), true, POST_MS + 1)
            .is_empty(),
        "no capture and no consent means no note"
    );
    assert_eq!(
        notes.held_edits(),
        0,
        "an edit for a root outside the gate is not kept"
    );
    assert!(
        notes
            .drain_log()
            .iter()
            .any(|line| line.contains("edits dropped not_allowed=1")),
        "the drop is disclosed"
    );

    notes.on_edit(fx.edit(POST_MS + 10, "src/a.ts"));
    assert!(
        notes
            .service(&fx.allowed(), fx.coverage(), true, POST_MS + 11)
            .is_empty()
    );
    assert_eq!(notes.held_edits(), 1, "an allowed edit stays awaited");
}

/// Polls until the worker pumps `want` finished notes, without stamping or draining them.
fn wait_pending(notes: &mut SyntaxNotes, want: usize) {
    let deadline = Instant::now() + Duration::from_secs(2);
    while notes.pending_notes() < want {
        assert!(
            Instant::now() < deadline,
            "the worker never finished {want} notes"
        );
        thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn log_lines_stay_on_one_line_for_control_characters() {
    let mut fx = Fixture::new();
    // The store parses this JSON escape into a real newline in `file_rel`.
    let sha = fx.sha();
    fs::write(fx.store.join("objects").join(&sha), CONCEPT_FILE).unwrap();
    fx.event_with_refs("src/odd\\nname.ts", 200_200, &sha, ",\"created\":true");

    let mut notes = fx.notes();
    notes.on_edit(fx.edit(POST_MS, "src/odd\nname.ts"));
    notes.on_capture(
        &[receipt(&fx.root, RECEIPT_STARTED_MS, RECEIPT_AT_MS)],
        fx.coverage(),
        CAPTURE_NOW_MS,
    );
    let got = wait_notes(&mut notes, &fx.allowed(), fx.coverage(), 1, DRAIN_MS);
    assert!(got[0].note_id.contains("src/odd\nname.ts"));

    notes.on_ack(
        &ClientMsg::SyntaxNoteAck {
            note_id: got[0].note_id.clone(),
            event: NoteEvent::Rendered,
            at_ms: POST_MS + 400,
            live: true,
            concepts: None,
            mode: NoteMode::Explain,
        },
        &pack_of,
        POST_MS + 401,
    );
    let log = notes.drain_log();
    assert_eq!(log.len(), 1);
    assert!(
        !log[0].chars().any(char::is_control),
        "log line carried a control character: {:?}",
        log[0]
    );
    assert!(log[0].contains("syntax-note: id="), "{:?}", log[0]);
}
