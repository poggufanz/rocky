//! Read-only Listening store reader and worker-backed change card engine.

pub mod attempts;
pub mod attribute;
pub mod detail;
mod evidence;
pub mod query;
pub mod sequence;
pub mod storage;
pub mod store;
pub mod transcript;
pub mod windows;

use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};
use std::fs;
use std::ops::RangeInclusive;
use std::panic::{self, AssertUnwindSafe};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, mpsc};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use rocky_proto::cards::Card;
use rocky_proto::hook::HookEvent;
use rocky_proto::paths::{canonical_path, listening_store_dir, repo_id};
use rocky_proto::pipe::{AgentKey, CaptureHealth, CaptureState, Gap, RepoInfo};
use rocky_proto::syntax::SyntaxNote;
use sha2::{Digest, Sha256};

use crate::capture::CaptureResult;
use crate::cards::attribute::{
    BuildInput, QUOTE_MAX_CHARS, build_card, compute_window_end, matching_capture, select_prompt,
};
use crate::cards::evidence::{BashScope, Overlap, OwnedEvidence, TurnEvidence, WindowChange};
use crate::cards::storage::{Publication, PublicationMode};
use crate::cards::store::{ObjectRead, StoreReader, Version, read_object};
use crate::cards::transcript::{Quote, TranscriptRead, read_quotes, validate_transcript_path};
use crate::cards::windows::{
    PromptIn, REVISION_WINDOW_MS, ToolKind, Tracker, TrackerSignal, Turn, TurnId,
};
use crate::spool::IngestOutput;
use crate::syntax_notes::EditSeen;

const CAPTURE_WAIT_MS: u64 = 4_000;
const STORE_RETRY_DELAY_MS: u64 = 1_000;
pub(crate) const WINDOW_CAP_MS: u64 = 30_000;
const MAX_CACHED_VERSIONS: usize = 20_000;
const MAX_CACHED_RESULTS_PER_ROOT: usize = 256;

/// Thread-name prefix shared with the daemon panic hook to contain card worker panics.
pub const CARD_WORKER_THREAD_PREFIX: &str = "rocky-card-worker-";

/// Request from [`Engine::on_ingest`] asking the daemon loop to flush capture for one root.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FlushRequest {
    pub root: String,
    pub post_ms: u64,
    pub agent: AgentKey,
    pub started_ms: u64,
    /// The direct edit this flush covers, when the tracker named one. Command flushes and
    /// turn-close catch-ups leave it `None`, so they reach capture exactly as before.
    pub edit: Option<EditSeen>,
}

/// Snapshot of daemon settings and capture state consumed by [`Engine::poll`].
#[derive(Debug, Clone, Default)]
pub struct EngineCtx {
    pub cards: bool,
    pub owned_roots: BTreeSet<String>,
    pub capture: Vec<CaptureHealth>,
    pub gaps: Vec<Gap>,
    pub config_dirs: Vec<PathBuf>,
}

type BuildHook = Arc<dyn Fn(&BuildInput) + Send + Sync>;
/// Test hook run inside the publish gate, after the prompt is taken and before the send.
type PublishHook = Arc<dyn Fn() + Send + Sync>;
/// Prompt owned by one build job; the engine can clear it while the job is queued or running.
type PromptSlot = Arc<Mutex<Option<PromptIn>>>;

fn lock_slot(slot: &PromptSlot) -> std::sync::MutexGuard<'_, Option<PromptIn>> {
    slot.lock().unwrap_or_else(|p| p.into_inner())
}

struct PendingBuild {
    deadline_ms: u64,
}

struct EvidenceChange {
    ingest_ms: u64,
    source: TurnId,
    windows: Vec<WindowChange>,
}

struct TurnBuildState {
    published: Option<Card>,
    target_seen: bool,
    in_flight: bool,
    dirty: bool,
    ended_ms: Option<u64>,
    capture_root: Option<String>,
    bash_scope: Option<BashScope>,
    store_retry_at_ms: Option<u64>,
}

impl TurnBuildState {
    fn can_revise(&self, now_ms: u64) -> bool {
        self.ended_ms
            .is_some_and(|ended| now_ms < ended.saturating_add(REVISION_WINDOW_MS))
    }

    fn can_dispatch(&self, now_ms: u64) -> bool {
        !self.in_flight
            && self
                .store_retry_at_ms
                .is_none_or(|at| at <= now_ms && self.can_revise(now_ms))
    }
}

#[derive(Default)]
struct VersionsRead {
    versions: Vec<Version>,
    store_error: bool,
    tail_cut: bool,
}

struct CachedStore {
    reader: StoreReader,
    versions: Vec<Version>,
    tail_cut_through_ms: Option<u64>,
}

impl CachedStore {
    fn new(store_dir: PathBuf) -> Self {
        Self {
            reader: StoreReader::new(store_dir),
            versions: Vec::new(),
            tail_cut_through_ms: None,
        }
    }

    fn extend_versions_deduped(&mut self, newly_read: Vec<crate::cards::store::Version>) {
        if newly_read.is_empty() {
            return;
        }
        let mut seen: HashSet<(u64, String, Option<String>, bool)> = self
            .versions
            .iter()
            .map(|v| (v.ts, v.file_rel.clone(), v.sha.clone(), v.deleted))
            .collect();
        for v in newly_read {
            let key = (v.ts, v.file_rel.clone(), v.sha.clone(), v.deleted);
            if seen.insert(key) {
                self.versions.push(v);
            }
        }
    }

    fn versions_in_range(
        &mut self,
        from_ms: u64,
        through_ms: u64,
        retain_from_ms: u64,
    ) -> VersionsRead {
        let reader_tail_cut = match self.reader.versions_since_with_restart(0) {
            Ok(batch) => {
                if batch.restarted {
                    self.versions.clear();
                    self.tail_cut_through_ms = None;
                }
                if batch.tail_cut {
                    let cut_frontier = batch.versions.iter().map(|v| v.ts).max().unwrap_or(from_ms);
                    self.tail_cut_through_ms = Some(
                        self.tail_cut_through_ms
                            .map_or(cut_frontier, |prev| prev.max(cut_frontier)),
                    );
                }
                self.extend_versions_deduped(batch.versions);
                batch.tail_cut
            }
            Err(_) => {
                return VersionsRead {
                    versions: Vec::new(),
                    store_error: true,
                    tail_cut: false,
                };
            }
        };
        if retain_from_ms > 0 {
            self.versions.retain(|v| v.ts >= retain_from_ms);
        }
        if self.versions.len() > MAX_CACHED_VERSIONS {
            let drain = self.versions.len() - MAX_CACHED_VERSIONS;
            if let Some(evicted_max) = self.versions[..drain].iter().map(|v| v.ts).max() {
                self.tail_cut_through_ms = Some(
                    self.tail_cut_through_ms
                        .map_or(evicted_max, |prev| prev.max(evicted_max)),
                );
            }
            self.versions.drain(..drain);
        }
        let tail_cut =
            reader_tail_cut || self.tail_cut_through_ms.is_some_and(|cut| from_ms <= cut);
        let versions = self
            .versions
            .iter()
            .filter(|v| v.ts >= from_ms && v.ts <= through_ms)
            .cloned()
            .collect();
        VersionsRead {
            versions,
            store_error: false,
            tail_cut,
        }
    }
}

struct BuildJob {
    generation: u64,
    prompt: PromptSlot,
    had_prompt: bool,
    turn_id: TurnId,
    turn: Turn,
    card_id: String,
    rev: u32,
    session_root: Option<String>,
    recorded: bool,
    store_dir: Option<PathBuf>,
    results: Vec<CaptureResult>,
    other_bash: Vec<RangeInclusive<u64>>,
    other_edits: Vec<(String, u64, u64)>,
    gaps: Vec<(u64, u64)>,
    capture_state: Option<CaptureState>,
    user_home: Option<PathBuf>,
    config_dirs: Vec<PathBuf>,
    parent_card_id: Option<String>,
    versions_through_ms: u64,
    retain_versions_from_ms: u64,
}

struct BuildDone {
    generation: u64,
    turn_id: TurnId,
    card: Option<Card>,
    retry_store: bool,
}

pub(crate) const WORKER_DROP_TIMEOUT: Duration = Duration::from_secs(2);

pub(crate) struct WorkerExitGuard {
    state: Arc<(Mutex<usize>, Condvar)>,
    finished: Arc<AtomicBool>,
}

impl WorkerExitGuard {
    pub(crate) fn finished_flag(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.finished)
    }
}

impl Drop for WorkerExitGuard {
    fn drop(&mut self) {
        self.finished.store(true, Ordering::Release);
        let (lock, cvar) = &*self.state;
        let mut active = lock.lock().unwrap_or_else(|p| p.into_inner());
        *active = active.saturating_sub(1);
        cvar.notify_all();
    }
}

pub(crate) struct BoundedWorkers {
    state: Arc<(Mutex<usize>, Condvar)>,
    handles: Vec<(JoinHandle<()>, Arc<AtomicBool>)>,
}

impl BoundedWorkers {
    pub(crate) fn new() -> Self {
        Self {
            state: Arc::new((Mutex::new(0), Condvar::new())),
            handles: Vec::new(),
        }
    }

    pub(crate) fn prepare_spawn(&self) -> WorkerExitGuard {
        let (lock, _) = &*self.state;
        let mut active = lock.lock().unwrap_or_else(|p| p.into_inner());
        *active += 1;
        WorkerExitGuard {
            state: Arc::clone(&self.state),
            finished: Arc::new(AtomicBool::new(false)),
        }
    }

    pub(crate) fn push(&mut self, handle: JoinHandle<()>, finished: Arc<AtomicBool>) {
        self.handles.push((handle, finished));
    }

    pub(crate) fn join_bounded(&mut self, timeout: Duration) {
        if self.handles.is_empty() {
            return;
        }
        let (lock, cvar) = &*self.state;
        let deadline = Instant::now() + timeout;
        let mut active = lock.lock().unwrap_or_else(|p| p.into_inner());
        while *active > 0 {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                break;
            }
            let (next, res) = cvar
                .wait_timeout(active, left)
                .unwrap_or_else(|p| p.into_inner());
            active = next;
            if res.timed_out() {
                break;
            }
        }
        drop(active);

        for (handle, finished) in self.handles.drain(..) {
            if finished.load(Ordering::Acquire) {
                let _ = handle.join();
            }
        }
    }
}

struct WorkerPool {
    workers: usize,
    job_tx: Option<mpsc::Sender<BuildJob>>,
    job_rx: Option<Arc<Mutex<mpsc::Receiver<BuildJob>>>>,
    res_tx: Option<mpsc::Sender<BuildDone>>,
    res_rx: mpsc::Receiver<BuildDone>,
    stores: Arc<Mutex<HashMap<PathBuf, Arc<Mutex<CachedStore>>>>>,
    hook: Option<BuildHook>,
    publish_hook: Option<PublishHook>,
    generation: Arc<AtomicU64>,
    /// Publish gate: a worker holds it from its generation check through the result send,
    /// and a disable holds it from the generation bump through the result drain.
    gate: Arc<Mutex<()>>,
    /// Prompt-bearing results sent but not yet received (test seam).
    queued_prompts: Arc<AtomicUsize>,
    outstanding: usize,
    stale_cards: usize,
    pool_workers: BoundedWorkers,
    panics: Arc<AtomicU64>,
}

impl WorkerPool {
    fn new(workers: usize, hook: Option<BuildHook>, publish_hook: Option<PublishHook>) -> Self {
        let count = workers.clamp(1, 4);
        let (job_tx, job_rx) = mpsc::channel::<BuildJob>();
        let (res_tx, res_rx) = mpsc::channel::<BuildDone>();
        Self {
            workers: count,
            job_tx: Some(job_tx),
            job_rx: Some(Arc::new(Mutex::new(job_rx))),
            res_tx: Some(res_tx),
            res_rx,
            stores: Arc::new(Mutex::new(HashMap::new())),
            hook,
            publish_hook,
            generation: Arc::new(AtomicU64::new(0)),
            gate: Arc::new(Mutex::new(())),
            queued_prompts: Arc::new(AtomicUsize::new(0)),
            outstanding: 0,
            stale_cards: 0,
            pool_workers: BoundedWorkers::new(),
            panics: Arc::new(AtomicU64::new(0)),
        }
    }

