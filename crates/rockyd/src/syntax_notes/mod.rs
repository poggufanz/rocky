//! Bounded worker that turns captured direct edits into live syntax notes.
//!
//! The daemon tells [`SyntaxNotes`] about a direct edit ([`SyntaxNotes::on_edit`]) and about
//! finished captures ([`SyntaxNotes::on_capture`]). One background thread reads the Listening
//! store for the edited root, diffs each captured version against the content it replaced, and
//! returns the first added line that carries a concept from an installed syntax pack, through
//! [`SyntaxNotes::service`]. A Rust line with a path concept also gets its paths resolved inside
//! a separate budget, so the note carries what they point at. The worker reads only the store's
//! `events.jsonl` and `objects/` plus the working-tree files a declared Rust module names: no
//! transcripts, no model calls, no network, no file writes. The daemon's handle appends the
//! local exposure log when a desk reports what it drew.
//!
//! A job is bounded twice. The daemon may queue at most [`QUEUE_CAP`] jobs before the newest
//! ones are dropped and counted, and one job may spend at most [`JOB_BUDGET_MS`] reading before
//! it is abandoned with a log line and no note. A line's relations get their own
//! [`RELATION_BUDGET_MS`], which only stops the relation phase and never abandons the note.
//! Every other buffer has a cap too: awaited edits, per-root read caches, root readers, dedupe
//! memory, the in-memory log, pending notes, and noted acks.
//!
//! Nothing is sent for a language whose pack is not installed, for a file whose before-content
//! is unknown, or while the live setting is off. Every broadcast goes through
//! [`SyntaxNotes::service`], which re-checks the current consent set, pack coverage, and setting
//! before it stamps or drains anything.
//!
//! The daily cap lives here: a concept a Desk rendered is not sent again for the rest of that
//! UTC day, and a Rust path concept is capped per written path, so one rendered path never hides
//! a different one. Desk acks are the only evidence, so a note that is not shown costs nothing.
//! The append-only exposure log rebuilds the non-path cap entries at startup and remembers when
//! each concept was last shown, so a concept that returns after [`RECALL_AFTER_MS`] is asked as a
//! recall question first.
//!
//! Replay safety does not depend on ordering. A note is emitted for a version in its job's
//! window (`pre_ms..=at_ms`) only when that `(root, file, timestamp)` has never been served
//! before, so equal timestamps, interleaved files, and windows handled out of order can neither
//! duplicate a note nor hide a version another job has not served yet. The window opens at the
//! edit's observed `PreToolUse` boundary so the version written between the tool start and its
//! `PostToolUse` still qualifies; the post boundary stays the receipt anchor and the latency
//! origin. The dedupe memory is shared by every root and outlives the per-root read caches,
//! which are only an optimization: a rebuilt reader re-reads the log tail and dedupe still
//! holds.
//!
//! Notes are stamped once, when the daemon drains them for its broadcast
//! ([`SyntaxNotes::service`]), so an ack's `edit_to_emit_ms` includes the capture-to-drain gap.

use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};
use std::ops::Range;
use std::panic::{self, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender, SyncSender, TrySendError};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use rocky_facts::relation::rust_relations;
use rocky_facts::{Lang, is_path_concept, lang_for_path};
use rocky_proto::paths::{canonical_path, listening_store_dir, repo_id};
use rocky_proto::pipe::{AgentKey, ClientMsg, DiffSyntaxNote, ServerMsg};
use rocky_proto::syntax::{NoteEvent, NoteMode, SyntaxNote, SyntaxRelation};

use crate::capture::CaptureResult;
use crate::cards::WINDOW_CAP_MS;
use crate::cards::attribute::{matching_capture, normalize_rel_key};
use crate::cards::detail::syntax::{LiveLine, first_live_line};
use crate::cards::store::{Before, ObjectRead, StoreReader, Version, read_object};
use crate::syntax_pack::PackCoverage;

mod exposure;
mod repo_reader;

use exposure::{ExposureKind, ExposureLine, ExposureLog};
use repo_reader::RepoReader;

/// One UTC day in Unix milliseconds.
const DAY_MS: u64 = 86_400_000;

/// A concept shown at least this long ago asks its recall question first.
pub const RECALL_AFTER_MS: u64 = 86_400_000;

/// Jobs the daemon may queue before the newest ones are dropped.
pub const QUEUE_CAP: usize = 32;

/// Wall time one job may spend reading the store and its objects.
pub const JOB_BUDGET_MS: u64 = 150;

/// Wall time one note may spend resolving the paths on its line.
pub const RELATION_BUDGET_MS: u64 = 100;

/// Thread name shared with the daemon panic hook so one job's panic cannot abort `rockyd`.
pub const WORKER_THREAD_NAME: &str = "rockyd-syntax-notes";

/// Versions kept per root so a later capture still sees what an earlier read ran past.
const MAX_KEPT_VERSIONS: usize = 1024;

/// Served `(root, file, timestamp)` triples remembered for dedupe.
const MAX_SERVED: usize = 2048;

/// Root readers kept alive; past this the least recently used one is rebuilt lazily.
const MAX_ROOT_STORES: usize = 32;

/// Awaited edits kept before the oldest is dropped.
const MAX_AWAITED: usize = 64;

/// Lines the in-memory log holds before the oldest is dropped.
const MAX_LOG_LINES: usize = 256;

/// Notes waiting for the daemon's next drain.
const MAX_PENDING: usize = 256;

/// Notes remembered for ack latency, and how long one stays remembered.
const MAX_REMEMBERED: usize = 256;
const ACK_MEMORY_MS: u64 = 10 * 60_000;

/// An awaited edit and a dedupe entry older than this can no longer match a receipt.
const EDIT_TTL_MS: u64 = 2 * WINDOW_CAP_MS;
const SERVED_TTL_MS: u64 = 2 * WINDOW_CAP_MS;

