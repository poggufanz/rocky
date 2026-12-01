//! Bounded worker that turns captured direct edits into live syntax notes.
//!
//! The daemon tells [`SyntaxNotes`] about a direct edit ([`SyntaxNotes::on_edit`]) and about
//! finished captures ([`SyntaxNotes::on_capture`]). One background thread reads the Listening
//! store for the edited root and returns one note per captured version of the edit target
//! through [`SyntaxNotes::service`]. The worker reads only the store's `events.jsonl` and
//! `objects/`: no transcripts, no model calls, no network, no file writes.
//!
//! A job is bounded twice. The daemon may queue at most [`QUEUE_CAP`] jobs before the newest
//! ones are dropped and counted, and one job may spend at most [`JOB_BUDGET_MS`] reading before
//! it is abandoned with a log line and no note.
//!
//! Each root keeps one [`StoreReader`] and the versions it has read so far, so a capture's read
//! can run past its own window without consuming what a later capture still needs.

use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, Sender, SyncSender, TrySendError};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use rocky_proto::paths::{canonical_path, listening_store_dir, repo_id};
use rocky_proto::pipe::{AgentKey, ClientMsg, ServerMsg};
use rocky_proto::syntax::{NoteEvent, SyntaxNote};

use crate::capture::CaptureResult;
use crate::cards::attribute::{matching_capture, normalize_rel_key};
use crate::cards::store::{ObjectRead, StoreReader, Version, read_object};

/// Jobs the daemon may queue before the newest ones are dropped.
pub const QUEUE_CAP: usize = 32;

/// Wall time one job may spend reading the store and its objects.
pub const JOB_BUDGET_MS: u64 = 150;

/// Versions kept per root so a later capture still sees what an earlier read ran past.
const MAX_KEPT_VERSIONS: usize = 512;

/// Root readers kept alive; past this the worker rebuilds them lazily.
const MAX_ROOTS: usize = 32;

/// Notes remembered for ack latency, and how long one stays remembered.
const MAX_REMEMBERED: usize = 256;
const ACK_MEMORY_MS: u64 = 10 * 60_000;

/// Longest value copied into a log field, so one event stays one bounded line.
const MAX_LOG_FIELD_CHARS: usize = 200;

const WORKER_THREAD: &str = "rockyd-syntax-notes";

/// One direct edit the daemon captured and the worker awaits a capture for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EditSeen {
    pub agent: AgentKey,
    /// Card the edit belongs to, resolved by the caller.
    pub card_id: String,
    /// Absolute repo root of the edit.
    pub root: String,
    /// When the edit finished, in Unix milliseconds.
    pub post_ms: u64,
    /// Repo-relative path of the edited file.
    pub file_rel: String,
}

/// One unit of work for the worker thread.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Job {
    key: AgentKey,
    card_id: String,
    /// Canonical repo root.
    root: String,
    file_rel: String,
    edit_ms: u64,
    /// Capture end the job reads through.
    at_ms: u64,
    /// Capture time the daemon passed in; the worker never reads a clock.
    emitted_ms: u64,
}

/// What the worker thread sends back to the daemon loop.
enum WorkerMsg {
    Note(SyntaxNote),
    Log(String),
}

/// Test-only hook: while closed, the worker never takes a job, so a test can fill the queue.
/// The daemon always passes `None`.
#[cfg_attr(not(test), allow(dead_code))]
struct TestGate {
    open: Mutex<bool>,
    can_take: Condvar,
}

#[cfg_attr(not(test), allow(dead_code))]
impl TestGate {
    fn closed() -> Self {
        TestGate {
            open: Mutex::new(false),
            can_take: Condvar::new(),
        }
    }

    fn wait_open(&self) {
        let mut open = self.open.lock().unwrap_or_else(|e| e.into_inner());
        while !*open {
            open = self.can_take.wait(open).unwrap_or_else(|e| e.into_inner());
        }
    }

    fn release(&self) {
        *self.open.lock().unwrap_or_else(|e| e.into_inner()) = true;
        self.can_take.notify_all();
    }
}

