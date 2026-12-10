//! Spool ingest: apply spool records to the status machine, record them in
//! desk history, then delete or quarantine.
//!
//! `rockyd` is the only process that deletes or moves spool files.

use std::collections::HashSet;
use std::ffi::OsStr;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use rocky_proto::history::{HISTORY_VERSION, HistoryBody, HistoryLine};
use rocky_proto::hook::HookEvent;
use rocky_proto::pipe::{Gap, GapReason, Health, RepoInfo};
use rocky_proto::spool::{
    SHELL_ENV_VARS, SPOOL_VERSION, SpoolBody, SpoolRecord, peek_spool_version,
};

use crate::cards::windows::PromptIn;
use crate::history::History;
use crate::state::{ApplyOutcome, Changes, StatusState};

pub const MAX_FILES: usize = 10_000;
pub const MAX_BYTES: u64 = 50 * 1024 * 1024;
pub const BAD_CAP: usize = 100;

/// Result of a spool prune: how many files went, and the coverage gap for them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Pruned {
    pub deleted: u64,
    pub gap: Option<Gap>,
}

/// Delete oldest top-level `*.json` files until count and total bytes fit the limits.
/// Does not touch [`Health`].
pub fn prune(spool: &Path, max_files: usize, max_bytes: u64, now_ms: u64) -> io::Result<Pruned> {
    let mut files: Vec<(PathBuf, u64)> = Vec::new();
    for entry in fs::read_dir(spool)?.flatten() {
        if !entry.file_type().is_ok_and(|t| t.is_file()) {
            continue;
        }
        if entry.path().extension() != Some(OsStr::new("json")) {
            continue;
        }
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        files.push((entry.path(), meta.len()));
    }
    files.sort_by(|a, b| a.0.file_name().cmp(&b.0.file_name()));

    let mut count = files.len();
    let mut bytes: u64 = files.iter().map(|f| f.1).sum();
    let mut deleted = 0u64;
    let mut from_ms: Option<u64> = None;
    let mut to_ms: Option<u64> = None;
    for (path, size) in &files {
        if count <= max_files && bytes <= max_bytes {
            break;
        }
        match fs::remove_file(path) {
            Ok(()) => {
                count -= 1;
                bytes = bytes.saturating_sub(*size);
                deleted += 1;
                if let Some(ms) = path
                    .file_name()
                    .and_then(OsStr::to_str)
                    .and_then(spool_name_ms)
                {
                    from_ms = Some(from_ms.map_or(ms, |v| v.min(ms)));
                    to_ms = Some(to_ms.map_or(ms, |v| v.max(ms)));
                }
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                count -= 1;
                bytes = bytes.saturating_sub(*size);
            }
            Err(_) => {}
        }
    }
    let gap = (deleted > 0).then(|| Gap {
        from_ms: from_ms.unwrap_or(now_ms),
        to_ms: to_ms.unwrap_or(now_ms),
        count: deleted,
        reason: GapReason::SpoolFull,
    });
    Ok(Pruned { deleted, gap })
}

/// The leading 13 ASCII digits of a spool file name, read as milliseconds.
pub fn spool_name_ms(name: &str) -> Option<u64> {
    let digits = name.as_bytes().get(..13)?;
    if !digits.iter().all(u8::is_ascii_digit) {
        return None;
    }
    std::str::from_utf8(digits).ok()?.parse().ok()
}

/// What one ingest pass produced beyond the status machine.
#[derive(Debug, Default, PartialEq)]
pub struct IngestOutput {
    pub changes: Changes,
    pub gaps: Vec<Gap>,
    pub history_errors: u64,
    /// `(harness, location)` pairs from shell records and known harness events, in file-name order.
    pub config_locations: Vec<(String, String)>,
    pub prompts: Vec<PromptIn>,
    pub events: Vec<(HookEvent, u64)>,
    /// Indices of start and stop events from harnesses that open turns on the first tool.
    pub tool_started_turn_events: HashSet<usize>,
}

/// A single staged spool file read and parsed outside the daemon state lock.
#[derive(Debug)]
enum StagedItem {
    Record {
        path: PathBuf,
        name: String,
        record: Box<SpoolRecord>,
    },
    Bad {
        path: PathBuf,
        name: String,
        newer_version: bool,
    },
}