/// Longest value copied into a log field, so one event stays one bounded line.
const MAX_LOG_FIELD_CHARS: usize = 200;

/// One concept the daily cap tracks: its wire id and, for a path concept, the written path.
type DayKey = (u8, Option<String>);

/// The daily-cap key for one concept occurrence. A path concept is capped per written path, so
/// one rendered path never hides a different one; every other concept is capped per id.
fn day_key(concept: u8, text: &str) -> DayKey {
    if is_path_concept(concept) {
        let path: String = text.chars().filter(|ch| !ch.is_whitespace()).collect();
        (concept, Some(path))
    } else {
        (concept, None)
    }
}

/// The text a note's span covers on `line`, or `""` when the span is not on it.
fn occurrence_text(line: &str, span: [u32; 2]) -> &str {
    line.get(span[0] as usize..span[1] as usize).unwrap_or("")
}

/// The daily-cap key for one note emitted on `line`.
fn note_day_key(note: &DiffSyntaxNote, line: &str) -> DayKey {
    day_key(note.concept, occurrence_text(line, note.span))
}

/// The daily-cap entries the exposure log can prove for `now_ms`'s UTC day.
///
/// Path concepts are skipped: their cap key carries the written path, which the log does not
/// hold. Every other concept the log says was drawn today is charged so a restart cannot repeat
/// it.
fn seed_days(exposure: &ExposureLog, now_ms: u64) -> HashMap<DayKey, u64> {
    let today = now_ms / DAY_MS;
    let mut days = HashMap::new();
    for concept in 0..=u8::MAX {
        if is_path_concept(concept) {
            continue;
        }
        if exposure
            .last_shown(concept)
            .is_some_and(|shown| shown / DAY_MS == today)
        {
            days.insert((concept, None), today);
        }
    }
    days
}

/// Current wall time in Unix milliseconds.
fn unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis() as u64)
        .unwrap_or(0)
}

/// Test-only marker: an edit target that makes one job panic inside the worker. Its source
/// extension keeps it covered, so the job reaches the panic probe with no test branch.
#[cfg(test)]
const PANIC_TARGET: &str = "\u{0}syntax-note-test-probe.ts";

/// One direct edit the daemon captured and the worker awaits a capture for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EditSeen {
    pub agent: AgentKey,
    /// Card the edit belongs to, resolved by the caller.
    pub card_id: String,
    /// Absolute repo root of the edit.
    pub root: String,
    /// The observed `PreToolUse` time when the tool reported one, else the post time.
    ///
    /// The file write can land between the two, so version attribution starts here. It is never
    /// used as the receipt anchor or the latency origin.
    pub pre_ms: u64,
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
    /// Earliest version timestamp the job may serve.
    pre_ms: u64,
    /// Post-edit anchor for the matching receipt and the latency origin.
    post_ms: u64,
    /// Capture end the job reads through.
    at_ms: u64,
    /// Daemon time when the capture was handed over; ages dedupe memory.
    capture_ms: u64,
    /// Live-setting epoch when the daemon dispatched the job.
    live_epoch: u64,
    /// Installed pack coverage when the daemon dispatched the job.
    covered: PackCoverage,
    /// Concept keys a Desk already rendered today when the daemon dispatched the job.
    shown_today: BTreeSet<DayKey>,
}

/// What the worker thread sends back to the daemon loop.
///
/// The note is the message; boxing it would add an allocation per edit without changing the
/// wire or the daemon's ownership.
#[allow(clippy::large_enum_variant)]
enum WorkerMsg {
    Note {
        root: String,
        note: SyntaxNote,
        live_epoch: u64,
    },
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

/// Served notes shared by every root: `(root, normalized file, version timestamp)`.
///
/// This is what makes replay order-independent. It lives outside the per-root readers, so
/// evicting a root and rebuilding its reader cannot repeat a note. Entries older than
/// [`SERVED_TTL_MS`] cannot match a dispatched job any more and are dropped silently; the hard
/// cap is a backstop and reports what it trimmed.
#[derive(Default)]
struct ServedMemory {
    order: VecDeque<(String, String, u64)>,
    set: HashSet<(String, String, u64)>,
}

impl ServedMemory {
    fn contains(&self, root: &str, file: &str, ts: u64) -> bool {
        self.set.contains(&(root.to_string(), file.to_string(), ts))
    }

    fn mark(&mut self, root: &str, file: &str, ts: u64) -> usize {
        let entry = (root.to_string(), file.to_string(), ts);
        if self.set.insert(entry.clone()) {
            self.order.push_back(entry);
        }
        self.trim_to_cap()
    }

    /// Drops entries no dispatched job can match any more and the cap overflow.
    ///
    /// Only cap trims are returned: they can allow a duplicate note after a rebuild, so they
    /// are disclosed. Age trims are exact.
    fn prune(&mut self, now_ms: u64) -> usize {
        let oldest = now_ms.saturating_sub(SERVED_TTL_MS);
        if self.order.iter().any(|(_, _, ts)| *ts < oldest) {
            self.order.retain(|(_, _, ts)| *ts >= oldest);
            self.set = self.order.iter().cloned().collect();
        }
        self.trim_to_cap()
    }

    fn trim_to_cap(&mut self) -> usize {
        let mut trimmed = 0;
        while self.order.len() > MAX_SERVED {
            if let Some(entry) = self.order.pop_front() {
                self.set.remove(&entry);
                trimmed += 1;
            }
        }
        trimmed
    }
}

/// Whether a version can never produce a note: a deletion, or a baseline with no prior content.
fn note_noise(version: &Version) -> bool {
    version.deleted || version.baseline && !version.created && version.prev.is_none()
}

/// One repository's reader plus the versions already read from it.
struct RootStore {
    reader: StoreReader,
    store_dir: PathBuf,
    versions: Vec<Version>,
    last_used: u64,
}

impl RootStore {
    fn new(store_dir: PathBuf) -> Self {
        Self {
            reader: StoreReader::new(store_dir.clone()),
            store_dir,
            versions: Vec::new(),
            last_used: 0,
        }
    }