/// One repository's reader plus the versions already read from it.
struct RootStore {
    reader: StoreReader,
    store_dir: PathBuf,
    versions: Vec<Version>,
    /// Highest capture end this root has served; earlier versions never repeat.
    cursor: u64,
}

impl RootStore {
    fn new(store_dir: PathBuf) -> Self {
        Self {
            reader: StoreReader::new(store_dir.clone()),
            store_dir,
            versions: Vec::new(),
            cursor: 0,
        }
    }

    /// Reads newly appended versions in, keeping the earlier ones cached.
    ///
    /// Returns `false` when the store could not be read at all. Kept versions stay bounded:
    /// the oldest go first, and a rebuilt reader starts again from the log head while the
    /// per-root cursor stops already-served versions from repeating. The reader's own 2 MiB
    /// tail cap is the outer bound; a note window is far smaller than that.
    fn refresh(&mut self) -> bool {
        let Ok(batch) = self.reader.versions_since_with_restart(0) else {
            return false;
        };
        if batch.restarted {
            self.versions.clear();
        }
        self.versions.extend(batch.versions);
        if self.versions.len() > MAX_KEPT_VERSIONS {
            let drop = self.versions.len() - MAX_KEPT_VERSIONS;
            self.versions.drain(..drop);
        }
        true
    }
}

#[derive(Clone, Copy)]
struct NoteTimes {
    edit_ms: u64,
    emitted_ms: u64,
}

/// Daemon-owned handle on the syntax-note worker.
pub struct SyntaxNotes {
    jobs: SyncSender<Job>,
    results: Receiver<WorkerMsg>,
    awaited: HashMap<String, EditSeen>,
    pending: Vec<SyntaxNote>,
    log: Vec<String>,
    remembered: VecDeque<(String, NoteTimes)>,
    dropped: u64,
}

impl SyntaxNotes {
    /// Spawns the one worker thread for `rocky_home`.
    pub fn new(rocky_home: PathBuf) -> Self {
        Self::start(rocky_home, None)
    }

    #[cfg(test)]
    fn new_with_gate(rocky_home: PathBuf, gate: Arc<TestGate>) -> Self {
        Self::start(rocky_home, Some(gate))
    }

    fn start(rocky_home: PathBuf, gate: Option<Arc<TestGate>>) -> Self {
        let (job_tx, job_rx) = mpsc::sync_channel(QUEUE_CAP);
        let (result_tx, result_rx) = mpsc::channel();
        let mut log = Vec::new();
        let spawned = thread::Builder::new()
            .name(WORKER_THREAD.to_string())
            .spawn(move || worker_loop(rocky_home, job_rx, result_tx, gate));
        if spawned.is_err() {
            // Without a worker every job lands on a closed channel: report it once here and
            // let `on_capture` log each dropped job.
            log.push("syntax-note: worker failed to start".to_string());
        }
        Self {
            jobs: job_tx,
            results: result_rx,
            awaited: HashMap::new(),
            pending: Vec::new(),
            log,
            remembered: VecDeque::new(),
            dropped: 0,
        }
    }

    /// Records the direct edit a following capture should serve.
    ///
    /// One edit is awaited per canonical root; a newer edit replaces an older one.
    pub fn on_edit(&mut self, edit: EditSeen) {
        let root = canonical_path(&edit.root, cfg!(windows));
        let edit = EditSeen {
            root: root.clone(),
            ..edit
        };
        self.awaited.insert(root, edit);
    }

