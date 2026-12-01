//! Tests for the bounded syntax-note worker.

use std::fs::{self, OpenOptions};
use std::io::Write as _;
use std::path::PathBuf;
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use rocky_proto::paths::{canonical_path, listening_store_dir, repo_id};
use rocky_proto::pipe::{AgentKey, ClientMsg, ServerMsg};
use rocky_proto::syntax::{NoteEvent, SyntaxNote};

use super::{EditSeen, QUEUE_CAP, SyntaxNotes, TestGate};
use crate::capture::CaptureResult;
use crate::cards::card_id;
use crate::cards::store::MAX_OBJECT_BYTES;

const POST_MS: u64 = 200_000;
const RECEIPT_STARTED_MS: u64 = 200_050;
const RECEIPT_AT_MS: u64 = 200_500;
const CAPTURE_NOW_MS: u64 = 200_501;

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

    fn sha(&mut self) -> String {
        self.writes += 1;
        format!("{:064x}", self.writes)
    }

    /// Appends one `file_version` event and writes its object.
    fn version(&mut self, file_rel: &str, ts: u64, text: &str) -> String {
        let sha = self.sha();
        fs::write(self.store.join("objects").join(&sha), text).unwrap();
        self.event(file_rel, ts, &sha);
        sha
    }

    /// Appends one `file_version` event without writing an object.
    fn event(&mut self, file_rel: &str, ts: u64, sha: &str) {
        let line = format!(
            "{{\"v\":1,\"node\":\"file_version\",\"ts\":{ts},\"refs\":{{\"fileRel\":\"{file_rel}\",\"version\":\"{sha}\"}}}}\n"
        );
        let mut events = OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.store.join("events.jsonl"))
            .unwrap();
        events.write_all(line.as_bytes()).unwrap();
    }

    fn edit(&self, post_ms: u64, file_rel: &str) -> EditSeen {
        EditSeen {
            agent: self.agent.clone(),
            card_id: card_id(
                &self.agent.session_id,
                &self.agent.agent_id,
                self.started_ms,
            ),
            root: self.root.clone(),
            post_ms,
            file_rel: file_rel.to_string(),
        }
    }

    fn notes(&self) -> SyntaxNotes {
        SyntaxNotes::new(self.home_path())
    }
}

fn receipt(root: &str, started_ms: u64, at_ms: u64) -> CaptureResult {
    CaptureResult {
        root: root.to_string(),
        started_ms,
        at_ms,
        coverage: "complete".to_string(),
    }
}

/// Polls `service()` for `want` notes, the way the daemon loop would.
fn wait_notes(notes: &mut SyntaxNotes, want: usize) -> Vec<SyntaxNote> {
    let deadline = Instant::now() + Duration::from_secs(2);
    let mut got = Vec::new();
    loop {
        for msg in notes.service() {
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

/// Polls both `service()` and `drain_log()` until a log line contains `needle`.
fn wait_for_log(notes: &mut SyntaxNotes, needle: &str) -> Vec<String> {
    let deadline = Instant::now() + Duration::from_secs(2);
    let mut logs = Vec::new();
    loop {
        let _ = notes.service();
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

fn note_ids(notes: &[SyntaxNote]) -> Vec<String> {
    notes.iter().map(|note| note.note_id.clone()).collect()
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

    let got = wait_notes(&mut notes, 2);
    thread::sleep(Duration::from_millis(100));
    assert!(
        notes.service().is_empty(),
        "only captured versions of the edit target may emit"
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
        assert_eq!(note.emitted_ms, CAPTURE_NOW_MS);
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

    assert!(notes.service().is_empty());
    thread::sleep(Duration::from_millis(100));
    assert!(
        notes.service().is_empty(),
        "a capture that began before the edit must not emit"
    );
}

#[test]
fn later_capture_still_sees_versions_read_ahead() {
    let mut fx = Fixture::new();
    fx.version("src/a.ts", 200_200, "a\n");
    fx.version("src/a.ts", 200_700, "b\nc\n");

    let mut notes = fx.notes();
    let card = fx.edit(200_000, "src/a.ts").card_id.clone();
    notes.on_edit(fx.edit(200_000, "src/a.ts"));
    notes.on_capture(&[receipt(&fx.root, 200_050, 200_500)], 200_501);
    let first = wait_notes(&mut notes, 1);
    assert_eq!(note_ids(&first), vec![format!("{card}:src/a.ts:200200")]);

    // The first job read past its window; the later capture must still see 200_700.
    notes.on_edit(fx.edit(200_600, "src/a.ts"));
    notes.on_capture(&[receipt(&fx.root, 200_650, 200_900)], 200_901);
    let second = wait_notes(&mut notes, 1);
    assert_eq!(note_ids(&second), vec![format!("{card}:src/a.ts:200700")]);
    assert_eq!(second[0].edit_ms, 200_600);
}

#[test]
fn drops_jobs_when_queue_full() {
    let fx = Fixture::new();
    let gate = Arc::new(TestGate::closed());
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
    gate.release();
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
    assert!(notes.service().is_empty(), "a missing object must not emit");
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
        notes.service().is_empty(),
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
    let got = wait_notes(&mut notes, 1);
    let id = got[0].note_id.clone();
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
            "syntax-note: id={id} edit_to_emit_ms=501 edit_to_render_ms=1200 live=true"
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
    let got = wait_notes(&mut notes, 1);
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