    /// Reads newly appended versions in, keeping earlier unserved ones cached.
    ///
    /// Deletions and contentless baselines are dropped here: they can never produce a note, so
    /// letting them occupy the cache would evict real versions. Returns `None` when the store
    /// cannot be read, else whether the log tail was cut. Kept versions stay bounded: served
    /// ones are dropped first, then the oldest. A cap trim is unserved read-ahead a later job
    /// may miss, so the caller discloses it.
    fn refresh(&mut self, root: &str, served: &ServedMemory) -> Option<bool> {
        let batch = self.reader.versions_since_with_restart(0).ok()?;
        if batch.restarted {
            // The log was replaced; source it again. Served memory still blocks repeats.
            self.versions.clear();
        }
        self.versions.extend(batch.versions);
        self.versions.retain(|v| {
            !note_noise(v) && !served.contains(root, &normalize_rel_key(&v.file_rel), v.ts)
        });
        Some(batch.tail_cut)
    }

    /// Drops cached versions past the cap, returning how many unserved ones went.
    fn trim_cache(&mut self) -> usize {
        let drop = self.versions.len().saturating_sub(MAX_KEPT_VERSIONS);
        if drop > 0 {
            self.versions.drain(..drop);
        }
        drop
    }

    /// Versions this job may serve: the edit target inside the job's window, never served.
    fn window_versions(
        &self,
        root: &str,
        target: &str,
        pre_ms: u64,
        at_ms: u64,
        served: &ServedMemory,
    ) -> Vec<Version> {
        self.versions
            .iter()
            .filter(|v| {
                !note_noise(v)
                    && v.ts >= pre_ms
                    && v.ts <= at_ms
                    && normalize_rel_key(&v.file_rel) == target
                    && !served.contains(root, target, v.ts)
            })
            .cloned()
            .collect()
    }
}

#[derive(Clone, Copy)]
struct NoteTimes {
    edit_ms: u64,
    emitted_ms: u64,
}

/// One note this job will send once the budget holds.
struct PendingNote {
    file: String,
    ts: u64,
    note: SyntaxNote,
}

/// One finished note plus the root it was built for, so the broadcast gate can drop it.
///
/// The root never enters a note: it is kept only here, inside the daemon. `live_epoch` is the
/// job's dispatch epoch, which is what a later disable uses to reject a stale result.
struct QueuedNote {
    root: String,
    note: SyntaxNote,
    live_epoch: u64,
}

/// One presentation the desk confirmed with a `Rendered` ack.
#[derive(Debug, Clone)]
struct RenderedPresentation {
    /// Wire ids the desk actually drew, in note order and without duplicates.
    drawn: Vec<u8>,
    /// The mode the frame actually presented: `Recall` only when it drew the asked concept.
    mode: NoteMode,
    /// The recall concept the frame asked about, when `mode` is `Recall`.
    recall: Option<u8>,
}

/// One emitted note the daemon still accepts acks for.
struct Remembered {
    note_id: String,
    times: NoteTimes,
    /// Concept keys on the emitted note, charged to the day a Rendered ack arrives.
    concepts: Vec<DayKey>,
    /// Concept whose recall question the emitted note asks, if any.
    recall: Option<u8>,
    /// What the desk actually presented, once a `Rendered` ack drew something.
    rendered: Option<RenderedPresentation>,
    /// Whether the desk already reported opening this note's answer.
    revealed: bool,
}

/// Daemon-owned handle on the syntax-note worker.
pub struct SyntaxNotes {
    jobs: SyncSender<Job>,
    results: Receiver<WorkerMsg>,
    awaited: HashMap<String, EditSeen>,
    pending: VecDeque<QueuedNote>,
    log: VecDeque<String>,
    remembered: VecDeque<Remembered>,
    /// Concept key -> UTC day it was last rendered, so that occurrence is sent once per day.
    // ponytail: path-concept keys stay in memory; the exposure log holds no path text
    days: HashMap<DayKey, u64>,
    /// Append-only record of what the desk actually drew, and the latest `shown` per concept.
    exposure: ExposureLog,
    /// Monotonic invalidation of the live setting. Every disable advances it, and a result
    /// dispatched under an older epoch is never surfaced after re-enable, whatever the clock
    /// says.
    live_epoch: u64,
    dropped: u64,
    /// Jobs handed to the worker, for tests that prove a revoked receipt dispatched none.
    dispatched: u64,
}

impl SyntaxNotes {
    /// Spawns the one worker thread for `rocky_home`.
    ///
    /// The exposure log's bounded tail is read here, so a concept the desk drew earlier today is
    /// already charged to the daily cap and a concept shown a day or more ago can ask its recall
    /// question. Path concepts are never seeded: their cap key carries the written path, which
    /// the log deliberately does not hold.
    pub fn new(rocky_home: PathBuf) -> Self {
        Self::start(
            rocky_home,
            None,
            JOB_BUDGET_MS,
            RELATION_BUDGET_MS,
            unix_ms(),
        )
    }

    #[cfg(test)]
    fn new_at(rocky_home: PathBuf, now_ms: u64) -> Self {
        Self::start(rocky_home, None, JOB_BUDGET_MS, RELATION_BUDGET_MS, now_ms)
    }