    /// Queues one job for each awaited edit this capture covers.
    ///
    /// A capture only serves an edit when it began at or after the edit and its end is the
    /// window the worker reads through. Jobs that do not fit in the queue are dropped and
    /// counted; `on_capture` never blocks the daemon.
    pub fn on_capture(&mut self, results: &[CaptureResult], now_ms: u64) {
        let jobs: Vec<Job> = self
            .awaited
            .iter()
            .filter_map(|(root, edit)| {
                let window = matching_capture(edit.post_ms, root, results)?;
                Some(Job {
                    key: edit.agent.clone(),
                    card_id: edit.card_id.clone(),
                    root: root.clone(),
                    file_rel: edit.file_rel.clone(),
                    edit_ms: edit.post_ms,
                    at_ms: window.at_ms,
                    emitted_ms: now_ms,
                })
            })
            .collect();
        for job in jobs {
            let root = job.root.clone();
            match self.jobs.try_send(job) {
                Ok(()) => {}
                Err(TrySendError::Full(_)) => {
                    self.dropped += 1;
                    self.log.push(format!(
                        "syntax-note: job dropped queue_full root={}",
                        one_line(&root)
                    ));
                }
                Err(TrySendError::Disconnected(_)) => {
                    self.log.push(format!(
                        "syntax-note: job dropped worker_gone root={}",
                        one_line(&root)
                    ));
                }
            }
            self.awaited.remove(&root);
        }
    }

    /// Drains worker results without blocking.
    pub fn service(&mut self) -> Vec<ServerMsg> {
        self.pump();
        std::mem::take(&mut self.pending)
            .into_iter()
            .map(|note| ServerMsg::SyntaxNote { note })
            .collect()
    }

    /// Logs the round trip the desk reported for a note this worker emitted.
    ///
    /// A rendered ack keeps the latency line; a closed ack is logged under its own wording.
    /// Acks for notes this worker never emitted are ignored.
    pub fn on_ack(&mut self, ack: &ClientMsg, now_ms: u64) {
        let ClientMsg::SyntaxNoteAck {
            note_id,
            event,
            at_ms,
            live,
        } = ack
        else {
            return;
        };
        self.remembered
            .retain(|(_, times)| now_ms.saturating_sub(times.emitted_ms) <= ACK_MEMORY_MS);
        let Some(times) = self
            .remembered
            .iter()
            .find_map(|(id, times)| (id == note_id).then_some(*times))
        else {
            return;
        };
        let id = one_line(note_id);
        let line = match event {
            NoteEvent::Rendered => format!(
                "syntax-note: id={id} edit_to_emit_ms={} edit_to_render_ms={} live={live}",
                times.emitted_ms.saturating_sub(times.edit_ms),
                at_ms.saturating_sub(times.edit_ms)
            ),
            NoteEvent::Closed => format!(
                "syntax-note: id={id} closed edit_to_close_ms={} live={live}",
                at_ms.saturating_sub(times.edit_ms)
            ),
        };
        self.log.push(line);
    }

    /// Drains the lines this worker wants logged.
    pub fn drain_log(&mut self) -> Vec<String> {
        self.pump();
        std::mem::take(&mut self.log)
    }

    /// Jobs dropped because the queue was full.
    pub fn dropped(&self) -> u64 {
        self.dropped
    }

    /// Moves finished worker messages into the pending notes and log, in order.
    fn pump(&mut self) {
        loop {
            let Ok(msg) = self.results.try_recv() else {
                return;
            };
            match msg {
                WorkerMsg::Note(note) => {
                    self.remember(&note);
                    self.pending.push(note);
                }
                WorkerMsg::Log(line) => self.log.push(line),
            }
        }
    }

    fn remember(&mut self, note: &SyntaxNote) {
        if self.remembered.len() >= MAX_REMEMBERED {
            self.remembered.pop_front();
        }
        self.remembered.push_back((
            note.note_id.clone(),
            NoteTimes {
                edit_ms: note.edit_ms,
                emitted_ms: note.emitted_ms,
            },
        ));
    }
}

fn worker_loop(
    rocky_home: PathBuf,
    jobs: Receiver<Job>,
    results: Sender<WorkerMsg>,
    gate: Option<Arc<TestGate>>,
) {
    let mut stores: HashMap<String, RootStore> = HashMap::new();
    loop {
        if let Some(gate) = gate.as_ref() {
            gate.wait_open();
        }
        let Ok(job) = jobs.recv() else {
            return;
        };
        if !stores.contains_key(&job.root) && stores.len() >= MAX_ROOTS {
            // A rebuilt reader starts at the log head; the per-root cursor stops versions this
            // root already served from repeating.
            stores.clear();
        }
        let store_dir = listening_store_dir(&rocky_home, &repo_id(&job.root, cfg!(windows)));
        let store = stores
            .entry(job.root.clone())
            .or_insert_with(|| RootStore::new(store_dir));
        run_job(store, &job, &results);
    }
}