    fn ensure_started(&mut self) {
        let (Some(job_rx), Some(res_tx)) = (self.job_rx.take(), self.res_tx.take()) else {
            return;
        };
        for idx in 0..self.workers {
            let rx = Arc::clone(&job_rx);
            let stores_ref = Arc::clone(&self.stores);
            let panics_ref = Arc::clone(&self.panics);
            let hook_ref = self.hook.clone();
            let publish = Publisher {
                tx: res_tx.clone(),
                generation: Arc::clone(&self.generation),
                gate: Arc::clone(&self.gate),
                queued_prompts: Arc::clone(&self.queued_prompts),
                hook: self.publish_hook.clone(),
            };
            let exit_guard = self.pool_workers.prepare_spawn();
            let finished = exit_guard.finished_flag();
            let name = format!("{CARD_WORKER_THREAD_PREFIX}{idx}");
            let handle = thread::Builder::new()
                .name(name)
                .spawn(move || {
                    let _exit_guard = exit_guard;
                    worker_loop(rx, stores_ref, panics_ref, hook_ref, publish);
                })
                .expect("spawn card worker thread");
            self.pool_workers.push(handle, finished);
        }
    }

    fn submit(&mut self, job: BuildJob) {
        self.ensure_started();
        self.outstanding += 1;
        if let Some(tx) = &self.job_tx {
            let _ = tx.send(job);
        }
    }

    fn try_recv(&mut self) -> Option<BuildDone> {
        let done = self.res_rx.try_recv().ok()?;
        self.outstanding = self.outstanding.saturating_sub(1);
        if done.card.as_ref().is_some_and(|c| !c.prompt.is_empty()) {
            self.queued_prompts.fetch_sub(1, Ordering::AcqRel);
        }
        if done.card.is_some() && done.generation != self.generation.load(Ordering::Acquire) {
            self.stale_cards += 1;
        }
        Some(done)
    }
}

impl Drop for WorkerPool {
    fn drop(&mut self) {
        self.job_tx.take();
        self.res_tx.take();
        self.pool_workers.join_bounded(WORKER_DROP_TIMEOUT);
    }
}

/// Asynchronous worker-backed change card engine fed by spool ingest and capture results.
pub struct Engine {
    home: PathBuf,
    /// OS user home used only to shorten paths outside the repo to `~/`; `None` keeps them absolute.
    user_home: Option<PathBuf>,
    enabled: bool,
    removed: bool,
    tracker: Tracker,
    repo_cache: HashMap<String, RepoInfo>,
    parent_card_ids: HashMap<TurnId, String>,
    evidence_by_turn: HashMap<TurnId, TurnEvidence>,
    evidence_changes: Vec<EvidenceChange>,
    retired_overlaps: HashMap<TurnId, (String, Vec<Overlap>)>,
    awaited_roots: HashMap<TurnId, HashMap<String, u64>>,
    pending_builds: HashMap<TurnId, PendingBuild>,
    turn_states: HashMap<TurnId, TurnBuildState>,
    expired_turns: HashMap<TurnId, Turn>,
    owned_roots: BTreeSet<String>,
    captures_by_root: HashMap<String, Vec<CaptureResult>>,
    received_captures: Vec<CaptureResult>,
    latest_valid_capture: HashMap<String, u64>,
    prompt_slots: Vec<std::sync::Weak<Mutex<Option<PromptIn>>>>,
    deferred_publications: Vec<BuildDone>,
    pool: WorkerPool,
}

impl Engine {
    /// Creates an engine using `home` (`~/.rocky`) and `workers` worker threads (clamped to `1..=4`).
    pub fn new(home: PathBuf, workers: usize) -> Self {
        Self::with_optional_hooks(home, workers, None, None)
    }

    /// Creates an engine with a worker build hook used by tests to inspect inputs or inject panics.
    #[doc(hidden)]
    pub fn new_with_build_hook(home: PathBuf, workers: usize, hook: BuildHook) -> Self {
        Self::with_optional_hooks(home, workers, Some(hook), None)
    }

    /// Like `new_with_build_hook`, plus a hook run inside the publish gate (tests only).
    #[doc(hidden)]
    pub fn new_with_hooks(
        home: PathBuf,
        workers: usize,
        build_hook: BuildHook,
        publish_hook: PublishHook,
    ) -> Self {
        Self::with_optional_hooks(home, workers, Some(build_hook), Some(publish_hook))
    }

    /// Overrides the OS user home used for `~/` path shortening (tests inject a temp dir or `None`).
    #[must_use]
    pub fn with_user_home(mut self, user_home: Option<PathBuf>) -> Self {
        self.user_home = user_home;
        self
    }

    fn with_optional_hooks(
        home: PathBuf,
        workers: usize,
        hook: Option<BuildHook>,
        publish_hook: Option<PublishHook>,
    ) -> Self {
        Self {
            home,
            user_home: std::env::home_dir(),
            enabled: true,
            removed: false,
            tracker: Tracker::new(),
            repo_cache: HashMap::new(),
            parent_card_ids: HashMap::new(),
            evidence_by_turn: HashMap::new(),
            evidence_changes: Vec::new(),
            retired_overlaps: HashMap::new(),
            awaited_roots: HashMap::new(),
            pending_builds: HashMap::new(),
            turn_states: HashMap::new(),
            expired_turns: HashMap::new(),
            owned_roots: BTreeSet::new(),
            captures_by_root: HashMap::new(),
            received_captures: Vec::new(),
            latest_valid_capture: HashMap::new(),
            prompt_slots: Vec::new(),
            deferred_publications: Vec::new(),
            pool: WorkerPool::new(workers, hook, publish_hook),
        }
    }

    /// Latches card tracking and building off permanently once Remove Rocky starts.
    pub fn set_removed(&mut self) {
        self.removed = true;
        self.enabled = false;
        self.reset_tracking();
        self.captures_by_root.clear();
        self.latest_valid_capture.clear();
    }

    /// Updates whether change card tracking and building are active.
    pub fn set_enabled(&mut self, enabled: bool) {
        if self.removed {
            self.enabled = false;
            return;
        }
        if !enabled {
            self.reset_tracking();
        }
        self.enabled = enabled;
    }

    /// Counts prompts still held by engine tracking, slots and uncollected results (test seam).
    #[doc(hidden)]
    pub fn held_prompt_count(&self) -> usize {
        let tracked = self
            .tracker
            .retained_turns()
            .chain(self.expired_turns.values())
            .filter(|turn| turn.prompt.is_some())
            .count();
        let slots = self
            .prompt_slots
            .iter()
            .filter_map(std::sync::Weak::upgrade)
            .filter(|slot| lock_slot(slot).is_some())
            .count();
        let queued = self.pool.queued_prompts.load(Ordering::Acquire);
        let deferred = self
            .deferred_publications
            .iter()
            .filter(|done| {
                done.card
                    .as_ref()
                    .is_some_and(|card| !card.prompt.is_empty())
            })
            .count();
        tracked + slots + queued + deferred
    }

    /// Counts builds submitted whose result has not been collected (test seam).
    #[doc(hidden)]
    pub fn outstanding_builds(&self) -> usize {
        self.pool.outstanding + self.deferred_publications.len()
    }

    /// Counts old-generation results that carried a card into the result channel (test seam).
    #[doc(hidden)]
    pub fn stale_cards_received(&self) -> usize {
        self.pool.stale_cards
    }

    /// Returns the number of build worker threads configured for this engine.
    pub fn worker_count(&self) -> usize {
        self.pool.workers
    }

    /// Returns the number of currently uncollected worker panics.
    pub fn worker_panics(&self) -> u64 {
        self.pool.panics.load(Ordering::Relaxed)
    }

    /// Atomically takes and resets the accumulated worker panic count.
    pub fn take_worker_panics(&mut self) -> u64 {
        self.pool.panics.swap(0, Ordering::Relaxed)
    }

    /// Processes newly ingested spool events and prompts, returning capture flush requests.
    pub fn on_ingest(
        &mut self,
        out: &IngestOutput,
        repo_of: &mut dyn FnMut(&str) -> RepoInfo,
        now_ms: u64,
    ) -> Vec<FlushRequest> {
        if self.removed || !self.enabled {
            return Vec::new();
        }

        let mut flushes = Vec::new();
        let mut prompts: VecDeque<PromptIn> = out.prompts.iter().cloned().collect();
        let mut touched_turns: HashMap<TurnId, HashSet<usize>> = HashMap::new();

        for (index, (ev, recv_ms)) in out.events.iter().enumerate() {
            let repo = self.resolve_session_repo(ev, repo_of);
            let key = AgentKey {
                session_id: ev.session_id.clone(),
                agent_id: ev.agent_id.clone().unwrap_or_default(),
            };

            let signals = if out.tool_started_turn_events.contains(&index) {
                self.tracker.on_tool_started_turn_event(ev, *recv_ms, &repo)
            } else {
                self.tracker.track_event(ev, *recv_ms, &repo)
            };
            if let Some((tid, idx)) = self.tracker.take_tool_update() {
                touched_turns.entry(tid).or_default().extend(idx);
            }
            if ev.hook_event_name == "SubagentStart" {
                self.record_parent_for_subagent(&key);
            }
            if ev.hook_event_name == "UserPromptSubmit"
                && let Some(pos) = prompts
                    .iter()
                    .position(|p| p.session_id == ev.session_id && p.recv_ms == *recv_ms)
                && let Some(prompt) = prompts.remove(pos)
                && ev.turn_id.as_ref().is_none_or(|id| {
                    self.tracker
                        .open_turn(&key)
                        .is_some_and(|turn| turn.turn_id.as_ref() == Some(id))
                })
            {
                self.tracker.on_prompt(prompt);
            }

            let mut awaited_turns: HashSet<TurnId> = HashSet::new();
            let mut closed_turns: Vec<TurnId> = Vec::new();
            let mut late_turns: Vec<TurnId> = Vec::new();

            for (tid, sig) in signals {
                match sig {
                    TrackerSignal::EditDone {
                        agent,
                        started_ms,
                        root,
                        post_ms,
                        edit,
                    } => {
                        flushes.push(FlushRequest {
                            root: root.clone(),
                            post_ms,
                            agent,
                            started_ms,
                            edit,
                        });
                        self.record_awaited_root(&tid, &root, post_ms);
                        awaited_turns.insert(tid);
                    }
                    TrackerSignal::CommandDone {
                        agent,
                        started_ms,
                        root,
                        post_ms,
                    } => {
                        flushes.push(FlushRequest {
                            root: root.clone(),
                            post_ms,
                            agent,
                            started_ms,
                            edit: None,
                        });
                        self.record_awaited_root(&tid, &root, post_ms);
                        awaited_turns.insert(tid);
                    }
                    TrackerSignal::TurnClosed(_) => {
                        if let Some(turn) = self.tracker.turn_by_id(tid) {
                            if let Some(req) = self.uncovered_command_flush(&tid, turn) {
                                self.record_awaited_root(&tid, &req.root, req.post_ms);
                                flushes.push(req);
                            }
                            closed_turns.push(tid);
                            touched_turns.entry(tid).or_default();
                        }
                    }
                    TrackerSignal::Late { .. } => {
                        late_turns.push(tid);
                        touched_turns.entry(tid).or_default();
                    }
                }
            }

            for tid in closed_turns {
                self.enqueue_closed_turn(&tid, now_ms);
            }
            for tid in late_turns {
                let awaited_this_event = awaited_turns.contains(&tid);
                self.enqueue_late_turn(&tid, now_ms, awaited_this_event);
            }
        }

        for prompt in prompts {
            self.tracker.on_prompt(prompt);
        }

        for (tid, windows) in touched_turns {
            if let Some(turn) = self.tracker.turn_by_id(tid) {
                let changes = self
                    .evidence_by_turn
                    .entry(tid)
                    .or_default()
                    .update(turn, &windows);
                if !changes.is_empty() && !self.turn_states.is_empty() {
                    self.evidence_changes.push(EvidenceChange {
                        ingest_ms: now_ms,
                        source: tid,
                        windows: changes,
                    });
                }
            }
        }

        flushes
    }

    /// Records new reconcile results produced by the capture child.
    pub fn on_capture(&mut self, results: &[CaptureResult]) {
        if !self.removed {
            self.received_captures.extend_from_slice(results);
        }
    }

    /// Whether `note` still belongs to the open turn for its agent.
    ///
    /// A worker job can finish after its turn closed, and the same `AgentKey` can already be
    /// running a newer turn whose card the desk has not seen. The desk would draw the earlier
    /// note on the newer live row, so the daemon broadcasts a note only while the exact card is
    /// still the open turn's identity. A turn with no reserved or native identity is not current.
    pub fn note_is_current(&self, note: &SyntaxNote) -> bool {
        let Some(turn) = self.tracker.open_turn(&note.key) else {
            return false;
        };
        if turn.status != windows::TurnEnd::Open {
            return false;
        }
        match &turn.card_id {
            Some(id) => id == &note.card_id,
            None => turn
                .turn_id
                .as_deref()
                .filter(|id| !id.is_empty())
                .is_some_and(|id| {
                    harness_card_id(&turn.agent.session_id, &turn.agent.agent_id, id)
                        == note.card_id
                }),
        }
    }

