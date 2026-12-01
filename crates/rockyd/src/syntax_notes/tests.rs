//! Tests for the bounded syntax-note worker.

use std::collections::BTreeSet;
use std::fs::{self, OpenOptions};
use std::io::Write as _;
use std::path::PathBuf;
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use rocky_proto::paths::{canonical_path, listening_store_dir, repo_id};
use rocky_proto::pipe::{AgentKey, ClientMsg, ServerMsg};
use rocky_proto::syntax::{NoteEvent, SyntaxNote};

use super::{
    EditSeen, MAX_KEPT_VERSIONS, PANIC_PROBE, PROBE_ENV, QUEUE_CAP, SyntaxNotes, TestGate,
    probe_enabled,
};
use crate::capture::CaptureResult;
use crate::cards::WINDOW_CAP_MS;
use crate::cards::card_id;
use crate::cards::store::MAX_OBJECT_BYTES;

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
    fn version(&mut self, file_rel: &str, ts: u64, text: &str) -> String {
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

    fn notes(&self) -> SyntaxNotes {
        SyntaxNotes::new(self.home_path())
    }

    /// Every root this fixture consents to, as the daemon would after capture lists it.
    fn allowed(&self) -> BTreeSet<String> {
        BTreeSet::from([self.root.clone()])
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
    want: usize,
    drain_ms: u64,
) -> Vec<SyntaxNote> {
    let deadline = Instant::now() + Duration::from_secs(2);
    let mut got = Vec::new();
    loop {
        for msg in notes.service(allowed, drain_ms) {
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
    drain_ms: u64,
    reason: &str,
) {
    thread::sleep(Duration::from_millis(50));
    let got = notes.service(allowed, drain_ms);
    assert!(got.is_empty(), "{reason}: {got:?}");
}

fn note_ids(notes: &[SyntaxNote]) -> Vec<String> {
    notes.iter().map(|note| note.note_id.clone()).collect()
}

/// Releases the worker gate even when an assertion fails.
struct GateGuard(Arc<TestGate>);

impl Drop for GateGuard {
    fn drop(&mut self) {
        self.0.release();
    }
}

#[test]
fn emits_one_note_per_captured_version() {
    let mut fx = Fixture::new();
    fx.version("src/a.ts", 100_000, "old\n");
    fx.version("src/a.ts", 200_100, "one\ntwo\n");
    fx.version("src/other.ts", 200_300, "unrelated\n");
    fx.version("src/a.ts", 200_400, "one\ntwo\nthree\n");
    fx.version("src/a.ts", 200_600, "late\n");

    let mut notes = fx.notes();
    let wanted = fx.edit(POST_MS, "src/a.ts");
    let expected_card = wanted.card_id.clone();
    notes.on_edit(wanted);
    notes.on_capture(
        &[receipt(&fx.root, RECEIPT_STARTED_MS, RECEIPT_AT_MS)],
        CAPTURE_NOW_MS,
    );

    let got = wait_notes(&mut notes, &fx.allowed(), 2, DRAIN_MS);
    assert_no_note_arrives(
        &mut notes,
        &fx.allowed(),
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
    let mut texts: Vec<&str> = got.iter().map(|note| note.text.as_str()).collect();
    texts.sort();
    assert_eq!(
        texts,
        vec![
            "src/a.ts: 2 lines after edit",
            "src/a.ts: 3 lines after edit"
        ]
    );
}

#[test]
fn ignores_capture_before_edit() {
    let mut fx = Fixture::new();
    fx.version("src/a.ts", 200_100, "one\n");

    let mut notes = fx.notes();
    notes.on_edit(fx.edit(POST_MS, "src/a.ts"));
    notes.on_capture(
        &[receipt(&fx.root, POST_MS - 500, POST_MS + 300)],
        POST_MS + 301,
    );

    assert_no_note_arrives(
        &mut notes,
        &fx.allowed(),
        DRAIN_MS,
        "a capture that began before the edit must not emit",
    );
}

#[test]
fn later_capture_still_sees_versions_read_ahead() {
    let mut fx = Fixture::new();
    fx.version("src/a.ts", 200_200, "a\n");
    fx.version("src/a.ts", 200_700, "b\nc\n");

    let mut notes = fx.notes();
    let card = fx.card();
    notes.on_edit(fx.edit(200_000, "src/a.ts"));
    notes.on_capture(&[receipt(&fx.root, 200_050, 200_500)], 200_501);
    let first = wait_notes(&mut notes, &fx.allowed(), 1, 200_750);
    assert_eq!(note_ids(&first), vec![format!("{card}:src/a.ts:200200")]);

    // The first job read past its window; the later capture must still see 200_700.
    notes.on_edit(fx.edit(200_600, "src/a.ts"));
    notes.on_capture(&[receipt(&fx.root, 200_650, 200_900)], 200_901);
    let second = wait_notes(&mut notes, &fx.allowed(), 1, 201_000);
    assert_eq!(note_ids(&second), vec![format!("{card}:src/a.ts:200700")]);
    assert_eq!(second[0].edit_ms, 200_600);
}

#[test]
fn content_between_edit_and_receipt_start_emits() {
    let mut fx = Fixture::new();
    fx.version("src/a.ts", 200_300, "one\n");

    let mut notes = fx.notes();
    let card = fx.card();
    notes.on_edit(fx.edit(POST_MS, "src/a.ts"));
    // The receipt starts 600 ms after the edit; its version is older than that start.
    notes.on_capture(&[receipt(&fx.root, 200_600, 200_900)], 200_901);

    let got = wait_notes(&mut notes, &fx.allowed(), 1, 201_000);
    assert_eq!(note_ids(&got), vec![format!("{card}:src/a.ts:200300")]);
}

#[test]
fn version_between_pre_and_post_emits_with_post_latency() {
    let mut fx = Fixture::new();
    // The write lands after the tool started but before its PostToolUse was observed.
    fx.version("src/a.ts", 200_300, "one\n");

    let mut notes = fx.notes();
    let card = fx.card();
    notes.on_edit(fx.edit_at(200_000, 200_500, "src/a.ts"));
    notes.on_capture(&[receipt(&fx.root, 200_550, 200_900)], 200_901);

    let got = wait_notes(&mut notes, &fx.allowed(), 1, 200_950);
    assert_eq!(note_ids(&got), vec![format!("{card}:src/a.ts:200300")]);
    assert_eq!(
        got[0].edit_ms, 200_500,
        "the post boundary stays the latency origin"
    );
}

#[test]
fn duplicate_version_timestamp_in_one_job_yields_one_note() {
    let mut fx = Fixture::new();
    fx.version("src/a.ts", 200_300, "one\n");
    fx.version("src/a.ts", 200_300, "one\ntwo\n");
    fx.version("src/a.ts", 200_400, "one\ntwo\nthree\n");

    let mut notes = fx.notes();
    let card = fx.card();
    notes.on_edit(fx.edit(POST_MS, "src/a.ts"));
    notes.on_capture(
        &[receipt(&fx.root, RECEIPT_STARTED_MS, RECEIPT_AT_MS)],
        CAPTURE_NOW_MS,
    );

    let got = wait_notes(&mut notes, &fx.allowed(), 2, DRAIN_MS);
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
    fx.version("src/a.ts", 300_400, "one\n");

    let mut notes = fx.notes();
    let card = fx.card();
    notes.on_edit(fx.edit_at(300_000, 300_300, "src/a.ts"));
    notes.on_capture(&[receipt(&fx.root, 300_350, 300_800)], 300_801);

    let got = wait_notes(&mut notes, &fx.allowed(), 1, 300_900);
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
    fx.version("src/a.ts", 1_000_500, "one\n");
    fx.version("src/b.ts", 1_000_550, "barrier\n");

    let mut notes = fx.notes();
    let card = fx.card();
    notes.on_edit(fx.edit(1_000_000, "src/a.ts"));
    notes.on_capture(&[receipt(&fx.root, 1_000_050, 1_000_500)], 1_000_501);
    let first = wait_notes(&mut notes, &fx.allowed(), 1, 1_000_900);
    assert_eq!(note_ids(&first), vec![format!("{card}:src/a.ts:1000500")]);

    // A later window that starts at the previous end still covers the same timestamp.
    notes.on_edit(fx.edit(1_000_400, "src/a.ts"));
    notes.on_capture(&[receipt(&fx.root, 1_000_550, 1_000_900)], 1_000_901);
    // Barrier: this job is queued after the repeat window and must still emit.
    notes.on_edit(fx.edit(1_000_400, "src/b.ts"));
    notes.on_capture(&[receipt(&fx.root, 1_000_550, 1_000_900)], 1_000_901);
    let barrier = wait_notes(&mut notes, &fx.allowed(), 1, 1_001_200);
    assert_eq!(
        note_ids(&barrier),
        vec![format!("{card}:src/b.ts:1000550")],
        "a served timestamp must not be emitted twice"
    );
    assert!(
        notes.service(&fx.allowed(), 1_001_300).is_empty(),
        "the repeat window must not emit after its barrier"
    );
}

#[test]
fn interleaved_files_in_one_root_both_emit() {
    let mut fx = Fixture::new();
    fx.version("src/a.ts", 200_300, "a\n");
    fx.version("src/b.ts", 200_350, "b\n");

    let mut notes = fx.notes();
    let card = fx.card();
    notes.on_edit(fx.edit(200_000, "src/a.ts"));
    notes.on_capture(&[receipt(&fx.root, 200_050, 200_500)], 200_501);
    let first = wait_notes(&mut notes, &fx.allowed(), 1, 200_750);
    assert_eq!(note_ids(&first), vec![format!("{card}:src/a.ts:200300")]);

    // b.ts was recorded inside the first capture but its receipt is the second one.
    notes.on_edit(fx.edit(200_200, "src/b.ts"));
    notes.on_capture(&[receipt(&fx.root, 200_600, 200_900)], 200_901);
    let second = wait_notes(&mut notes, &fx.allowed(), 1, 201_000);
    assert_eq!(
        note_ids(&second),
        vec![format!("{card}:src/b.ts:200350")],
        "another target in the same root must not be dropped"
    );
}

#[test]
fn reordered_windows_keep_the_earlier_version() {
    let mut fx = Fixture::new();
    fx.version("src/a.ts", 200_200, "early\n");
    fx.version("src/a.ts", 200_700, "late\n");

    let mut notes = fx.notes();
    let card = fx.card();
    // The later window is handled first.
    notes.on_edit(fx.edit(200_600, "src/a.ts"));
    notes.on_capture(&[receipt(&fx.root, 200_650, 200_900)], 200_901);
    let first = wait_notes(&mut notes, &fx.allowed(), 1, 201_000);
    assert_eq!(note_ids(&first), vec![format!("{card}:src/a.ts:200700")]);

    // The earlier window arrives after it and must still serve its own version.
    notes.on_edit(fx.edit(200_100, "src/a.ts"));
    notes.on_capture(&[receipt(&fx.root, 200_150, 200_500)], 200_501);
    let second = wait_notes(&mut notes, &fx.allowed(), 1, 201_100);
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
    fx.version("src/a.ts", 200_200, "one\n");

    let mut notes = fx.notes();
    let card = fx.card();
    notes.on_edit(fx.edit(POST_MS, "src/a.ts"));
    notes.on_capture(
        &[receipt(&fx.root, RECEIPT_STARTED_MS, RECEIPT_AT_MS)],
        CAPTURE_NOW_MS,
    );

    let got = wait_notes(&mut notes, &fx.allowed(), 1, DRAIN_MS);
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
    fx.version("src/a.ts", 200_200, "one\n");

    let mut notes = fx.notes();
    notes.on_edit(fx.edit(POST_MS, "src/a.ts"));
    // No receipt can match an edit this old, so the job must never be queued.
    let late = POST_MS + 2 * WINDOW_CAP_MS + 1;
    notes.on_capture(
        &[receipt(&fx.root, RECEIPT_STARTED_MS, RECEIPT_AT_MS)],
        late,
    );

    assert!(notes.service(&fx.allowed(), late + 1).is_empty());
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
    fx.version("src/a.ts", 200_200, "one\n");

    let mut notes = SyntaxNotes::new_with_budget(fx.home_path(), 0);
    notes.on_edit(fx.edit(POST_MS, "src/a.ts"));
    notes.on_capture(
        &[receipt(&fx.root, RECEIPT_STARTED_MS, RECEIPT_AT_MS)],
        CAPTURE_NOW_MS,
    );

    let logs = wait_for_log(&mut notes, "syntax-note: job abandoned budget_ms=0");
    assert!(
        notes.service(&fx.allowed(), DRAIN_MS).is_empty(),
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
    fx.version("src/a.ts", 200_200, "one\n");

    let mut notes = fx.notes();
    let card = fx.card();
    notes.on_edit(fx.edit(POST_MS, PANIC_PROBE));
    notes.on_capture(
        &[receipt(&fx.root, RECEIPT_STARTED_MS, RECEIPT_AT_MS)],
        CAPTURE_NOW_MS,
    );

    notes.on_edit(fx.edit(POST_MS, "src/a.ts"));
    notes.on_capture(
        &[receipt(&fx.root, RECEIPT_STARTED_MS, RECEIPT_AT_MS)],
        CAPTURE_NOW_MS,
    );

    let got = wait_notes(&mut notes, &fx.allowed(), 1, DRAIN_MS);
    assert_eq!(
        note_ids(&got),
        vec![format!("{card}:src/a.ts:200200")],
        "the worker must keep serving after a contained panic"
    );
    let logs = notes.drain_log();
    assert!(
        logs.iter()
            .any(|line| line.contains("syntax-note: test probe armed")),
        "the probe job must actually have run: {logs:?}"
    );
}

#[test]
fn baseline_snapshot_is_skipped() {
    let mut fx = Fixture::new();
    fx.version_with_refs("src/a.ts", 200_200, "baseline\n", ",\"baseline\":true");
    fx.version("src/b.ts", 200_250, "one\n");

    let mut notes = fx.notes();
    let card = fx.card();
    notes.on_edit(fx.edit(POST_MS, "src/a.ts"));
    notes.on_capture(
        &[receipt(&fx.root, RECEIPT_STARTED_MS, RECEIPT_AT_MS)],
        CAPTURE_NOW_MS,
    );
    // The barrier job is queued behind the baseline job, so its note proves both finished.
    notes.on_edit(fx.edit(POST_MS, "src/b.ts"));
    notes.on_capture(
        &[receipt(&fx.root, RECEIPT_STARTED_MS, RECEIPT_AT_MS)],
        CAPTURE_NOW_MS,
    );

    let got = wait_notes(&mut notes, &fx.allowed(), 1, DRAIN_MS);
    assert_eq!(note_ids(&got), vec![format!("{card}:src/b.ts:200250")]);
}

#[test]
fn path_spellings_share_one_target() {
    let mut fx = Fixture::new();
    fx.version("src/a.ts", 200_200, "one\n");

    let mut notes = fx.notes();
    let card = fx.card();
    notes.on_edit(fx.edit(POST_MS, ".\\src\\a.ts"));
    notes.on_capture(
        &[receipt(&fx.root, RECEIPT_STARTED_MS, RECEIPT_AT_MS)],
        CAPTURE_NOW_MS,
    );

    let got = wait_notes(&mut notes, &fx.allowed(), 1, DRAIN_MS);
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
    fx.event("src/a.ts", 200_200, &format!("{:064x}", 99));

    let mut notes = fx.notes();
    notes.on_edit(fx.edit(POST_MS, "src/a.ts"));
    notes.on_capture(
        &[receipt(&fx.root, RECEIPT_STARTED_MS, RECEIPT_AT_MS)],
        CAPTURE_NOW_MS,
    );

    let logs = wait_for_log(&mut notes, "syntax-note: object missing");
    assert!(
        notes.service(&fx.allowed(), DRAIN_MS).is_empty(),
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
    fx.event("src/a.ts", 200_200, &sha);

    let mut notes = fx.notes();
    notes.on_edit(fx.edit(POST_MS, "src/a.ts"));
    notes.on_capture(
        &[receipt(&fx.root, RECEIPT_STARTED_MS, RECEIPT_AT_MS)],
        CAPTURE_NOW_MS,
    );

    let logs = wait_for_log(&mut notes, "syntax-note: object too large");
    assert!(
        notes.service(&fx.allowed(), DRAIN_MS).is_empty(),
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
    fx.version("src/a.ts", 1_000_200, "one\n");

    let mut notes = fx.notes();
    notes.on_edit(fx.edit(1_000_000, "src/a.ts"));
    notes.on_capture(&[receipt(&fx.root, 1_000_050, 1_000_500)], 1_000_501);
    let got = wait_notes(&mut notes, &fx.allowed(), 1, 1_000_700);
    let id = got[0].note_id.clone();
    assert_eq!(got[0].emitted_ms, 1_000_700);
    assert!(notes.drain_log().is_empty());

    notes.on_ack(
        &ClientMsg::SyntaxNoteAck {
            note_id: id.clone(),
            event: NoteEvent::Rendered,
            at_ms: 1_001_200,
            live: true,
        },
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
        },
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
    fx.version("src/a.ts", 1_000_200, "one\n");

    let mut notes = fx.notes();
    notes.on_edit(fx.edit(1_000_000, "src/a.ts"));
    notes.on_capture(&[receipt(&fx.root, 1_000_050, 1_000_500)], 1_000_501);

    // The daemon drains 599 ms after it handed the capture over.
    let got = wait_notes(&mut notes, &fx.allowed(), 1, 1_001_100);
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
        },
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
        },
        11,
    );
    assert!(notes.drain_log().is_empty());
}

#[test]
fn probe_requires_literal_one() {
    let env = |value: Option<&str>| {
        let value = value.map(str::to_string);
        move |key: &str| (key == PROBE_ENV).then(|| value.clone()).flatten()
    };
    assert!(probe_enabled(env(Some("1"))));
    for value in ["true", "0", "", "yes", " 1", "1 "] {
        assert!(
            !probe_enabled(env(Some(value))),
            "{value:?} is not the gate"
        );
    }
    assert!(
        !probe_enabled(env(None)),
        "an unset variable keeps the probe off"
    );
}

#[test]
fn service_gate_drops_a_pending_note_for_a_root_that_is_no_longer_allowed() {
    let mut fx = Fixture::new();
    fx.version("src/a.ts", 200_100, "one\n");
    let mut notes = fx.notes();
    notes.on_edit(fx.edit(POST_MS, "src/a.ts"));
    notes.on_capture(
        &[receipt(&fx.root, RECEIPT_STARTED_MS, RECEIPT_AT_MS)],
        CAPTURE_NOW_MS,
    );

    // The worker finishes after the last pass's gate: the result sits in pending, unpumped by
    // any consent check, exactly the window the old retain-then-service split left open.
    wait_pending(&mut notes, 1);
    assert_eq!(
        notes.service(&fx.other_root(), DRAIN_MS),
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
    fx.version("src/b.ts", 300_100, "two\n");
    notes.on_edit(fx.edit(300_000, "src/b.ts"));
    notes.on_capture(&[receipt(&fx.root, 300_050, 300_500)], 300_501);
    wait_pending(&mut notes, 1);
    let got = wait_notes(&mut notes, &fx.allowed(), 1, 400_000);
    assert_eq!(got.len(), 1);
}

#[test]
fn service_gate_drops_awaited_edits_for_ended_consent() {
    let fx = Fixture::new();
    let mut notes = fx.notes();
    notes.on_edit(fx.edit(POST_MS, "src/a.ts"));
    assert_eq!(notes.held_edits(), 1, "the edit is awaited");

    assert!(
        notes.service(&fx.other_root(), POST_MS + 1).is_empty(),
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
    assert!(notes.service(&fx.allowed(), POST_MS + 11).is_empty());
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
    fs::write(fx.store.join("objects").join(&sha), "one\n").unwrap();
    fx.event("src/odd\\nname.ts", 200_200, &sha);

    let mut notes = fx.notes();
    notes.on_edit(fx.edit(POST_MS, "src/odd\nname.ts"));
    notes.on_capture(
        &[receipt(&fx.root, RECEIPT_STARTED_MS, RECEIPT_AT_MS)],
        CAPTURE_NOW_MS,
    );
    let got = wait_notes(&mut notes, &fx.allowed(), 1, DRAIN_MS);
    assert!(got[0].note_id.contains("src/odd\nname.ts"));

    notes.on_ack(
        &ClientMsg::SyntaxNoteAck {
            note_id: got[0].note_id.clone(),
            event: NoteEvent::Rendered,
            at_ms: POST_MS + 400,
            live: true,
        },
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