/// Turns one job into notes for the captured versions of the edit target.
fn run_job(store: &mut RootStore, job: &Job, results: &Sender<WorkerMsg>) {
    let started = Instant::now();
    let budget = Duration::from_millis(JOB_BUDGET_MS);
    if !store.refresh() {
        send_log(
            results,
            &format!("syntax-note: store unreadable root={}", one_line(&job.root)),
        );
        return;
    }
    if started.elapsed() >= budget {
        send_log(results, &abandoned(job));
        return;
    }

    // The window opens at the edit and never re-serves a version for this root. The cursor
    // moves with the window even when the job is abandoned below, so an abandoned window is
    // reported once and never replayed.
    let from = store.cursor.max(job.edit_ms);
    store.cursor = store.cursor.max(job.at_ms);
    let target = normalize_rel_key(&job.file_rel);

    let mut notes = Vec::new();
    for version in &store.versions {
        if version.deleted || version.ts < from || version.ts > job.at_ms {
            continue;
        }
        if normalize_rel_key(&version.file_rel) != target {
            continue;
        }
        if started.elapsed() >= budget {
            send_log(results, &abandoned(job));
            return;
        }
        let Some(text) = object_text(store, version, results) else {
            continue;
        };
        notes.push(SyntaxNote {
            note_id: format!("{}:{}:{}", job.card_id, version.file_rel, version.ts),
            key: job.key.clone(),
            card_id: job.card_id.clone(),
            file_rel: version.file_rel.clone(),
            edit_ms: job.edit_ms,
            emitted_ms: job.emitted_ms,
            text: format!(
                "{}: {} lines after edit",
                version.file_rel,
                text.lines().count()
            ),
        });
    }

    // A job that ran out of budget is abandoned whole: it logs and emits nothing.
    if started.elapsed() >= budget {
        send_log(results, &abandoned(job));
        return;
    }
    for note in notes {
        let _ = results.send(WorkerMsg::Note(note));
    }
}

/// Reads the post-edit object for one version, logging why no note can be built.
fn object_text(
    store: &RootStore,
    version: &Version,
    results: &Sender<WorkerMsg>,
) -> Option<String> {
    let Some(sha) = version.sha.as_deref() else {
        send_log(results, &object_missing(version));
        return None;
    };
    match read_object(&store.store_dir, sha) {
        ObjectRead::Text(text) => Some(text),
        ObjectRead::Missing => {
            send_log(results, &object_missing(version));
            None
        }
        ObjectRead::TooLarge => {
            send_log(
                results,
                &format!(
                    "syntax-note: object too large file={} version_ts={}",
                    one_line(&version.file_rel),
                    version.ts
                ),
            );
            None
        }
        ObjectRead::Invalid => {
            send_log(
                results,
                &format!(
                    "syntax-note: object invalid file={} version_ts={}",
                    one_line(&version.file_rel),
                    version.ts
                ),
            );
            None
        }
    }
}

fn object_missing(version: &Version) -> String {
    format!(
        "syntax-note: object missing file={} version_ts={}",
        one_line(&version.file_rel),
        version.ts
    )
}

fn abandoned(job: &Job) -> String {
    format!(
        "syntax-note: job abandoned budget_ms={JOB_BUDGET_MS} root={} file={}",
        one_line(&job.root),
        one_line(&job.file_rel)
    )
}

fn send_log(results: &Sender<WorkerMsg>, line: &str) {
    let _ = results.send(WorkerMsg::Log(line.to_string()));
}

/// Copies one value into a log field: no control characters, bounded length.
fn one_line(value: &str) -> String {
    let mut out = String::new();
    for (index, ch) in value.chars().enumerate() {
        if index >= MAX_LOG_FIELD_CHARS {
            break;
        }
        out.push(if ch.is_control() { '?' } else { ch });
    }
    out
}

#[cfg(test)]
mod tests;