    fn record_capture(
        &mut self,
        mut receipt: CaptureResult,
        owned: &BTreeSet<String>,
        now_ms: u64,
    ) {
        if receipt.started_ms == 0 || receipt.at_ms < receipt.started_ms {
            return;
        }
        receipt.root = canonical_path(&receipt.root, cfg!(windows));
        let root = &receipt.root;
        let prior = self.captures_by_root.entry(root.clone()).or_default();
        if prior.contains(&receipt) {
            return;
        }
        let mut wins = HashMap::new();
        let mut changes = Vec::new();
        for (tid, evidence) in &self.evidence_by_turn {
            for window in evidence.windows() {
                let Some(anchor) = window.anchor else {
                    continue;
                };
                if !(anchor..=anchor.saturating_add(WINDOW_CAP_MS)).contains(&receipt.started_ms)
                    || receipt.at_ms > anchor.saturating_add(WINDOW_CAP_MS)
                    || !window.applies_to_root(evidence.root.as_deref(), root, owned)
                {
                    continue;
                }
                let selected = wins.entry(anchor).or_insert_with(|| {
                    matching_capture(anchor, root, prior).is_none_or(|old| {
                        (receipt.started_ms, receipt.at_ms) < (old.started_ms, old.at_ms)
                    })
                });
                if *selected {
                    changes.push((tid, (evidence.root.as_deref(), window)));
                }
            }
        }
        for (tid, state) in &mut self.turn_states {
            if state.dirty || !state.can_revise(now_ms) {
                continue;
            }
            state.dirty = changes.iter().any(|(source, window)| {
                if *source == tid {
                    return window.0 == Some(root.as_str()) && window.1.expects_capture;
                }
                state.bash_scope.as_ref().is_some_and(|scope| {
                    scope.root == *root
                        && scope.project(*window, prior, owned)
                            != scope.project(*window, std::slice::from_ref(&receipt), owned)
                })
            });
        }
        self.latest_valid_capture
            .entry(root.clone())
            .and_modify(|prev| *prev = (*prev).max(receipt.started_ms))
            .or_insert(receipt.started_ms);
        if prior.len() == MAX_CACHED_RESULTS_PER_ROOT {
            prior.remove(0);
        }
        prior.push(receipt);
    }

    /// Collects cards using an in-memory publication history.
    pub fn poll(&mut self, now_ms: u64, ctx: &EngineCtx) -> Vec<Card> {
        self.poll_with_publish(now_ms, ctx, |_, mode, _| match mode {
            PublicationMode::Publish(_) => Publication::Appended,
            PublicationMode::Recover => Publication::Rejected,
        })
    }

    /// Collects completed cards, advances accepted revisions, and dispatches ready builds.
    pub fn poll_with_publish(
        &mut self,
        now_ms: u64,
        ctx: &EngineCtx,
        mut publish: impl FnMut(&Card, PublicationMode<'_>, &mut bool) -> Publication,
    ) -> Vec<Card> {
        let owned = ctx
            .owned_roots
            .iter()
            .map(|r| canonical_path(r, cfg!(windows)))
            .collect();
        self.revise_ownership(&owned, now_ms);
        // Ownership may have changed since the hooks were ingested.
        let changes = std::mem::take(&mut self.evidence_changes);
        self.revise_overlaps(&changes, &owned);
        for receipt in std::mem::take(&mut self.received_captures) {
            self.record_capture(receipt, &owned, now_ms);
        }
        let mut ready_cards = Vec::new();
        let mut deferred = std::mem::take(&mut self.deferred_publications).into_iter();
        while let Some(mut done) = deferred.next().or_else(|| self.pool.try_recv()) {
            if done.generation != self.pool.generation.load(Ordering::Acquire) {
                continue;
            }
            if let Some(state) = self.turn_states.get_mut(&done.turn_id) {
                state.in_flight = false;
                if done.retry_store
                    && state.can_revise(now_ms)
                    && state
                        .capture_root
                        .as_ref()
                        .is_some_and(|root| owned.contains(root))
                {
                    state.dirty = true;
                    state.store_retry_at_ms = Some(now_ms.saturating_add(STORE_RETRY_DELAY_MS));
                }
                // A stale build can establish the last durable revision for its replacement.
                let recover = state.dirty && state.published.is_none();
                if !self.removed
                    && ctx.cards
                    && (!state.dirty || recover)
                    && let Some(mut card) = done.card.take()
                {
                    let next_rev = card.rev;
                    let unchanged = state.published.as_ref().is_some_and(|prior| {
                        card.rev = prior.rev;
                        &card == prior
                    });
                    if !unchanged {
                        card.rev = next_rev;
                        let mode = if recover {
                            PublicationMode::Recover
                        } else {
                            PublicationMode::Publish(state.published.as_ref())
                        };
                        match publish(&card, mode, &mut state.target_seen) {
                            Publication::Appended if !recover => {
                                ready_cards.push(card.clone());
                                state.published = Some(card);
                            }
                            Publication::Current(rev) => {
                                card.rev = rev;
                                state.published = Some(card);
                            }
                            Publication::Pending => {
                                state.in_flight = true;
                                done.card = Some(card);
                                self.deferred_publications.push(done);
                                continue;
                            }
                            Publication::Removed => state.dirty = false,
                            Publication::Appended | Publication::Rejected => {}
                        }
                    }
                }
            }
            if self.tracker.turn_by_id(done.turn_id).is_none() {
                self.drop_idle_turn(&done.turn_id);
            }
        }

        if self.removed {
            self.reset_tracking();
            return Vec::new();
        }
        if !ctx.cards {
            self.set_enabled(false);
            return Vec::new();
        }
        self.enabled = true;

        let ready_ids: Vec<TurnId> = self
            .pending_builds
            .iter()
            .filter_map(|(tid, pending)| {
                if self
                    .turn_states
                    .get(tid)
                    .is_some_and(|s| !s.can_dispatch(now_ms))
                {
                    return None;
                }
                if self.is_pending_ready(tid, pending, &owned, now_ms) {
                    Some(*tid)
                } else {
                    None
                }
            })
            .collect();

        let min_retained_started = self.min_active_started_ms();

        for tid in ready_ids {
            self.pending_builds.remove(&tid);
            if let Some(turn) = self.snapshot_turn(tid) {
                self.dispatch_turn(&tid, turn, ctx, &owned, min_retained_started);
            }
        }

        let dirty_ids: Vec<TurnId> = self
            .turn_states
            .iter()
            .filter(|&(tid, state)| {
                state.dirty && state.can_dispatch(now_ms) && !self.pending_builds.contains_key(tid)
            })
            .map(|(&tid, _)| tid)
            .collect();

        for tid in dirty_ids {
            if let Some(turn) = self.snapshot_turn(tid) {
                self.dispatch_turn(&tid, turn, ctx, &owned, min_retained_started);
            }
        }

        self.expire_old_state(now_ms);
        ready_cards
    }

    fn reset_tracking(&mut self) {
        // Hold the publish gate until every slot and queued result is released, so a
        // worker either published before this point (and is drained below) or sees the
        // new generation and drops its result.
        let gate = Arc::clone(&self.pool.gate);
        let _gate = gate.lock().unwrap_or_else(|p| p.into_inner());
        self.tracker = Tracker::new();
        self.repo_cache.clear();
        self.parent_card_ids.clear();
        self.evidence_by_turn.clear();
        self.evidence_changes.clear();
        self.retired_overlaps.clear();
        self.awaited_roots.clear();
        self.pending_builds.clear();
        self.expired_turns.clear();
        self.owned_roots.clear();
        // Invalidate queued and running builds: their results are discarded and
        // no turn (and so no prompt) stays tracked across an off switch.
        self.pool.generation.fetch_add(1, Ordering::AcqRel);
        self.turn_states.clear();
        self.deferred_publications.clear();
        for slot in self.prompt_slots.drain(..).filter_map(|w| w.upgrade()) {
            lock_slot(&slot).take();
        }
        while self.pool.try_recv().is_some() {}
    }

    /// Seeds a session's cached repository when cards have not seen the session yet.
    pub fn seed_session_repo_if_absent(&mut self, session_id: &str, repo: &RepoInfo) {
        if repo.root.is_none()
            && repo.main_root.is_none()
            && repo.name.is_empty()
            && repo.branch.is_none()
        {
            return;
        }
        self.repo_cache
            .entry(session_id.to_string())
            .or_insert_with(|| repo.clone());
    }

    fn resolve_session_repo(
        &mut self,
        ev: &HookEvent,
        repo_of: &mut dyn FnMut(&str) -> RepoInfo,
    ) -> RepoInfo {
        let cwd = ev.cwd.as_deref().map(str::trim).filter(|s| !s.is_empty());
        let needs_update = match (
            ev.hook_event_name.as_str(),
            self.repo_cache.get(&ev.session_id),
        ) {
            ("SessionStart", _) => cwd.is_some(),
            (_, None) => cwd.is_some(),
            (_, Some(_)) => false,
        };
        if needs_update && let Some(path) = cwd {
            let info = repo_of(path);
            self.repo_cache.insert(ev.session_id.clone(), info.clone());
            return info;
        }
        self.repo_cache
            .get(&ev.session_id)
            .cloned()
            .unwrap_or_else(empty_repo_info)
    }

    fn record_awaited_root(&mut self, tid: &TurnId, root: &str, post_ms: u64) {
        let trimmed = root.trim();
        if trimmed.is_empty() {
            return;
        }
        let canon = canonical_path(trimmed, cfg!(windows));
        let entry = self.awaited_roots.entry(*tid).or_default();
        entry
            .entry(canon)
            .and_modify(|prev| *prev = (*prev).max(post_ms))
            .or_insert(post_ms);
    }

    fn uncovered_command_flush(&self, tid: &TurnId, turn: &Turn) -> Option<FlushRequest> {
        let ended_ms = turn.ended_ms?;
        let root = turn
            .repo
            .root
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())?;
        let latest = turn
            .windows
            .iter()
            .filter(|w| w.kind == ToolKind::Bash)
            .map(|w| w.post_ms.unwrap_or(ended_ms))
            .max()?;
        let canon = canonical_path(root, cfg!(windows));
        let awaited = self
            .awaited_roots
            .get(tid)
            .and_then(|roots| roots.get(&canon));
        awaited
            .is_none_or(|&post_ms| post_ms < latest)
            .then(|| FlushRequest {
                root: root.to_owned(),
                post_ms: ended_ms.max(latest),
                agent: turn.agent.clone(),
                started_ms: turn.started_ms,
                edit: None,
            })
    }

    fn record_parent_for_subagent(&mut self, sub_key: &AgentKey) {
        if sub_key.agent_id.is_empty() {
            return;
        }
        let Some(sub_turn) = self.tracker.open_turn(sub_key) else {
            return;
        };
        let tid = sub_turn.tracking_id;
        if self.parent_card_ids.contains_key(&tid) {
            return;
        }
        let main_key = AgentKey {
            session_id: sub_key.session_id.clone(),
            agent_id: String::new(),
        };
        if let Some(parent) = self.tracker.parent_turn_for(&main_key, sub_turn.started_ms) {
            let parent_id = parent.tracking_id;
            if let Some(parent) = self.tracker.turn_by_id_mut(parent_id) {
                self.parent_card_ids
                    .insert(tid, parent.assign_card_id().to_owned());
            }
        }
    }

    fn enqueue_closed_turn(&mut self, tid: &TurnId, now_ms: u64) {
        let Some(turn) = self.tracker.turn_by_id(*tid) else {
            return;
        };
        let deadline_ms = turn
            .ended_ms
            .unwrap_or(now_ms)
            .saturating_add(CAPTURE_WAIT_MS);
        self.pending_builds
            .insert(*tid, PendingBuild { deadline_ms });
    }