/// Spool files scanned, read, and parsed outside `shared.lock()`.
#[derive(Debug, Default)]
pub struct StagedBatch {
    items: Vec<StagedItem>,
    unconsumed: u64,
}

impl StagedBatch {
    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    pub fn unconsumed(&self) -> u64 {
        self.unconsumed
    }

    /// True if any staged non-`SessionStart` event carries a `cwd`.
    pub fn has_non_start_cwd(&self) -> bool {
        self.items.iter().any(|item| match item {
            StagedItem::Record { record, .. } => matches!(
                &record.body,
                SpoolBody::Event { event }
                    if event.hook_event_name != "SessionStart" && event.cwd.is_some()
            ),
            StagedItem::Bad { .. } => false,
        })
    }

    /// Unique `cwd` paths that [`StatusState::apply`] may need resolved for
    /// this batch: `SessionStart` events with a `cwd`, plus other events with
    /// a `cwd` whose session does not yet have a resolved repo.
    pub fn candidate_cwds(&self, needs_repo: impl Fn(&str) -> bool) -> Vec<String> {
        let mut out = Vec::new();
        let mut seen_cwds: HashSet<&str> = HashSet::new();
        let mut session_has_cwd: HashSet<&str> = HashSet::new();
        for item in &self.items {
            let StagedItem::Record { record, .. } = item else {
                continue;
            };
            let SpoolBody::Event { event } = &record.body else {
                continue;
            };
            let Some(cwd) = event.cwd.as_deref() else {
                continue;
            };
            let is_start = event.hook_event_name == "SessionStart";
            if is_start
                || (!session_has_cwd.contains(event.session_id.as_str())
                    && needs_repo(&event.session_id))
            {
                if seen_cwds.insert(cwd) {
                    out.push(cwd.to_string());
                }
                if Path::new(cwd).file_name().is_some() {
                    session_has_cwd.insert(event.session_id.as_str());
                }
            }
        }
        out
    }
}

/// History writes and spool file cleanups deferred until after `shared.lock()`
/// is released.
#[derive(Debug, Default)]
pub struct PendingCommit {
    history_lines: Vec<HistoryLine>,
    delete_paths: Vec<PathBuf>,
    bad_paths: Vec<PathBuf>,
    unconsumed: u64,
}

#[derive(Debug, Default)]
pub struct Ingestor {
    pub health: Health,
    applied: HashSet<PathBuf>,
}

impl Ingestor {
    pub fn new() -> Self {
        Self::default()
    }

    /// Marks spool files as already applied, so the next scan deletes them
    /// without re-applying them or writing history lines again.
    pub fn seed_applied(&mut self, spool: &Path, names: &HashSet<String>) {
        for name in names {
            self.applied.insert(spool.join(name));
        }
    }

    /// Phase 1 (unlocked): scan `spool` once, retry deletes for already-applied
    /// files, and read + parse every remaining `*.json` file into memory.
    pub fn stage(&mut self, spool: &Path) -> StagedBatch {
        let mut items = Vec::new();
        let mut unconsumed = 0u64;
        for path in json_files(spool) {
            if self.applied.contains(&path) {
                // Applied earlier, history line already written; only re-try
                // the delete, never re-apply.
                if try_delete(&path) {
                    self.applied.remove(&path);
                } else {
                    unconsumed += 1;
                }
                continue;
            }
            let bytes = match fs::read(&path) {
                Ok(bytes) => bytes,
                Err(e) => {
                    // Transient (vanished mid-scan or locked): leave it for the next scan.
                    if e.kind() != io::ErrorKind::NotFound {
                        unconsumed += 1;
                    }
                    continue;
                }
            };
            let Some(name) = path.file_name().map(|n| n.to_string_lossy().into_owned()) else {
                continue;
            };
            match serde_json::from_slice::<SpoolRecord>(&bytes) {
                Ok(record) if record.v == SPOOL_VERSION => {
                    items.push(StagedItem::Record {
                        path,
                        name,
                        record: Box::new(record),
                    });
                }
                Ok(record) => {
                    items.push(StagedItem::Bad {
                        path,
                        name,
                        newer_version: record.v > SPOOL_VERSION,
                    });
                }
                Err(_) => {
                    items.push(StagedItem::Bad {
                        path,
                        name,
                        newer_version: peek_spool_version(&bytes)
                            .is_some_and(|v| v > SPOOL_VERSION),
                    });
                }
            }
        }
        StagedBatch { items, unconsumed }
    }