    #[cfg(test)]
    fn new_with_gate(rocky_home: PathBuf, gate: Arc<TestGate>) -> Self {
        Self::start(
            rocky_home,
            Some(gate),
            JOB_BUDGET_MS,
            RELATION_BUDGET_MS,
            unix_ms(),
        )
    }

    #[cfg(test)]
    fn new_with_budget(rocky_home: PathBuf, budget_ms: u64) -> Self {
        Self::start(rocky_home, None, budget_ms, RELATION_BUDGET_MS, unix_ms())
    }

    #[cfg(test)]
    fn new_with_relation_budget(rocky_home: PathBuf, relation_budget_ms: u64) -> Self {
        Self::start(
            rocky_home,
            None,
            JOB_BUDGET_MS,
            relation_budget_ms,
            unix_ms(),
        )
    }

    fn start(
        rocky_home: PathBuf,
        gate: Option<Arc<TestGate>>,
        budget_ms: u64,
        relation_budget_ms: u64,
        seed_now_ms: u64,
    ) -> Self {
        let (job_tx, job_rx) = mpsc::sync_channel(QUEUE_CAP);
        let (result_tx, result_rx) = mpsc::channel();
        let (exposure, exposure_logs) = ExposureLog::open(&rocky_home);
        let mut log: VecDeque<String> = exposure_logs.into();
        let days = seed_days(&exposure, seed_now_ms);
        let spawned = thread::Builder::new()
            .name(WORKER_THREAD_NAME.to_string())
            .spawn(move || {
                worker_loop(
                    rocky_home,
                    job_rx,
                    result_tx,
                    gate,
                    budget_ms,
                    relation_budget_ms,
                );
            });
        if spawned.is_err() {
            // Without a worker every job lands on a closed channel: report it once here and
            // let `on_capture` log each dropped job.
            log.push_back("syntax-note: worker failed to start".to_string());
        }
        Self {
            jobs: job_tx,
            results: result_rx,
            awaited: HashMap::new(),
            pending: VecDeque::new(),
            log,
            remembered: VecDeque::new(),
            days,
            exposure,
            live_epoch: 0,
            dropped: 0,
            dispatched: 0,
        }
    }

    /// Records the direct edit a following capture should serve.
    ///
    /// One edit is awaited per canonical root; a newer edit replaces an older one. The map is
    /// capped and edits no capture can cover are dropped with a disclosure.
    pub fn on_edit(&mut self, edit: EditSeen) {
        let root = canonical_path(&edit.root, cfg!(windows));
        if self.awaited.len() >= MAX_AWAITED
            && !self.awaited.contains_key(&root)
            && let Some((oldest, _)) = self
                .awaited
                .iter()
                .min_by_key(|(_, awaited)| awaited.post_ms)
                .map(|(key, awaited)| (key.clone(), awaited.post_ms))
            && let Some(dropped) = self.awaited.remove(&oldest)
        {
            self.push_log(format!(
                "syntax-note: edit dropped awaited_full root={}",
                one_line(&dropped.root)
            ));
        }
        let edit = EditSeen {
            root: root.clone(),
            ..edit
        };
        self.awaited.insert(root, edit);
    }

    /// Queues one job for each awaited edit this capture covers.
    ///
    /// A capture only serves an edit when it began at or after the edit and its end is the
    /// window the worker reads through. An edit whose language has no installed pack can never
    /// produce a note, so it is dropped here instead of taking a queue slot; every queued job
    /// snapshots the pack coverage, the live-setting epoch, and the concepts already rendered
    /// today. Jobs that do not fit in the queue are dropped and counted; `on_capture` never
    /// blocks the daemon.
    pub fn on_capture(&mut self, results: &[CaptureResult], covered: PackCoverage, now_ms: u64) {
        self.expire_awaited(now_ms);
        let today = now_ms / DAY_MS;
        let shown_today: BTreeSet<DayKey> = self
            .days
            .iter()
            .filter(|(_, day)| **day == today)
            .map(|(key, _)| key.clone())
            .collect();
        let mut jobs: Vec<Job> = Vec::new();
        let mut dead: Vec<String> = Vec::new();
        for (root, edit) in &self.awaited {
            let Some(window) = matching_capture(edit.post_ms, root, results) else {
                continue;
            };
            if !covered.covers(lang_for_path(&edit.file_rel)) {
                dead.push(root.clone());
                continue;
            }
            jobs.push(Job {
                key: edit.agent.clone(),
                card_id: edit.card_id.clone(),
                root: root.clone(),
                file_rel: edit.file_rel.clone(),
                pre_ms: edit.pre_ms,
                post_ms: edit.post_ms,
                at_ms: window.at_ms,
                capture_ms: now_ms,
                live_epoch: self.live_epoch,
                covered,
                shown_today: shown_today.clone(),
            });
        }
        for root in dead {
            self.awaited.remove(&root);
        }
        for job in jobs {
            let root = job.root.clone();
            match self.jobs.try_send(job) {
                Ok(()) => self.dispatched = self.dispatched.saturating_add(1),
                Err(TrySendError::Full(_)) => {
                    self.dropped = self.dropped.saturating_add(1);
                    self.push_log(format!(
                        "syntax-note: job dropped queue_full root={}",
                        one_line(&root)
                    ));
                }
                Err(TrySendError::Disconnected(_)) => {
                    self.push_log(format!(
                        "syntax-note: job dropped worker_gone root={}",
                        one_line(&root)
                    ));
                }
            }
            self.awaited.remove(&root);
        }
    }