    fn enqueue_late_turn(&mut self, tid: &TurnId, now_ms: u64, awaited_this_event: bool) {
        let Some(turn) = self.tracker.turn_by_id(*tid) else {
            return;
        };
        let mut state = self.turn_states.get_mut(tid);
        if let Some(state) = state.as_deref_mut() {
            state.ended_ms = turn.ended_ms;
        }
        if self.pending_builds.contains_key(tid) {
            return;
        }
        if let Some(state) = state
            && state.in_flight
        {
            state.dirty = true;
            if !awaited_this_event {
                return;
            }
        }
        let deadline_ms = if awaited_this_event {
            now_ms.saturating_add(CAPTURE_WAIT_MS)
        } else {
            now_ms
        };
        self.pending_builds
            .insert(*tid, PendingBuild { deadline_ms });
    }

    fn is_pending_ready(
        &self,
        tid: &TurnId,
        pending: &PendingBuild,
        owned_canon: &BTreeSet<String>,
        now_ms: u64,
    ) -> bool {
        if now_ms >= pending.deadline_ms {
            return true;
        }
        for (canon_root, &post_ms) in self.awaited_roots.get(tid).into_iter().flatten() {
            if !owned_canon.contains(canon_root) {
                continue;
            }
            let satisfied = self
                .latest_valid_capture
                .get(canon_root)
                .is_some_and(|&started_ms| started_ms >= post_ms);
            if !satisfied {
                return false;
            }
        }
        true
    }

    fn min_active_started_ms(&self) -> u64 {
        let tracker_min = self.tracker.min_retained_started_ms();
        let expired_min = self
            .expired_turns
            .values()
            .map(|turn| turn.started_ms)
            .min();
        [tracker_min, expired_min]
            .into_iter()
            .flatten()
            .min()
            .unwrap_or(0)
    }

    fn snapshot_turn(&mut self, id: TurnId) -> Option<Turn> {
        let turn = self
            .tracker
            .turn_by_id_mut(id)
            .or_else(|| self.expired_turns.get_mut(&id))?;
        turn.assign_card_id();
        Some(turn.clone())
    }

    fn dispatch_turn(
        &mut self,
        tid: &TurnId,
        mut turn: Turn,
        ctx: &EngineCtx,
        owned: &BTreeSet<String>,
        retain_versions_from_ms: u64,
    ) {
        let session_root = turn
            .repo
            .root
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);
        let root_canon = session_root
            .as_deref()
            .map(|r| canonical_path(r, cfg!(windows)));
        let recorded = root_canon.as_deref().is_some_and(|r| owned.contains(r));
        let store_dir = if recorded {
            root_canon.as_deref().map(|canon| {
                let rid = repo_id(canon, cfg!(windows));
                listening_store_dir(&self.home, &rid)
            })
        } else {
            None
        };
        let results = root_canon
            .as_deref()
            .and_then(|r| self.captures_by_root.get(r))
            .cloned()
            .unwrap_or_default();
        let capture_state = root_canon.as_deref().and_then(|canon| {
            ctx.capture
                .iter()
                .find(|h| canonical_path(&h.root, cfg!(windows)) == canon)
                .map(|h| h.state)
        });
        let versions_through_ms =
            compute_versions_through_ms(&turn, &results, root_canon.as_deref());
        let bash_scope = recorded
            .then(|| {
                let fallback;
                let evidence = match self.evidence_by_turn.get(tid) {
                    Some(evidence) => evidence,
                    None => {
                        fallback = TurnEvidence::from_turn(&turn);
                        &fallback
                    }
                };
                BashScope::new(evidence, &results)
            })
            .flatten();
        let mut other_bash = Vec::new();
        let mut other_edits = Vec::new();
        if let Some(scope) = &bash_scope {
            let active = self
                .evidence_by_turn
                .iter()
                .filter(|(other, _)| *other != tid)
                .flat_map(|(_, evidence)| {
                    evidence.command_windows().filter_map(|window| {
                        scope.project((evidence.root.as_deref(), window), &results, owned)
                    })
                });
            let retired = self
                .retired_overlaps
                .get(tid)
                .filter(|(root, _)| root == &scope.root)
                .into_iter()
                .flat_map(|(_, overlaps)| overlaps)
                .filter_map(|item| {
                    if item
                        .sibling_root
                        .as_ref()
                        .is_some_and(|root| !owned.contains(root))
                    {
                        return None;
                    }
                    Some(Overlap {
                        range: scope.intersection(item.range.clone())?,
                        path: item.path.clone(),
                        sibling_root: None,
                    })
                });
            for overlap in active.chain(retired) {
                if let Some(path) = overlap.path {
                    other_edits.push((path, *overlap.range.start(), *overlap.range.end()));
                } else {
                    other_bash.push(overlap.range);
                }
            }
        }
        // Direct edits also hide their versions from the outside count.
        if recorded && let Some(root) = root_canon.as_deref() {
            let scope = BashScope::version_range(root, turn.started_ms..=versions_through_ms);
            for (other, evidence) in &self.evidence_by_turn {
                if other == tid {
                    continue;
                }
                for window in evidence.edit_windows() {
                    if let Some(Overlap {
                        range,
                        path: Some(path),
                        ..
                    }) = scope.project((evidence.root.as_deref(), window), &results, owned)
                    {
                        other_edits.push((path, *range.start(), *range.end()));
                    }
                }
            }
        }
        let state = self
            .turn_states
            .entry(*tid)
            .or_insert_with(|| TurnBuildState {
                published: None,
                target_seen: false,
                in_flight: false,
                dirty: false,
                ended_ms: turn.ended_ms,
                capture_root: None,
                bash_scope: None,
                store_retry_at_ms: None,
            });
        state.ended_ms = turn.ended_ms;
        state.capture_root = root_canon;
        state.bash_scope = bash_scope;
        state.in_flight = true;
        state.dirty = false;
        state.target_seen = false;
        state.store_retry_at_ms = None;
        let next_rev = state
            .published
            .as_ref()
            .map_or(1, |card| card.rev.saturating_add(1));
        let parent_card_id = if turn.agent.agent_id.is_empty() {
            None
        } else {
            self.parent_card_ids.get(tid).cloned()
        };
        let cid = turn.assign_card_id().to_owned();
        let gaps: Vec<(u64, u64)> = ctx.gaps.iter().map(|g| (g.from_ms, g.to_ms)).collect();

        let had_prompt = turn.prompt.is_some();
        let prompt: PromptSlot = Arc::new(Mutex::new(turn.prompt.take()));
        self.prompt_slots.retain(|w| w.strong_count() > 0);
        self.prompt_slots.push(Arc::downgrade(&prompt));

        self.pool.submit(BuildJob {
            generation: self.pool.generation.load(Ordering::Acquire),
            prompt,
            had_prompt,
            turn_id: *tid,
            turn,
            card_id: cid,
            rev: next_rev,
            session_root,
            recorded,
            store_dir,
            results,
            other_bash,
            other_edits,
            gaps,
            capture_state,
            user_home: self.user_home.clone(),
            config_dirs: ctx.config_dirs.clone(),
            parent_card_id,
            versions_through_ms,
            retain_versions_from_ms,
        });
    }

    fn revise_overlaps(&mut self, changes: &[EvidenceChange], owned: &BTreeSet<String>) {
        if changes.is_empty() {
            return;
        }
        for (tid, state) in &mut self.turn_states {
            if state.dirty {
                continue;
            }
            if let Some(scope) = &state.bash_scope {
                let results = self
                    .captures_by_root
                    .get(&scope.root)
                    .map_or(&[][..], Vec::as_slice);
                let project = |(root, win): &OwnedEvidence| {
                    scope.project((root.as_deref(), win), results, owned)
                };
                state.dirty = changes.iter().any(|change| {
                    &change.source != tid
                        && state.can_revise(change.ingest_ms)
                        && change.windows.iter().any(|(before, after)| {
                            before.as_ref().and_then(project) != after.as_ref().and_then(project)
                        })
                });
            }
        }
    }

    fn revise_ownership(&mut self, owned: &BTreeSet<String>, now_ms: u64) {
        if &self.owned_roots == owned {
            return;
        }
        let previous = std::mem::replace(&mut self.owned_roots, owned.clone());
        let changed = |root: &str| previous.contains(root) != owned.contains(root);
        for (&tid, state) in &mut self.turn_states {
            if state.capture_root.as_deref().is_some_and(changed)
                && (state.in_flight || state.can_revise(now_ms))
            {
                // A completed worker may still carry results from before revocation.
                state.dirty = true;
                state.store_retry_at_ms = None;
                continue;
            }
            if state.dirty || !state.can_revise(now_ms) {
                continue;
            }
            let Some(scope) = &state.bash_scope else {
                continue;
            };
            let results = self
                .captures_by_root
                .get(&scope.root)
                .map_or(&[][..], Vec::as_slice);
            state.dirty = self.evidence_by_turn.iter().any(|(&source, evidence)| {
                source != tid
                    && evidence
                        .root
                        .as_deref()
                        .is_some_and(|root| root != scope.root && changed(root))
                    && evidence.edit_windows().any(|window| {
                        scope
                            .project_potential((evidence.root.as_deref(), window), results)
                            .is_some()
                    })
            }) || self
                .retired_overlaps
                .get(&tid)
                .is_some_and(|(root, overlaps)| {
                    root == &scope.root
                        && overlaps.iter().any(|overlap| {
                            overlap.sibling_root.as_deref().is_some_and(changed)
                                && scope.intersection(overlap.range.clone()).is_some()
                        })
                });
        }
    }

    fn expire_old_state(&mut self, now_ms: u64) {
        let expired = self.tracker.expire(now_ms);
        if expired.is_empty() {
            return;
        }
        for turn in &expired {
            if let Some(state) = self.turn_states.get_mut(&turn.tracking_id)
                && state.store_retry_at_ms.take().is_some()
            {
                state.dirty = false;
            }
        }
        // A source can expire before a longer overlapping turn reaches its first build.
        let mut targets: HashMap<_, _> = self
            .evidence_by_turn
            .iter()
            .filter_map(|(&tid, evidence)| {
                let needed = self.tracker.turn_by_id(tid).is_some() || self.needs_turn(&tid);
                needed.then_some(())?;
                let cursor = self.tracker.reconcilable_cursor_window(tid);
                Some((tid, BashScope::for_retention(evidence, cursor)?))
            })
            .collect();
        for (&tid, turn) in &self.expired_turns {
            if let Some(scope) = BashScope::for_retention(&TurnEvidence::from_turn(turn), None) {
                targets.insert(tid, scope);
            }
        }
        for turn in expired {
            let tid = turn.tracking_id;
            if let Some(source) = self.evidence_by_turn.remove(&tid) {
                for (target, scope) in &targets {
                    if *target == tid {
                        continue;
                    }
                    let results = self
                        .captures_by_root
                        .get(&scope.root)
                        .map_or(&[][..], Vec::as_slice);
                    let overlaps: Vec<_> = source
                        .windows()
                        .filter_map(|win| {
                            scope.project_potential((source.root.as_deref(), win), results)
                        })
                        .collect();
                    if !overlaps.is_empty() {
                        let (root, existing) = self
                            .retired_overlaps
                            .entry(*target)
                            .or_insert_with(|| (scope.root.clone(), Vec::new()));
                        if *root == scope.root {
                            existing.extend(overlaps);
                        }
                    }
                }
            }
            if self.needs_turn(&tid) {
                self.expired_turns.insert(tid, turn);
            }
            self.drop_idle_turn(&tid);
        }
    }

    fn needs_turn(&self, tid: &TurnId) -> bool {
        self.pending_builds.contains_key(tid)
            || self
                .turn_states
                .get(tid)
                .is_some_and(|state| state.in_flight || state.dirty)
    }

    fn drop_idle_turn(&mut self, tid: &TurnId) {
        if !self.needs_turn(tid) {
            self.parent_card_ids.remove(tid);
            self.awaited_roots.remove(tid);
            self.retired_overlaps.remove(tid);
            self.turn_states.remove(tid);
            self.expired_turns.remove(tid);
        }
    }
}

/// Shared state a worker needs to publish a finished build.
struct Publisher {
    tx: mpsc::Sender<BuildDone>,
    generation: Arc<AtomicU64>,
    gate: Arc<Mutex<()>>,
    queued_prompts: Arc<AtomicUsize>,
    hook: Option<PublishHook>,
}

impl Publisher {
    fn send_unprompted(&self, generation: u64, turn_id: TurnId, retry_store: bool) {
        let _ = self.tx.send(BuildDone {
            generation,
            turn_id,
            card: None,
            retry_store,
        });
    }