    /// Phase 2 (locked, pure in-memory): apply staged records to `state` in
    /// file-name order, returning the in-memory [`IngestOutput`] and deferred
    /// history/file operations in [`PendingCommit`].
    pub fn apply_staged(
        &mut self,
        staged: StagedBatch,
        state: &mut StatusState,
        repo_of: &mut dyn FnMut(&str) -> RepoInfo,
        now_ms: u64,
    ) -> (IngestOutput, PendingCommit) {
        let mut changes = Changes::default();
        let mut gaps = Vec::new();
        let mut seen_upserted = HashSet::new();
        let mut seen_removed = HashSet::new();
        let mut config_locations = Vec::new();
        let mut prompts = Vec::new();
        let mut events = Vec::new();
        let mut tool_started_turn_events = HashSet::new();
        let mut history_lines = Vec::new();
        let mut delete_paths = Vec::new();
        let mut bad_paths = Vec::new();

        for item in staged.items {
            match item {
                StagedItem::Record { path, name, record } => {
                    let record = *record;
                    match record.body {
                        SpoolBody::Event { mut event } => {
                            if let Some(dir) = record.config_dir
                                && SHELL_ENV_VARS.iter().any(|&(_, id)| id == record.harness)
                            {
                                config_locations.push((record.harness.clone(), dir));
                            }
                            let cards_enabled = state.prompts_enabled();
                            let prompt_text =
                                if cards_enabled && event.hook_event_name == "UserPromptSubmit" {
                                    event.prompt.take()
                                } else {
                                    None
                                };
                            // Like prompts, Codex Stop quotes are card inputs kept out of history.
                            let last_assistant_message = if cards_enabled
                                && record.harness == "codex"
                                && event.hook_event_name == "Stop"
                            {
                                event.last_assistant_message.take()
                            } else {
                                None
                            };
                            let prompt_truncated = event.truncated;
                            let event = HookEvent {
                                prompt: None,
                                last_assistant_message: None,
                                ..event
                            };
                            let ev = state.prepare(event);
                            if let Some(text) = prompt_text {
                                prompts.push(PromptIn {
                                    session_id: ev.session_id.clone(),
                                    text,
                                    truncated: prompt_truncated,
                                    recv_ms: record.recv_ms,
                                });
                            }
                            state.set_session_harness(&ev.session_id, &record.harness);
                            if let ApplyOutcome::Changed(c) =
                                state.apply(&ev, record.recv_ms, repo_of)
                            {
                                for key in c.upserted {
                                    if seen_upserted.insert(key.clone()) {
                                        changes.upserted.push(key);
                                    }
                                }
                                for key in c.removed {
                                    if seen_removed.insert(key.clone()) {
                                        changes.removed.push(key);
                                    }
                                }
                            } else {
                                self.health.late_events += 1;
                            }
                            if record.harness == "antigravity"
                                && matches!(
                                    ev.hook_event_name.as_str(),
                                    "PreToolUse" | "Stop" | "StopFailure"
                                )
                            {
                                tool_started_turn_events.insert(events.len());
                            }
                            events.push((
                                HookEvent {
                                    last_assistant_message,
                                    ..ev.clone()
                                },
                                record.recv_ms,
                            ));
                            history_lines.push(HistoryLine {
                                v: HISTORY_VERSION,
                                body: HistoryBody::Event {
                                    harness: record.harness,
                                    recv_ms: record.recv_ms,
                                    event: ev,
                                },
                                src: Some(name),
                            });
                        }
                        SpoolBody::Dropped { .. } => {
                            self.health.dropped_events += 1;
                            let gap = Gap {
                                from_ms: record.recv_ms,
                                to_ms: record.recv_ms,
                                count: 1,
                                reason: GapReason::HookDropped,
                            };
                            gaps.push(gap);
                            history_lines.push(gap_line(gap, Some(name)));
                        }
                        SpoolBody::ShellEnv { env } => {
                            for (var, harness) in SHELL_ENV_VARS {
                                if let Some(value) = env.get(var) {
                                    config_locations.push((harness.to_string(), value.clone()));
                                }
                            }
                        }
                    }
                    delete_paths.push(path);
                }
                StagedItem::Bad {
                    path,
                    name,
                    newer_version,
                } => {
                    if newer_version {
                        self.health.hook_newer_than_daemon = true;
                    }
                    let ms = spool_name_ms(&name).unwrap_or(now_ms);
                    let gap = Gap {
                        from_ms: ms,
                        to_ms: ms,
                        count: 1,
                        reason: GapReason::BadFile,
                    };
                    gaps.push(gap);
                    history_lines.push(gap_line(gap, Some(name)));
                    bad_paths.push(path);
                }
            }
        }

        let output = IngestOutput {
            changes,
            gaps,
            history_errors: 0,
            config_locations,
            prompts,
            events,
            tool_started_turn_events,
        };
        let pending = PendingCommit {
            history_lines,
            delete_paths,
            bad_paths,
            unconsumed: staged.unconsumed,
        };
        (output, pending)
    }