    /// One broadcast pass: pump, discard what the gates disallow, stamp, remember, and drain.
    ///
    /// Every note is stamped here with `now_ms`, the daemon's broadcast time, so an ack's
    /// `edit_to_emit_ms` includes the capture-to-drain gap. A worker result that arrived since
    /// the last pass is pumped first and then filtered against `allowed`, so an in-flight note
    /// for a root whose consent ended can never be stamped or broadcast. A result that arrives
    /// while this runs stays in the channel and is checked on the next pass.
    ///
    /// The drain is also the last gate for the two decisions a job made at dispatch: the pack
    /// may have been removed since, and a concept may have been rendered since, an in-flight
    /// race the job could not see. Both are rechecked against the current values.
    ///
    /// With the live setting off nothing is emitted: awaited edits and pending notes are
    /// discarded, and the epoch advances, so every result dispatched earlier is rejected when
    /// the setting comes back on.
    pub fn service(
        &mut self,
        allowed: &BTreeSet<String>,
        covered: PackCoverage,
        live_on: bool,
        now_ms: u64,
    ) -> Vec<ServerMsg> {
        self.pump();
        if !live_on {
            self.live_off();
            return Vec::new();
        }
        self.forget_disallowed(allowed);
        let today = now_ms / DAY_MS;
        let drained: Vec<QueuedNote> = self.pending.drain(..).collect();
        let mut out = Vec::with_capacity(drained.len());
        let mut stale = 0usize;
        let mut uncovered = 0usize;
        for mut queued in drained {
            if queued.live_epoch != self.live_epoch {
                stale += 1;
                continue;
            }
            if !covered.covers(lang_for_path(&queued.note.file_rel)) {
                uncovered += 1;
                continue;
            }
            queued.note.notes.retain(|note| {
                covered.covers_concept(note.concept)
                    && self
                        .days
                        .get(&note_day_key(note, &queued.note.line))
                        .copied()
                        != Some(today)
            });
            // A relation belongs to the path note it was resolved for. A path occurrence capped
            // after dispatch must take its relation with it, so a note never carries a row for a
            // path the desk cannot see.
            queued.note.relations.retain(|relation| {
                queued.note.notes.iter().any(|note| {
                    is_path_concept(note.concept)
                        && relation.span[0] >= note.span[0]
                        && relation.span[1] <= note.span[1]
                })
            });
            if queued.note.notes.is_empty() {
                continue;
            }
            queued.note.recall = self.recall_concept(&queued.note, covered, now_ms);
            queued.note.emitted_ms = now_ms;
            self.remember(&queued.note);
            out.push(ServerMsg::SyntaxNote { note: queued.note });
        }
        if stale > 0 {
            self.push_log(format!("syntax-note: notes dropped live_off={stale}"));
        }
        if uncovered > 0 {
            self.push_log(format!(
                "syntax-note: notes dropped not_covered={uncovered}"
            ));
        }
        out
    }

    /// Turns the worker off: advances the epoch and discards held work.
    ///
    /// The daemon applies this as soon as a disable control arrives, so an enable in the same
    /// drain pass cannot revive anything computed under the old setting. The epoch only moves
    /// forward and never consults the clock, so same-millisecond edits and clock steps keep
    /// their order.
    pub fn live_off(&mut self) {
        self.live_epoch = self.live_epoch.wrapping_add(1);
        let edits = self.awaited.len();
        self.awaited.clear();
        let notes = self.pending.len();
        self.pending.clear();
        if edits > 0 {
            self.push_log(format!("syntax-note: edits dropped live_off={edits}"));
        }
        if notes > 0 {
            self.push_log(format!("syntax-note: notes dropped live_off={notes}"));
        }
    }

    /// Awaited direct edits the worker still holds for a capture (test seam).
    #[doc(hidden)]
    pub fn held_edits(&self) -> usize {
        self.awaited.len()
    }

    /// Jobs handed to the worker so far (test seam).
    #[doc(hidden)]
    pub fn dispatched_jobs(&self) -> u64 {
        self.dispatched
    }

    /// Pumps finished worker results and returns how many wait for the broadcast (test seam).
    #[doc(hidden)]
    pub fn pending_notes(&mut self) -> usize {
        self.pump();
        self.pending.len()
    }

    /// Drops awaited edits and pending notes for roots outside `allowed`.
    ///
    /// The daemon re-reads the card and capture gates every pass and passes that set here, so a
    /// note or edit built for a root whose consent ended cannot survive to a later broadcast.
    /// Only counts are logged; a root never enters the protocol.
    fn forget_disallowed(&mut self, allowed: &BTreeSet<String>) -> usize {
        if self.awaited.is_empty() && self.pending.is_empty() {
            return 0;
        }
        let allowed: HashSet<String> = allowed
            .iter()
            .map(|root| canonical_path(root, cfg!(windows)))
            .collect();
        let awaited = self.awaited.len();
        self.awaited.retain(|root, _| allowed.contains(root));
        let edits = awaited - self.awaited.len();
        if edits > 0 {
            self.push_log(format!("syntax-note: edits dropped not_allowed={edits}"));
        }
        let pending = self.pending.len();
        self.pending.retain(|queued| allowed.contains(&queued.root));
        let notes = pending - self.pending.len();
        if notes > 0 {
            self.push_log(format!("syntax-note: notes dropped not_allowed={notes}"));
        }
        edits + notes
    }