    /// Attaches the prompt and sends the result while holding the publish gate.
    /// A result from an older generation is dropped without ever touching the prompt.
    fn publish(&self, job_generation: u64, turn_id: TurnId, built: Option<Built>) {
        let _gate = self.gate.lock().unwrap_or_else(|p| p.into_inner());
        let Some(built) = built else {
            self.send_unprompted(job_generation, turn_id, false);
            return;
        };
        if job_generation != self.generation.load(Ordering::Acquire) {
            self.send_unprompted(job_generation, turn_id, false);
            return;
        }
        let card = built.with_prompt();
        if let Some(hook) = &self.hook {
            hook();
        }
        let holds_prompt = card.as_ref().is_some_and(|c| !c.prompt.is_empty());
        if holds_prompt {
            self.queued_prompts.fetch_add(1, Ordering::AcqRel);
        }
        let sent = self.tx.send(BuildDone {
            generation: job_generation,
            turn_id,
            card,
            retry_store: false,
        });
        if sent.is_err() && holds_prompt {
            self.queued_prompts.fetch_sub(1, Ordering::AcqRel);
        }
    }
}

fn worker_loop(
    rx: Arc<Mutex<mpsc::Receiver<BuildJob>>>,
    stores: Arc<Mutex<HashMap<PathBuf, Arc<Mutex<CachedStore>>>>>,
    panics: Arc<AtomicU64>,
    hook: Option<BuildHook>,
    publisher: Publisher,
) {
    loop {
        let job = {
            let guard = rx.lock().unwrap_or_else(|poisoned| {
                rx.clear_poison();
                poisoned.into_inner()
            });
            guard.recv()
        };
        let Ok(job) = job else {
            break;
        };
        let tid = job.turn_id;
        let job_generation = job.generation;
        if job_generation != publisher.generation.load(Ordering::Acquire) {
            publisher.send_unprompted(job_generation, tid, false);
            continue;
        }
        let outcome =
            panic::catch_unwind(AssertUnwindSafe(|| run_job(job, &stores, hook.as_deref())));
        match outcome {
            Ok(Ok(built)) => publisher.publish(job_generation, tid, built),
            Ok(Err(())) => publisher.send_unprompted(job_generation, tid, true),
            Err(_) => {
                panics.fetch_add(1, Ordering::Relaxed);
                publisher.send_unprompted(job_generation, tid, false);
            }
        }
    }
}

/// A finished build whose card does not yet carry the prompt.
struct Built {
    card: Card,
    input: BuildInput,
    prompt: PromptSlot,
    had_prompt: bool,
}

impl Built {
    /// Takes the prompt from its slot and fills the card; call only inside the publish gate.
    fn with_prompt(self) -> Option<Card> {
        let Built {
            mut card,
            input,
            prompt,
            had_prompt,
        } = self;
        if had_prompt {
            let taken = lock_slot(&prompt).take()?;
            let mut with_prompt = input;
            with_prompt.turn.prompt = Some(taken);
            (card.prompt, card.prompt_truncated) = select_prompt(&with_prompt);
        }
        Some(card)
    }
}

fn run_job(
    job: BuildJob,
    stores: &Mutex<HashMap<PathBuf, Arc<Mutex<CachedStore>>>>,
    hook: Option<&(dyn Fn(&BuildInput) + Send + Sync)>,
) -> Result<Option<Built>, ()> {
    let version_read = if job.recorded
        && let Some(store_dir) = &job.store_dir
    {
        let cached = {
            let mut map = stores.lock().unwrap_or_else(|poisoned| {
                stores.clear_poison();
                poisoned.into_inner()
            });
            Arc::clone(
                map.entry(store_dir.clone())
                    .or_insert_with(|| Arc::new(Mutex::new(CachedStore::new(store_dir.clone())))),
            )
        };
        let mut store = match cached.lock() {
            Ok(guard) => guard,
            Err(poisoned) => {
                cached.clear_poison();
                let mut guard = poisoned.into_inner();
                *guard = CachedStore::new(store_dir.clone());
                guard
            }
        };
        store.versions_in_range(
            job.turn.started_ms,
            job.versions_through_ms,
            job.retain_versions_from_ms,
        )
    } else {
        VersionsRead::default()
    };
    // A failed read cannot supersede a published card. Retry within its revision window.
    if version_read.store_error && job.rev > 1 {
        return Err(());
    }

    let quotes = read_turn_quotes(&job.turn, &job.config_dirs);

    let input = BuildInput {
        turn: job.turn,
        card_id: job.card_id,
        rev: job.rev,
        session_root: job.session_root,
        recorded: job.recorded,
        versions: version_read.versions,
        results: job.results,
        other_bash: job.other_bash,
        other_edits: job.other_edits,
        quotes,
        gaps: job.gaps,
        capture_state: job.capture_state,
        store_error: version_read.store_error,
        tail_cut: version_read.tail_cut,
        user_home: job.user_home,
        parent_card_id: job.parent_card_id,
    };

    let store_ref = input.recorded.then_some(job.store_dir.as_deref()).flatten();
    let card = build_card(
        &input,
        &|sha| match store_ref {
            Some(dir) => read_object(dir, sha),
            None => ObjectRead::Missing,
        },
        &|path| {
            if input.recorded {
                safe_stat_file(path)
            } else {
                None
            }
        },
    );

    if let Some(cb) = hook {
        cb(&input);
    }

    // The prompt stays in its clearable slot; `Publisher::publish` takes it inside the gate.
    Ok(if card.blocks.is_empty() && job.rev == 1 {
        None
    } else {
        Some(Built {
            card,
            input,
            prompt: job.prompt,
            had_prompt: job.had_prompt,
        })
    })
}

fn read_turn_quotes(turn: &Turn, config_dirs: &[PathBuf]) -> TranscriptRead {
    let Some(raw_path) = turn.transcript_path.as_deref() else {
        let mut fallback = unreadable_transcript();
        if let Some(message) = turn.last_assistant_message.as_deref() {
            let quote = Quote {
                text: message.chars().take(QUOTE_MAX_CHARS).collect(),
                shared: true,
            };
            fallback.quotes.extend(
                turn.windows
                    .iter()
                    .filter(|window| window.kind == ToolKind::Edit)
                    .map(|window| (window.tool_use_id.clone(), quote.clone())),
            );
        }
        return fallback;
    };
    let Some(safe_path) = validate_transcript_path(raw_path, config_dirs) else {
        return unreadable_transcript();
    };
    let tool_ids: Vec<String> = turn.windows.iter().map(|w| w.tool_use_id.clone()).collect();
    read_quotes(&safe_path, &tool_ids, turn.started_ms).unwrap_or_else(|_| unreadable_transcript())
}

fn unreadable_transcript() -> TranscriptRead {
    TranscriptRead {
        quotes: Default::default(),
        first_user_text: None,
        complete: false,
    }
}

fn safe_stat_file(path: &str) -> Option<u64> {
    let meta = fs::symlink_metadata(path).ok()?;
    if meta.file_type().is_file() {
        Some(meta.len())
    } else {
        None
    }
}

fn compute_versions_through_ms(
    turn: &Turn,
    results: &[CaptureResult],
    root_canon: Option<&str>,
) -> u64 {
    let mut upper = turn.ended_ms.unwrap_or(turn.started_ms);
    for win in &turn.windows {
        let (win_end, _) = compute_window_end(win, turn.ended_ms, root_canon, results);
        upper = upper.max(win_end);
    }
    upper
}

fn empty_repo_info() -> RepoInfo {
    RepoInfo {
        root: None,
        main_root: None,
        name: String::new(),
        branch: None,
    }
}

/// Computes the timestamp-based identifier for a turn without a harness ID.
pub fn card_id(session_id: &str, agent_id: &str, started_ms: u64) -> String {
    let mut hash = Sha256::new();
    hash.update(session_id);
    hash.update([0]);
    hash.update(agent_id);
    hash.update([0]);
    hash.update(started_ms.to_string());
    render_card_id(hash)
}

/// Computes the harness-turn identifier for a turn that has a native `turn_id`.
///
/// Public so the daemon's tests can assert the exact identity a probe note carries.
pub fn harness_card_id(session_id: &str, agent_id: &str, turn_id: &str) -> String {
    let mut hash = Sha256::new();
    for field in [session_id, agent_id, turn_id] {
        hash.update((field.len() as u64).to_be_bytes());
        hash.update(field);
    }
    // Timestamp-based preimages end in an ASCII digit.
    hash.update(b"\0rocky-card-harness-turn");
    render_card_id(hash)
}