    /// Phase 3 (unlocked): write buffered history lines in one batch, then
    /// delete consumed spool files and quarantine bad ones. Computes
    /// `spool_pending` from unconsumed files without a second directory scan.
    /// Returns any `GapReason::HistoryFull` gap produced by history eviction.
    pub fn commit_staged(
        &mut self,
        spool: &Path,
        pending: PendingCommit,
        history: &mut History,
        now_ms: u64,
        out: &mut IngestOutput,
    ) -> Option<Gap> {
        let history_gap = if !pending.history_lines.is_empty() {
            match history.append_batch(&pending.history_lines, now_ms) {
                Ok(Some(gap)) => {
                    out.gaps.push(gap);
                    Some(gap)
                }
                Ok(None) => None,
                Err(_) => {
                    out.history_errors += pending.history_lines.len() as u64;
                    None
                }
            }
        } else {
            None
        };

        let mut remaining_pending = 0u64;
        for path in pending.delete_paths {
            if !try_delete(&path) {
                self.applied.insert(path);
                remaining_pending += 1;
            }
        }
        for path in pending.bad_paths {
            if !self.move_to_bad(spool, &path) {
                remaining_pending += 1;
            }
        }
        self.health.spool_pending = pending.unconsumed + remaining_pending;
        history_gap
    }

    /// Scan `spool` once: apply every top-level `*.json` in file-name order,
    /// write one history line per consumed file, delete what was applied, and
    /// quarantine the rest to `bad/`. Returns merged [`Changes`], gaps, and the
    /// config locations the pass saw.
    pub fn ingest_once(
        &mut self,
        spool: &Path,
        state: &mut StatusState,
        repo_of: &mut dyn FnMut(&str) -> RepoInfo,
        history: &mut History,
        now_ms: u64,
    ) -> IngestOutput {
        let staged = self.stage(spool);
        let (mut out, pending) = self.apply_staged(staged, state, repo_of, now_ms);
        self.commit_staged(spool, pending, history, now_ms, &mut out);
        out
    }

    /// Quarantines a bad file to `bad/`. Returns `true` once the file is no
    /// longer in `spool`.
    fn move_to_bad(&mut self, spool: &Path, path: &Path) -> bool {
        let bad = spool.join("bad");
        if fs::create_dir_all(&bad).is_err() {
            return false;
        }
        let Some(name) = path.file_name() else {
            return false;
        };
        let dest = bad.join(name);
        let _ = fs::remove_file(&dest);
        match fs::rename(path, &dest) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => return true,
            Err(_) => return false,
        }
        self.health.bad_files += 1;
        let files = json_files(&bad);
        if files.len() > BAD_CAP {
            for victim in files.iter().take(files.len() - BAD_CAP) {
                let _ = fs::remove_file(victim);
            }
        }
        true
    }
}

fn gap_line(gap: Gap, src: Option<String>) -> HistoryLine {
    HistoryLine {
        v: HISTORY_VERSION,
        body: HistoryBody::Gap(gap),
        src,
    }
}