    /// Logs the round trip the desk reported for a note this worker emitted, and records what the
    /// desk actually drew in the exposure log.
    ///
    /// A rendered ack keeps the latency line and appends a `shown` line for the concepts the desk
    /// reports, narrowed to the concepts this worker emitted. A reveal is accepted only for a
    /// remembered note whose render actually drew the asked recall concept, and only once. A
    /// closed ack appends a `closed` line from the remembered render evidence, or nothing when
    /// the desk never rendered the note. Acks for notes this worker never emitted are ignored.
    pub fn on_ack(&mut self, ack: &ClientMsg, pack_of: &dyn Fn(u8) -> Option<String>, now_ms: u64) {
        let ClientMsg::SyntaxNoteAck {
            note_id,
            event,
            at_ms,
            live,
            concepts,
            mode,
        } = ack
        else {
            return;
        };
        self.remembered.retain(|remembered| {
            now_ms.saturating_sub(remembered.times.emitted_ms) <= ACK_MEMORY_MS
        });
        let Some(index) = self
            .remembered
            .iter()
            .position(|remembered| &remembered.note_id == note_id)
        else {
            return;
        };
        let times = self.remembered[index].times;
        let id = one_line(note_id);
        match event {
            NoteEvent::Rendered => {
                // A desk that explains only part of the note reports the concepts it drew;
                // charge those and nothing else. An older desk omits the field and keeps the
                // whole-note behavior.
                let drawn_keys: Vec<DayKey> = self.remembered[index]
                    .concepts
                    .iter()
                    .filter(|key| concepts.as_ref().is_none_or(|drawn| drawn.contains(&key.0)))
                    .cloned()
                    .collect();
                // Charge the day the frame actually happened, the same timestamp the log
                // stores. Receipt can land after midnight, and a late older observation must
                // not move the charge backwards.
                let day = *at_ms / DAY_MS;
                for key in &drawn_keys {
                    let charged = self.days.entry(key.clone()).or_insert(day);
                    *charged = (*charged).max(day);
                }
                let mut drawn: Vec<u8> = Vec::with_capacity(drawn_keys.len());
                for key in &drawn_keys {
                    if !drawn.contains(&key.0) {
                        drawn.push(key.0);
                    }
                }
                // A recall presentation exists only when the frame drew the concept it asked
                // about. A contradictory or partial claim is an explain frame, and the undrawn
                // concept must not stay reveal-eligible.
                let recall = self.remembered[index]
                    .recall
                    .filter(|concept| *mode == NoteMode::Recall && drawn.contains(concept));
                let effective_mode = if recall.is_some() {
                    NoteMode::Recall
                } else {
                    NoteMode::Explain
                };
                self.remembered[index].recall = recall;
                if drawn.is_empty() {
                    // No frame evidence: nothing was presented to record, and follow-ups must
                    // not invent a presentation.
                    self.remembered[index].rendered = None;
                } else {
                    self.record_exposure(
                        ExposureKind::Shown,
                        *at_ms,
                        effective_mode,
                        &drawn,
                        pack_of,
                    );
                    self.remembered[index].rendered = Some(RenderedPresentation {
                        drawn,
                        mode: effective_mode,
                        recall,
                    });
                }
                self.push_log(format!(
                    "syntax-note: id={id} edit_to_emit_ms={} edit_to_render_ms={} live={live}",
                    times.emitted_ms.saturating_sub(times.edit_ms),
                    at_ms.saturating_sub(times.edit_ms)
                ));
            }
            NoteEvent::AnswerRevealed => {
                let Some(recall) = self.remembered[index]
                    .rendered
                    .as_ref()
                    .filter(|rendered| rendered.mode == NoteMode::Recall)
                    .and_then(|rendered| rendered.recall)
                else {
                    return;
                };
                if self.remembered[index].revealed {
                    return;
                }
                self.remembered[index].revealed = true;
                self.record_exposure(
                    ExposureKind::Revealed,
                    *at_ms,
                    NoteMode::Recall,
                    &[recall],
                    pack_of,
                );
            }
            NoteEvent::Closed => {
                if let Some(rendered) = self.remembered[index].rendered.clone() {
                    self.record_exposure(
                        ExposureKind::Closed,
                        *at_ms,
                        rendered.mode,
                        &rendered.drawn,
                        pack_of,
                    );
                }
                self.push_log(format!(
                    "syntax-note: id={id} closed edit_to_close_ms={} live={live}",
                    at_ms.saturating_sub(times.edit_ms)
                ));
            }
        }
    }

    /// Appends one exposure line, or discloses why it could not be written.
    ///
    /// A line's pack is the served label of its first concept; when that is unknown the line is
    /// skipped rather than guessed. A write error is fail-open: notes keep flowing.
    fn record_exposure(
        &mut self,
        kind: ExposureKind,
        ts: u64,
        mode: NoteMode,
        concepts: &[u8],
        pack_of: &dyn Fn(u8) -> Option<String>,
    ) {
        let Some(first) = concepts.first() else {
            self.push_log("syntax-exposure: line skipped concepts_empty".to_string());
            return;
        };
        let Some(pack) = pack_of(*first) else {
            self.push_log(format!(
                "syntax-exposure: line skipped pack_unknown concept={first}"
            ));
            return;
        };
        let line = ExposureLine {
            v: exposure::EXPOSURE_VERSION,
            ts,
            kind,
            mode,
            pack,
            concepts: concepts.to_vec(),
        };
        if let Err(error) = self.exposure.record(&line) {
            self.push_log(format!("syntax-exposure: {error}"));
        }
    }

    /// The first concept whose recall question should be asked, in note order.
    ///
    /// The installed pack must carry the question, and the concept's latest `shown` line must be
    /// old enough and never in the future.
    fn recall_concept(&self, note: &SyntaxNote, covered: PackCoverage, now_ms: u64) -> Option<u8> {
        note.notes.iter().map(|note| note.concept).find(|&concept| {
            covered.has_recall(concept)
                && self.exposure.last_shown(concept).is_some_and(|shown| {
                    shown <= now_ms && now_ms.saturating_sub(shown) >= RECALL_AFTER_MS
                })
        })
    }