fn render_card_id(hash: Sha256) -> String {
    let digest = hash.finalize();
    let mut hex = String::with_capacity(32);
    for byte in &digest[..16] {
        use std::fmt::Write;
        let _ = write!(hex, "{byte:02x}");
    }
    hex
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn card_id_matches_fixed_vectors_and_nul_boundaries() {
        assert_eq!(
            card_id("sess-1", "", 1_000),
            "4e5e1a6d22cea72d7a8b3985c9c27fcf"
        );
        assert_eq!(
            card_id("sess-1", "sub-1", 1_000),
            "97394ac43381e6ac7a3b66cb264cd2b9"
        );
        assert_eq!(card_id("s", "a", 123), "085fd43e5e4c84caf8d98e99af9d6ff2");
        assert_eq!(card_id("sa", "", 123), "a4a2a32beaaf4d9e15c7f0c649393eb4");
        assert_eq!(card_id("s", "a1", 23), "bcb390a344d2e7e6b1f5bf2650a1dd60");
    }

    #[test]
    fn round2_harness_card_id_matches_framed_utf8_vectors() {
        assert_eq!(
            harness_card_id("s", "", "stable-turn"),
            "572174df28a94749f9bfcc13b320550a"
        );
        assert_eq!(
            harness_card_id("s", "sub", "turn-λ"),
            "a1a43714557305bf20faf5ffb57efb7d"
        );
        assert_ne!(
            harness_card_id("s\0a", "b", "t"),
            harness_card_id("s", "a\0b", "t")
        );
    }

    #[test]
    fn edit_done_flush_request_carries_agent_and_turn() {
        let home = tempfile::tempdir().unwrap();
        let mut engine = Engine::new(home.path().to_owned(), 1);
        let cwd = home.path().to_str().unwrap();
        let mut repo = empty_repo_info();
        repo.root = Some(cwd.to_owned());
        let mut repo_of = |_: &str| repo.clone();

        let mut prompt = test_hook_event("UserPromptSubmit", "s", Some(cwd));
        prompt.turn_id = Some("turn-1".into());
        let mut pre = test_hook_event("PreToolUse", "s", Some(cwd));
        pre.turn_id = Some("turn-1".into());
        pre.tool_name = Some("Edit".into());
        pre.tool_use_id = Some("edit-1".into());
        pre.target_path = Some(format!("{cwd}/src/a.ts"));
        let mut post = pre.clone();
        post.hook_event_name = "PostToolUse".into();

        let flushes = engine.on_ingest(
            &IngestOutput {
                events: vec![(prompt, 1_000), (pre, 1_050), (post, 1_100)],
                ..Default::default()
            },
            &mut repo_of,
            1_100,
        );
        let [flush] = flushes.as_slice() else {
            panic!("expected one edit flush, got {flushes:?}");
        };
        assert_eq!(
            flush.agent,
            AgentKey {
                session_id: "s".into(),
                agent_id: String::new(),
            }
        );
        assert_eq!(flush.started_ms, 1_000);
        assert_eq!(flush.root.as_str(), cwd);
        assert_eq!(flush.post_ms, 1_100);
        let seen = flush
            .edit
            .as_ref()
            .expect("an edit flush carries its probe edit");
        assert_eq!(seen.card_id, harness_card_id("s", "", "turn-1"));
        assert_eq!(seen.pre_ms, 1_050);
        assert_eq!(seen.post_ms, 1_100);
        assert_eq!(seen.file_rel, "src/a.ts");
    }

    #[test]
    fn closed_turn_keeps_the_edit_flush_and_drops_the_probe_edit() {
        let home = tempfile::tempdir().unwrap();
        let mut engine = Engine::new(home.path().to_owned(), 1);
        let cwd = home.path().to_str().unwrap();
        let mut repo = empty_repo_info();
        repo.root = Some(cwd.to_owned());
        let mut repo_of = |_: &str| repo.clone();

        let mut prompt = test_hook_event("UserPromptSubmit", "s", Some(cwd));
        prompt.turn_id = Some("turn-1".into());
        let mut pre = test_hook_event("PreToolUse", "s", Some(cwd));
        pre.turn_id = Some("turn-1".into());
        pre.tool_name = Some("Edit".into());
        pre.tool_use_id = Some("edit-1".into());
        pre.target_path = Some(format!("{cwd}/src/a.ts"));
        let mut stop = test_hook_event("Stop", "s", Some(cwd));
        stop.turn_id = Some("turn-1".into());
        let mut post = pre.clone();
        post.hook_event_name = "PostToolUse".into();

        let flushes = engine.on_ingest(
            &IngestOutput {
                events: vec![(prompt, 1_000), (pre, 1_050), (stop, 1_100), (post, 1_150)],
                ..Default::default()
            },
            &mut repo_of,
            1_150,
        );
        let edit_flushes: Vec<_> = flushes
            .iter()
            .filter(|flush| flush.post_ms == 1_150)
            .collect();
        assert_eq!(edit_flushes.len(), 1, "{flushes:?}");
        assert!(
            edit_flushes[0].edit.is_none(),
            "a closed turn must not offer a live candidate"
        );
    }

    #[test]
    fn note_is_current_only_for_the_open_turn_card() {
        let home = tempfile::tempdir().unwrap();
        let mut engine = Engine::new(home.path().to_owned(), 1);
        let cwd = home.path().to_str().unwrap();
        let mut repo = empty_repo_info();
        repo.root = Some(cwd.to_owned());
        let mut repo_of = |_: &str| repo.clone();
        let key = AgentKey {
            session_id: "s".into(),
            agent_id: String::new(),
        };

        let mut prompt = test_hook_event("UserPromptSubmit", "s", Some(cwd));
        prompt.turn_id = Some("turn-1".into());
        engine.on_ingest(
            &IngestOutput {
                events: vec![(prompt, 1_000)],
                ..Default::default()
            },
            &mut repo_of,
            1_000,
        );
        let note = |card_id: &str| SyntaxNote {
            note_id: format!("{card_id}:src/a.ts:1100"),
            key: key.clone(),
            card_id: card_id.to_string(),
            file_rel: "src/a.ts".to_string(),
            edit_ms: 1_100,
            emitted_ms: 1_200,
            line_no: 2,
            line: "two".to_string(),
            notes: Vec::new(),
            recall: None,
            relations: Vec::new(),
        };
        let first = note(&harness_card_id("s", "", "turn-1"));
        assert!(engine.note_is_current(&first));

        let stop = test_hook_event("Stop", "s", Some(cwd));
        engine.on_ingest(
            &IngestOutput {
                events: vec![(stop, 1_300)],
                ..Default::default()
            },
            &mut repo_of,
            1_300,
        );
        assert!(
            !engine.note_is_current(&first),
            "the card is no longer a live turn once it closes"
        );

        let mut next = test_hook_event("UserPromptSubmit", "s", Some(cwd));
        next.turn_id = Some("turn-2".into());
        engine.on_ingest(
            &IngestOutput {
                events: vec![(next, 1_400)],
                ..Default::default()
            },
            &mut repo_of,
            1_400,
        );
        assert!(
            !engine.note_is_current(&first),
            "the reused key belongs to the next turn's card"
        );
        assert!(engine.note_is_current(&note(&harness_card_id("s", "", "turn-2"))));
    }

    #[test]
    fn command_flush_request_carries_no_probe_edit() {
        let home = tempfile::tempdir().unwrap();
        let mut engine = Engine::new(home.path().to_owned(), 1);
        let cwd = home.path().to_str().unwrap();
        let mut repo = empty_repo_info();
        repo.root = Some(cwd.to_owned());
        let mut repo_of = |_: &str| repo.clone();

        let mut prompt = test_hook_event("UserPromptSubmit", "s", Some(cwd));
        prompt.turn_id = Some("turn-1".into());
        let mut pre = test_hook_event("PreToolUse", "s", Some(cwd));
        pre.turn_id = Some("turn-1".into());
        pre.tool_name = Some("Bash".into());
        pre.tool_use_id = Some("cmd-1".into());
        pre.command = Some("npm test".into());
        let mut post = pre.clone();
        post.hook_event_name = "PostToolUse".into();

        let flushes = engine.on_ingest(
            &IngestOutput {
                events: vec![(prompt, 1_000), (pre, 1_050), (post, 1_100)],
                ..Default::default()
            },
            &mut repo_of,
            1_100,
        );
        let [flush] = flushes.as_slice() else {
            panic!("expected one command flush, got {flushes:?}");
        };
        assert_eq!(
            flush.agent,
            AgentKey {
                session_id: "s".into(),
                agent_id: String::new(),
            }
        );
        assert_eq!(flush.started_ms, 1_000);
        assert!(flush.edit.is_none(), "a command flush has no direct edit");
    }

    fn test_hook_event(name: &str, session_id: &str, cwd: Option<&str>) -> HookEvent {
        HookEvent {
            hook_event_name: name.to_string(),
            session_id: session_id.to_string(),
            cwd: cwd.map(str::to_string),
            agent_id: None,
            agent_type: None,
            tool_name: None,
            tool_use_id: None,
            transcript_path: None,
            agent_transcript_path: None,
            notification_type: None,
            target_path: None,
            command: None,
            description: None,
            prompt: None,
            truncated: false,
            ..Default::default()
        }
    }

    #[test]
    fn followup_unrelated_hook_projects_constant_evidence_as_edit_history_grows() {
        let mut visits = Vec::new();
        for n in [0, 1_000, 5_000] {
            let home = tempfile::tempdir().unwrap();
            let mut engine = Engine::new(home.path().to_owned(), 1);
            let cwd = home.path().to_str().unwrap();
            let mut repo = empty_repo_info();
            repo.root = Some(cwd.to_owned());
            let mut repo_of = |_: &str| repo.clone();
            let mut events = vec![(test_hook_event("UserPromptSubmit", "s", Some(cwd)), 1_000)];
            for i in 0..n {
                let mut pre = test_hook_event("PreToolUse", "s", Some(cwd));
                pre.tool_name = Some("Edit".into());
                pre.tool_use_id = Some(format!("edit-{i}"));
                pre.target_path = Some(format!("{cwd}/edit-{i}.ts"));
                let mut post = pre.clone();
                post.hook_event_name = "PostToolUse".into();
                events.extend([(pre, 1_050 + 2 * i), (post, 1_051 + 2 * i)]);
            }
            engine.on_ingest(
                &IngestOutput {
                    events,
                    ..Default::default()
                },
                &mut repo_of,
                12_000,
            );
            let mut pre = test_hook_event("PreToolUse", "s", Some(cwd));
            pre.tool_name = Some("Bash".into());
            pre.tool_use_id = Some("unrelated".into());
            let mut post = pre.clone();
            post.hook_event_name = "PostToolUse".into();
            let mut read = test_hook_event("PreToolUse", "s", Some(cwd));
            read.tool_name = Some("Read".into());
            read.tool_use_id = Some("read".into());
            evidence::WINDOW_VISITS.with(|count| count.set(0));
            engine.on_ingest(
                &IngestOutput {
                    events: vec![(pre, 12_050), (post, 12_100), (read, 12_150)],
                    ..Default::default()
                },
                &mut repo_of,
                12_150,
            );
            visits.push(evidence::WINDOW_VISITS.with(std::cell::Cell::get));
            assert_eq!(engine.outstanding_builds(), 0);
        }
        eprintln!("Evidence window visits for 0, 1,000, and 5,000 completed edits: {visits:?}");
        assert_eq!(visits, [2, 2, 2]);
    }

    #[test]
    fn round1_disjoint_commands_have_bounded_poll_range_work() {
        let mut visits = Vec::new();
        for count in [1, 1_000, 5_000] {
            let home = tempfile::tempdir().unwrap();
            let cwd = home.path().to_str().unwrap();
            let mut repo = empty_repo_info();
            repo.root = Some(cwd.into());
            let mut engine = Engine::new(home.path().into(), 1);
            let ctx = EngineCtx {
                cards: true,
                owned_roots: BTreeSet::from([cwd.into()]),
                ..Default::default()
            };
            let event = |sid, name| test_hook_event(name, sid, Some(cwd));
            let command = |sid, id: String, at| {
                let mut pre = event(sid, "PreToolUse");
                pre.tool_name = Some("Bash".into());
                pre.tool_use_id = Some(id);
                let mut post = pre.clone();
                post.hook_event_name = "PostToolUse".into();
                [(pre, at), (post, at + 1)]
            };
            let mut events = vec![(event("a", "UserPromptSubmit"), 1_000)];
            for i in 0..count {
                events.extend(command("a", format!("history-{i}"), 1_010 + i * 2));
            }
            events.push((event("a", "Stop"), 100_000));
            engine.on_ingest(
                &IngestOutput {
                    events,
                    ..Default::default()
                },
                &mut |_| repo.clone(),
                100_000,
            );
            assert!(engine.poll(104_001, &ctx).is_empty());
            let deadline = Instant::now() + Duration::from_secs(10);
            while engine.outstanding_builds() > 0 {
                assert!(engine.poll(104_001, &ctx).is_empty());
                assert!(Instant::now() < deadline, "first build should finish");
                thread::sleep(Duration::from_millis(2));
            }
            assert!(engine.turn_states.values().any(|s| s.bash_scope.is_some()));
            engine.on_ingest(
                &IngestOutput {
                    events: vec![(event("b", "UserPromptSubmit"), 104_002)],
                    ..Default::default()
                },
                &mut |_| repo.clone(),
                104_002,
            );
            evidence::RANGE_VISITS.with(|count| count.set(0));
            for i in 0..400 {
                let at = 104_010 + i * 2;
                engine.on_ingest(
                    &IngestOutput {
                        events: command("b", format!("disjoint-{i}"), at).into(),
                        ..Default::default()
                    },
                    &mut |_| repo.clone(),
                    at + 1,
                );
                assert!(engine.poll(at + 1, &ctx).is_empty());
                assert_eq!(engine.outstanding_builds(), 0);
            }
            visits.push(evidence::RANGE_VISITS.with(std::cell::Cell::get));
        }
        eprintln!(
            "range comparisons for 400 disjoint polls after 1, 1,000, and 5,000 commands: {visits:?}"
        );
        assert!(visits.iter().all(|&visits| (400..=800).contains(&visits)));
    }

    #[test]
    fn followup_late_native_completion_updates_pending_turn_metadata() {
        use rocky_proto::hook::CursorShellEvent;

        let home = tempfile::tempdir().unwrap();
        let cwd = home.path().to_str().unwrap();
        let mut engine = Engine::new(home.path().to_owned(), 1);
        let mut repo = empty_repo_info();
        repo.root = Some(cwd.to_owned());
        let mut pre = test_hook_event("PreToolUse", "s", None);
        pre.tool_name = Some("Bash".into());
        pre.tool_use_id = Some("keyed".into());
        let mut native = test_hook_event("PostToolUse", "s", Some(cwd));
        native.tool_name = pre.tool_name.clone();
        native.cursor_shell_event = Some(CursorShellEvent::AfterShellExecution);
        let out = IngestOutput {
            events: vec![
                (test_hook_event("UserPromptSubmit", "s", None), 1_000),
                (pre, 1_100),
                (test_hook_event("Stop", "s", None), 1_200),
                (native, 1_250),
            ],
            ..Default::default()
        };
        assert_eq!(
            engine.on_ingest(&out, &mut |_| repo.clone(), 1_250).len(),
            1
        );
        let id = *engine.pending_builds.keys().next().unwrap();
        let turn = engine.tracker.turn_by_id(id).unwrap();
        assert_eq!(turn.repo.root.as_deref(), Some(cwd));
        assert_eq!(turn.cwd.as_deref(), Some(cwd));
        assert_eq!(turn.windows[0].post_ms, None);
    }

    #[test]
    fn antigravity_tool_hooks_build_separate_done_and_failed_cards_without_a_prompt() {
        use crate::history::History;
        use crate::spool::Ingestor;
        use crate::state::StatusState;
        use rocky_proto::cards::{BlockVia, CardStatus};
        use rocky_proto::hook::{Capture, parse_hook_payload_for_with_event};
        use rocky_proto::pipe::{Status, TimelineKind};
        use rocky_proto::spool::{SPOOL_VERSION, SpoolBody, SpoolRecord};
        use serde_json::json;
        use std::time::{Duration, Instant};

        let home = tempfile::tempdir().unwrap();
        let spool = home.path().join("spool");
        fs::create_dir(&spool).unwrap();
        let root = "/work/demo";
        let capture = Capture {
            tool_text: false,
            prompt: false,
        };
        let session = "antigravity-session";
        let write_event = |phase, recv_ms, payload: &serde_json::Value| {
            let event = parse_hook_payload_for_with_event(
                "antigravity",
                &serde_json::to_vec(payload).unwrap(),
                capture,
                Some(phase),
            )
            .unwrap();
            let record = SpoolRecord {
                v: SPOOL_VERSION,
                harness: "antigravity".into(),
                recv_ms,
                config_dir: None,
                body: SpoolBody::Event { event },
            };
            fs::write(
                spool.join(format!("{recv_ms:013}-1.json")),
                serde_json::to_vec(&record).unwrap(),
            )
            .unwrap();
        };
        for (start, path, reason) in [
            (1_000, "first.ts", "model_stop"),
            (1_300, "second.ts", "error"),
        ] {
            let tool = json!({
                "conversationId": session, "workspacePaths": [root], "stepIdx": 1,
                "toolCall": {"name": "write_to_file", "args": {"TargetFile": format!("{root}/{path}")}}
            });
            let stop = json!({"conversationId": session, "terminationReason": reason});
            for (phase, recv_ms, payload) in [
                ("PreToolUse", start, &tool),
                ("PostToolUse", start + 100, &tool),
                ("Stop", start + 200, &stop),
            ] {
                write_event(phase, recv_ms, payload);
            }
        }
        // Tool-free turns between the two edits still update the session timeline.
        write_event(
            "Stop",
            1_250,
            &json!({"conversationId": session, "terminationReason": "error"}),
        );
        write_event(
            "Stop",
            1_275,
            &json!({"conversationId": session, "terminationReason": "model_stop"}),
        );
        let mut repo_of = |_: &str| RepoInfo {
            root: Some(root.into()),
            main_root: Some(root.into()),
            name: "demo".into(),
            branch: None,
        };
        let mut state = StatusState::new();
        let mut history = History::open(&home.path().join("history"), 1024 * 1024, true);
        let out =
            Ingestor::new().ingest_once(&spool, &mut state, &mut repo_of, &mut history, 1_500);
        assert!(out.prompts.is_empty());
        assert_eq!(out.events.last().unwrap().0.hook_event_name, "StopFailure");
        let key = AgentKey {
            session_id: session.into(),
            agent_id: String::new(),
        };
        assert_eq!(state.get(&key).unwrap().status, Status::Failed);
        let stops = state
            .timeline(&key)
            .into_iter()
            .filter_map(|entry| {
                matches!(
                    entry.kind,
                    TimelineKind::TurnDone | TimelineKind::TurnFailed
                )
                .then_some((entry.ms, entry.kind))
            })
            .collect::<Vec<_>>();
        assert_eq!(
            stops,
            [
                (1_200, TimelineKind::TurnDone),
                (1_250, TimelineKind::TurnFailed),
                (1_275, TimelineKind::TurnDone),
                (1_500, TimelineKind::TurnFailed),
            ]
        );

        let mut engine = Engine::new(home.path().to_path_buf(), 1).with_user_home(None);
        let flushes = engine.on_ingest(&out, &mut repo_of, 1_500);
        assert_eq!(
            flushes
                .iter()
                .map(|flush| flush.post_ms)
                .collect::<Vec<_>>(),
            [1_100, 1_400]
        );
        let ctx = EngineCtx {
            cards: true,
            ..Default::default()
        };
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut cards = Vec::new();
        while cards.len() < 2 && Instant::now() < deadline {
            cards.extend(engine.poll(1_500, &ctx));
            std::thread::sleep(Duration::from_millis(5));
        }
        cards.sort_by_key(|card| card.started_ms);
        assert_eq!(cards.len(), 2);
        for (card, (start, end, status, path)) in cards.iter().zip([
            (1_000, 1_200, CardStatus::Done, "first.ts"),
            (1_300, 1_500, CardStatus::Failed, "second.ts"),
        ]) {
            assert_eq!(
                (card.started_ms, card.ended_ms, card.status),
                (start, Some(end), status)
            );
            assert!(card.prompt.is_empty());
            assert_eq!(card.blocks.len(), 1);
            let block = &card.blocks[0];
            assert_eq!(block.via, BlockVia::Edit);
            assert_eq!(block.path, path);
            assert_eq!(block.tool_use_ids, ["step-1"]);
        }
    }

    #[test]
    fn normalized_plugin_hooks_replay_completed_and_failed_change_cards() {
        use crate::history::History;
        use crate::spool::Ingestor;
        use crate::state::StatusState;
        use rocky_proto::cards::{BlockVia, CardStatus, FlowKind};
        use rocky_proto::hook::{Capture, parse_hook_payload_for};
        use rocky_proto::spool::{SPOOL_VERSION, SpoolBody, SpoolRecord};
        use serde_json::{Value, json};
        use std::time::{Duration, Instant};

        for harness in ["opencode", "pi", "omp"] {
            let home = tempfile::tempdir().unwrap();
            let spool = home.path().join("spool");
            fs::create_dir(&spool).unwrap();
            let root = "/work/demo";
            let capture = Capture {
                tool_text: true,
                prompt: true,
            };
            let write_event = |name, recv_ms, turn_id: Option<&str>, fields: Value| {
                let mut payload = json!({
                    "eventName": name, "sessionId": "plugin-session", "turnId": turn_id, "cwd": root,
                    "prompt": "PRIVATE_PROMPT", "response": "PRIVATE_RESPONSE"
                });
                payload
                    .as_object_mut()
                    .unwrap()
                    .extend(fields.as_object().unwrap().clone());
                let event = parse_hook_payload_for(
                    harness,
                    &serde_json::to_vec(&payload).unwrap(),
                    capture,
                )
                .unwrap();
                assert_eq!(event.turn_id.as_deref(), turn_id);
                assert!(event.prompt.is_none());
                if name == "PreToolUse" {
                    assert!(event.target_path.is_none());
                }
                let record = SpoolRecord {
                    v: SPOOL_VERSION,
                    harness: harness.into(),
                    recv_ms,
                    config_dir: None,
                    body: SpoolBody::Event { event },
                };
                fs::write(
                    spool.join(format!("{recv_ms:013}-1.json")),
                    serde_json::to_vec(&record).unwrap(),
                )
                .unwrap();
            };
            write_event("SessionStart", 900, None, json!({}));
            for (start, turn, file, terminal) in [
                (1_000, "done", "done.ts", "Stop"),
                (2_000, "failed", "failed.ts", "StopFailure"),
            ] {
                write_event("UserPromptSubmit", start, Some(turn), json!({}));
                let edit = json!({"toolName": "edit", "toolUseId": "e-1", "filePath": format!("{root}/{file}")});
                write_event("PreToolUse", start + 10, Some(turn), edit.clone());
                write_event("PostToolUse", start + 20, Some(turn), edit);
                if terminal == "StopFailure" {
                    write_event(
                        "PreToolUse",
                        start + 30,
                        Some(turn),
                        json!({"toolName": "bash", "toolUseId": "b-1"}),
                    );
                    write_event(
                        "PostToolUseFailure",
                        start + 40,
                        Some(turn),
                        json!({
                            "toolName": "bash", "toolUseId": "b-1", "command": "npm test",
                            "exitCode": 7, "errorHead": "Error: test failed\nPRIVATE_TAIL",
                        }),
                    );
                }
                write_event(terminal, start + 50, Some(turn), json!({}));
            }
            write_event("SessionEnd", 2_100, None, json!({}));

            let mut repo_of = |_: &str| RepoInfo {
                root: Some(root.into()),
                main_root: Some(root.into()),
                name: "demo".into(),
                branch: None,
            };
            let mut state = StatusState::new();
            let mut history = History::open(&home.path().join("history"), 1024 * 1024, true);
            let out =
                Ingestor::new().ingest_once(&spool, &mut state, &mut repo_of, &mut history, 2_100);
            let mut engine = Engine::new(home.path().to_path_buf(), 1).with_user_home(None);
            let flushes = engine.on_ingest(&out, &mut repo_of, 2_100);
            assert_eq!(
                flushes
                    .iter()
                    .map(|flush| flush.post_ms)
                    .collect::<Vec<_>>(),
                [1_020, 2_020, 2_040],
                "{harness}"
            );
            let ctx = EngineCtx {
                cards: true,
                ..Default::default()
            };
            let deadline = Instant::now() + Duration::from_secs(5);
            let mut cards = Vec::new();
            while cards.len() < 2 && Instant::now() < deadline {
                cards.extend(engine.poll(2_100, &ctx));
                std::thread::sleep(Duration::from_millis(5));
            }
            cards.sort_by_key(|card| card.started_ms);
            assert_eq!(cards.len(), 2, "{harness}");
            for (card, (started, status, file)) in cards.iter().zip([
                (1_000, CardStatus::Done, "done.ts"),
                (2_000, CardStatus::Failed, "failed.ts"),
            ]) {
                assert_eq!(
                    (card.started_ms, card.status),
                    (started, status),
                    "{harness}"
                );
                assert!(card.prompt.is_empty());
                assert!(
                    card.blocks
                        .iter()
                        .any(|block| block.via == BlockVia::Edit && block.path == file)
                );
            }
            let step = cards[1]
                .flow
                .iter()
                .find(|step| step.kind == FlowKind::Cmd)
                .unwrap();
            assert_eq!(
                (step.text.as_str(), step.ok, step.exit_code),
                ("npm test", false, Some(7))
            );
            assert_eq!(step.error.as_deref(), Some("Error: test failed"));
        }
    }

    #[test]
    fn codex_stop_supplies_shared_card_quote_without_a_transcript() {
        assert_codex_patch_card(true);
    }

    #[test]
    fn codex_standalone_patch_flushes_and_builds_quoted_edit() {
        assert_codex_patch_card(false);
    }

    fn assert_codex_patch_card(with_pre: bool) {
        use rocky_proto::cards::{BlockVia, CoverageReason};

        let mut tracker = Tracker::new();
        let agent = AgentKey {
            session_id: "codex-session".into(),
            agent_id: String::new(),
        };
        let root = "/work/demo";
        let repo = RepoInfo {
            root: Some(root.into()),
            main_root: Some(root.into()),
            name: "demo".into(),
            branch: None,
        };
        let event = |name| test_hook_event(name, &agent.session_id, Some(root));
        tracker.on_event(&event("UserPromptSubmit"), 1_000, &repo);
        let mut edit = event("PostToolUse");
        edit.tool_name = Some("apply_patch".into());
        edit.tool_use_id = Some("patch-1".into());
        if with_pre {
            let mut pre = edit.clone();
            pre.hook_event_name = "PreToolUse".into();
            tracker.on_event(&pre, 1_100, &repo);
        }
        edit.target_path = Some("sample.txt".into());
        assert_eq!(
            tracker.on_event(&edit, 1_200, &repo),
            vec![TrackerSignal::EditDone {
                agent: agent.clone(),
                started_ms: 1_000,
                root: root.into(),
                post_ms: 1_200,
                edit: None,
            }]
        );
        assert!(tracker.on_event(&edit, 1_201, &repo).is_empty());
        let mut stop = event("Stop");
        stop.last_assistant_message = Some("Updated sample.txt.".into());
        tracker.on_event(&stop, 1_300, &repo);
        let turn = tracker.closed_turn(&agent).unwrap().clone();
        assert_eq!(turn.transcript_path, None);
        assert_eq!(turn.windows.len(), 1);
        let window = &turn.windows[0];
        assert_eq!(window.pre_ms, if with_pre { 1_100 } else { 1_200 });
        assert_eq!(window.post_ms, Some(1_200));
        assert_eq!(window.ok, Some(true));

        let job = BuildJob {
            generation: 0,
            prompt: Arc::new(Mutex::new(None)),
            had_prompt: false,
            turn_id: turn.tracking_id,
            turn,
            card_id: "codex-card".into(),
            rev: 1,
            session_root: Some(root.into()),
            recorded: false,
            store_dir: None,
            results: Vec::new(),
            other_bash: Vec::new(),
            other_edits: Vec::new(),
            gaps: Vec::new(),
            capture_state: None,
            user_home: None,
            config_dirs: Vec::new(),
            parent_card_id: None,
            versions_through_ms: 1_300,
            retain_versions_from_ms: 0,
        };
        let built = run_job(job, &Mutex::new(HashMap::new()), None)
            .expect("store read")
            .expect("card build");
        assert_eq!(built.card.blocks.len(), 1);
        let block = &built.card.blocks[0];
        assert_eq!(block.via, BlockVia::Edit);
        assert_eq!(block.path, "sample.txt");
        let quote = block.quote.as_ref().expect("shared Stop quote");
        assert_eq!(quote.text, "Updated sample.txt.");
        assert!(quote.shared);
        assert!(
            built
                .card
                .coverage
                .reasons
                .contains(&CoverageReason::TranscriptUnreadable)
        );

        let mut turn = built.input.turn;
        turn.last_assistant_message = Some("é".repeat(501));
        let quotes = read_turn_quotes(&turn, &[]);
        assert_eq!(quotes.quotes["patch-1"].text, "é".repeat(500));
        assert!(!quotes.complete);

        turn.transcript_path = Some("invalid.jsonl".into());
        assert!(read_turn_quotes(&turn, &[]).quotes.is_empty());
    }

    #[test]
    fn resolve_session_repo_caches_non_git_sessions_after_first_resolution() {
        let dir = tempfile::tempdir().unwrap();
        let mut engine = Engine::new(dir.path().to_path_buf(), 1).with_user_home(None);
        let calls = std::sync::atomic::AtomicUsize::new(0);
        let mut repo_of = |cwd: &str| {
            calls.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            RepoInfo {
                root: None,
                main_root: None,
                name: std::path::Path::new(cwd)
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("")
                    .to_string(),
                branch: None,
            }
        };

        let events = IngestOutput {
            events: vec![
                (
                    test_hook_event("UserPromptSubmit", "non-git-sess", Some("/tmp/plain")),
                    1_000,
                ),
                (
                    test_hook_event("PreToolUse", "non-git-sess", Some("/tmp/plain")),
                    1_100,
                ),
                (
                    test_hook_event("PostToolUse", "non-git-sess", Some("/tmp/plain")),
                    1_200,
                ),
                (
                    test_hook_event("Stop", "non-git-sess", Some("/tmp/plain")),
                    1_300,
                ),
            ],
            ..IngestOutput::default()
        };
        let _ = engine.on_ingest(&events, &mut repo_of, 1_300);
        assert_eq!(calls.load(std::sync::atomic::Ordering::Relaxed), 1);

        let refresh = IngestOutput {
            events: vec![(
                test_hook_event("SessionStart", "non-git-sess", Some("/tmp/plain-2")),
                2_000,
            )],
            ..IngestOutput::default()
        };
        let _ = engine.on_ingest(&refresh, &mut repo_of, 2_000);
        assert_eq!(calls.load(std::sync::atomic::Ordering::Relaxed), 2);
    }

    #[test]
    fn cached_store_clears_versions_on_shrink_and_dedupes_overlapping_reads() {
        let dir = tempfile::tempdir().unwrap();
        let events = dir.path().join("events.jsonl");
        let sha1 = "1".repeat(64);
        let sha2 = "2".repeat(64);
        let sha3 = "3".repeat(64);
        let pad = "p".repeat(600);

        let initial = format!(
            "{{\"v\":1,\"node\":\"file_version\",\"ts\":50,\"refs\":{{\"fileRel\":\"old_pad.ts\",\"version\":\"{sha1}\"}},\"pad\":\"{pad}\"}}\n\
             {{\"v\":1,\"node\":\"file_version\",\"ts\":200,\"refs\":{{\"fileRel\":\"kept.ts\",\"version\":\"{sha2}\"}}}}\n\
             {{\"v\":1,\"node\":\"file_version\",\"ts\":300,\"refs\":{{\"fileRel\":\"kept2.ts\",\"version\":\"{sha3}\"}}}}\n"
        );
        fs::write(&events, initial.as_bytes()).unwrap();

        let mut cache = CachedStore::new(dir.path().to_path_buf());
        let first = cache.versions_in_range(150, 500, 150);
        assert_eq!(first.versions.len(), 2);

        // Shrink events.jsonl (removing old_pad.ts) while retaining kept.ts and kept2.ts
        // plus one new event.
        let compacted = format!(
            "{{\"v\":1,\"node\":\"file_version\",\"ts\":200,\"refs\":{{\"fileRel\":\"kept.ts\",\"version\":\"{sha2}\"}}}}\n\
             {{\"v\":1,\"node\":\"file_version\",\"ts\":300,\"refs\":{{\"fileRel\":\"kept2.ts\",\"version\":\"{sha3}\"}}}}\n\
             {{\"v\":1,\"node\":\"file_version\",\"ts\":400,\"refs\":{{\"fileRel\":\"new.ts\",\"version\":\"{sha1}\"}}}}\n"
        );
        assert!(compacted.len() < initial.len());
        fs::write(&events, compacted.as_bytes()).unwrap();

        let second = cache.versions_in_range(150, 500, 150);
        assert_eq!(
            second.versions.len(),
            3,
            "shrink/restart must not duplicate cached versions; got {:?}",
            second
                .versions
                .iter()
                .map(|v| (&v.file_rel, v.ts))
                .collect::<Vec<_>>()
        );
    }

    #[test]
    fn worker_pool_drop_returns_within_deadline_when_worker_stalls() {
        let dir = tempfile::tempdir().unwrap();
        let (entered_tx, entered_rx) = mpsc::channel::<()>();
        let (release_tx, release_rx) = mpsc::sync_channel::<()>(1);
        let entered_tx = Mutex::new(entered_tx);
        let release_rx = Mutex::new(release_rx);
        let hook: BuildHook = Arc::new(move |_| {
            let _ = entered_tx.lock().unwrap().send(());
            let _ = release_rx
                .lock()
                .unwrap()
                .recv_timeout(std::time::Duration::from_secs(8));
        });

        let mut pool = WorkerPool::new(1, Some(hook), None);
        let agent = AgentKey {
            session_id: "sess-drop".to_string(),
            agent_id: String::new(),
        };
        let job = BuildJob {
            generation: 0,
            prompt: Arc::new(Mutex::new(None)),
            had_prompt: false,
            turn_id: 0,
            turn: Turn {
                tracking_id: 0,
                card_id: None,
                agent,
                turn_id: None,
                agent_type: "claude".to_string(),
                parent: None,
                cwd: None,
                repo: empty_repo_info(),
                prompt: None,
                started_ms: 1_000,
                ended_ms: Some(2_000),
                status: crate::cards::windows::TurnEnd::Done,
                transcript_path: None,
                last_assistant_message: None,
                windows: Vec::new(),
            },
            card_id: "card-drop-test".to_string(),
            rev: 1,
            session_root: None,
            recorded: false,
            store_dir: None,
            results: Vec::new(),
            other_bash: Vec::new(),
            other_edits: Vec::new(),
            gaps: Vec::new(),
            capture_state: None,
            user_home: Some(dir.path().to_path_buf()),
            config_dirs: Vec::new(),
            parent_card_id: None,
            versions_through_ms: 2_000,
            retain_versions_from_ms: 0,
        };
        pool.submit(job);
        entered_rx
            .recv_timeout(std::time::Duration::from_secs(3))
            .expect("worker entered build hook");

        struct Unblock(mpsc::SyncSender<()>, Option<JoinHandle<()>>);
        impl Drop for Unblock {
            fn drop(&mut self) {
                let _ = self.0.try_send(());
                if let Some(h) = self.1.take() {
                    let _ = h.join();
                }
            }
        }

        let (dropped_tx, dropped_rx) = mpsc::channel::<()>();
        let helper = thread::spawn(move || {
            drop(pool);
            let _ = dropped_tx.send(());
        });
        let _guard = Unblock(release_tx, Some(helper));

        assert!(
            dropped_rx
                .recv_timeout(std::time::Duration::from_secs(4))
                .is_ok(),
            "WorkerPool::drop must return within deadline even if a worker stalls"
        );
    }

    #[test]
    fn worker_recovers_from_poisoned_rx_stores_and_cached_store() {
        let dir = tempfile::tempdir().unwrap();
        let store_dir = dir.path().join("store");
        fs::create_dir_all(&store_dir).unwrap();
        let sha1 = "1".repeat(64);
        fs::write(
            store_dir.join("events.jsonl"),
            format!(
                "{{\"v\":1,\"node\":\"file_version\",\"ts\":1500,\"refs\":{{\"fileRel\":\"src/lib.rs\",\"version\":\"{sha1}\"}}}}\n"
            ),
        )
        .unwrap();

        let (job_tx, job_rx) = mpsc::channel::<BuildJob>();
        let rx = Arc::new(Mutex::new(job_rx));
        let stores: Arc<Mutex<HashMap<PathBuf, Arc<Mutex<CachedStore>>>>> =
            Arc::new(Mutex::new(HashMap::new()));
        let cached = Arc::new(Mutex::new(CachedStore::new(store_dir.clone())));
        stores
            .lock()
            .unwrap()
            .insert(store_dir.clone(), Arc::clone(&cached));

        // Poison `rx`.
        let rx_for_poison = Arc::clone(&rx);
        let _ = thread::spawn(move || {
            let _guard = rx_for_poison.lock().unwrap();
            panic!("poison rx");
        })
        .join();
        assert!(rx.is_poisoned());

        // Poison `stores`.
        let stores_for_poison = Arc::clone(&stores);
        let _ = thread::spawn(move || {
            let _guard = stores_for_poison.lock().unwrap();
            panic!("poison stores");
        })
        .join();
        assert!(stores.is_poisoned());

        // Corrupt and poison `CachedStore` so recovery must reset it cleanly.
        let cached_for_poison = Arc::clone(&cached);
        let _ = thread::spawn(move || {
            let mut guard = cached_for_poison.lock().unwrap();
            guard.tail_cut_through_ms = Some(u64::MAX);
            panic!("poison cached store");
        })
        .join();
        assert!(cached.is_poisoned());

        let (done_tx, done_rx) = mpsc::channel::<BuildDone>();
        let panics = Arc::new(AtomicU64::new(0));
        let seen_versions = Arc::new(Mutex::new(Vec::<String>::new()));
        let seen_versions_hook = Arc::clone(&seen_versions);
        let hook: BuildHook = Arc::new(move |input| {
            let mut files = seen_versions_hook.lock().unwrap();
            for v in &input.versions {
                files.push(v.file_rel.clone());
            }
            assert!(!input.tail_cut, "reset CachedStore should clear tail_cut");
        });
        let publisher = Publisher {
            generation: Arc::new(AtomicU64::new(0)),
            gate: Arc::new(Mutex::new(())),
            tx: done_tx,
            queued_prompts: Arc::new(AtomicUsize::new(0)),
            hook: None,
        };

        let rx_worker = Arc::clone(&rx);
        let stores_worker = Arc::clone(&stores);
        let panics_worker = Arc::clone(&panics);
        let worker = thread::spawn(move || {
            worker_loop(
                rx_worker,
                stores_worker,
                panics_worker,
                Some(hook),
                publisher,
            );
        });

        let make_job = |turn_id: u64, card_id: &str| BuildJob {
            generation: 0,
            prompt: Arc::new(Mutex::new(None)),
            had_prompt: false,
            turn_id,
            turn: Turn {
                tracking_id: turn_id,
                card_id: None,
                agent: AgentKey {
                    session_id: "sess-poison".to_string(),
                    agent_id: String::new(),
                },
                turn_id: None,
                agent_type: "claude".to_string(),
                parent: None,
                cwd: None,
                repo: empty_repo_info(),
                prompt: None,
                started_ms: 1_000,
                ended_ms: Some(2_000),
                status: crate::cards::windows::TurnEnd::Done,
                transcript_path: None,
                last_assistant_message: None,
                windows: Vec::new(),
            },
            card_id: card_id.to_string(),
            rev: 1,
            session_root: None,
            recorded: true,
            store_dir: Some(store_dir.clone()),
            results: Vec::new(),
            other_bash: Vec::new(),
            other_edits: Vec::new(),
            gaps: Vec::new(),
            capture_state: None,
            user_home: Some(dir.path().to_path_buf()),
            config_dirs: Vec::new(),
            parent_card_id: None,
            versions_through_ms: 2_000,
            retain_versions_from_ms: 0,
        };

        job_tx.send(make_job(1, "card-after-poison-1")).unwrap();
        let first = done_rx
            .recv_timeout(std::time::Duration::from_secs(3))
            .expect("worker should survive poisoned mutexes and finish job 1");
        assert_eq!(first.turn_id, 1);

        // Send a second job to verify the worker loop stayed alive and locks are unpoisoned.
        job_tx.send(make_job(2, "card-after-poison-2")).unwrap();
        let second = done_rx
            .recv_timeout(std::time::Duration::from_secs(3))
            .expect("worker should continue handling subsequent jobs");
        assert_eq!(second.turn_id, 2);

        drop(job_tx);
        worker.join().expect("worker thread should exit cleanly");

        assert_eq!(panics.load(Ordering::Relaxed), 0);
        assert!(!rx.is_poisoned());
        assert!(!stores.is_poisoned());
        assert!(!cached.is_poisoned());
        assert_eq!(
            *seen_versions.lock().unwrap(),
            vec!["src/lib.rs".to_string(), "src/lib.rs".to_string()]
        );
    }
}