/// Top-level `*.json` files, oldest first by file name. Never includes `bad/`.
fn json_files(dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let Ok(entries) = fs::read_dir(dir) else {
        return out;
    };
    for entry in entries.flatten() {
        if !entry.file_type().is_ok_and(|t| t.is_file()) {
            continue;
        }
        if entry.path().extension() != Some(OsStr::new("json")) {
            continue;
        }
        out.push(entry.path());
    }
    out.sort_by(|a, b| a.file_name().cmp(&b.file_name()));
    out
}

/// True once the file is gone.
fn try_delete(path: &Path) -> bool {
    match fs::remove_file(path) {
        Ok(()) => true,
        Err(e) if e.kind() == io::ErrorKind::NotFound => true,
        Err(_) => false,
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use rocky_proto::pipe::RepoInfo;

    use super::Ingestor;
    use crate::history::{HISTORY_CAP_BYTES, History};
    use crate::state::StatusState;

    #[test]
    fn codex_event_reports_its_config_location() {
        let spool = tempfile::tempdir().unwrap();
        let history_dir = tempfile::tempdir().unwrap();
        let mut history = History::open(history_dir.path(), HISTORY_CAP_BYTES, true);
        let mut state = StatusState::new();
        let record = r#"{"v":1,"harness":"codex","recv_ms":1,"config_dir":"/home/u/.codex","kind":"event","event":{"hook_event_name":"SessionStart","session_id":"codex-session"}}"#;
        fs::write(spool.path().join("0000000000001-1.json"), record).unwrap();

        let out = Ingestor::new().ingest_once(
            spool.path(),
            &mut state,
            &mut |_| RepoInfo {
                root: None,
                main_root: None,
                name: "repo".into(),
                branch: None,
            },
            &mut history,
            1_700_000_000_000,
        );

        assert_eq!(state.agents()[0].harness.as_deref(), Some("codex"));
        assert_eq!(
            out.config_locations,
            vec![("codex".into(), "/home/u/.codex".into())]
        );
    }

    #[test]
    fn codex_stop_quote_only_reaches_enabled_card_ingest() {
        for (harness, enabled, expected_quote) in [
            ("codex", true, Some("Updated sample.txt.")),
            ("codex", false, None),
            ("claude-code", true, None),
        ] {
            let spool = tempfile::tempdir().unwrap();
            let history_dir = tempfile::tempdir().unwrap();
            let mut history = History::open(history_dir.path(), HISTORY_CAP_BYTES, true);
            let mut state = StatusState::new();
            state.set_prompts_enabled(enabled);
            let record = serde_json::json!({
                "v": 1, "harness": harness, "recv_ms": 1, "kind": "event",
                "event": {
                    "hook_event_name": "Stop",
                    "session_id": "session",
                    "last_assistant_message": "Updated sample.txt."
                }
            });
            fs::write(
                spool.path().join("0000000000001-1.json"),
                record.to_string(),
            )
            .unwrap();

            let out = Ingestor::new().ingest_once(
                spool.path(),
                &mut state,
                &mut |_| RepoInfo {
                    root: None,
                    main_root: None,
                    name: "repo".into(),
                    branch: None,
                },
                &mut history,
                1_700_000_000_000,
            );
            assert_eq!(
                out.events[0].0.last_assistant_message.as_deref(),
                expected_quote
            );
            assert_eq!(out.history_errors, 0);
            let history_text = fs::read_dir(history_dir.path())
                .unwrap()
                .map(|entry| fs::read_to_string(entry.unwrap().path()).unwrap())
                .collect::<String>();
            assert!(history_text.contains(r#""hook_event_name":"Stop""#));
            assert!(
                !history_text.contains("last_assistant_message"),
                "{history_text}"
            );
        }
    }

    #[test]
    fn ingest_collects_config_locations_and_deletes_shell_env() {
        let spool = tempfile::tempdir().unwrap();
        let history_dir = tempfile::tempdir().unwrap();
        let mut history = History::open(history_dir.path(), HISTORY_CAP_BYTES, true);
        let mut state = StatusState::new();
        let mut ingestor = Ingestor::new();
        let shell_env = r#"{"v":1,"harness":"shell","recv_ms":1,"kind":"shell_env","env":{"CLAUDE_CONFIG_DIR":"/h/claude","SOME_OTHER":"x"}}"#;
        let event = r#"{"v":1,"harness":"claude-code","recv_ms":2,"config_dir":"/h/other","kind":"event","event":{"hook_event_name":"SessionStart","session_id":"S1"}}"#;
        fs::write(spool.path().join("0000000000001-1.json"), shell_env).unwrap();
        fs::write(spool.path().join("0000000000002-1.json"), event).unwrap();

        let out = ingestor.ingest_once(
            spool.path(),
            &mut state,
            &mut |_: &str| RepoInfo {
                root: None,
                main_root: None,
                name: "repo".into(),
                branch: None,
            },
            &mut history,
            1_700_000_000_000,
        );

        assert_eq!(
            out.config_locations,
            vec![
                ("claude-code".to_string(), "/h/claude".to_string()),
                ("claude-code".to_string(), "/h/other".to_string()),
            ]
        );
        assert!(!spool.path().join("0000000000001-1.json").exists());
        assert_eq!(out.changes.upserted.len(), 1);
        assert_eq!(out.changes.upserted[0].session_id, "S1");
        assert!(out.gaps.is_empty());
        assert_eq!(out.history_errors, 0);
    }

    #[test]
    fn prompt_never_reaches_history_or_status() {
        let spool = tempfile::tempdir().unwrap();
        let history_dir = tempfile::tempdir().unwrap();
        let mut history = History::open(history_dir.path(), HISTORY_CAP_BYTES, true);
        let mut state = StatusState::new();
        let mut ingestor = Ingestor::new();
        let record = r#"{"v":1,"harness":"claude-code","recv_ms":1,"kind":"event","event":{"hook_event_name":"UserPromptSubmit","session_id":"S1","prompt":"SECRET_PROMPT_TEXT"}}"#;
        fs::write(spool.path().join("0000000000001-1.json"), record).unwrap();

        let out = ingestor.ingest_once(
            spool.path(),
            &mut state,
            &mut |_: &str| RepoInfo {
                root: None,
                main_root: None,
                name: "repo".into(),
                branch: None,
            },
            &mut history,
            1_700_000_000_000,
        );

        assert_eq!(out.history_errors, 0);
        assert!(!spool.path().join("0000000000001-1.json").exists());

        let mut history_bytes = Vec::new();
        for entry in fs::read_dir(history_dir.path()).unwrap().flatten() {
            history_bytes.extend(fs::read(entry.path()).unwrap());
        }
        assert!(!history_bytes.is_empty());
        let history_text = String::from_utf8_lossy(&history_bytes);
        assert!(history_text.contains(r#""kind":"event""#), "{history_text}");
        assert!(
            !history_text.contains("SECRET_PROMPT_TEXT"),
            "prompt text leaked into history: {history_text}"
        );
        assert!(
            !history_text.contains(r#""prompt""#),
            "prompt key leaked into history: {history_text}"
        );

        let agents = state.agents();
        assert_eq!(agents.len(), 1);
        assert_eq!(agents[0].harness.as_deref(), Some("claude-code"));
        let agents_json = serde_json::to_string(&agents).unwrap();
        assert!(!agents_json.contains("SECRET_PROMPT_TEXT"), "{agents_json}");
        assert!(!agents_json.contains(r#""prompt""#), "{agents_json}");

        let timeline = state.timeline(&agents[0].key);
        assert!(!timeline.is_empty());
        let timeline_json = serde_json::to_string(&timeline).unwrap();
        assert!(
            !timeline_json.contains("SECRET_PROMPT_TEXT"),
            "{timeline_json}"
        );
        assert!(!timeline_json.contains(r#""prompt""#), "{timeline_json}");
    }

    #[test]
    fn old_spool_record_without_prompt_ingests() {
        let spool = tempfile::tempdir().unwrap();
        let history_dir = tempfile::tempdir().unwrap();
        let mut history = History::open(history_dir.path(), HISTORY_CAP_BYTES, true);
        let mut state = StatusState::new();
        let mut ingestor = Ingestor::new();
        let record = r#"{"v":1,"harness":"claude-code","recv_ms":49492,"kind":"event","event":{"hook_event_name":"UserPromptSubmit","session_id":"S1","cwd":"C:\\scratch-capture","transcript_path":"<CLAUDE_CONFIG>\\projects\\C--scratch-capture\\S1.jsonl"}}"#;
        let path = spool.path().join("0000000049492-1.json");
        fs::write(&path, record).unwrap();

        let out = ingestor.ingest_once(
            spool.path(),
            &mut state,
            &mut |_: &str| RepoInfo {
                root: None,
                main_root: None,
                name: "repo".into(),
                branch: None,
            },
            &mut history,
            1_700_000_000_000,
        );

        assert!(!path.exists());
        assert_eq!(out.changes.upserted.len(), 1);
        assert_eq!(out.changes.upserted[0].session_id, "S1");
        assert!(out.gaps.is_empty());
        assert_eq!(out.history_errors, 0);
        assert_eq!(ingestor.health.bad_files, 0);
        assert_eq!(state.agents().len(), 1);
    }

    #[test]
    fn prompt_routes_to_ingest_output_not_history() {
        let spool = tempfile::tempdir().unwrap();
        let history_dir = tempfile::tempdir().unwrap();
        let mut history = History::open(history_dir.path(), HISTORY_CAP_BYTES, true);
        let mut state = StatusState::new();
        let mut ingestor = Ingestor::new();
        let record = r#"{"v":1,"harness":"claude-code","recv_ms":42,"kind":"event","event":{"hook_event_name":"UserPromptSubmit","session_id":"S1","prompt":"SECRET_PROMPT_TEXT"}}"#;
        fs::write(spool.path().join("0000000000042-1.json"), record).unwrap();

        let out = ingestor.ingest_once(
            spool.path(),
            &mut state,
            &mut |_: &str| RepoInfo {
                root: None,
                main_root: None,
                name: "repo".into(),
                branch: None,
            },
            &mut history,
            1_700_000_000_000,
        );

        assert_eq!(
            out.prompts,
            vec![crate::cards::windows::PromptIn {
                session_id: "S1".into(),
                text: "SECRET_PROMPT_TEXT".into(),
                truncated: false,
                recv_ms: 42,
            }]
        );
        assert_eq!(out.events.len(), 1);
        assert_eq!(out.events[0].0.hook_event_name, "UserPromptSubmit");
        assert_eq!(out.events[0].0.prompt, None);
        assert_eq!(out.events[0].1, 42);

        let mut history_bytes = Vec::new();
        for entry in fs::read_dir(history_dir.path()).unwrap().flatten() {
            history_bytes.extend(fs::read(entry.path()).unwrap());
        }
        let history_text = String::from_utf8_lossy(&history_bytes);
        assert!(
            !history_text.contains("SECRET_PROMPT_TEXT"),
            "{history_text}"
        );
        assert!(!history_text.contains(r#""prompt""#), "{history_text}");
    }

    #[test]
    fn prompt_dropped_from_ingest_output_when_prompts_disabled() {
        let spool = tempfile::tempdir().unwrap();
        let history_dir = tempfile::tempdir().unwrap();
        let mut history = History::open(history_dir.path(), HISTORY_CAP_BYTES, true);
        let mut state = StatusState::new();
        state.set_prompts_enabled(false);
        let mut ingestor = Ingestor::new();
        let record = r#"{"v":1,"harness":"claude-code","recv_ms":42,"kind":"event","event":{"hook_event_name":"UserPromptSubmit","session_id":"S1","prompt":"DROPPED_PROMPT_TEXT"}}"#;
        fs::write(spool.path().join("0000000000042-1.json"), record).unwrap();

        let out = ingestor.ingest_once(
            spool.path(),
            &mut state,
            &mut |_: &str| RepoInfo {
                root: None,
                main_root: None,
                name: "repo".into(),
                branch: None,
            },
            &mut history,
            1_700_000_000_000,
        );

        assert!(out.prompts.is_empty(), "{:?}", out.prompts);
        assert_eq!(out.events.len(), 1);
        assert_eq!(out.events[0].0.prompt, None);
        assert!(fs::read_dir(spool.path()).unwrap().next().is_none());

        let mut history_bytes = Vec::new();
        for entry in fs::read_dir(history_dir.path()).unwrap().flatten() {
            history_bytes.extend(fs::read(entry.path()).unwrap());
        }
        let history_text = String::from_utf8_lossy(&history_bytes);
        assert!(
            !history_text.contains("DROPPED_PROMPT_TEXT"),
            "{history_text}"
        );
        assert!(!history_text.contains(r#""prompt""#), "{history_text}");
    }
}