    /// Drains the lines this worker wants logged.
    pub fn drain_log(&mut self) -> Vec<String> {
        self.pump();
        self.log.drain(..).collect()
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
                WorkerMsg::Note {
                    root,
                    note,
                    live_epoch,
                } => {
                    if self.pending.len() >= MAX_PENDING {
                        self.pending.pop_front();
                        self.push_log("syntax-note: note dropped unsent".to_string());
                    }
                    self.pending.push_back(QueuedNote {
                        root,
                        note,
                        live_epoch,
                    });
                }
                WorkerMsg::Log(line) => self.push_log(line),
            }
        }
    }

    fn remember(&mut self, emitted: &SyntaxNote) {
        if self.remembered.len() >= MAX_REMEMBERED {
            self.remembered.pop_front();
        }
        let concepts: Vec<DayKey> = emitted
            .notes
            .iter()
            .map(|note| note_day_key(note, &emitted.line))
            .collect();
        self.remembered.push_back(Remembered {
            note_id: emitted.note_id.clone(),
            times: NoteTimes {
                edit_ms: emitted.edit_ms,
                emitted_ms: emitted.emitted_ms,
            },
            concepts,
            recall: emitted.recall,
            rendered: None,
            revealed: false,
        });
    }

    fn push_log(&mut self, line: String) {
        if self.log.len() >= MAX_LOG_LINES {
            self.log.pop_front();
        }
        self.log.push_back(line);
    }

    /// Drops awaited edits no receipt can cover any more and says so.
    fn expire_awaited(&mut self, now_ms: u64) {
        let mut expired = Vec::new();
        for (root, edit) in &self.awaited {
            if now_ms > edit.post_ms.saturating_add(EDIT_TTL_MS) {
                expired.push(root.clone());
            }
        }
        for root in expired {
            if let Some(edit) = self.awaited.remove(&root) {
                self.push_log(format!(
                    "syntax-note: edit expired root={}",
                    one_line(&edit.root)
                ));
            }
        }
    }
}

fn worker_loop(
    rocky_home: PathBuf,
    jobs: Receiver<Job>,
    results: Sender<WorkerMsg>,
    gate: Option<Arc<TestGate>>,
    budget_ms: u64,
    relation_budget_ms: u64,
) {
    let mut stores: HashMap<String, RootStore> = HashMap::new();
    let mut served = ServedMemory::default();
    let mut tick = 0u64;
    loop {
        if let Some(gate) = gate.as_ref() {
            gate.wait_open();
        }
        let Ok(job) = jobs.recv() else {
            return;
        };
        tick = tick.saturating_add(1);
        if !stores.contains_key(&job.root)
            && stores.len() >= MAX_ROOT_STORES
            && let Some(lru) = stores
                .iter()
                .min_by_key(|(_, store)| store.last_used)
                .map(|(key, _)| key.clone())
        {
            // Only the read cache goes: served memory is shared, so a rebuilt reader cannot
            // repeat a note.
            stores.remove(&lru);
        }
        let store_dir = listening_store_dir(&rocky_home, &repo_id(&job.root, cfg!(windows)));
        let store = stores
            .entry(job.root.clone())
            .or_insert_with(|| RootStore::new(store_dir));
        store.last_used = tick;
        let contained = panic::catch_unwind(AssertUnwindSafe(|| {
            run_job(
                store,
                &job,
                &results,
                &mut served,
                budget_ms,
                relation_budget_ms,
            );
        }));
        if contained.is_err() {
            // The daemon panic hook names this thread and logs the targeted line; containing
            // the unwind keeps the worker alive for the next job, and a rebuilt reader recovers
            // anything a half-finished job had already consumed.
            stores.remove(&job.root);
        }
    }
}

/// Turns one job into notes for the captured versions of the edit target.
fn run_job(
    store: &mut RootStore,
    job: &Job,
    results: &Sender<WorkerMsg>,
    served: &mut ServedMemory,
    budget_ms: u64,
    relation_budget_ms: u64,
) {
    let started = Instant::now();
    let budget = Duration::from_millis(budget_ms);
    // The relation phase runs inside the job but must never abandon it. Only the concept phase
    // is charged against `budget`; the relation time is subtracted back out at every checkpoint.
    let mut relation_time = Duration::ZERO;

    // Check the dispatch-time coverage before opening the store. Service checks current
    // coverage again before sending the result.
    if !job.covered.covers(lang_for_path(&job.file_rel)) {
        return;
    }

    #[cfg(test)]
    if job.file_rel == PANIC_TARGET {
        send_log(results, "syntax-note: test panic armed");
        panic!("syntax note test panic");
    }

    let Some(tail_cut) = store.refresh(&job.root, served) else {
        send_log(
            results,
            &format!("syntax-note: store unreadable root={}", one_line(&job.root)),
        );
        return;
    };
    if tail_cut {
        send_log(
            results,
            &format!("syntax-note: store tail cut root={}", one_line(&job.root)),
        );
    }
    let trimmed = served.prune(job.capture_ms);
    if trimmed > 0 {
        send_log(
            results,
            &format!("syntax-note: dedupe trimmed entries={trimmed}"),
        );
    }

    // The window opens at the observed tool start, so content written between the pre and post
    // boundary still qualifies, and it never re-serves a triple this root already served.
    let target = normalize_rel_key(&job.file_rel);
    let candidates = store.window_versions(&job.root, &target, job.pre_ms, job.at_ms, served);
    // One note id is `card:file:timestamp`; two versions with the same timestamp in one job
    // would share it. Keep the first; the served-memory entry for that timestamp covers the rest.
    let mut seen_ts = HashSet::new();
    let candidates: Vec<Version> = candidates
        .into_iter()
        .filter(|version| seen_ts.insert(version.ts))
        .collect();
    let evicted = store.trim_cache();
    if evicted > 0 {
        send_log(
            results,
            &format!(
                "syntax-note: coverage lost versions={evicted} root={}",
                one_line(&job.root)
            ),
        );
    }
    if started.elapsed().saturating_sub(relation_time) >= budget {
        send_log(results, &abandoned(job, budget_ms));
        return;
    }

    let mut pending = Vec::new();
    let covered = |lang| job.covered.covers(lang);
    let skip = |concept: u8, text: &str| {
        !job.covered.covers_concept(concept) || job.shown_today.contains(&day_key(concept, text))
    };
    for version in candidates {
        if started.elapsed().saturating_sub(relation_time) >= budget {
            send_log(results, &abandoned(job, budget_ms));
            return;
        }
        // An unknown baseline can never be diffed, so reject it before opening the after
        // object: no read and no misleading missing/too-large line for a file that has no note.
        if matches!(version.before(), Before::Unknown) {
            continue;
        }
        let Some(after) = object_text(store, &version, results) else {
            continue;
        };
        let Some(before) = before_text(store, &version, results) else {
            continue;
        };
        if started.elapsed().saturating_sub(relation_time) >= budget {
            send_log(results, &abandoned(job, budget_ms));
            return;
        }
        // The note's spans are relative to the CRLF-normalized after-file, so the relation
        // phase reads exactly the text the concept phase indexed.
        let after = after.replace("\r\n", "\n");
        let Some(live) = first_live_line(&version.file_rel, &before, &after, &covered, &skip)
        else {
            continue;
        };
        let relation_started = Instant::now();
        let relations = line_relations(
            job,
            &version.file_rel,
            &after,
            &live,
            results,
            relation_budget_ms,
        );
        relation_time = relation_time.saturating_add(relation_started.elapsed());
        pending.push(PendingNote {
            file: target.clone(),
            ts: version.ts,
            note: SyntaxNote {
                note_id: format!("{}:{}:{}", job.card_id, version.file_rel, version.ts),
                key: job.key.clone(),
                card_id: job.card_id.clone(),
                file_rel: version.file_rel.clone(),
                edit_ms: job.post_ms,
                // Stamped by `service` when the daemon actually drains it.
                emitted_ms: 0,
                line_no: live.line_no,
                line: live.text,
                notes: live.notes,
                // Set by `service` when the daemon drains it, from the installed pack and log.
                recall: None,
                relations,
            },
        });
    }

    // A job that ran out of budget is abandoned whole: it logs, emits nothing, and consumes
    // nothing, so a later overlapping capture can still serve these versions.
    if started.elapsed().saturating_sub(relation_time) >= budget {
        send_log(results, &abandoned(job, budget_ms));
        return;
    }
    let mut trimmed = 0usize;
    for pending in pending {
        let _ = results.send(WorkerMsg::Note {
            root: job.root.clone(),
            note: pending.note,
            live_epoch: job.live_epoch,
        });
        trimmed = trimmed.saturating_add(served.mark(&job.root, &pending.file, pending.ts));
    }
    if trimmed > 0 {
        send_log(
            results,
            &format!("syntax-note: dedupe trimmed entries={trimmed}"),
        );
    }
}

/// Resolves the paths the kept path concepts on one live line name.
///
/// The relation phase has its own deadline, so it never abandons the job: a stopped analysis
/// still returns `Partial` relations and the note still goes out. Only a Rust line with at least
/// one kept path concept is resolved; a reader that cannot be built leaves the note without
/// relations and discloses it once.
fn line_relations(
    job: &Job,
    file_rel: &str,
    source: &str,
    live: &LiveLine,
    results: &Sender<WorkerMsg>,
    relation_budget_ms: u64,
) -> Vec<SyntaxRelation> {
    if lang_for_path(file_rel) != Lang::Rust
        || !live.notes.iter().any(|note| is_path_concept(note.concept))
    {
        return Vec::new();
    }
    let Some(mut reader) = RepoReader::new(Path::new(&job.root)) else {
        send_log(
            results,
            &format!(
                "syntax-note: relations skipped reader_unavailable root={}",
                one_line(&job.root)
            ),
        );
        return Vec::new();
    };
    let targets: Vec<Range<usize>> = live
        .notes
        .iter()
        .filter(|note| is_path_concept(note.concept))
        .map(|note| {
            let start = live.source_range.start + note.span[0] as usize;
            let end = live.source_range.start + note.span[1] as usize;
            start..end
        })
        .collect();
    rust_relations(
        file_rel,
        source,
        &targets,
        live.source_range.start,
        &mut reader,
        Instant::now() + Duration::from_millis(relation_budget_ms),
    )
}

/// Reads the before-content for one version, logging why no note can be built.
///
/// `Absent` is a file the capture saw created, so its before-content is empty. `Unknown` may
/// not claim what changed, so it yields no note and no log. A known object that is missing or
/// too large gets one bounded line, like a missing post-edit object.
fn before_text(
    store: &RootStore,
    version: &Version,
    results: &Sender<WorkerMsg>,
) -> Option<String> {
    let prev = match version.before() {
        Before::Known(prev) => prev,
        Before::Absent => return Some(String::new()),
        Before::Unknown => return None,
    };
    match read_object(&store.store_dir, &prev) {
        ObjectRead::Text(text) => Some(text),
        ObjectRead::Missing => {
            send_log(
                results,
                &format!(
                    "syntax-note: before object missing file={} version_ts={}",
                    one_line(&version.file_rel),
                    version.ts
                ),
            );
            None
        }
        ObjectRead::TooLarge => {
            send_log(
                results,
                &format!(
                    "syntax-note: before object too large file={} version_ts={}",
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
                    "syntax-note: before object invalid file={} version_ts={}",
                    one_line(&version.file_rel),
                    version.ts
                ),
            );
            None
        }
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

fn abandoned(job: &Job, budget_ms: u64) -> String {
    format!(
        "syntax-note: job abandoned budget_ms={budget_ms} root={} file={}",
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
