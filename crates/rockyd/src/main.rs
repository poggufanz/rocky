#![windows_subsystem = "windows"]

//! `rockyd`: drain spool into the status machine, serve desk over a named pipe.

mod capture_loop;
mod guard_loop;

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::mpsc::SyncSender;
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use capture_loop::CaptureLoop;
use guard_loop::GuardLoop;
use notify::{RecommendedWatcher, RecursiveMode, Watcher};
use rocky_facts::lang_for_path;
use rocky_proto::history::{HISTORY_VERSION, HistoryBody, HistoryLine};
use rocky_proto::inbox::InboxSummary;
use rocky_proto::paths::{
    canonical_path, desk_dir, history_dir, log_path, rocky_home, settings_path, spool_dir,
};
use rocky_proto::pipe::{
    AgentKey, AgentStatus, CaptureHealth, Health, LINE_CAP, PendingRepo, PromptText, RepoInfo,
    ServerMsg, SetupAction, SetupHealth, StatusOp, encode,
};
use rocky_proto::settings::Settings;
use rocky_proto::translate::{QuoteLang, QuoteTranslation, TranslateStatus, quote_key};
use rockyd::capture::CaptureResult;
use rockyd::cards::detail::CardsQuote;
use rockyd::cards::query::CardQueryLoop;
use rockyd::cards::storage::CardStore;
use rockyd::cards::transcript::claude_config_dirs;
use rockyd::cards::{Engine, EngineCtx, FlushRequest};
use rockyd::config_pack::{ConfigPackUpdate, ConfigPackWorker};
use rockyd::gaps::Gaps;
use rockyd::guard::records::startup_setup;
use rockyd::history::{HISTORY_CAP_BYTES, History, replay};
use rockyd::inbox::worker::InboxWorker;
use rockyd::inbox::{InboxActRequest, InboxBatchActRequest};
use rockyd::knowledge::{
    KnowledgeActRequest, KnowledgeDetailRequest, KnowledgeQueryRequest, KnowledgeWorker,
};
use rockyd::log::RotatingLog;
use rockyd::repo::{RepoCache, fallback_repo, resolve_repo};
use rockyd::server::{BindError, Control, Hub, serve};
use rockyd::settings;
use rockyd::spool::{Ingestor, MAX_BYTES, MAX_FILES, prune};
use rockyd::state::StatusState;
use rockyd::syntax_notes::SyntaxNotes;
use rockyd::syntax_pack::{InstalledPacks, PackCoverage};
use rockyd::translate::Translator;
use serde_json::Value;

const RESCAN_EVERY: Duration = Duration::from_secs(5);
const TICK_EVERY: Duration = Duration::from_secs(60);

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

struct Shared {
    state: StatusState,
    /// Last-known status per key, so `Remove` messages carry the final snapshot.
    last_known: HashMap<AgentKey, AgentStatus>,
    /// Ingest counters only. The broadcast `health` folds gaps and settings
    /// readability into these.
    counters: Health,
    /// Last broadcast health; what `snapshot` carries.
    health: Health,
    settings: Settings,
    settings_unreadable: bool,
    gaps: Gaps,
    /// The setup guard's status. `take_health` carries it into the broadcast health.
    setup: SetupHealth,
    /// Repos waiting for a capture decision, as the last broadcast listed them.
    repo_pending: Vec<PendingRepo>,
    /// Per-repo capture state. `take_health` carries it into the broadcast health.
    capture: Vec<CaptureHealth>,
    /// Change card log store.
    cards: CardStore,
    /// Latched when a full Remove Rocky request starts; stays set for this process.
    cards_removed: bool,
    /// Last-known quote translation readiness and install progress.
    translate: TranslateStatus,
    /// Installed syntax dictionary packs and the glossary they serve.
    packs: InstalledPacks,
    /// Lightweight desktop inbox badge summary.
    inbox: InboxSummary,
    /// Monotonic revision incremented on Knowledge Explorer mutations.
    knowledge_revision: u64,
}

impl Shared {
    /// Recomposes the broadcast health from the ingest counters, the current
    /// gaps, and settings readability. Returns it and whether it moved.
    fn take_health(&mut self) -> (Health, bool) {
        let mut next = self.counters.clone();
        next.gaps = self.gaps.to_vec();
        next.settings_unreadable = self.settings_unreadable;
        next.setup = self.setup.clone();
        next.capture = self.capture.clone();
        let changed = next != self.health;
        if changed {
            self.health = next.clone();
        }
        (next, changed)
    }

    /// Records every agent the desk can have been told about, so a later
    /// removal can name it. Replay writes agents without an upsert broadcast;
    /// call this after it.
    fn remember_agents(&mut self) {
        for agent in self.state.agents() {
            self.last_known.insert(agent.key.clone(), agent);
        }
    }
}

/// Opens history, prunes expired segments, and replays into local `StatusState`
/// and `Gaps` using `repo_cache` outside `shared.lock()`, acquiring the lock
/// only for the final state swap and `remember_agents`.
#[allow(clippy::too_many_arguments)]
fn startup_replay_with(
    home: &Path,
    spool: &Path,
    settings: &Settings,
    now: u64,
    shared: &Arc<Mutex<Shared>>,
    ingest: &mut Ingestor,
    repo_cache: &mut RepoCache,
    log: &RotatingLog,
    resolve: &mut dyn FnMut(&str) -> RepoInfo,
) -> History {
    let mut history = History::open(&history_dir(home), HISTORY_CAP_BYTES, settings.history);
    if settings.history {
        if let Err(e) = history.prune_old(now) {
            log.line(&format!("history prune failed: {e}"));
        }
        let mut replayed_state = StatusState::new();
        replayed_state.set_tool_text(settings.tool_text);
        replayed_state.set_prompts_enabled(settings.cards);
        let mut replayed_gaps = Gaps::new();
        let mut repo_of = |cwd: &str| repo_cache.resolve_with(cwd, Instant::now(), resolve);
        let srcs = replay(
            &history,
            &mut replayed_state,
            &mut replayed_gaps,
            &mut repo_of,
        );
        ingest.seed_applied(spool, &srcs);
        let mut s = shared.lock().unwrap();
        s.state = replayed_state;
        s.gaps = replayed_gaps;
        s.remember_agents();
    } else if let Err(e) = history.set_enabled(false) {
        log.line(&format!("history disable failed: {e}"));
    }
    history
}

/// One full snapshot, used by the subscriber closure and the startup broadcast.
fn snapshot_of(s: &Shared) -> ServerMsg {
    ServerMsg::Snapshot {
        agents: s.state.agents(),
        aggregate: s.state.aggregate(),
        health: s.health.clone(),
        settings: s.settings.clone(),
        repo_pending: s.repo_pending.clone(),
        translate: s.translate.clone(),
        syntax: s.packs.glossary(),
        inbox: s.inbox.clone(),
        knowledge_revision: s.knowledge_revision,
    }
}

fn main() {
    let home = rocky_home();
    std::fs::create_dir_all(desk_dir(&home)).ok();
    let log = Arc::new(RotatingLog::new(&log_path(&home)));

    // Panic hook: log, then abort. Counts/lifecycle only.
    rockyd::log::install_panic_hook(Arc::clone(&log));

    let spool = spool_dir(&home);
    if let Err(e) = std::fs::create_dir_all(&spool) {
        log.line(&format!("cannot create spool dir, exiting: {e}"));
        std::process::exit(1);
    }

    // Bind BEFORE touching the spool, settings, or history: a second daemon
    // must fail here (exit 3) without ingesting, pruning, or deleting anything.
    // The placeholder history is disabled and read-only until settings load.
    // The setup status comes from local files only (no Node run), so the first
    // snapshot a desk reads already carries the real consent state.
    let setup = startup_setup(&home);
    let (packs, pack_logs) = InstalledPacks::load(&home);
    for line in pack_logs {
        log.line(&line);
    }
    let shared = Arc::new(Mutex::new(Shared {
        state: StatusState::new(),
        last_known: HashMap::new(),
        counters: Health::default(),
        health: Health {
            setup: setup.clone(),
            ..Health::default()
        },
        settings: Settings::default(),
        settings_unreadable: false,
        gaps: Gaps::new(),
        setup,
        repo_pending: Vec::new(),
        capture: Vec::new(),
        cards: CardStore::new(home.clone()),
        cards_removed: false,
        translate: TranslateStatus::default(),
        packs,
        inbox: InboxSummary::default(),
        knowledge_revision: 0,
    }));

    let hub = Arc::new(Hub::new());
    let snapshot_shared = Arc::clone(&shared);
    let snapshot: Arc<dyn Fn() -> ServerMsg + Send + Sync> =
        Arc::new(move || snapshot_of(&snapshot_shared.lock().unwrap()));

    let (control_tx, control_rx) = mpsc::channel();
    let _server = match serve(&home, Arc::clone(&hub), snapshot, control_tx) {
        Ok(h) => h,
        Err(BindError::Taken) => {
            log.line("pipe taken (another rockyd, or squatted)");
            std::process::exit(3);
        }
        Err(BindError::PathTooLong) => {
            log.line("socket path too long");
            std::process::exit(1);
        }
        Err(BindError::Io(e)) => {
            log.line(&format!("pipe bind failed, exiting: {e}"));
            std::process::exit(1);
        }
    };
    log.line("serving");

    // 1. Settings, markers, and the machine's tool-text flag before replay, so
    // replayed events drop text exactly like live ones.
    let loaded = settings::load(&settings_path(&home));
    if loaded.unreadable {
        log.line("settings unreadable, using defaults");
    }
    if let Err(e) = settings::sync_markers(&home, &loaded.settings) {
        log.line(&format!("marker sync failed: {e}"));
    }
    let settings = loaded.settings;
    let mut translator = Translator::new(home.clone());
    {
        let mut s = shared.lock().unwrap();
        s.settings = settings.clone();
        s.settings_unreadable = loaded.unreadable;
        s.state.set_tool_text(settings.tool_text);
        s.state.set_prompts_enabled(settings.cards);
        s.translate = translator.status().clone();
    }

    // 2. Prune the spool; keep its gap for the startup gap record.
    let now = now_ms();
    let mut ingest = Ingestor::new();
    let pruned = match prune(&spool, MAX_FILES, MAX_BYTES, now) {
        Ok(pruned) => {
            ingest.health.spool_dropped += pruned.deleted;
            if pruned.deleted > 0 {
                log.line(&format!("pruned {} spool files at start", pruned.deleted));
            }
            Some(pruned)
        }
        Err(e) => {
            log.line(&format!("start prune failed: {e}"));
            None
        }
    };

    // 3. History off deletes old segments and skips replay; on prunes, replays
    // into local state with the persistent cwd cache outside shared.lock(),
    // seeds the ingestor with every replayed src, and swaps into Shared.
    let mut repo_cache = RepoCache::new();
    let mut resolve = resolve_repo;
    let mut history = startup_replay_with(
        &home,
        &spool,
        &settings,
        now,
        &shared,
        &mut ingest,
        &mut repo_cache,
        &log,
        &mut resolve,
    );

    // 4. The startup prune gap: in history first (outside shared.lock()), then
    // in health and on every live timeline.
    if let Some(gap) = pruned.and_then(|p| p.gap) {
        let line = HistoryLine {
            v: HISTORY_VERSION,
            body: HistoryBody::Gap(gap),
            src: None,
        };
        let full_gap = match history.append(&line, now) {
            Ok(full) => full,
            Err(e) => {
                log.line(&format!("history append failed: {e}"));
                None
            }
        };
        let mut s = shared.lock().unwrap();
        s.gaps.push(gap);
        s.state.record_gap(&gap);
        if let Some(full) = full_gap {
            s.gaps.push(full);
            s.state.record_gap(&full);
        }
    }

    // 5. Initial ingest through the same path as rescans. Discovery queues config
    // dirs only under approved consent, so the guard checks before the ingest and
    // again after it.
    let workers = thread::available_parallelism().map_or(1, |n| n.get().min(4));
    let mut cards = Engine::new(home.clone(), workers);
    cards.set_enabled(settings.cards);
    let mut queries = CardQueryLoop::new(home.clone(), cards.worker_count());
    let inbox = InboxWorker::new(home.clone());
    let knowledge = KnowledgeWorker::new(home.clone());
    let config_pack = ConfigPackWorker::new(home.clone());
    // Live syntax notes always run; the live setting and pack coverage gate what they send.
    let mut syntax = SyntaxNotes::new(home.clone());

    let mut guards = GuardLoop::new(home.clone(), &log, now_ms());
    guards.check(&shared, &hub, &log);
    rescan(
        &spool,
        &shared,
        &hub,
        &log,
        &mut ingest,
        &mut history,
        &mut repo_cache,
        &mut guards,
        &mut cards,
        None,
        None,
    );
    guards.check(&shared, &hub, &log);
    inbox.refresh_all(known_inbox_roots(&shared, &guards), now_ms());
    let mut config_dirs = claude_config_dirs(&home);
    let mut captures = CaptureLoop::new(home.clone(), &log);
    captures.check(&guards.allowed_roots());

    // 6. Settle what replay and ingest produced, and drop day-old history and
    // gaps. Runs after ingest so pending spool events are never idled away.
    tick_once(&shared, &mut history, &hub, &log);

    // 7. One full snapshot for desks that connected during startup.
    {
        let msg = snapshot_of(&shared.lock().unwrap());
        hub.broadcast(&msg);
    }

    // Watcher events (and errors) only trigger a rescan; paths untrusted.
    let (watch_tx, watch_rx) = mpsc::channel::<()>();
    let _watcher: Option<RecommendedWatcher> =
        match notify::recommended_watcher(move |res: Result<notify::Event, notify::Error>| {
            let _ = res;
            let _ = watch_tx.send(());
        }) {
            Ok(mut w) => {
                if let Err(e) = w.watch(&spool, RecursiveMode::NonRecursive) {
                    log.line(&format!("watch failed, polling only: {e}"));
                    None
                } else {
                    Some(w)
                }
            }
            Err(e) => {
                log.line(&format!("watcher unavailable, polling only: {e}"));
                None
            }
        };

    let mut last_rescan = Instant::now();
    let mut last_tick = Instant::now();
    loop {
        // Drain every pending control request so shutdown stays prompt and a
        // burst of sets/timelines never waits for the next rescan.
        while let Ok(ctrl) = control_rx.try_recv() {
            if route_syntax_note_ack(&ctrl, &mut syntax, &shared, now_ms()) {
                continue;
            }
            let Some(ctrl) = route_inbox_control(ctrl, &inbox, &shared, &guards, now_ms()) else {
                continue;
            };
            let Some(ctrl) = route_knowledge_control(ctrl, &knowledge, &shared, &guards, now_ms())
            else {
                continue;
            };
            let Some(ctrl) = route_config_pack_control(ctrl, &config_pack) else {
                continue;
            };
            let owned_roots = captures.owned_roots();
            let action = handle_control(
                ctrl,
                &shared,
                &mut history,
                &hub,
                &log,
                &home,
                &owned_roots,
                &mut cards,
                &mut queries,
                &mut guards,
                &mut translator,
            );
            if matches!(action, LoopAction::DisableSyntaxNotes) {
                // An off/on pair can arrive before the next service pass.
                syntax.live_off();
            }
            if let LoopAction::Stop {
                id,
                reply,
                flushed,
                quit,
            } = action
            {
                // Wait for the client thread to flush the ack before
                // exiting: without this, `process::exit` can race the
                // writer thread and the client never sees the ack. Only
                // when the ack was accepted — otherwise the client is
                // already gone, so exit immediately. Bounded so a dead
                // client can't wedge shutdown; the pipe dies either way.
                if reply
                    .send(ServerMsg::Ack {
                        id,
                        ok: true,
                        error: None,
                        cleanup_errors: 0,
                        notes: Vec::new(),
                    })
                    .is_ok()
                {
                    let _ = flushed.recv_timeout(Duration::from_secs(5));
                }
                log.line(if quit {
                    "quit requested, exiting"
                } else {
                    "stop requested, exiting"
                });
                // `process::exit` runs no destructors, so child processes are stopped here.
                let _ = translator.service(false);
                captures.shutdown(&log);
                std::process::exit(0);
            }
        }

        // Coalesce watcher triggers; never block the loop on them.
        let mut triggered = false;
        while watch_rx.try_recv().is_ok() {
            triggered = true;
        }
        let now = Instant::now();
        let rescan_due = now.duration_since(last_rescan) >= RESCAN_EVERY;
        if rescan_due {
            triggered = true;
            last_rescan = now;
        }
        if triggered {
            rescan(
                &spool,
                &shared,
                &hub,
                &log,
                &mut ingest,
                &mut history,
                &mut repo_cache,
                &mut guards,
                &mut cards,
                Some(&mut captures),
                Some(&mut syntax),
            );
            config_dirs = claude_config_dirs(&home);
        }
        if rescan_due && let Some(status) = translator.check() {
            publish_translate(status, &shared, &hub);
        }

        let now = Instant::now();
        if now.duration_since(last_tick) >= TICK_EVERY {
            last_tick = now;
            tick_once(&shared, &mut history, &hub, &log);
            reload_syntax_packs(&home, &shared, &hub, &log);
            guards.check(&shared, &hub, &log);
            captures.check(&guards.allowed_roots());
            config_dirs = claude_config_dirs(&home);
            inbox.refresh_all(known_inbox_roots(&shared, &guards), now_ms());
        }

        guards.service(&shared, &hub, &log);
        // ponytail: rebuilt every 25 ms; cache it on the guard if the set grows large.
        let capture_results = captures.service(&guards.allowed_roots(), &shared, &hub, &log);
        cards.on_capture(&capture_results);
        service_syntax_notes(
            &mut syntax,
            &capture_results,
            &captures.allowed_owned_roots(),
            &cards,
            &shared,
            &hub,
            &log,
            now_ms(),
        );
        if service_cards(
            &mut cards,
            &captures.owned_roots(),
            &config_dirs,
            &shared,
            &hub,
            &log,
        ) {
            inbox.refresh_risky(now_ms());
        }
        service_inbox(&inbox, &shared, &hub);
        service_knowledge(&knowledge, &inbox, &shared, &hub);
        service_config_pack(&config_pack, &home, &shared, &hub, &log);
        service_queries(&mut queries, &shared, &mut translator, &hub, &log);
        service_translate(&mut translator, &shared, &hub, &log);
        thread::sleep(Duration::from_millis(25));
    }
}

/// Broadcasts the final state for a key the machine reported as removed: a
/// `Remove` carrying the last-known status, or an upsert when a later event in
/// the same pass re-added it.
fn push_removal(s: &mut Shared, msgs: &mut Vec<ServerMsg>, key: &AgentKey) {
    match s.state.get(key) {
        None => {
            if let Some(agent) = s.last_known.remove(key) {
                msgs.push(ServerMsg::Status {
                    op: StatusOp::Remove,
                    agent,
                });
            }
        }
        Some(agent) => {
            s.last_known.insert(key.clone(), agent.clone());
            msgs.push(ServerMsg::Status {
                op: StatusOp::Upsert,
                agent,
            });
        }
    }
}

/// Ingest the spool once, then broadcast one Status per changed key, one
/// Remove per dropped key, and a Health message when health moved. Lock
/// discipline: collect messages under the state lock, release it, broadcast.
#[allow(clippy::too_many_arguments)]
fn rescan(
    spool: &Path,
    shared: &Arc<Mutex<Shared>>,
    hub: &Hub,
    log: &RotatingLog,
    ingest: &mut Ingestor,
    history: &mut History,
    repo_cache: &mut RepoCache,
    guards: &mut GuardLoop,
    cards: &mut Engine,
    captures: Option<&mut CaptureLoop>,
    // `None` when no live channel is wired, as in replay-only callers and their tests.
    syntax: Option<&mut SyntaxNotes>,
) {
    let mut repo_of = resolve_repo;
    rescan_with(
        spool,
        shared,
        hub,
        log,
        ingest,
        history,
        repo_cache,
        guards,
        cards,
        captures,
        syntax,
        &mut repo_of,
    );
}

fn push_status_upserts(
    s: &mut Shared,
    keys: impl IntoIterator<Item = AgentKey>,
    msgs: &mut Vec<ServerMsg>,
) -> usize {
    let mut pushed = 0;
    for key in keys {
        if let Some(agent) = s.state.get(&key) {
            s.last_known.insert(key, agent.clone());
            msgs.push(ServerMsg::Status {
                op: StatusOp::Upsert,
                agent,
            });
            pushed += 1;
        }
    }
    pushed
}

#[allow(clippy::too_many_arguments)]
fn rescan_with(
    spool: &Path,
    shared: &Arc<Mutex<Shared>>,
    hub: &Hub,
    log: &RotatingLog,
    ingest: &mut Ingestor,
    history: &mut History,
    repo_cache: &mut RepoCache,
    guards: &mut GuardLoop,
    cards: &mut Engine,
    captures: Option<&mut CaptureLoop>,
    syntax: Option<&mut SyntaxNotes>,
    resolve: &mut dyn FnMut(&str) -> RepoInfo,
) {
    let now = now_ms();

    // Phase 1 (unlocked): scan spool once, retry applied deletes, and read/parse *.json.
    let staged = ingest.stage(spool);
    if staged.is_empty() {
        ingest.health.spool_pending = staged.unconsumed();
        let health_msg = {
            let mut s = shared.lock().unwrap();
            s.counters = ingest.health.clone();
            let (health, changed) = s.take_health();
            changed.then_some(ServerMsg::Health { health })
        };
        if let Some(msg) = health_msg {
            hub.broadcast(&msg);
            log.line(&format!(
                "ingest: 0 agents updated, {} files pending",
                ingest.health.spool_pending
            ));
        }
        return;
    }

    // Phase 2 (unlocked): pre-resolve candidate cwds outside shared.lock()
    // using the bounded persistent TTL RepoCache.
    let candidate_cwds = if staged.has_non_start_cwd() {
        let s = shared.lock().unwrap();
        staged.candidate_cwds(|sid| s.state.session_needs_repo(sid))
    } else {
        staged.candidate_cwds(|_| false)
    };
    let mut resolved_repos: HashMap<String, RepoInfo> =
        HashMap::with_capacity(candidate_cwds.len());
    for cwd in candidate_cwds {
        let info = repo_cache.resolve_with(&cwd, Instant::now(), resolve);
        resolved_repos.insert(cwd, info);
    }
    let mut lookup_repo = |cwd: &str| {
        resolved_repos
            .get(cwd)
            .cloned()
            .unwrap_or_else(|| fallback_repo(cwd))
    };

    // Phase 3 (locked, pure in-memory): apply staged records to StatusState.
    let (mut msgs, upserts, mut out, pending, cards_enabled) = {
        let mut guard = shared.lock().unwrap();
        let s = &mut *guard;
        let (mut out, pending) = ingest.apply_staged(staged, &mut s.state, &mut lookup_repo, now);
        for gap in &out.gaps {
            s.gaps.push(*gap);
            s.state.record_gap(gap);
        }
        let cards_enabled = s.settings.cards && !s.cards_removed;
        let mut prompt_upserts = Vec::new();
        if cards_enabled {
            for prompt in &out.prompts {
                let live_prompt = PromptText {
                    text: prompt.text.clone(),
                    truncated: prompt.truncated,
                };
                if let Some(key) =
                    s.state
                        .set_prompt(&prompt.session_id, prompt.recv_ms, live_prompt)
                    && !out.changes.upserted.contains(&key)
                    && !prompt_upserts.contains(&key)
                {
                    prompt_upserts.push(key);
                }
            }
        } else {
            out.prompts.clear();
        }
        guards.rescanned(&out.config_locations, &s.state.session_roots());
        let mut msgs = Vec::with_capacity(
            out.changes.upserted.len() + prompt_upserts.len() + out.changes.removed.len() + 1,
        );
        let upserts = push_status_upserts(
            s,
            out.changes.upserted.iter().cloned().chain(prompt_upserts),
            &mut msgs,
        );
        for key in &out.changes.removed {
            push_removal(s, &mut msgs, key);
        }
        if cards_enabled {
            let sessions_starting: HashSet<&str> = out
                .events
                .iter()
                .filter(|(ev, _)| {
                    ev.hook_event_name == "SessionStart"
                        && ev.cwd.as_deref().is_some_and(|c| !c.trim().is_empty())
                })
                .map(|(ev, _)| ev.session_id.as_str())
                .collect();
            for (ev, _) in &out.events {
                if !sessions_starting.contains(ev.session_id.as_str())
                    && let Some(repo) = s.state.session_repo(&ev.session_id)
                {
                    cards.seed_session_repo_if_absent(&ev.session_id, repo);
                }
            }
        }
        (msgs, upserts, out, pending, cards_enabled)
    };

    // Phase 4 (unlocked): write history batch once, then delete/quarantine spool files.
    let history_gap = ingest.commit_staged(spool, pending, history, now, &mut out);

    // Phase 5 (brief lock, pure in-memory): apply any HistoryFull gap and refresh health.
    let (health, health_changed) = {
        let mut s = shared.lock().unwrap();
        if let Some(gap) = history_gap {
            s.gaps.push(gap);
            s.state.record_gap(&gap);
        }
        s.counters = ingest.health.clone();
        let (health, health_changed) = s.take_health();
        if health_changed {
            msgs.push(ServerMsg::Health {
                health: health.clone(),
            });
        }
        (health, health_changed)
    };

    for m in &msgs {
        hub.broadcast(m);
    }
    if cards_enabled {
        let mut cached_resolve = |cwd: &str| repo_cache.resolve_with(cwd, Instant::now(), resolve);
        let flushes = cards.on_ingest(&out, &mut cached_resolve, now);
        if let Some(cap) = captures {
            let (live_on, covered) = {
                let s = shared.lock().unwrap();
                (s.settings.syntax_notes_live, s.packs.coverage())
            };
            if live_on && flushes.iter().any(|request| request.edit.is_some()) {
                // Apply pending consent changes before admitting edits from the child's root list.
                cap.refresh_inputs_if_needed(&guards.allowed_roots());
                hand_flush_edits(&flushes, &cap.allowed_owned_roots(), syntax, &covered);
            }
            for req in flushes {
                cap.flush(&req.root, now);
            }
        }
    }
    if out.history_errors > 0 {
        log.line(&format!(
            "history: {} lines not written",
            out.history_errors
        ));
    }
    if upserts > 0 || health_changed {
        log.line(&format!(
            "ingest: {upserts} agents updated, {} files pending",
            health.spool_pending
        ));
    }
}

/// Tells the syntax-note worker about the direct edits its following captures will cover.
///
/// Only a direct `EditDone` flush carries an edit, and only a root capture owns right now is
/// admitted: command flushes and turn-close catch-ups reach capture exactly as before, and an
/// unowned repo never enters the awaited map or logs its path on expiry. An edit whose language
/// has no installed pack can never produce a note, so it is rejected here too and cannot replace
/// an awaited covered edit for the same root. A caller without a live channel, or with the live
/// setting off, admits no edit at all.
fn hand_flush_edits(
    flushes: &[FlushRequest],
    owned_roots: &std::collections::BTreeSet<String>,
    mut notes: Option<&mut SyntaxNotes>,
    covered: &PackCoverage,
) {
    let Some(notes) = notes.as_mut() else {
        return;
    };
    for req in flushes {
        let Some(edit) = req.edit.clone() else {
            continue;
        };
        if root_allowed(&edit.root, owned_roots) && covered.covers(lang_for_path(&edit.file_rel)) {
            notes.on_edit(edit);
        }
    }
}

/// Whether `root` is one of `allowed`, compared with the canonical spelling the worker uses.
fn root_allowed(root: &str, allowed: &std::collections::BTreeSet<String>) -> bool {
    let canonical = canonical_path(root, cfg!(windows));
    allowed
        .iter()
        .any(|candidate| canonical_path(candidate, cfg!(windows)) == canonical)
}

/// Hands one capture receipt to the syntax-note worker and broadcasts what it produced.
///
/// Both consent gates are read here, at the dispatch and broadcast boundary: receipts for roots
/// capture no longer owns are not dispatched, a note or awaited edit for a root whose capture or
/// card consent ended is discarded before it can reveal a path, and only a still-allowed note is
/// stamped and broadcast. The current pack coverage and live setting are read in the same pass,
/// so a pack removed or a setting switched off mid-job cannot surface a stale note. A note whose
/// turn has closed is not shown live: the same `AgentKey` can already belong to a newer turn
/// whose card the desk does not know yet.
#[allow(clippy::too_many_arguments)]
fn service_syntax_notes(
    notes: &mut SyntaxNotes,
    capture_results: &[CaptureResult],
    owned_roots: &std::collections::BTreeSet<String>,
    cards: &Engine,
    shared: &Arc<Mutex<Shared>>,
    hub: &Hub,
    log: &RotatingLog,
    now_ms: u64,
) {
    let (cards_on, live_on, covered) = {
        let s = shared.lock().unwrap();
        (
            s.settings.cards && !s.cards_removed,
            s.settings.syntax_notes_live,
            s.packs.coverage(),
        )
    };
    let no_roots = std::collections::BTreeSet::new();
    let allowed = if cards_on { owned_roots } else { &no_roots };
    let admitted: Vec<CaptureResult> = capture_results
        .iter()
        .filter(|result| root_allowed(&result.root, allowed))
        .cloned()
        .collect();
    if live_on {
        notes.on_capture(&admitted, covered, now_ms);
    }
    let mut closed_turn = 0usize;
    for msg in notes.service(allowed, covered, live_on, now_ms) {
        if let ServerMsg::SyntaxNote { note } = &msg
            && !cards.note_is_current(note)
        {
            closed_turn += 1;
            continue;
        }
        hub.broadcast(&msg);
    }
    if closed_turn > 0 {
        log.line(&format!(
            "syntax-note: notes dropped turn_ended={closed_turn}"
        ));
    }
    for line in notes.drain_log() {
        log.line(&line);
    }
}

/// Routes a syntax-note ack, which needs no reply. Returns whether the message was one.
///
/// Acks reach the loop even with the live setting off; without an emitted note there is nothing
/// to log and no reply is owed. Everything else falls through to `handle_control`.
fn route_syntax_note_ack(
    ctrl: &Control,
    notes: &mut SyntaxNotes,
    shared: &Arc<Mutex<Shared>>,
    now_ms: u64,
) -> bool {
    let Control::SyntaxNoteAck { ack } = ctrl else {
        return false;
    };
    // Snapshot the served pack label per concept, then drop the shared lock before the exposure
    // log touches the disk.
    let packs: HashMap<u8, String> = shared
        .lock()
        .unwrap()
        .packs
        .glossary()
        .entries
        .into_iter()
        .map(|entry| (entry.concept, entry.pack))
        .collect();
    notes.on_ack(ack, &|concept| packs.get(&concept).cloned(), now_ms);
    true
}

fn known_inbox_roots(shared: &Arc<Mutex<Shared>>, guards: &GuardLoop) -> Vec<String> {
    let mut roots = {
        let s = shared.lock().unwrap();
        let mut r = s.state.session_roots();
        for pending in &s.repo_pending {
            r.push(pending.main.clone());
        }
        r
    };
    roots.extend(guards.allowed_roots());
    roots
}

fn route_inbox_control(
    ctrl: Control,
    inbox: &InboxWorker,
    shared: &Arc<Mutex<Shared>>,
    guards: &GuardLoop,
    now_ms: u64,
) -> Option<Control> {
    match ctrl {
        Control::InboxQuery {
            id,
            repo_key,
            include_snoozed,
            reply,
        } => {
            let roots = known_inbox_roots(shared, guards);
            inbox.query(id, repo_key, include_snoozed, roots, now_ms, reply);
            None
        }
        Control::InboxAct {
            id,
            item_id,
            lane,
            action,
            snooze_ms,
            reason,
            repo_key,
            reply,
        } => {
            let roots = known_inbox_roots(shared, guards);
            inbox.act(
                id,
                InboxActRequest {
                    item_id,
                    lane,
                    action,
                    snooze_ms,
                    reason,
                    repo_key,
                },
                roots,
                now_ms,
                reply,
            );
            None
        }
        Control::InboxBatchAct {
            id,
            item_ids,
            action,
            reason,
            repo_key,
            reply,
        } => {
            let roots = known_inbox_roots(shared, guards);
            inbox.batch_act(
                id,
                InboxBatchActRequest {
                    item_ids,
                    action,
                    reason,
                    repo_key,
                },
                roots,
                now_ms,
                reply,
            );
            None
        }
        other => Some(other),
    }
}

fn service_inbox(inbox: &InboxWorker, shared: &Arc<Mutex<Shared>>, hub: &Hub) {
    for summary in inbox.drain_updates() {
        shared.lock().unwrap().inbox = summary.clone();
        hub.broadcast(&ServerMsg::InboxUpdated { summary });
    }
}

fn route_knowledge_control(
    ctrl: Control,
    knowledge: &KnowledgeWorker,
    shared: &Arc<Mutex<Shared>>,
    guards: &GuardLoop,
    now_ms: u64,
) -> Option<Control> {
    match ctrl {
        Control::KnowledgeQuery {
            id,
            repo_key,
            kind,
            status,
            search,
            cursor,
            limit,
            reply,
        } => {
            let roots = known_inbox_roots(shared, guards);
            knowledge.query(
                id,
                KnowledgeQueryRequest {
                    repo_key,
                    kind,
                    status,
                    search,
                    cursor,
                    limit,
                },
                roots,
                reply,
            );
            None
        }
        Control::KnowledgeDetail {
            id,
            kind,
            item_id,
            repo_key,
            reply,
        } => {
            let roots = known_inbox_roots(shared, guards);
            knowledge.detail(
                id,
                KnowledgeDetailRequest {
                    kind,
                    item_id,
                    repo_key,
                },
                roots,
                reply,
            );
            None
        }
        Control::KnowledgeAct {
            id,
            item_id,
            action,
            reason,
            repo_key,
            reply,
        } => {
            let roots = known_inbox_roots(shared, guards);
            knowledge.act(
                id,
                KnowledgeActRequest {
                    item_id,
                    action,
                    reason,
                    repo_key,
                },
                roots,
                now_ms,
                reply,
            );
            None
        }
        other => Some(other),
    }
}

fn route_config_pack_control(ctrl: Control, config_pack: &ConfigPackWorker) -> Option<Control> {
    match ctrl {
        Control::ConfigGet { id, reply } => {
            config_pack.config_get(id, reply);
            None
        }
        Control::ConfigSet { id, patch, reply } => {
            config_pack.config_set(id, patch, reply);
            None
        }
        Control::PackList { id, reply } => {
            config_pack.pack_list(id, reply);
            None
        }
        Control::PackAct {
            id,
            pack_id,
            action,
            reply,
        } => {
            config_pack.pack_act(id, pack_id, action, reply);
            None
        }
        other => Some(other),
    }
}

fn service_knowledge(
    knowledge: &KnowledgeWorker,
    inbox: &InboxWorker,
    shared: &Arc<Mutex<Shared>>,
    hub: &Hub,
) {
    for (revision, roots, ts) in knowledge.drain_updates() {
        shared.lock().unwrap().knowledge_revision = revision;
        hub.broadcast(&ServerMsg::KnowledgeUpdated { revision });
        inbox.refresh_all(roots, ts);
    }
}

fn force_reload_syntax_packs(
    home: &Path,
    shared: &Arc<Mutex<Shared>>,
    hub: &Hub,
    log: &RotatingLog,
) {
    let (packs, lines) = InstalledPacks::load(home);
    for line in lines {
        log.line(&line);
    }
    let glossary = packs.glossary();
    shared.lock().unwrap().packs = packs;
    hub.broadcast(&ServerMsg::SyntaxGlossary { glossary });
}

fn service_config_pack(
    config_pack: &ConfigPackWorker,
    home: &Path,
    shared: &Arc<Mutex<Shared>>,
    hub: &Hub,
    log: &RotatingLog,
) {
    for update in config_pack.drain_updates() {
        match update {
            ConfigPackUpdate::Config(config) => {
                hub.broadcast(&ServerMsg::ConfigState { id: None, config });
            }
            ConfigPackUpdate::Packs(packs) => {
                force_reload_syntax_packs(home, shared, hub, log);
                hub.broadcast(&ServerMsg::PackList { id: None, packs });
            }
        }
    }
}

fn service_cards(
    cards: &mut Engine,
    owned_roots: &std::collections::BTreeSet<String>,
    config_dirs: &[std::path::PathBuf],
    shared: &Arc<Mutex<Shared>>,
    hub: &Hub,
    log: &RotatingLog,
) -> bool {
    use rockyd::cards::storage::Publication;

    let ctx = {
        let s = shared.lock().unwrap();
        EngineCtx {
            cards: s.settings.cards && !s.cards_removed,
            owned_roots: owned_roots.clone(),
            capture: s.capture.clone(),
            gaps: s.gaps.to_vec(),
            config_dirs: config_dirs.to_vec(),
        }
    };
    let mut errs = 0u64;
    let appended = cards.poll_with_publish(now_ms(), &ctx, |card, mode, target_seen| {
        let mut s = shared.lock().unwrap();
        match s.cards.poll_publish(card, mode, target_seen, |_| errs += 1) {
            Ok(outcome) => outcome,
            Err(error) => {
                errs += 1;
                if error.kind() == std::io::ErrorKind::NotFound {
                    Publication::Removed
                } else {
                    Publication::Rejected
                }
            }
        }
    });
    let panics = cards.take_worker_panics();
    if panics > 0 {
        log.line(&format!("cards: {panics} worker panics"));
    }
    if errs > 0 {
        log.line(&format!("cards: {errs} append errors"));
    }
    let has_changes = !appended.is_empty();
    broadcast_appended_cards(appended, hub, log);
    has_changes
}

fn broadcast_appended_cards(appended: Vec<rocky_proto::cards::Card>, hub: &Hub, log: &RotatingLog) {
    let mut skipped = 0u64;
    for card in appended {
        match rockyd::cards::detail::build_card_broadcast(card) {
            Some(msg) => hub.broadcast(&msg),
            None => skipped += 1,
        }
    }
    if skipped > 0 {
        log.line(&format!("cards: {skipped} broadcasts too large"));
    }
}

fn service_queries(
    queries: &mut CardQueryLoop,
    shared: &Arc<Mutex<Shared>>,
    translator: &mut Translator,
    hub: &Hub,
    log: &RotatingLog,
) {
    let translate_quotes = shared.lock().unwrap().settings.translate_quotes;
    queries.service_with(&mut |msg, to, cards_quotes| {
        attach_translations(msg, to, cards_quotes, translate_quotes, translator);
    });
    for msg in queries.take_related() {
        hub.broadcast(&msg);
    }
    let panics = queries.take_worker_panics();
    if panics > 0 {
        log.line(&format!("cards: {panics} query worker panics"));
    }
}

fn attach_translations(
    msg: &mut ServerMsg,
    to: QuoteLang,
    cards_quotes: &[CardsQuote],
    enabled: bool,
    translator: &mut Translator,
) {
    if !enabled {
        return;
    }
    match msg {
        ServerMsg::CardDetail { card, .. } => {
            let quotes = distinct_block_quotes(&card.blocks);
            if quotes.is_empty() {
                return;
            }
            let card_id = card.card_id.clone();
            let detail = translator.on_detail(enabled, &card_id, to, &quotes);
            if detail.hits.is_empty() && detail.pending.is_empty() {
                return;
            }
            let mut frame_len = encode(msg).len();
            let ServerMsg::CardDetail {
                translations,
                pending,
                ..
            } = msg
            else {
                unreachable!();
            };
            let overflow =
                fill_under_cap(&mut frame_len, "translations", translations, detail.hits);
            // Pending keys past the cap are dropped: the desk shows the original for them.
            fill_under_cap(&mut frame_len, "pending", pending, detail.pending);
            if !overflow.is_empty() {
                translator.push_later(&card_id, overflow);
            }
        }
        ServerMsg::Cards { .. } => {
            if cards_quotes.is_empty() {
                return;
            }
            let mut full_quotes = Vec::with_capacity(cards_quotes.len());
            let mut shown_key_by_full_key = HashMap::with_capacity(cards_quotes.len());
            for pair in cards_quotes {
                full_quotes.push(pair.full.clone());
                shown_key_by_full_key.insert(quote_key(&pair.full), quote_key(&pair.shown));
            }
            let hits: Vec<QuoteTranslation> = translator
                .cached(enabled, to, &full_quotes)
                .into_iter()
                .filter_map(|mut item| {
                    item.quote_key = shown_key_by_full_key.get(&item.quote_key)?.clone();
                    Some(item)
                })
                .collect();
            let mut frame_len = encode(msg).len();
            let ServerMsg::Cards { translations, .. } = msg else {
                unreachable!();
            };
            // Tooltips past the cap fall back to the original text.
            fill_under_cap(&mut frame_len, "translations", translations, hits);
        }
        _ => {}
    }
}

/// Appends `items` to a JSON array inside a frame that is `frame_len` bytes long, stopping at the
/// first item that would push the frame past [`LINE_CAP`]. Returns that item and the rest.
///
/// Each item counts its compact JSON plus one byte for the comma. The list is left out of the
/// frame while empty, so the first item also counts `,"<field>":[]`. The estimate is exact or one
/// byte high and the frame never exceeds the cap. One encode per frame instead of one per item.
fn fill_under_cap<T: serde::Serialize>(
    frame_len: &mut usize,
    field: &str,
    list: &mut Vec<T>,
    items: Vec<T>,
) -> Vec<T> {
    let mut iter = items.into_iter();
    while let Some(item) = iter.next() {
        let header = if list.is_empty() { field.len() + 6 } else { 0 };
        let item_len =
            serde_json::to_vec(&item).map_or(usize::MAX, |bytes| bytes.len() + 1 + header);
        if frame_len.saturating_add(item_len) > LINE_CAP {
            let mut rest = vec![item];
            rest.extend(iter);
            return rest;
        }
        *frame_len += item_len;
        list.push(item);
    }
    Vec::new()
}

fn distinct_block_quotes(blocks: &[rocky_proto::cards::Block]) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut quotes = Vec::new();
    for block in blocks {
        if let Some(quote) = &block.quote
            && seen.insert(quote.text.as_str())
        {
            quotes.push(quote.text.clone());
        }
    }
    quotes
}

/// Broadcasts the translate status if desks have not heard it yet.
fn broadcast_translate_change(translator: &mut Translator, shared: &Arc<Mutex<Shared>>, hub: &Hub) {
    if let Some(status) = translator.take_status_change() {
        publish_translate(status, shared, hub);
    }
}

fn publish_translate(status: TranslateStatus, shared: &Arc<Mutex<Shared>>, hub: &Hub) {
    shared.lock().unwrap().translate = status.clone();
    hub.broadcast(&ServerMsg::Translate { status });
}

fn service_translate(
    translator: &mut Translator,
    shared: &Arc<Mutex<Shared>>,
    hub: &Hub,
    log: &RotatingLog,
) {
    let enabled = shared.lock().unwrap().settings.translate_quotes;
    let msgs = translator.service(enabled);
    for line in translator.drain_log() {
        log.line(&line);
    }
    if msgs.is_empty() {
        return;
    }
    {
        let mut s = shared.lock().unwrap();
        for msg in &msgs {
            if let ServerMsg::Translate { status } = msg {
                s.translate = status.clone();
            }
        }
    }
    for msg in &msgs {
        hub.broadcast(msg);
    }
}

/// Reloads the installed packs when `installed.json` moved since the last load,
/// then broadcasts the new glossary.
fn reload_syntax_packs(home: &Path, shared: &Arc<Mutex<Shared>>, hub: &Hub, log: &RotatingLog) {
    if !shared.lock().unwrap().packs.changed_since_load(home) {
        return;
    }
    let (packs, lines) = InstalledPacks::load(home);
    for line in lines {
        log.line(&line);
    }
    let glossary = packs.glossary();
    shared.lock().unwrap().packs = packs;
    hub.broadcast(&ServerMsg::SyntaxGlossary { glossary });
}

/// Minute tick: prune old history (outside `shared.lock()`) and gaps, then
/// broadcast done→idle upserts, ended/child removals, and health when it moved.
fn tick_once(shared: &Arc<Mutex<Shared>>, history: &mut History, hub: &Hub, log: &RotatingLog) {
    let now = now_ms();
    if let Err(e) = history.prune_old(now) {
        log.line(&format!("history prune failed: {e}"));
    }
    let (msgs, removed) = {
        let mut guard = shared.lock().unwrap();
        let s = &mut *guard;
        let changes = s.state.tick(now);
        s.gaps.prune(now);
        let mut msgs = Vec::with_capacity(changes.upserted.len() + changes.removed.len() + 1);
        for key in &changes.upserted {
            if let Some(agent) = s.state.get(key) {
                s.last_known.insert(key.clone(), agent.clone());
                msgs.push(ServerMsg::Status {
                    op: StatusOp::Upsert,
                    agent,
                });
            }
        }
        for key in &changes.removed {
            push_removal(s, &mut msgs, key);
        }
        let (health, health_changed) = s.take_health();
        if health_changed {
            msgs.push(ServerMsg::Health { health });
        }
        (msgs, changes.removed.len())
    };
    for m in &msgs {
        hub.broadcast(m);
    }
    if removed > 0 {
        log.line(&format!("tick: {removed} agents removed"));
    }
}

/// Applies one `set` control request: validate, save, sync the markers and
/// history (outside `shared.lock()`), update in-memory state, broadcast, then
/// return the ack.
#[allow(clippy::too_many_arguments)]
fn handle_set(
    id: u64,
    name: &str,
    value: &Value,
    shared: &Arc<Mutex<Shared>>,
    history: &mut History,
    hub: &Hub,
    log: &RotatingLog,
    home: &Path,
) -> ServerMsg {
    let current = shared.lock().unwrap().settings.clone();
    let next = match settings::apply_set(&current, name, value) {
        Err(e) => {
            return ServerMsg::Ack {
                id,
                ok: false,
                error: Some(e.to_string()),
                cleanup_errors: 0,
                notes: Vec::new(),
            };
        }
        Ok(next) => next,
    };
    if let Err(e) = settings::save(&settings_path(home), &next) {
        log.line(&format!("settings save failed: {e}"));
        return ServerMsg::Ack {
            id,
            ok: false,
            error: Some("save failed".into()),
            cleanup_errors: 0,
            notes: Vec::new(),
        };
    }
    if (next.tool_text != current.tool_text || next.cards != current.cards)
        && let Err(e) = settings::sync_markers(home, &next)
    {
        log.line(&format!("marker sync failed: {e}"));
    }
    if next.history != current.history
        && let Err(e) = history.set_enabled(next.history)
    {
        log.line(&format!("history switch failed: {e}"));
    }

    let mut msgs = Vec::new();
    {
        let mut s = shared.lock().unwrap();
        if next.tool_text != current.tool_text {
            let keys = s.state.set_tool_text(next.tool_text);
            push_status_upserts(&mut s, keys, &mut msgs);
        }
        if next.cards != current.cards {
            let cards_on = next.cards && !s.cards_removed;
            let keys = s.state.set_prompts_enabled(cards_on);
            push_status_upserts(&mut s, keys, &mut msgs);
        }
        s.settings = next.clone();
        s.settings_unreadable = false;
        msgs.push(ServerMsg::Settings {
            settings: next.clone(),
        });
        let (health, changed) = s.take_health();
        if changed {
            msgs.push(ServerMsg::Health { health });
        }
    }
    for m in &msgs {
        hub.broadcast(m);
    }
    ServerMsg::Ack {
        id,
        ok: true,
        error: None,
        cleanup_errors: 0,
        notes: Vec::new(),
    }
}

enum LoopAction {
    Continue,
    DisableSyntaxNotes,
    Stop {
        id: u64,
        reply: SyncSender<ServerMsg>,
        flushed: mpsc::Receiver<()>,
        quit: bool,
    },
}

#[allow(clippy::too_many_arguments)]
fn handle_control(
    ctrl: Control,
    shared: &Arc<Mutex<Shared>>,
    history: &mut History,
    hub: &Hub,
    log: &RotatingLog,
    home: &Path,
    owned_roots: &std::collections::BTreeSet<String>,
    cards: &mut Engine,
    queries: &mut CardQueryLoop,
    guards: &mut GuardLoop,
    translator: &mut Translator,
) -> LoopAction {
    match ctrl {
        Control::Stop {
            id,
            reply,
            flushed,
            quit,
        } => LoopAction::Stop {
            id,
            reply,
            flushed,
            quit,
        },
        Control::Set {
            id,
            name,
            value,
            reply,
        } => {
            let msg = handle_set(id, &name, &value, shared, history, hub, log, home);
            let (cards_on, removed) = {
                let s = shared.lock().unwrap();
                (s.settings.cards, s.cards_removed)
            };
            cards.set_enabled(cards_on && !removed);
            let disable_syntax_notes = name == "syntax_notes_live"
                && value.as_bool() == Some(false)
                && matches!(msg, ServerMsg::Ack { ok: true, .. });
            let _ = reply.send(msg);
            if disable_syntax_notes {
                LoopAction::DisableSyntaxNotes
            } else {
                LoopAction::Continue
            }
        }
        Control::Timeline { id, key, reply } => {
            let entries = shared.lock().unwrap().state.timeline(&key);
            let _ = reply.send(ServerMsg::Timeline { id, key, entries });
            LoopAction::Continue
        }
        Control::Setup { id, action, reply } => {
            if matches!(action, SetupAction::Remove) {
                let mut msgs = Vec::new();
                {
                    let mut s = shared.lock().unwrap();
                    s.cards_removed = true;
                    s.cards.set_removed();
                    let keys = s.state.set_prompts_enabled(false);
                    push_status_upserts(&mut s, keys, &mut msgs);
                }
                for m in &msgs {
                    hub.broadcast(m);
                }
                cards.set_removed();
            }
            guards.setup_request(id, action, reply, shared, hub, log);
            LoopAction::Continue
        }
        Control::RepoDecision {
            id,
            root,
            allow,
            reply,
        } => {
            guards.repo_request(id, root, allow, reply);
            LoopAction::Continue
        }
        Control::Cards {
            id,
            query,
            before,
            limit,
            translate_to,
            reply,
        } => {
            queries.cards(id, query, before, limit, translate_to, reply);
            LoopAction::Continue
        }
        Control::CardDetail {
            id,
            card_id,
            translate_to,
            reply,
        } => {
            queries.card_detail(id, card_id, owned_roots.clone(), translate_to, reply);
            LoopAction::Continue
        }
        Control::BlockDiff {
            id,
            card_id,
            seq,
            page,
            reply,
        } => {
            let (syntax_notes, coverage) = {
                let s = shared.lock().unwrap();
                (s.settings.syntax_notes_in_diff, s.packs.coverage())
            };
            queries.block_diff(
                id,
                card_id,
                seq,
                page,
                owned_roots.clone(),
                syntax_notes,
                coverage,
                reply,
            );
            LoopAction::Continue
        }
        Control::TranslateInstall { id, pair, reply } => {
            let enabled = shared.lock().unwrap().settings.translate_quotes;
            let ack = match translator.install(enabled, pair) {
                Ok(()) => ServerMsg::Ack {
                    id,
                    ok: true,
                    error: None,
                    cleanup_errors: 0,
                    notes: Vec::new(),
                },
                Err(err) => ServerMsg::Ack {
                    id,
                    ok: false,
                    error: Some(err.to_string()),
                    cleanup_errors: 0,
                    notes: Vec::new(),
                },
            };
            let _ = reply.send(ack);
            broadcast_translate_change(translator, shared, hub);
            LoopAction::Continue
        }
        Control::TranslateRemove { id, reply } => {
            match translator.remove() {
                Ok(()) => {
                    shared.lock().unwrap().translate = translator.status().clone();
                    let ack = handle_set(
                        id,
                        "translate_quotes",
                        &serde_json::json!(false),
                        shared,
                        history,
                        hub,
                        log,
                        home,
                    );
                    let _ = reply.send(ack);
                }
                Err(err) => {
                    let _ = reply.send(ServerMsg::Ack {
                        id,
                        ok: false,
                        error: Some(err.to_string()),
                        cleanup_errors: 0,
                        notes: Vec::new(),
                    });
                    broadcast_translate_change(translator, shared, hub);
                }
            }
            LoopAction::Continue
        }
        // The loop routes acks, inbox, knowledge, and config/pack requests before
        // dispatch, so these arms only keep the match exhaustive.
        Control::SyntaxNoteAck { .. }
        | Control::InboxQuery { .. }
        | Control::InboxAct { .. }
        | Control::InboxBatchAct { .. }
        | Control::KnowledgeQuery { .. }
        | Control::KnowledgeDetail { .. }
        | Control::KnowledgeAct { .. }
        | Control::ConfigGet { .. }
        | Control::ConfigSet { .. }
        | Control::PackList { .. }
        | Control::PackAct { .. } => LoopAction::Continue,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rocky_proto::cards::{
        Block, BlockSymbol, BlockVia, CARD_VERSION, Card, CardStatus, Coverage, CoverageState,
        Importance, SymbolKind,
    };
    use rocky_proto::paths::canonical_path;
    use rockyd::cards::store::ObjectRead;
    use rockyd::syntax_pack::PackCoverage;
    use std::path::PathBuf;

    fn disabled_history() -> History {
        History::open(Path::new(""), HISTORY_CAP_BYTES, false)
    }

    fn make_test_shared(home: &Path) -> Arc<Mutex<Shared>> {
        Arc::new(Mutex::new(Shared {
            state: StatusState::new(),
            last_known: HashMap::new(),
            counters: Health::default(),
            health: Health::default(),
            settings: Settings::default(),
            settings_unreadable: false,
            gaps: Gaps::new(),
            setup: SetupHealth::default(),
            repo_pending: Vec::new(),
            capture: Vec::new(),
            cards: CardStore::new(home.to_path_buf()),
            cards_removed: false,
            translate: TranslateStatus::default(),
            packs: InstalledPacks::default(),
            inbox: InboxSummary::default(),
            knowledge_revision: 0,
        }))
    }

    fn make_test_card(home: &Path, card_id: &str) -> Card {
        Card {
            v: CARD_VERSION,
            card_id: card_id.to_string(),
            rev: 1,
            repo_id: "r1".to_string(),
            root: home.to_string_lossy().into_owned(),
            main_root: None,
            branch: Some("main".to_string()),
            session_id: "s-seed".to_string(),
            agent_id: String::new(),
            agent_type: "claude".to_string(),
            parent_card_id: None,
            started_ms: 1_000,
            ended_ms: Some(2_000),
            status: CardStatus::Done,
            prompt: "fix".to_string(),
            prompt_truncated: false,
            importance: Importance::Medium,
            blocks: vec![Block {
                seq: 1,
                path: "src/lib.rs".to_string(),
                symbol: Some(BlockSymbol {
                    kind: SymbolKind::Function,
                    name: "f".to_string(),
                    container: None,
                    exported: true,
                    nth: 0,
                }),
                labels: Vec::new(),
                importance: Importance::Medium,
                via: BlockVia::Edit,
                tool_use_ids: vec!["tu-1".to_string()],
                bash: None,
                before: Some("1".repeat(64)),
                after: Some("2".repeat(64)),
                recorded: true,
                line: Some(1),
                added: Some(1),
                removed: Some(1),
                quote: None,
            }],
            more_count: 0,
            flow: Vec::new(),
            flow_more: 0,
            outside_count: 0,
            reads: Vec::new(),
            reads_more: 0,
            sequence: None,
            cwd: None,
            coverage: Coverage {
                state: CoverageState::Full,
                reasons: Vec::new(),
            },
        }
    }

    #[test]
    fn round3_partial_restart_replay_cannot_publish_over_recorded_edits() {
        check_restart_replay(1, false);
    }

    #[test]
    fn round4_complete_replay_resumes_persisted_revision_two() {
        check_restart_replay(2, false);
    }

    #[test]
    fn round5_late_read_during_cold_revision_one_replay() {
        check_restart_replay(1, true);
    }

    #[test]
    fn round5_late_read_during_cold_revision_two_replay() {
        check_restart_replay(2, true);
    }

    fn check_restart_replay(revision: u32, overlap: bool) {
        use rocky_proto::hook::{Capture, parse_hook_payload_for};
        use rocky_proto::paths::{canonical_path, listening_store_dir, repo_id};
        use rockyd::cards::detail::build_block_diff;
        use rockyd::cards::storage::{Publication, PublicationMode};
        use rockyd::spool::IngestOutput;
        use rockyd::syntax_pack::PackCoverage;
        use std::io::Write;

        let temp = tempfile::tempdir().unwrap();
        let home = temp.path().to_path_buf();
        let root = canonical_path(&home.join("repo").to_string_lossy(), cfg!(windows));
        let store_dir = listening_store_dir(&home, &repo_id(&root, cfg!(windows)));
        std::fs::create_dir_all(store_dir.join("objects")).unwrap();
        let shared = make_test_shared(&home);
        let hub = Hub::new();
        let rx = hub.subscribe_for_test();
        let log = RotatingLog::new(&log_path(&home));
        let owned = std::collections::BTreeSet::from([root.clone()]);
        let repo = RepoInfo {
            root: Some(root.clone()),
            ..stub_repo_resolver("")
        };
        let start = now_ms() - 2_000;
        let event = |key: &str, name: &str, file: Option<&str>| {
            let mut payload = serde_json::json!({
                "hook_event_name": name, "session_id": "replay-session", "turn_id": key, "cwd": root,
            });
            if let Some(file) = file {
                payload["tool_name"] = serde_json::json!("Edit");
                payload["tool_use_id"] = serde_json::json!(file);
                payload["tool_input"] =
                    serde_json::json!({"file_path": format!("{root}/src/{file}.ts")});
            }
            parse_hook_payload_for(
                "codex",
                &serde_json::to_vec(&payload).unwrap(),
                Capture {
                    tool_text: true,
                    prompt: true,
                },
            )
            .unwrap()
        };
        let ingest_turn = |engine: &mut Engine, key: &str, files: &[&str], at: u64| {
            let mut events = vec![(event(key, "UserPromptSubmit", None), at)];
            for (i, file) in files.iter().enumerate() {
                let pre = at + 10 + i as u64 * 10;
                events.push((event(key, "PreToolUse", Some(file)), pre));
                events.push((event(key, "PostToolUse", Some(file)), pre + 3));
                let sha = if *file == "one" {
                    "1".repeat(64)
                } else {
                    "2".repeat(64)
                };
                std::fs::write(
                    store_dir.join("objects").join(&sha),
                    format!("export const {file} = true;\n"),
                )
                .unwrap();
                let mut versions = std::fs::OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(store_dir.join("events.jsonl"))
                    .unwrap();
                writeln!(versions, "{}", serde_json::json!({
                    "v": 1, "node": "file_version", "ts": pre + 4,
                    "refs": {"fileRel": format!("src/{file}.ts"), "version": sha, "created": true}
                })).unwrap();
            }
            events.push((event(key, "Stop", None), at + 100));
            engine.on_ingest(
                &IngestOutput {
                    events,
                    ..Default::default()
                },
                &mut |_| repo.clone(),
                now_ms(),
            );
            engine.on_capture(&[rockyd::capture::CaptureResult {
                root: root.clone(),
                started_ms: at + 80,
                at_ms: at + 90,
                coverage: "complete".into(),
            }]);
        };
        let service = |engine: &mut Engine| {
            service_cards(engine, &owned, &[], &shared, &hub, &log);
            assert_eq!(engine.outstanding_builds(), 1, "expected a real card build");
            let deadline = Instant::now() + Duration::from_secs(4);
            while engine.outstanding_builds() > 0 {
                service_cards(engine, &owned, &[], &shared, &hub, &log);
                assert!(Instant::now() < deadline, "card worker should settle");
                thread::sleep(Duration::from_millis(5));
            }
            drain_server_msgs(&rx)
        };
        let mut original = Engine::new(home.clone(), 1);
        ingest_turn(&mut original, "replayed", &["one", "two"], start);
        let initial = service(&mut original);
        let [ServerMsg::Card { item: full }] = initial.as_slice() else {
            panic!("expected published card")
        };
        assert_eq!(full.rev, 1);
        assert_eq!(
            full.blocks
                .iter()
                .map(|b| b.path.as_str())
                .collect::<Vec<_>>(),
            ["src/one.ts", "src/two.ts"]
        );
        assert_eq!(full.flow[0].seqs, [1]);
        assert_eq!(full.flow[1].seqs, [2]);
        let ingest_read = |engine: &mut Engine, key: &str, file: &str, at| {
            let mut read = event(key, "PreToolUse", None);
            read.tool_name = Some("Read".into());
            read.tool_use_id = Some(file.into());
            read.target_path = Some(format!("{root}/src/{file}.ts"));
            engine.on_ingest(
                &IngestOutput {
                    events: vec![(read, at)],
                    ..Default::default()
                },
                &mut |_| repo.clone(),
                now_ms(),
            );
        };
        let second;
        let full = if revision == 2 {
            ingest_read(&mut original, "replayed", "first-read", start + 40);
            second = service(&mut original);
            let [ServerMsg::Card { item }] = second.as_slice() else {
                panic!("expected original revision 2")
            };
            assert_eq!(item.rev, 2);
            assert_eq!(item.reads, ["src/first-read.ts"]);
            item
        } else {
            full
        };
        drop(original);
        let wait_for_pending =
            |engine: &mut Engine, expected: Option<&rocky_proto::cards::Card>| {
                shared.lock().unwrap().cards = CardStore::new(home.clone());
                let ctx = EngineCtx {
                    cards: true,
                    owned_roots: owned.clone(),
                    capture: Vec::new(),
                    gaps: Vec::new(),
                    config_dirs: Vec::new(),
                };
                let deadline = Instant::now() + Duration::from_secs(4);
                loop {
                    let mut offered = false;
                    let appended =
                        engine.poll_with_publish(now_ms(), &ctx, |card, mode, target_seen| {
                            assert!(matches!(mode, PublicationMode::Publish(None)));
                            if let Some(expected) = expected {
                                let mut replay = card.clone();
                                replay.rev = expected.rev;
                                assert_eq!(&replay, expected);
                            }
                            let outcome = shared
                                .lock()
                                .unwrap()
                                .cards
                                .poll_publish(card, mode, target_seen, |error| panic!("{error}"))
                                .unwrap();
                            assert_eq!(outcome, Publication::Pending);
                            offered = true;
                            outcome
                        });
                    assert!(appended.is_empty());
                    if offered {
                        break;
                    }
                    assert!(Instant::now() < deadline, "expected a pending publication");
                    thread::sleep(Duration::from_millis(5));
                }
            };
        let mut full_replay = Engine::new(home.clone(), 1);
        ingest_turn(&mut full_replay, "replayed", &["one", "two"], start);
        if !overlap || revision == 2 {
            assert!(
                service(&mut full_replay).is_empty(),
                "the initial replay needs no broadcast"
            );
        }
        if revision == 2 {
            ingest_read(&mut full_replay, "replayed", "first-read", start + 40);
        }
        if !overlap && revision == 2 {
            assert!(
                service(&mut full_replay).is_empty(),
                "an identical replay needs no broadcast"
            );
        }
        let check_partial_replays = |full: &rocky_proto::cards::Card| {
            for shifted in [1_000, 0] {
                let at = start + shifted;
                let mut replay = Engine::new(home.clone(), 1);
                ingest_turn(&mut replay, "replayed", &["two"], at);
                let first_attempt = if overlap {
                    wait_for_pending(&mut replay, None);
                    Vec::new()
                } else {
                    service(&mut replay)
                };
                let current = CardStore::new(home.clone()).get(&full.card_id).unwrap();
                eprintln!(
                    "replayed start shift={shifted}; initial messages={}, stored paths={:?}",
                    first_attempt.len(),
                    current
                        .blocks
                        .iter()
                        .map(|block| block.path.as_str())
                        .collect::<Vec<_>>()
                );
                ingest_read(&mut replay, "replayed", "first-read", at + 40);
                let rebuild = service(&mut replay);
                assert!(
                    first_attempt.is_empty(),
                    "partial replay must not broadcast: {first_attempt:?}"
                );
                assert!(
                    rebuild.is_empty(),
                    "a rebuild of the partial replay must not broadcast: {rebuild:?}"
                );
                assert_eq!(current, *full);
                let mut reopened = CardStore::new(home.clone());
                assert_eq!(reopened.get(&full.card_id).unwrap(), *full);
                assert_eq!(reopened.page(None, None, 10).0, std::slice::from_ref(full));
                assert!(matches!(
                    build_block_diff(1, &current, 1, 0, &home, true, PackCoverage::all()),
                    ServerMsg::BlockDiff { missing: false, ref lines, .. }
                        if lines.iter().any(|line| line.text.contains("export const one"))
                ));
            }
        };
        if overlap {
            wait_for_pending(&mut full_replay, Some(full));
        } else {
            check_partial_replays(full);
        }
        ingest_read(&mut full_replay, "replayed", "notes", start + 50);
        let messages = service(&mut full_replay);
        let [ServerMsg::Card { item: revised }] = messages.as_slice() else {
            panic!("expected an update from the matching persisted revision")
        };
        assert_eq!(revised.card_id, full.card_id);
        assert_eq!(revised.rev, revision + 1);
        assert_eq!(revised.blocks, full.blocks);
        assert_eq!(revised.flow, full.flow);
        let mut reads = full.reads.clone();
        reads.push("src/notes.ts".into());
        assert_eq!(revised.reads, reads);
        let mut reopened = CardStore::new(home.clone());
        assert_eq!(reopened.get(&full.card_id).unwrap(), *revised);
        assert_eq!(
            reopened.page(None, None, 10).0,
            std::slice::from_ref(revised)
        );
        assert!(drain_server_msgs(&rx).is_empty());

        if overlap {
            check_partial_replays(revised);
            let mut unpublished = Engine::new(home.clone(), 1);
            ingest_turn(&mut unpublished, "unpublished", &["one"], start);
            wait_for_pending(&mut unpublished, None);
            ingest_read(&mut unpublished, "unpublished", "notes", start + 50);
            let messages = service(&mut unpublished);
            let [ServerMsg::Card { item }] = messages.as_slice() else {
                panic!("expected only the fresh unpublished card");
            };
            assert_eq!(item.rev, 1);
            assert_eq!(item.reads, ["src/notes.ts"]);
            assert_eq!(
                CardStore::new(home.clone()).get(&item.card_id).as_ref(),
                Some(item)
            );
            let log_file = rocky_proto::paths::cards_file(&home, &item.repo_id);
            let rows: Vec<_> = std::fs::read_to_string(log_file)
                .unwrap()
                .lines()
                .map(|line| serde_json::from_str::<rocky_proto::cards::Card>(line).unwrap())
                .filter(|card| card.card_id == item.card_id)
                .collect();
            assert_eq!(rows, std::slice::from_ref(item));
        }

        let mut retraction = Engine::new(home.clone(), 1);
        let at = now_ms() - 300;
        let bash = |name| {
            let mut hook = event("retraction", name, None);
            hook.tool_name = Some("Bash".into());
            hook.tool_use_id = Some("bash".into());
            hook.command = Some("git status".into());
            hook
        };
        retraction.on_ingest(
            &IngestOutput {
                events: vec![
                    (event("retraction", "UserPromptSubmit", None), at),
                    (bash("PreToolUse"), at + 10),
                    (bash("PostToolUse"), at + 20),
                    (event("retraction", "Stop", None), at + 100),
                ],
                ..Default::default()
            },
            &mut |_| repo.clone(),
            now_ms(),
        );
        let events_file = store_dir.join("events.jsonl");
        let mut versions = std::fs::OpenOptions::new()
            .append(true)
            .open(&events_file)
            .unwrap();
        writeln!(
            versions,
            "{}",
            serde_json::json!({
                "v": 1, "node": "file_version", "ts": at + 25,
                "refs": {"fileRel": "src/one.ts", "version": "1".repeat(64), "created": true}
            })
        )
        .unwrap();
        drop(versions);
        let capture = |from, to| rockyd::capture::CaptureResult {
            root: root.clone(),
            started_ms: at + from,
            at_ms: at + to,
            coverage: "complete".into(),
        };
        retraction.on_capture(&[capture(40, 50)]);
        let messages = service(&mut retraction);
        let [ServerMsg::Card { item: recorded }] = messages.as_slice() else {
            panic!("expected Bash card")
        };
        assert_eq!(recorded.flow[0].seqs, [1]);
        if revision == 2 {
            ingest_read(&mut retraction, "retraction", "bash-read", at + 55);
            let messages = service(&mut retraction);
            let [ServerMsg::Card { item }] = messages.as_slice() else {
                panic!("expected revision 2 before the retraction")
            };
            assert_eq!(item.rev, 2);
            assert_eq!(item.blocks, recorded.blocks);
            assert_eq!(item.flow, recorded.flow);
        }
        std::fs::write(events_file, "").unwrap();
        retraction.on_capture(&[capture(30, 45)]);
        let messages = service(&mut retraction);
        let [ServerMsg::Card { item: withdrawn }] = messages.as_slice() else {
            panic!("expected genuine retraction")
        };
        assert_eq!(withdrawn.card_id, recorded.card_id);
        assert_eq!(withdrawn.rev, revision + 1);
        assert!(withdrawn.blocks.is_empty());
        assert!(withdrawn.flow[0].seqs.is_empty());
        assert_eq!(
            CardStore::new(home.clone()).get(&recorded.card_id).unwrap(),
            *withdrawn
        );

        if overlap {
            let mut purged = Engine::new(home.clone(), 1);
            ingest_turn(&mut purged, "purged", &["one"], start);
            wait_for_pending(&mut purged, None);
            ingest_read(&mut purged, "purged", "notes", start + 50);
            std::fs::remove_file(rocky_proto::paths::cards_file(&home, &recorded.repo_id)).unwrap();
            for _ in 0..3 {
                service_cards(&mut purged, &owned, &[], &shared, &hub, &log);
                assert_eq!(purged.outstanding_builds(), 0);
            }
            assert!(drain_server_msgs(&rx).is_empty());
            assert!(
                CardStore::new(home.clone())
                    .page(None, None, 10)
                    .0
                    .is_empty()
            );
        }
    }

    #[test]
    fn stalled_cards_query_reader_does_not_stall_hook_ingest() {
        struct UnblockOnPanic(mpsc::Sender<()>);
        impl Drop for UnblockOnPanic {
            fn drop(&mut self) {
                if std::thread::panicking() {
                    for _ in 0..8 {
                        let _ = self.0.send(());
                    }
                }
            }
        }

        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().to_path_buf();
        let spool = spool_dir(&home);
        std::fs::create_dir_all(&spool).unwrap();
        let log = Arc::new(RotatingLog::new(&log_path(&home)));
        let shared = make_test_shared(&home);
        let hub = Arc::new(Hub::new());

        let card = make_test_card(&home, "card-stalled");
        shared.lock().unwrap().cards.append(&card).unwrap();

        let (entered_tx, entered_rx) = mpsc::channel::<()>();
        let entered_tx = Mutex::new(entered_tx);
        let (release_tx, release_rx) = mpsc::channel::<()>();
        let release_rx = Mutex::new(release_rx);
        let (ingest_done_tx, ingest_done_rx) = mpsc::channel::<()>();
        let (detail_tx, detail_rx) = mpsc::sync_channel::<ServerMsg>(1);

        let shared_bg = Arc::clone(&shared);
        let hub_bg = Arc::clone(&hub);
        let log_bg = Arc::clone(&log);
        let home_bg = home.clone();
        let spool_bg = spool.clone();
        let release_worker = release_tx.clone();

        let worker = thread::spawn(move || {
            let mut ingest = Ingestor::new();
            let mut guards = GuardLoop::new(home_bg.clone(), &log_bg, now_ms());
            let mut cards = Engine::new(home_bg.clone(), 1).with_user_home(None);
            let mut translator = Translator::new(home_bg.clone());
            let mut queries = CardQueryLoop::new_with_object_reader(
                home_bg.clone(),
                cards.worker_count(),
                Arc::new(move |sha: &str| {
                    let _ = entered_tx.lock().unwrap().send(());
                    let _ = release_rx
                        .lock()
                        .unwrap()
                        .recv_timeout(Duration::from_secs(10));
                    if sha.starts_with('1') {
                        ObjectRead::Text("fn f() {\n    1\n}\n".to_string())
                    } else {
                        ObjectRead::Text("fn f() {\n    2\n}\n".to_string())
                    }
                }),
            );
            let _unblock_worker = UnblockOnPanic(release_worker);
            let mut owned = std::collections::BTreeSet::new();
            owned.insert(home_bg.to_string_lossy().into_owned());
            let _ = handle_control(
                Control::CardDetail {
                    id: 99,
                    card_id: "card-stalled".to_string(),
                    translate_to: None,
                    reply: detail_tx,
                },
                &shared_bg,
                &mut disabled_history(),
                &hub_bg,
                &log_bg,
                &home_bg,
                &owned,
                &mut cards,
                &mut queries,
                &mut guards,
                &mut translator,
            );
            entered_rx
                .recv_timeout(Duration::from_secs(2))
                .expect("query reader should have started");
            std::fs::write(
                spool_bg.join("0000000001000-1-0.json"),
                r#"{"v":1,"harness":"claude-code","recv_ms":1000,"kind":"event","event":{"hook_event_name":"SessionStart","session_id":"live-after-query","cwd":"C:\\repo"}}"#,
            )
            .unwrap();
            rescan(
                &spool_bg,
                &shared_bg,
                &hub_bg,
                &log_bg,
                &mut ingest,
                &mut disabled_history(),
                &mut RepoCache::new(),
                &mut guards,
                &mut cards,
                None,
                None,
            );
            let _ = ingest_done_tx.send(());
            queries
        });

        let ingested = ingest_done_rx.recv_timeout(Duration::from_millis(800));
        if ingested.is_err() {
            let _ = release_tx.send(());
            let _ = release_tx.send(());
            let _ = worker.join();
            panic!("hook ingest stalled behind blocked card query reader");
        }

        let mut queries = worker.join().unwrap();
        let _unblock_test = UnblockOnPanic(release_tx.clone());
        assert!(
            shared
                .lock()
                .unwrap()
                .state
                .agents()
                .iter()
                .any(|a| a.key.session_id == "live-after-query"),
            "hook event should be ingested while query reader is stalled"
        );
        queries.service();
        assert!(
            detail_rx.try_recv().is_err(),
            "stalled query should not have replied yet"
        );

        let _ = release_tx.send(());
        let _ = release_tx.send(());
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        let reply = loop {
            queries.service();
            if let Ok(msg) = detail_rx.try_recv() {
                break msg;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "timed out waiting for unblocked card detail reply"
            );
            thread::sleep(Duration::from_millis(5));
        };
        assert!(matches!(reply, ServerMsg::CardDetail { id: 99, .. }));
    }

    #[test]
    fn service_cards_skips_oversized_broadcast_and_logs_count() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().to_path_buf();
        let log = RotatingLog::new(&log_path(&home));
        let hub = Hub::new();
        let mut card = make_test_card(&home, "card-oversized");
        card.branch = Some("b".repeat(80_000));

        broadcast_appended_cards(vec![card], &hub, &log);

        let contents = std::fs::read_to_string(log_path(&home)).unwrap();
        assert!(
            contents.contains("cards: 1 broadcasts too large"),
            "expected broadcast skip count in log, got: {contents}"
        );
    }

    #[test]
    fn cards_query_worker_panic_is_contained_and_daemon_keeps_serving() {
        if std::env::var_os("ROCKY_QUERY_PANIC_HOOK_TEST").is_some() {
            let home = std::path::PathBuf::from(
                std::env::var_os("ROCKY_QUERY_PANIC_HOME").expect("home dir env"),
            );
            let spool = spool_dir(&home);
            std::fs::create_dir_all(&spool).unwrap();
            let log = Arc::new(RotatingLog::new(&log_path(&home)));
            rockyd::log::install_panic_hook(Arc::clone(&log));

            let shared = make_test_shared(&home);
            let hub = Arc::new(Hub::new());
            let mut card_panic = make_test_card(&home, "card-panic");
            card_panic.blocks[0].before = Some("a".repeat(64));
            card_panic.blocks[0].after = Some("b".repeat(64));
            let card_ok = make_test_card(&home, "card-ok");
            {
                let mut s = shared.lock().unwrap();
                s.cards.append(&card_panic).unwrap();
                s.cards.append(&card_ok).unwrap();
            }

            let mut ingest = Ingestor::new();
            let mut guards = GuardLoop::new(home.clone(), &log, now_ms());
            let mut cards = Engine::new(home.clone(), 2).with_user_home(None);
            let mut translator = Translator::new(home.clone());
            assert_eq!(cards.worker_count(), 2);
            let observed_thread = Arc::new(Mutex::new(None::<String>));
            let observed_thread_ref = Arc::clone(&observed_thread);
            let mut queries = CardQueryLoop::new_with_object_reader(
                home.clone(),
                cards.worker_count(),
                Arc::new(move |sha: &str| {
                    *observed_thread_ref.lock().unwrap() =
                        std::thread::current().name().map(str::to_owned);
                    if sha.starts_with('a') {
                        panic!("SECRET_QUERY_LEAK_TOKEN");
                    }
                    if sha.starts_with('1') {
                        ObjectRead::Text("fn f() {\n    1\n}\n".to_string())
                    } else {
                        ObjectRead::Text("fn f() {\n    2\n}\n".to_string())
                    }
                }),
            );

            let (tx1, rx1) = mpsc::sync_channel(1);
            let (tx2, rx2) = mpsc::sync_channel(1);
            let mut owned = std::collections::BTreeSet::new();
            owned.insert(home.to_string_lossy().into_owned());
            let _ = handle_control(
                Control::CardDetail {
                    id: 10,
                    card_id: "card-panic".to_string(),
                    translate_to: None,
                    reply: tx1,
                },
                &shared,
                &mut disabled_history(),
                &hub,
                &log,
                &home,
                &owned,
                &mut cards,
                &mut queries,
                &mut guards,
                &mut translator,
            );
            let _ = handle_control(
                Control::CardDetail {
                    id: 11,
                    card_id: "card-ok".to_string(),
                    translate_to: None,
                    reply: tx2,
                },
                &shared,
                &mut disabled_history(),
                &hub,
                &log,
                &home,
                &owned,
                &mut cards,
                &mut queries,
                &mut guards,
                &mut translator,
            );

            let mut reply1 = None;
            let mut reply2 = None;
            let deadline = Instant::now() + Duration::from_secs(3);
            while Instant::now() < deadline && (reply1.is_none() || reply2.is_none()) {
                service_queries(&mut queries, &shared, &mut translator, &hub, &log);
                if reply1.is_none()
                    && let Ok(msg) = rx1.try_recv()
                {
                    reply1 = Some(msg);
                }
                if reply2.is_none()
                    && let Ok(msg) = rx2.try_recv()
                {
                    reply2 = Some(msg);
                }
                thread::sleep(Duration::from_millis(5));
            }
            assert_eq!(queries.worker_panics(), 0);
            assert_eq!(
                reply1,
                Some(ServerMsg::Ack {
                    id: 10,
                    ok: false,
                    error: Some("internal".to_string()),
                    cleanup_errors: 0,
                    notes: Vec::new(),
                })
            );
            assert!(matches!(reply2, Some(ServerMsg::CardDetail { id: 11, .. })));

            let (tx3, rx3) = mpsc::sync_channel(1);
            let _ = handle_control(
                Control::Cards {
                    id: 12,
                    query: None,
                    before: None,
                    limit: 20,
                    translate_to: None,
                    reply: tx3,
                },
                &shared,
                &mut disabled_history(),
                &hub,
                &log,
                &home,
                &owned,
                &mut cards,
                &mut queries,
                &mut guards,
                &mut translator,
            );
            let deadline = Instant::now() + Duration::from_secs(3);
            let reply3 = loop {
                service_queries(&mut queries, &shared, &mut translator, &hub, &log);
                if let Ok(msg) = rx3.try_recv() {
                    break msg;
                }
                assert!(Instant::now() < deadline, "timed out waiting for cards");
                thread::sleep(Duration::from_millis(5));
            };
            let ServerMsg::Cards { id: 12, items, .. } = reply3 else {
                panic!("expected ServerMsg::Cards after query panic");
            };
            assert_eq!(items.len(), 2);

            std::fs::write(
                spool.join("0000000001000-1-0.json"),
                r#"{"v":1,"harness":"claude-code","recv_ms":1000,"kind":"event","event":{"hook_event_name":"SessionStart","session_id":"live-after-query-panic","cwd":"C:\\repo"}}"#,
            )
            .unwrap();
            rescan(
                &spool,
                &shared,
                &hub,
                &log,
                &mut ingest,
                &mut disabled_history(),
                &mut RepoCache::new(),
                &mut guards,
                &mut cards,
                None,
                None,
            );
            assert!(
                shared
                    .lock()
                    .unwrap()
                    .state
                    .agents()
                    .iter()
                    .any(|a| a.key.session_id == "live-after-query-panic"),
                "hook event should ingest after query worker panic"
            );
            assert_eq!(
                observed_thread.lock().unwrap().as_deref(),
                Some("rocky-card-worker-2")
            );
            return;
        }

        let tmp = tempfile::tempdir().unwrap();
        let exe = std::env::current_exe().expect("current test exe");
        let mut cmd = std::process::Command::new(&exe);
        cmd.args([
            "--exact",
            "tests::cards_query_worker_panic_is_contained_and_daemon_keeps_serving",
            "--nocapture",
        ])
        .env("ROCKY_QUERY_PANIC_HOOK_TEST", "1")
        .env("ROCKY_QUERY_PANIC_HOME", tmp.path());
        let out = run_command_with_timeout(&mut cmd, Duration::from_secs(15));
        assert!(
            out.status.success(),
            "query panic child aborted or failed: status={:?}, stdout={}, stderr={}",
            out.status,
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        let log_text = std::fs::read_to_string(log_path(tmp.path())).expect("read rockyd.log");
        assert!(
            log_text.contains("cards: 1 worker panic"),
            "expected panic-hook count line, got: {log_text:?}"
        );
        assert!(
            log_text.contains("cards: 1 query worker panics"),
            "expected service_queries count line, got: {log_text:?}"
        );
        assert!(!log_text.contains("SECRET_QUERY_LEAK_TOKEN"));
        assert!(!log_text.contains("panic, aborting"));
        assert!(!String::from_utf8_lossy(&out.stderr).contains("SECRET_QUERY_LEAK_TOKEN"));
    }

    #[test]
    fn remove_latches_cards_while_build_is_in_flight_and_keeps_settings_and_markers() {
        use rocky_proto::paths::{cards_dir, cards_off_marker};
        use std::collections::BTreeSet;
        use std::sync::atomic::{AtomicBool, Ordering};

        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().to_path_buf();
        let spool = spool_dir(&home);
        let repo = home.join("repo");
        std::fs::create_dir_all(&spool).unwrap();
        std::fs::create_dir_all(&repo).unwrap();

        let settings = Settings::default();
        assert!(settings.cards);
        settings::save(&settings_path(&home), &settings).unwrap();
        let saved_before = std::fs::read(settings_path(&home)).unwrap();

        let (entered_tx, entered_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::sync_channel::<()>(1);
        let entered_tx = Mutex::new(entered_tx);
        let release_rx = Mutex::new(release_rx);
        let hook_once = AtomicBool::new(false);

        let log = RotatingLog::new(&log_path(&home));
        let hub = Hub::new();
        let shared = make_test_shared(&home);
        shared.lock().unwrap().settings = settings;
        let mut ingest = Ingestor::new();
        let mut guards = GuardLoop::new(home.clone(), &log, now_ms());
        let mut cards = Engine::new_with_build_hook(
            home.clone(),
            1,
            Arc::new(move |_| {
                if !hook_once.swap(true, Ordering::SeqCst) {
                    let _ = entered_tx.lock().unwrap().send(());
                    let _ = release_rx
                        .lock()
                        .unwrap()
                        .recv_timeout(Duration::from_secs(10));
                }
            }),
        )
        .with_user_home(None);
        struct DropRelease(mpsc::SyncSender<()>);
        impl Drop for DropRelease {
            fn drop(&mut self) {
                let _ = self.0.try_send(());
            }
        }
        let _unblock = DropRelease(release_tx.clone());
        let mut queries = CardQueryLoop::new(home.clone(), cards.worker_count());

        let cwd = repo.to_string_lossy().into_owned();
        let target = repo.join("src").join("a.rs").to_string_lossy().into_owned();
        let write_turn = |seq: u64, sess: &str, ts_base: u64| {
            let events = [
                serde_json::json!({
                    "v": 1, "harness": "claude-code", "recv_ms": ts_base,
                    "kind": "event",
                    "event": { "hook_event_name": "SessionStart", "session_id": sess, "cwd": cwd }
                }),
                serde_json::json!({
                    "v": 1, "harness": "claude-code", "recv_ms": ts_base + 1,
                    "kind": "event",
                    "event": { "hook_event_name": "UserPromptSubmit", "session_id": sess, "cwd": cwd, "prompt": "edit file" }
                }),
                serde_json::json!({
                    "v": 1, "harness": "claude-code", "recv_ms": ts_base + 2,
                    "kind": "event",
                    "event": { "hook_event_name": "PreToolUse", "session_id": sess, "cwd": cwd, "tool_name": "Edit", "tool_use_id": format!("tu-{seq}"), "target_path": target }
                }),
                serde_json::json!({
                    "v": 1, "harness": "claude-code", "recv_ms": ts_base + 3,
                    "kind": "event",
                    "event": { "hook_event_name": "PostToolUse", "session_id": sess, "cwd": cwd, "tool_name": "Edit", "tool_use_id": format!("tu-{seq}"), "target_path": target }
                }),
                serde_json::json!({
                    "v": 1, "harness": "claude-code", "recv_ms": ts_base + 4,
                    "kind": "event",
                    "event": { "hook_event_name": "Stop", "session_id": sess, "cwd": cwd }
                }),
            ];
            for (idx, ev) in events.iter().enumerate() {
                let name = format!("{:013}-{seq}-{idx}.json", ts_base + idx as u64);
                std::fs::write(spool.join(name), serde_json::to_vec(ev).unwrap()).unwrap();
            }
        };

        write_turn(1, "sess-before-remove", 1_000);
        rescan(
            &spool,
            &shared,
            &hub,
            &log,
            &mut ingest,
            &mut disabled_history(),
            &mut RepoCache::new(),
            &mut guards,
            &mut cards,
            None,
            None,
        );
        let owned = BTreeSet::new();
        service_cards(&mut cards, &owned, &[], &shared, &hub, &log);
        entered_rx
            .recv_timeout(Duration::from_secs(3))
            .expect("first turn card build should start in worker");

        let (reply_tx, _reply_rx) = mpsc::sync_channel(1);
        let mut translator = Translator::new(home.clone());
        let _ = handle_control(
            Control::Setup {
                id: 77,
                action: SetupAction::Remove,
                reply: reply_tx,
            },
            &shared,
            &mut disabled_history(),
            &hub,
            &log,
            &home,
            &owned,
            &mut cards,
            &mut queries,
            &mut guards,
            &mut translator,
        );
        assert!(
            !cards_dir(&home).exists(),
            "cards dir should still be absent at cleanup time"
        );

        release_tx.send(()).unwrap();
        let deadline = Instant::now() + Duration::from_millis(250);
        while Instant::now() < deadline {
            service_cards(&mut cards, &owned, &[], &shared, &hub, &log);
            thread::sleep(Duration::from_millis(10));
        }

        write_turn(2, "sess-after-remove", 10_000);
        rescan(
            &spool,
            &shared,
            &hub,
            &log,
            &mut ingest,
            &mut disabled_history(),
            &mut RepoCache::new(),
            &mut guards,
            &mut cards,
            None,
            None,
        );
        service_cards(&mut cards, &owned, &[], &shared, &hub, &log);

        assert!(
            !cards_dir(&home).exists(),
            "desk/cards must stay absent after Remove"
        );
        let (set_tx, set_rx) = mpsc::sync_channel(1);
        let _ = handle_control(
            Control::Set {
                id: 78,
                name: "cards".to_string(),
                value: Value::Bool(true),
                reply: set_tx,
            },
            &shared,
            &mut disabled_history(),
            &hub,
            &log,
            &home,
            &owned,
            &mut cards,
            &mut queries,
            &mut guards,
            &mut translator,
        );
        assert!(matches!(
            set_rx.recv_timeout(Duration::from_secs(1)),
            Ok(ServerMsg::Ack {
                id: 78,
                ok: true,
                ..
            })
        ));
        write_turn(3, "sess-after-set", 20_000);
        rescan(
            &spool,
            &shared,
            &hub,
            &log,
            &mut ingest,
            &mut disabled_history(),
            &mut RepoCache::new(),
            &mut guards,
            &mut cards,
            None,
            None,
        );
        service_cards(&mut cards, &owned, &[], &shared, &hub, &log);
        assert!(!cards_dir(&home).exists());
        assert!(
            shared
                .lock()
                .unwrap()
                .cards
                .append(&make_test_card(&home, "after-remove"))
                .is_err(),
            "CardStore::append must refuse after Remove"
        );
        assert!(!cards_dir(&home).exists());
        assert!(shared.lock().unwrap().settings.cards);
        assert_eq!(std::fs::read(settings_path(&home)).unwrap(), saved_before);
        assert!(!cards_off_marker(&home).exists());
    }

    #[test]
    fn cards_off_cancels_in_flight_build_and_old_result_never_surfaces_after_on() {
        use rocky_proto::paths::cards_dir;
        use std::collections::BTreeSet;
        use std::sync::atomic::{AtomicBool, Ordering};

        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().to_path_buf();
        let spool = spool_dir(&home);
        let repo = home.join("repo");
        std::fs::create_dir_all(&spool).unwrap();
        std::fs::create_dir_all(&repo).unwrap();
        settings::save(&settings_path(&home), &Settings::default()).unwrap();

        let (entered_tx, entered_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::sync_channel::<()>(1);
        let entered_tx = Mutex::new(entered_tx);
        let release_rx = Mutex::new(release_rx);
        let hook_once = AtomicBool::new(false);
        let hook_saw_prompt = Arc::new(AtomicBool::new(false));
        let hook_saw_prompt_ref = Arc::clone(&hook_saw_prompt);

        let log = RotatingLog::new(&log_path(&home));
        let hub = Hub::new();
        let rx = hub.subscribe_for_test();
        let shared = make_test_shared(&home);
        let mut ingest = Ingestor::new();
        let mut guards = GuardLoop::new(home.clone(), &log, now_ms());
        let mut cards = Engine::new_with_build_hook(
            home.clone(),
            1,
            Arc::new(move |input| {
                if !hook_once.swap(true, Ordering::SeqCst) {
                    hook_saw_prompt_ref.store(input.turn.prompt.is_some(), Ordering::SeqCst);
                    let _ = entered_tx.lock().unwrap().send(());
                    let _ = release_rx
                        .lock()
                        .unwrap()
                        .recv_timeout(Duration::from_secs(10));
                }
            }),
        )
        .with_user_home(None);
        struct DropRelease(mpsc::SyncSender<()>);
        impl Drop for DropRelease {
            fn drop(&mut self) {
                let _ = self.0.try_send(());
            }
        }
        let _unblock = DropRelease(release_tx.clone());
        let mut queries = CardQueryLoop::new(home.clone(), cards.worker_count());
        let owned = BTreeSet::new();

        let cwd = repo.to_string_lossy().into_owned();
        let target = repo.join("src").join("a.rs").to_string_lossy().into_owned();
        let write_turn = |seq: u64, sess: &str, ts_base: u64| {
            let events = [
                serde_json::json!({
                    "v": 1, "harness": "claude-code", "recv_ms": ts_base,
                    "kind": "event",
                    "event": { "hook_event_name": "SessionStart", "session_id": sess, "cwd": cwd }
                }),
                serde_json::json!({
                    "v": 1, "harness": "claude-code", "recv_ms": ts_base + 1,
                    "kind": "event",
                    "event": { "hook_event_name": "UserPromptSubmit", "session_id": sess, "cwd": cwd, "prompt": "IN_FLIGHT_PROMPT" }
                }),
                serde_json::json!({
                    "v": 1, "harness": "claude-code", "recv_ms": ts_base + 2,
                    "kind": "event",
                    "event": { "hook_event_name": "PreToolUse", "session_id": sess, "cwd": cwd, "tool_name": "Edit", "tool_use_id": format!("tu-{seq}"), "target_path": target }
                }),
                serde_json::json!({
                    "v": 1, "harness": "claude-code", "recv_ms": ts_base + 3,
                    "kind": "event",
                    "event": { "hook_event_name": "PostToolUse", "session_id": sess, "cwd": cwd, "tool_name": "Edit", "tool_use_id": format!("tu-{seq}"), "target_path": target }
                }),
                serde_json::json!({
                    "v": 1, "harness": "claude-code", "recv_ms": ts_base + 4,
                    "kind": "event",
                    "event": { "hook_event_name": "Stop", "session_id": sess, "cwd": cwd }
                }),
            ];
            for (idx, ev) in events.iter().enumerate() {
                let name = format!("{:013}-{seq}-{idx}.json", ts_base + idx as u64);
                std::fs::write(spool.join(name), serde_json::to_vec(ev).unwrap()).unwrap();
            }
        };
        let card_broadcasts = || {
            drain_server_msgs(&rx)
                .into_iter()
                .filter_map(|m| match m {
                    ServerMsg::Card { item } => Some(item.session_id),
                    _ => None,
                })
                .collect::<Vec<String>>()
        };

        write_turn(1, "sess-before-off", 1_000);
        write_turn(3, "sess-queued", 1_100);
        rescan(
            &spool,
            &shared,
            &hub,
            &log,
            &mut ingest,
            &mut disabled_history(),
            &mut RepoCache::new(),
            &mut guards,
            &mut cards,
            None,
            None,
        );
        service_cards(&mut cards, &owned, &[], &shared, &hub, &log);
        entered_rx
            .recv_timeout(Duration::from_secs(3))
            .expect("first turn card build should start in worker");
        assert!(
            !hook_saw_prompt.load(Ordering::SeqCst),
            "a running build input must not own the prompt"
        );
        assert!(
            cards.held_prompt_count() >= 2,
            "running and queued builds hold their prompts only in clearable slots"
        );

        let mut translator = Translator::new(home.clone());
        for (id, on) in [(1_u64, false), (2_u64, true)] {
            let (tx, _reply_rx) = mpsc::sync_channel(1);
            let _ = handle_control(
                Control::Set {
                    id,
                    name: "cards".to_string(),
                    value: Value::Bool(on),
                    reply: tx,
                },
                &shared,
                &mut disabled_history(),
                &hub,
                &log,
                &home,
                &owned,
                &mut cards,
                &mut queries,
                &mut guards,
                &mut translator,
            );
            if !on {
                assert_eq!(
                    cards.held_prompt_count(),
                    0,
                    "off switch must drop held prompts"
                );
            }
        }

        release_tx.send(()).unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        while cards.outstanding_builds() > 0 && Instant::now() < deadline {
            service_cards(&mut cards, &owned, &[], &shared, &hub, &log);
            thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(cards.outstanding_builds(), 0, "old jobs must finish");
        service_cards(&mut cards, &owned, &[], &shared, &hub, &log);
        assert_eq!(
            cards.stale_cards_received(),
            0,
            "no stale card may enter the result channel"
        );
        assert!(
            card_broadcasts().is_empty(),
            "old build must not be broadcast"
        );
        assert!(
            !cards_dir(&home).exists(),
            "old build must not be persisted"
        );
        assert_eq!(cards.held_prompt_count(), 0);

        write_turn(2, "sess-after-on", 10_000);
        rescan(
            &spool,
            &shared,
            &hub,
            &log,
            &mut ingest,
            &mut disabled_history(),
            &mut RepoCache::new(),
            &mut guards,
            &mut cards,
            None,
            None,
        );
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut fresh = Vec::new();
        while Instant::now() < deadline && fresh.is_empty() {
            service_cards(&mut cards, &owned, &[], &shared, &hub, &log);
            fresh.extend(card_broadcasts());
            thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(
            fresh,
            vec!["sess-after-on".to_string()],
            "a fresh prompt must produce a card for the fresh turn only"
        );
    }

    #[test]
    fn cards_off_waits_for_publishing_worker_and_releases_its_prompt() {
        use rocky_proto::paths::cards_dir;
        use std::collections::BTreeSet;
        use std::sync::atomic::{AtomicBool, Ordering};

        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().to_path_buf();
        let spool = spool_dir(&home);
        let repo = home.join("repo");
        std::fs::create_dir_all(&spool).unwrap();
        std::fs::create_dir_all(&repo).unwrap();
        settings::save(&settings_path(&home), &Settings::default()).unwrap();

        let (entered_tx, entered_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::sync_channel::<()>(1);
        let entered_tx = Mutex::new(entered_tx);
        let release_rx = Mutex::new(release_rx);
        let hook_once = AtomicBool::new(false);

        let log = RotatingLog::new(&log_path(&home));
        let hub = Hub::new();
        let rx = hub.subscribe_for_test();
        let shared = make_test_shared(&home);
        let mut ingest = Ingestor::new();
        let mut guards = GuardLoop::new(home.clone(), &log, now_ms());
        let mut cards = Engine::new_with_hooks(
            home.clone(),
            1,
            Arc::new(|_| {}),
            Arc::new(move || {
                if !hook_once.swap(true, Ordering::SeqCst) {
                    let _ = entered_tx.lock().unwrap().send(());
                    let _ = release_rx
                        .lock()
                        .unwrap()
                        .recv_timeout(Duration::from_secs(10));
                }
            }),
        )
        .with_user_home(None);
        struct DropRelease(mpsc::SyncSender<()>);
        impl Drop for DropRelease {
            fn drop(&mut self) {
                let _ = self.0.try_send(());
            }
        }
        let _unblock = DropRelease(release_tx.clone());
        let owned = BTreeSet::new();

        let cwd = repo.to_string_lossy().into_owned();
        let target = repo.join("src").join("a.rs").to_string_lossy().into_owned();
        let write_turn = |seq: u64, sess: &str, ts_base: u64| {
            let events = [
                serde_json::json!({
                    "v": 1, "harness": "claude-code", "recv_ms": ts_base,
                    "kind": "event",
                    "event": { "hook_event_name": "SessionStart", "session_id": sess, "cwd": cwd }
                }),
                serde_json::json!({
                    "v": 1, "harness": "claude-code", "recv_ms": ts_base + 1,
                    "kind": "event",
                    "event": { "hook_event_name": "UserPromptSubmit", "session_id": sess, "cwd": cwd, "prompt": "PUBLISHING_PROMPT" }
                }),
                serde_json::json!({
                    "v": 1, "harness": "claude-code", "recv_ms": ts_base + 2,
                    "kind": "event",
                    "event": { "hook_event_name": "PreToolUse", "session_id": sess, "cwd": cwd, "tool_name": "Edit", "tool_use_id": format!("tu-{seq}"), "target_path": target }
                }),
                serde_json::json!({
                    "v": 1, "harness": "claude-code", "recv_ms": ts_base + 3,
                    "kind": "event",
                    "event": { "hook_event_name": "PostToolUse", "session_id": sess, "cwd": cwd, "tool_name": "Edit", "tool_use_id": format!("tu-{seq}"), "target_path": target }
                }),
                serde_json::json!({
                    "v": 1, "harness": "claude-code", "recv_ms": ts_base + 4,
                    "kind": "event",
                    "event": { "hook_event_name": "Stop", "session_id": sess, "cwd": cwd }
                }),
            ];
            for (idx, ev) in events.iter().enumerate() {
                let name = format!("{:013}-{seq}-{idx}.json", ts_base + idx as u64);
                std::fs::write(spool.join(name), serde_json::to_vec(ev).unwrap()).unwrap();
            }
        };
        let card_broadcasts = || {
            drain_server_msgs(&rx)
                .into_iter()
                .filter_map(|m| match m {
                    ServerMsg::Card { item } => Some(item.session_id),
                    _ => None,
                })
                .collect::<Vec<String>>()
        };

        write_turn(1, "sess-publishing", 1_000);
        rescan(
            &spool,
            &shared,
            &hub,
            &log,
            &mut ingest,
            &mut disabled_history(),
            &mut RepoCache::new(),
            &mut guards,
            &mut cards,
            None,
            None,
        );
        service_cards(&mut cards, &owned, &[], &shared, &hub, &log);
        entered_rx
            .recv_timeout(Duration::from_secs(3))
            .expect("worker should reach the publish gate");

        let disabled = AtomicBool::new(false);
        thread::scope(|scope| {
            let handle = scope.spawn(|| {
                cards.set_enabled(false);
                disabled.store(true, Ordering::SeqCst);
            });
            thread::sleep(Duration::from_millis(300));
            assert!(
                !disabled.load(Ordering::SeqCst),
                "disable must wait for the worker inside the publish gate"
            );
            release_tx.send(()).unwrap();
            handle.join().unwrap();
        });
        assert_eq!(
            cards.held_prompt_count(),
            0,
            "no prompt may stay held once disable returns"
        );
        assert_eq!(cards.outstanding_builds(), 0);
        service_cards(&mut cards, &owned, &[], &shared, &hub, &log);
        assert!(
            card_broadcasts().is_empty(),
            "stale card must not be broadcast"
        );
        assert!(
            !cards_dir(&home).exists(),
            "stale card must not be persisted"
        );

        cards.set_enabled(true);
        write_turn(2, "sess-after-on", 10_000);
        rescan(
            &spool,
            &shared,
            &hub,
            &log,
            &mut ingest,
            &mut disabled_history(),
            &mut RepoCache::new(),
            &mut guards,
            &mut cards,
            None,
            None,
        );
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut fresh = Vec::new();
        while Instant::now() < deadline && fresh.is_empty() {
            service_cards(&mut cards, &owned, &[], &shared, &hub, &log);
            fresh.extend(card_broadcasts());
            thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(fresh, vec!["sess-after-on".to_string()]);
    }

    #[test]
    fn rescan_reuses_state_repo_without_duplicate_resolution() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().to_path_buf();
        let spool = spool_dir(&home);
        std::fs::create_dir_all(&spool).unwrap();
        let log = RotatingLog::new(&log_path(&home));
        let shared = make_test_shared(&home);
        let hub = Hub::new();
        let mut ingest = Ingestor::new();
        let mut guards = GuardLoop::new(home.clone(), &log, now_ms());
        let mut cards = Engine::new(home.clone(), 1).with_user_home(None);

        let resolve_calls = std::sync::atomic::AtomicUsize::new(0);
        let mut resolver = |cwd: &str| {
            resolve_calls.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            RepoInfo {
                root: None,
                main_root: None,
                name: Path::new(cwd)
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("")
                    .to_string(),
                branch: None,
            }
        };

        std::fs::write(
            spool.join("0000000001000-1-0.json"),
            r#"{"v":1,"harness":"claude-code","recv_ms":1000,"kind":"event","event":{"hook_event_name":"SessionStart","session_id":"sess-dup","cwd":"/tmp/plain-home"}}"#,
        )
        .unwrap();
        std::fs::write(
            spool.join("0000000001010-2-0.json"),
            r#"{"v":1,"harness":"claude-code","recv_ms":1010,"kind":"event","event":{"hook_event_name":"PreToolUse","session_id":"sess-dup","cwd":"/tmp/plain-home"}}"#,
        )
        .unwrap();
        rescan_with(
            &spool,
            &shared,
            &hub,
            &log,
            &mut ingest,
            &mut disabled_history(),
            &mut RepoCache::new(),
            &mut guards,
            &mut cards,
            None,
            None,
            &mut resolver,
        );
        assert_eq!(resolve_calls.load(std::sync::atomic::Ordering::Relaxed), 1);

        // Existing session already in StatusState (e.g., from replay or cards disabled):
        // turning cards on and receiving a non-SessionStart event reuses StatusState's repo.
        shared.lock().unwrap().settings.cards = false;
        std::fs::write(
            spool.join("0000000002000-3-0.json"),
            r#"{"v":1,"harness":"claude-code","recv_ms":2000,"kind":"event","event":{"hook_event_name":"SessionStart","session_id":"sess-prior","cwd":"/tmp/prior-dir"}}"#,
        )
        .unwrap();
        rescan_with(
            &spool,
            &shared,
            &hub,
            &log,
            &mut ingest,
            &mut disabled_history(),
            &mut RepoCache::new(),
            &mut guards,
            &mut cards,
            None,
            None,
            &mut resolver,
        );
        assert_eq!(resolve_calls.load(std::sync::atomic::Ordering::Relaxed), 2);

        shared.lock().unwrap().settings.cards = true;
        std::fs::write(
            spool.join("0000000002100-4-0.json"),
            r#"{"v":1,"harness":"claude-code","recv_ms":2100,"kind":"event","event":{"hook_event_name":"UserPromptSubmit","session_id":"sess-prior","cwd":"/tmp/prior-dir","prompt":"hi"}}"#,
        )
        .unwrap();
        rescan_with(
            &spool,
            &shared,
            &hub,
            &log,
            &mut ingest,
            &mut disabled_history(),
            &mut RepoCache::new(),
            &mut guards,
            &mut cards,
            None,
            None,
            &mut resolver,
        );
        assert_eq!(resolve_calls.load(std::sync::atomic::Ordering::Relaxed), 2);
    }

    fn read_history_text(home: &Path) -> String {
        let mut bytes = Vec::new();
        for entry in std::fs::read_dir(history_dir(home)).unwrap().flatten() {
            bytes.extend(std::fs::read(entry.path()).unwrap());
        }
        String::from_utf8_lossy(&bytes).into_owned()
    }

    fn drain_server_msgs(rx: &mpsc::Receiver<String>) -> Vec<ServerMsg> {
        rx.try_iter()
            .map(|line| rocky_proto::pipe::decode::<ServerMsg>(line.trim_end()).unwrap())
            .collect()
    }

    /// Writes one captured version and its object into the Listening store for `root`.
    fn write_note_version(home: &Path, root: &str, file_rel: &str, ts: u64, sha: &str, text: &str) {
        use std::io::Write as _;

        use rocky_proto::paths::{listening_store_dir, repo_id};

        let store = listening_store_dir(home, &repo_id(root, cfg!(windows)));
        std::fs::create_dir_all(store.join("objects")).unwrap();
        std::fs::write(store.join("objects").join(sha), text).unwrap();
        let mut events = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(store.join("events.jsonl"))
            .unwrap();
        writeln!(
            events,
            "{}",
            serde_json::json!({
                "v": 1,
                "node": "file_version",
                "ts": ts,
                "refs": {"fileRel": file_rel, "version": sha, "created": true},
            })
        )
        .unwrap();
    }

    /// Replays one direct edit the way the hook stream delivers it.
    fn note_edit_events(
        cwd: &str,
        session: &str,
        turn: &str,
        at: u64,
    ) -> Vec<(rocky_proto::hook::HookEvent, u64)> {
        note_edit_events_for(cwd, session, turn, at, "src/a.ts")
    }

    /// Replays one direct edit of `file_rel` the way the hook stream delivers it.
    fn note_edit_events_for(
        cwd: &str,
        session: &str,
        turn: &str,
        at: u64,
        file_rel: &str,
    ) -> Vec<(rocky_proto::hook::HookEvent, u64)> {
        use rocky_proto::hook::{Capture, parse_hook_payload_for};

        let event = |name: &str, value: serde_json::Value, ms: u64| {
            let mut payload = serde_json::json!({
                "hook_event_name": name,
                "session_id": session,
                "turn_id": turn,
                "cwd": cwd,
            });
            if let serde_json::Value::Object(fields) = value {
                for (field, value) in fields {
                    payload[field] = value;
                }
            }
            (
                parse_hook_payload_for(
                    "codex",
                    &serde_json::to_vec(&payload).unwrap(),
                    Capture {
                        tool_text: true,
                        prompt: true,
                    },
                )
                .unwrap(),
                ms,
            )
        };
        vec![
            event(
                "UserPromptSubmit",
                serde_json::json!({"prompt": "fix it"}),
                at,
            ),
            event(
                "PreToolUse",
                serde_json::json!({
                    "tool_name": "Edit",
                    "tool_use_id": "edit-1",
                    "tool_input": {"file_path": format!("{cwd}/{file_rel}")},
                }),
                at + 50,
            ),
            event(
                "PostToolUse",
                serde_json::json!({
                    "tool_name": "Edit",
                    "tool_use_id": "edit-1",
                    "tool_input": {"file_path": format!("{cwd}/{file_rel}")},
                }),
                at + 100,
            ),
        ]
    }

    /// Replays one command-only turn, which must never start a syntax-note job.
    fn command_events(
        cwd: &str,
        session: &str,
        turn: &str,
        at: u64,
    ) -> Vec<(rocky_proto::hook::HookEvent, u64)> {
        let mut prompt = rocky_proto::hook::HookEvent {
            hook_event_name: "UserPromptSubmit".into(),
            session_id: session.into(),
            turn_id: Some(turn.into()),
            cwd: Some(cwd.into()),
            ..Default::default()
        };
        let mut pre = prompt.clone();
        pre.hook_event_name = "PreToolUse".into();
        pre.tool_name = Some("Bash".into());
        pre.tool_use_id = Some("cmd-1".into());
        pre.command = Some("npm test".into());
        let mut post = pre.clone();
        post.hook_event_name = "PostToolUse".into();
        prompt.prompt = Some("fix it".into());
        vec![(prompt, at), (pre, at + 50), (post, at + 100)]
    }

    /// The capture receipt a flush request earns right after its edit or command.
    fn note_receipt(root: &str, post_ms: u64) -> CaptureResult {
        CaptureResult {
            root: root.to_string(),
            started_ms: post_ms + 10,
            at_ms: post_ms + 40,
            coverage: "complete".into(),
        }
    }

    /// One direct-edit flush for `file_rel`, as the engine emits after a tool call.
    fn note_flush(root: &str, post_ms: u64, file_rel: &str) -> FlushRequest {
        use rockyd::syntax_notes::EditSeen;

        let agent = AgentKey {
            session_id: "note-session".into(),
            agent_id: String::new(),
        };
        FlushRequest {
            root: root.to_string(),
            post_ms,
            agent: agent.clone(),
            started_ms: post_ms.saturating_sub(50),
            edit: Some(EditSeen {
                card_id: rockyd::cards::harness_card_id("note-session", "", "note-turn"),
                agent,
                root: root.to_string(),
                pre_ms: post_ms.saturating_sub(50),
                post_ms,
                file_rel: file_rel.to_string(),
            }),
        }
    }

    /// Installs the bundled pinned TypeScript pack into `home` and loads it.
    fn install_typescript_pack(home: &Path) -> InstalledPacks {
        let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../packs/typescript/1.0.0");
        let dst = home.join("packs").join("typescript").join("1.0.0");
        std::fs::create_dir_all(&dst).unwrap();
        for name in ["manifest.json", "concepts.json"] {
            std::fs::copy(src.join(name), dst.join(name)).unwrap();
        }
        std::fs::write(
            home.join("packs").join("installed.json"),
            serde_json::json!({
                "schema": 1,
                "packs": {"typescript": {"version": "1.0.0", "pinned": true}},
            })
            .to_string(),
        )
        .unwrap();
        let (packs, logs) = InstalledPacks::load(home);
        assert!(logs.is_empty(), "{logs:?}");
        assert!(packs.covers(rocky_facts::Lang::Typescript));
        packs
    }

    /// A created file whose added line carries a real TypeScript concept.
    const CONCEPT_FILE: &str = "type Hooks = {\n    matcher?: unknown;\n};\n";

    #[test]
    fn no_installed_pack_emits_no_note() {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path().to_path_buf();
        let root = canonical_path(&home.join("repo").to_string_lossy(), cfg!(windows));
        let shared = make_test_shared(&home);
        let hub = Hub::new();
        let rx = hub.subscribe_for_test();
        let log = RotatingLog::new(&log_path(&home));
        let owned = std::collections::BTreeSet::from([root.clone()]);
        let repo = RepoInfo {
            root: Some(root.clone()),
            ..stub_repo_resolver("")
        };
        let mut engine = Engine::new(home.clone(), 1).with_user_home(None);
        let mut syntax = SyntaxNotes::new(home.clone());

        let at = now_ms().saturating_sub(2_000);
        let post_ms = at + 100;
        write_note_version(
            &home,
            &root,
            "src/a.ts",
            post_ms + 20,
            &"a".repeat(64),
            CONCEPT_FILE,
        );
        let flushes = engine.on_ingest(
            &rockyd::spool::IngestOutput {
                events: note_edit_events(&root, "note-session", "note-turn", at),
                ..Default::default()
            },
            &mut |_| repo.clone(),
            now_ms(),
        );
        let [flush] = flushes.as_slice() else {
            panic!("expected one edit flush, got {flushes:?}");
        };
        assert!(
            flush.edit.is_some(),
            "the replay must carry edit facts or the no-pack case proves nothing"
        );
        let covered = shared.lock().unwrap().packs.coverage();
        hand_flush_edits(&flushes, &owned, Some(&mut syntax), &covered);
        assert_eq!(
            syntax.held_edits(),
            0,
            "an uncovered edit is not awaited, so the worker never reads it"
        );
        service_syntax_notes(
            &mut syntax,
            &[note_receipt(&root, post_ms)],
            &owned,
            &engine,
            &shared,
            &hub,
            &log,
            post_ms + 41,
        );

        thread::sleep(Duration::from_millis(50));
        service_syntax_notes(
            &mut syntax,
            &[],
            &owned,
            &engine,
            &shared,
            &hub,
            &log,
            post_ms + 100,
        );
        assert!(
            !drain_server_msgs(&rx)
                .iter()
                .any(|msg| matches!(msg, ServerMsg::SyntaxNote { .. })),
            "no installed pack for the file's language means no note"
        );
    }

    #[test]
    fn live_setting_off_emits_no_note_and_does_not_resume_stale_state() {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path().to_path_buf();
        let root = canonical_path(&home.join("repo").to_string_lossy(), cfg!(windows));
        let shared = make_test_shared(&home);
        shared.lock().unwrap().packs = install_typescript_pack(&home);
        shared.lock().unwrap().settings.syntax_notes_live = false;
        let hub = Hub::new();
        let rx = hub.subscribe_for_test();
        let log = RotatingLog::new(&log_path(&home));
        let owned = std::collections::BTreeSet::from([root.clone()]);
        let repo = RepoInfo {
            root: Some(root.clone()),
            ..stub_repo_resolver("")
        };
        let mut engine = Engine::new(home.clone(), 1).with_user_home(None);
        let mut syntax = SyntaxNotes::new(home.clone());

        let at = now_ms().saturating_sub(2_000);
        let post_ms = at + 100;
        write_note_version(
            &home,
            &root,
            "src/a.ts",
            post_ms + 20,
            &"b".repeat(64),
            CONCEPT_FILE,
        );
        let flushes = engine.on_ingest(
            &rockyd::spool::IngestOutput {
                events: note_edit_events(&root, "note-session", "note-turn", at),
                ..Default::default()
            },
            &mut |_| repo.clone(),
            now_ms(),
        );
        hand_flush_edits(
            &flushes,
            &owned,
            Some(&mut syntax),
            &shared.lock().unwrap().packs.coverage(),
        );
        service_syntax_notes(
            &mut syntax,
            &[note_receipt(&root, post_ms)],
            &owned,
            &engine,
            &shared,
            &hub,
            &log,
            post_ms + 41,
        );
        assert_eq!(
            syntax.held_edits(),
            0,
            "the setting is off, so no edit waits"
        );
        thread::sleep(Duration::from_millis(50));
        service_syntax_notes(
            &mut syntax,
            &[],
            &owned,
            &engine,
            &shared,
            &hub,
            &log,
            post_ms + 100,
        );
        assert!(
            !drain_server_msgs(&rx)
                .iter()
                .any(|msg| matches!(msg, ServerMsg::SyntaxNote { .. })),
            "the live setting is off, so no note may reach a desk"
        );

        // Turning the setting back on must not revive the discarded edit.
        shared.lock().unwrap().settings.syntax_notes_live = true;
        service_syntax_notes(
            &mut syntax,
            &[],
            &owned,
            &engine,
            &shared,
            &hub,
            &log,
            post_ms + 150,
        );
        assert!(
            !drain_server_msgs(&rx)
                .iter()
                .any(|msg| matches!(msg, ServerMsg::SyntaxNote { .. })),
            "nothing may pop up after re-enable"
        );
    }

    #[test]
    fn note_edit_reaches_the_desk_and_its_ack_is_logged() {
        use rocky_proto::pipe::ClientMsg;
        use rocky_proto::syntax::{NoteEvent, NoteMode};

        let temp = tempfile::tempdir().unwrap();
        let home = temp.path().to_path_buf();
        let root = canonical_path(&home.join("repo").to_string_lossy(), cfg!(windows));
        let shared = make_test_shared(&home);
        shared.lock().unwrap().packs = install_typescript_pack(&home);
        let hub = Hub::new();
        let rx = hub.subscribe_for_test();
        let log = RotatingLog::new(&log_path(&home));
        let owned = std::collections::BTreeSet::from([root.clone()]);
        let repo = RepoInfo {
            root: Some(root.clone()),
            ..stub_repo_resolver("")
        };
        let mut engine = Engine::new(home.clone(), 1).with_user_home(None);
        let mut syntax = SyntaxNotes::new(home.clone());

        let at = now_ms().saturating_sub(2_000);
        let post_ms = at + 100;
        write_note_version(
            &home,
            &root,
            "src/a.ts",
            post_ms + 20,
            &"a".repeat(64),
            CONCEPT_FILE,
        );
        let flushes = engine.on_ingest(
            &rockyd::spool::IngestOutput {
                events: note_edit_events(&root, "note-session", "note-turn", at),
                ..Default::default()
            },
            &mut |_| repo.clone(),
            now_ms(),
        );
        let [flush] = flushes.as_slice() else {
            panic!("expected one edit flush, got {flushes:?}");
        };
        assert_eq!(
            flush.edit.as_ref().map(|edit| edit.file_rel.as_str()),
            Some("src/a.ts")
        );
        hand_flush_edits(
            &flushes,
            &owned,
            Some(&mut syntax),
            &shared.lock().unwrap().packs.coverage(),
        );

        let drain = post_ms + 41;
        service_syntax_notes(
            &mut syntax,
            &[note_receipt(&root, post_ms)],
            &owned,
            &engine,
            &shared,
            &hub,
            &log,
            drain,
        );

        let deadline = Instant::now() + Duration::from_secs(2);
        let mut notes = Vec::new();
        while notes.is_empty() {
            service_syntax_notes(
                &mut syntax,
                &[],
                &owned,
                &engine,
                &shared,
                &hub,
                &log,
                drain,
            );
            notes.extend(
                drain_server_msgs(&rx)
                    .into_iter()
                    .filter_map(|msg| match msg {
                        ServerMsg::SyntaxNote { note } => Some(note),
                        _ => None,
                    }),
            );
            assert!(
                Instant::now() < deadline,
                "the syntax note never reached the hub"
            );
            thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(notes.len(), 1, "{notes:?}");
        let note = &notes[0];
        assert_eq!(
            note.key,
            AgentKey {
                session_id: "note-session".into(),
                agent_id: String::new(),
            }
        );
        assert_eq!(
            note.card_id,
            rockyd::cards::harness_card_id("note-session", "", "note-turn"),
            "the note names the turn's card"
        );
        assert_eq!(note.file_rel, "src/a.ts");
        assert_eq!(note.emitted_ms, drain, "the broadcast time is the stamp");
        assert_eq!(note.line_no, 2);
        assert_eq!(note.line, "matcher?: unknown;");
        assert_eq!(
            note.notes
                .iter()
                .map(|note| note.concept)
                .collect::<Vec<_>>(),
            vec![0, 1],
            "the note carries the concepts from the installed pack"
        );

        let ack = ClientMsg::SyntaxNoteAck {
            note_id: note.note_id.clone(),
            event: NoteEvent::Rendered,
            at_ms: drain + 5,
            live: true,
            concepts: None,
            mode: NoteMode::Explain,
        };
        assert!(
            route_syntax_note_ack(
                &Control::SyntaxNoteAck { ack },
                &mut syntax,
                &shared,
                drain + 6
            ),
            "the ack is a syntax-note control message"
        );
        let logs = syntax.drain_log();
        assert!(
            logs.iter()
                .any(|line| line.contains(&note.note_id) && line.contains("edit_to_render_ms=")),
            "the render ack is logged: {logs:?}"
        );
    }

    #[test]
    fn command_only_flush_never_emits_a_note() {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path().to_path_buf();
        let root = canonical_path(&home.join("repo").to_string_lossy(), cfg!(windows));
        let shared = make_test_shared(&home);
        shared.lock().unwrap().packs = install_typescript_pack(&home);
        let hub = Hub::new();
        let rx = hub.subscribe_for_test();
        let log = RotatingLog::new(&log_path(&home));
        let owned = std::collections::BTreeSet::from([root.clone()]);
        let repo = RepoInfo {
            root: Some(root.clone()),
            ..stub_repo_resolver("")
        };
        let mut engine = Engine::new(home.clone(), 1).with_user_home(None);
        let mut syntax = SyntaxNotes::new(home.clone());

        let at = now_ms().saturating_sub(2_000);
        let post_ms = at + 100;
        // An eligible version sits in the window, so a command that did start a job would emit.
        write_note_version(
            &home,
            &root,
            "src/a.ts",
            post_ms,
            &"b".repeat(64),
            CONCEPT_FILE,
        );
        let flushes = engine.on_ingest(
            &rockyd::spool::IngestOutput {
                events: command_events(&root, "note-session", "command-turn", at),
                ..Default::default()
            },
            &mut |_| repo.clone(),
            now_ms(),
        );
        assert!(!flushes.is_empty(), "a finished command flushes capture");
        assert!(
            flushes.iter().all(|flush| flush.edit.is_none()),
            "{flushes:?}"
        );
        hand_flush_edits(
            &flushes,
            &owned,
            Some(&mut syntax),
            &shared.lock().unwrap().packs.coverage(),
        );
        service_syntax_notes(
            &mut syntax,
            &[note_receipt(&root, post_ms)],
            &owned,
            &engine,
            &shared,
            &hub,
            &log,
            post_ms + 41,
        );

        thread::sleep(Duration::from_millis(50));
        service_syntax_notes(
            &mut syntax,
            &[],
            &owned,
            &engine,
            &shared,
            &hub,
            &log,
            post_ms + 100,
        );
        assert!(
            !drain_server_msgs(&rx)
                .iter()
                .any(|msg| matches!(msg, ServerMsg::SyntaxNote { .. })),
            "a command flush never starts a syntax-note job"
        );
    }

    /// One isolated syntax-note fixture wired like the daemon loop: temp home, one owned git
    /// root, engine, worker, hub and rotating log.
    struct NoteLoop {
        _temp: tempfile::TempDir,
        home: PathBuf,
        root: String,
        shared: Arc<Mutex<Shared>>,
        hub: Hub,
        rx: mpsc::Receiver<String>,
        log: RotatingLog,
        owned: std::collections::BTreeSet<String>,
        repo: RepoInfo,
        engine: Engine,
        syntax: SyntaxNotes,
    }

    impl NoteLoop {
        fn new() -> Self {
            let temp = tempfile::tempdir().unwrap();
            let home = temp.path().to_path_buf();
            let root = canonical_path(&home.join("repo").to_string_lossy(), cfg!(windows));
            let hub = Hub::new();
            NoteLoop {
                rx: hub.subscribe_for_test(),
                shared: make_test_shared(&home),
                log: RotatingLog::new(&log_path(&home)),
                owned: std::collections::BTreeSet::from([root.clone()]),
                repo: RepoInfo {
                    root: Some(root.clone()),
                    ..stub_repo_resolver("")
                },
                engine: Engine::new(home.clone(), 1).with_user_home(None),
                syntax: SyntaxNotes::new(home.clone()),
                hub,
                root,
                home,
                _temp: temp,
            }
        }

        /// The same loop with the bundled pinned TypeScript pack installed.
        fn with_typescript_pack() -> Self {
            let notes = Self::new();
            notes.shared.lock().unwrap().packs = install_typescript_pack(&notes.home);
            notes
        }

        /// Replays one eligible edit, hands its flush to the worker, and returns `post_ms`.
        fn edit(&mut self, session: &str, turn: &str, at: u64) -> u64 {
            self.edit_file(session, turn, at, "src/a.ts")
        }

        /// Replays one edit of `file_rel`, hands its flush to the worker, and returns `post_ms`.
        fn edit_file(&mut self, session: &str, turn: &str, at: u64, file_rel: &str) -> u64 {
            let post_ms = at + 100;
            write_note_version(
                &self.home,
                &self.root,
                file_rel,
                post_ms,
                &format!("{post_ms:064x}"),
                CONCEPT_FILE,
            );
            let repo = self.repo.clone();
            let flushes = self.engine.on_ingest(
                &rockyd::spool::IngestOutput {
                    events: note_edit_events_for(&self.root, session, turn, at, file_rel),
                    ..Default::default()
                },
                &mut |_| repo.clone(),
                now_ms(),
            );
            assert!(
                flushes.iter().any(|flush| flush.edit.is_some()),
                "the replay must carry edit facts: {flushes:?}"
            );
            let covered = self.coverage();
            hand_flush_edits(&flushes, &self.owned, Some(&mut self.syntax), &covered);
            post_ms
        }

        fn receipt(&self, post_ms: u64) -> CaptureResult {
            note_receipt(&self.root, post_ms)
        }

        fn set_live(&mut self, value: bool) -> (LoopAction, ServerMsg) {
            let (reply, rx) = mpsc::sync_channel(1);
            let action = handle_control(
                Control::Set {
                    id: 1,
                    name: "syntax_notes_live".into(),
                    value: Value::Bool(value),
                    reply,
                },
                &self.shared,
                &mut disabled_history(),
                &self.hub,
                &self.log,
                &self.home,
                &self.owned,
                &mut self.engine,
                &mut CardQueryLoop::new(self.home.clone(), 1),
                &mut GuardLoop::new(self.home.clone(), &self.log, now_ms()),
                &mut Translator::new(self.home.clone()),
            );
            (action, rx.try_recv().unwrap())
        }

        fn service(
            &mut self,
            results: &[CaptureResult],
            owned: &std::collections::BTreeSet<String>,
            now_ms: u64,
        ) {
            service_syntax_notes(
                &mut self.syntax,
                results,
                owned,
                &self.engine,
                &self.shared,
                &self.hub,
                &self.log,
                now_ms,
            );
        }

        fn notes(&self) -> Vec<rocky_proto::syntax::SyntaxNote> {
            drain_server_msgs(&self.rx)
                .into_iter()
                .filter_map(|msg| match msg {
                    ServerMsg::SyntaxNote { note } => Some(note),
                    _ => None,
                })
                .collect()
        }

        fn held_edits(&self) -> usize {
            self.syntax.held_edits()
        }

        fn pending_notes(&mut self) -> usize {
            self.syntax.pending_notes()
        }

        fn dispatched_jobs(&self) -> u64 {
            self.syntax.dispatched_jobs()
        }

        fn coverage(&self) -> PackCoverage {
            self.shared.lock().unwrap().packs.coverage()
        }

        fn log_text(&self) -> String {
            std::fs::read_to_string(log_path(&self.home)).unwrap_or_default()
        }
    }

    /// Polls until the worker has finished `want` notes, without letting the gate see them.
    fn wait_note_pending(notes: &mut NoteLoop, want: usize) {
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
    fn late_result_after_revocation_is_never_broadcast() {
        let mut notes = NoteLoop::with_typescript_pack();
        let at = now_ms().saturating_sub(2_000);
        let post_ms = notes.edit("note-session", "note-turn", at);
        let receipt = notes.receipt(post_ms);
        let covered = notes.coverage();
        notes.syntax.on_capture(&[receipt], covered, post_ms + 41);

        // Wait for the result without giving an allowed service pass a chance to broadcast it.
        assert_eq!(
            notes.dispatched_jobs(),
            1,
            "the admitted receipt queued one job"
        );
        wait_note_pending(&mut notes, 1);
        let revoked = std::collections::BTreeSet::new();
        notes.service(&[], &revoked, post_ms + 100);

        assert!(
            notes.notes().is_empty(),
            "a note for a revoked root must not reach the desk"
        );
        assert_eq!(
            notes.pending_notes(),
            0,
            "the pending note is discarded, not held"
        );
        assert!(
            notes.log_text().contains("notes dropped not_allowed=1"),
            "the drop is disclosed: {:?}",
            notes.log_text()
        );
    }

    #[test]
    fn live_off_and_on_in_one_control_pass_still_drops_in_flight_notes() {
        let mut notes = NoteLoop::with_typescript_pack();
        let at = now_ms().saturating_sub(2_000);
        let post_ms = notes.edit("note-session", "note-turn", at);
        let receipt = notes.receipt(post_ms);
        let covered = notes.coverage();
        notes.syntax.on_capture(&[receipt], covered, post_ms + 41);
        wait_note_pending(&mut notes, 1);

        let settings = settings_path(&notes.home);
        std::fs::create_dir(&settings).unwrap();
        let (action, reply) = notes.set_live(false);
        assert!(matches!(reply, ServerMsg::Ack { ok: false, .. }));
        assert!(matches!(action, LoopAction::Continue));
        std::fs::remove_dir(&settings).unwrap();

        // Apply both successful controls before the next service pass.
        let (action, reply) = notes.set_live(false);
        assert!(matches!(reply, ServerMsg::Ack { ok: true, .. }));
        assert!(matches!(action, LoopAction::DisableSyntaxNotes));
        notes.syntax.live_off();
        let (action, reply) = notes.set_live(true);
        assert!(matches!(reply, ServerMsg::Ack { ok: true, .. }));
        assert!(matches!(action, LoopAction::Continue));
        let owned = notes.owned.clone();
        notes.service(&[], &owned, post_ms + 300);

        assert!(
            notes.notes().is_empty(),
            "a note from before the disable must not surface after the same-pass re-enable"
        );
        assert!(
            notes
                .log_text()
                .contains("syntax-note: notes dropped live_off=1"),
            "the stale drop is disclosed: {:?}",
            notes.log_text()
        );

        // The setting is on again, so a later eligible edit still emits.
        let next = notes.edit("note-session", "note-turn-2", post_ms + 1_000);
        let receipt = notes.receipt(next);
        let covered = notes.coverage();
        notes
            .syntax
            .on_capture(&[receipt], covered, post_ms + 1_141);
        wait_note_pending(&mut notes, 1);
        notes.service(&[], &owned, post_ms + 1_200);
        assert_eq!(
            notes.notes().len(),
            1,
            "live notes still work after the toggle"
        );
    }

    #[test]
    fn queued_note_for_a_closed_turn_is_not_shown_on_the_next_turn() {
        use rocky_proto::hook::HookEvent;

        let mut notes = NoteLoop::with_typescript_pack();
        let at = now_ms().saturating_sub(2_000);
        let post_ms = notes.edit("note-session", "note-turn-1", at);
        let receipt = notes.receipt(post_ms);
        let covered = notes.coverage();
        notes.syntax.on_capture(&[receipt], covered, post_ms + 41);
        wait_note_pending(&mut notes, 1);

        // Turn 1 closes and turn 2 opens on the same AgentKey before turn 1's card is
        // published, so the desk still sees the key as live with no card for the note.
        let mut stop = HookEvent {
            hook_event_name: "Stop".into(),
            session_id: "note-session".into(),
            cwd: Some(notes.root.clone()),
            ..Default::default()
        };
        let mut next = stop.clone();
        stop.turn_id = Some("note-turn-1".into());
        next.hook_event_name = "UserPromptSubmit".into();
        next.turn_id = Some("note-turn-2".into());
        next.prompt = Some("next".into());
        let repo = notes.repo.clone();
        notes.engine.on_ingest(
            &rockyd::spool::IngestOutput {
                events: vec![(stop, post_ms + 100), (next, post_ms + 200)],
                ..Default::default()
            },
            &mut |_| repo.clone(),
            post_ms + 200,
        );

        let owned = notes.owned.clone();
        notes.service(&[], &owned, post_ms + 300);

        assert!(
            notes.notes().is_empty(),
            "a note from the finished turn must not surface on the reused live key"
        );
        assert!(
            notes
                .log_text()
                .contains("syntax-note: notes dropped turn_ended=1"),
            "the drop is disclosed: {:?}",
            notes.log_text()
        );
    }

    #[test]
    fn revoked_or_disabled_awaits_are_discarded() {
        let mut notes = NoteLoop::with_typescript_pack();
        let at = now_ms().saturating_sub(2_000);
        let post_ms = notes.edit("note-session", "note-turn", at);
        assert_eq!(notes.held_edits(), 1, "the admitted edit is awaited");

        // Cards off: the card gate alone must clear the awaited edit.
        notes.shared.lock().unwrap().settings.cards = false;
        let owned = notes.owned.clone();
        notes.service(&[], &owned, post_ms + 1);
        assert_eq!(notes.held_edits(), 0, "cards off discards the await");
        assert!(
            notes.log_text().contains("edits dropped not_allowed=1"),
            "the drop is disclosed: {:?}",
            notes.log_text()
        );

        // Cards removed: same result with a fresh await.
        {
            let mut s = notes.shared.lock().unwrap();
            s.settings.cards = true;
            s.cards_removed = true;
        }
        let post_ms = notes.edit("note-session", "note-turn-2", post_ms + 1_000);
        assert_eq!(notes.held_edits(), 1);
        notes.service(&[], &owned, post_ms + 1);
        assert_eq!(notes.held_edits(), 0, "cards removed discards the await");

        // Consent gone with cards on: the capture gate discards it too.
        {
            let mut s = notes.shared.lock().unwrap();
            s.cards_removed = false;
            s.settings.cards = true;
        }
        let post_ms = notes.edit("note-session", "note-turn-3", post_ms + 1_000);
        assert_eq!(notes.held_edits(), 1);
        notes.service(&[], &std::collections::BTreeSet::new(), post_ms + 1);
        assert_eq!(notes.held_edits(), 0, "revoked consent discards the await");
    }

    #[test]
    fn receipt_for_a_revoked_root_is_not_dispatched() {
        let mut notes = NoteLoop::with_typescript_pack();
        let at = now_ms().saturating_sub(2_000);
        let post_ms = notes.edit("note-session", "note-turn", at);
        assert_eq!(notes.held_edits(), 1, "the admitted edit is awaited");

        // Consent ended before this receipt arrived: it must not match the await or queue a job.
        let receipt = notes.receipt(post_ms);
        notes.service(&[receipt], &std::collections::BTreeSet::new(), post_ms + 41);
        assert_eq!(
            notes.dispatched_jobs(),
            0,
            "a receipt for an unowned root starts no worker job"
        );
        assert_eq!(notes.held_edits(), 0, "the await is discarded, not matched");
        assert_eq!(notes.pending_notes(), 0);
        assert!(notes.notes().is_empty());
        assert!(
            notes.log_text().contains("edits dropped not_allowed=1"),
            "the discard is disclosed: {:?}",
            notes.log_text()
        );
    }

    #[test]
    fn unowned_edit_is_never_awaited() {
        let mut notes = NoteLoop::with_typescript_pack();
        let at = now_ms().saturating_sub(2_000);
        let repo = notes.repo.clone();
        let flushes = notes.engine.on_ingest(
            &rockyd::spool::IngestOutput {
                events: note_edit_events(&notes.root, "note-session", "note-turn", at),
                ..Default::default()
            },
            &mut |_| repo.clone(),
            now_ms(),
        );
        assert!(
            flushes.iter().all(|flush| flush.edit.is_some()),
            "the edit flush carries edit facts"
        );
        let covered = notes.coverage();
        hand_flush_edits(
            &flushes,
            &std::collections::BTreeSet::new(),
            Some(&mut notes.syntax),
            &covered,
        );
        assert_eq!(
            notes.held_edits(),
            0,
            "an unowned repo must not enter the awaited map"
        );
    }

    #[test]
    fn uncovered_edit_is_not_awaited_and_cannot_displace_a_covered_one() {
        let mut notes = NoteLoop::with_typescript_pack();
        let covered = notes.coverage();

        // A Markdown edit has no pack: it must never enter the awaited map or spend a job.
        let markdown = note_flush(&notes.root, 200_100, "docs/notes.md");
        hand_flush_edits(&[markdown], &notes.owned, Some(&mut notes.syntax), &covered);
        assert_eq!(
            notes.held_edits(),
            0,
            "an uncovered language is not awaited"
        );
        assert_eq!(
            notes.dispatched_jobs(),
            0,
            "an uncovered edit queues nothing and reads nothing"
        );
        assert!(
            !notes.log_text().contains("object"),
            "an uncovered edit logs no object diagnostic: {:?}",
            notes.log_text()
        );

        // A covered edit is awaited. A later uncovered edit for the same root arrives before its
        // capture and must not replace it: the receipt still starts the covered job.
        let at = now_ms().saturating_sub(2_000);
        let post_ms = notes.edit("note-session", "note-turn", at);
        assert_eq!(notes.held_edits(), 1, "the covered edit is awaited");
        let markdown = note_flush(&notes.root, post_ms + 100, "docs/notes.md");
        hand_flush_edits(&[markdown], &notes.owned, Some(&mut notes.syntax), &covered);
        assert_eq!(
            notes.held_edits(),
            1,
            "an uncovered edit must not displace the covered await"
        );

        let owned = notes.owned.clone();
        let receipt = notes.receipt(post_ms);
        notes.service(&[receipt], &owned, post_ms + 141);
        assert_eq!(
            notes.dispatched_jobs(),
            1,
            "the covered edit still dispatches its job"
        );
    }

    fn stub_repo_resolver(cwd: &str) -> RepoInfo {
        RepoInfo {
            root: None,
            main_root: None,
            name: Path::new(cwd)
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("")
                .to_string(),
            branch: None,
        }
    }

    #[test]
    fn rescan_sets_live_prompt_on_main_agent_and_keeps_it_out_of_history() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().to_path_buf();
        let spool = spool_dir(&home);
        std::fs::create_dir_all(&spool).unwrap();
        let log = RotatingLog::new(&log_path(&home));
        let shared = make_test_shared(&home);
        let mut history = History::open(&history_dir(&home), HISTORY_CAP_BYTES, true);
        let hub = Hub::new();
        let rx = hub.subscribe_for_test();
        let mut ingest = Ingestor::new();
        let mut guards = GuardLoop::new(home.clone(), &log, now_ms());
        let mut cards = Engine::new(home.clone(), 1).with_user_home(None);

        std::fs::write(
            spool.join("0000000001000-1-0.json"),
            r#"{"v":1,"harness":"claude-code","recv_ms":1000,"kind":"event","event":{"hook_event_name":"SessionStart","session_id":"sess-live","cwd":"/tmp/r"}}"#,
        )
        .unwrap();
        std::fs::write(
            spool.join("0000000001010-2-0.json"),
            r#"{"v":1,"harness":"claude-code","recv_ms":1010,"kind":"event","event":{"hook_event_name":"UserPromptSubmit","session_id":"sess-live","cwd":"/tmp/r","prompt":"SECRET_LIVE_PROMPT"}}"#,
        )
        .unwrap();

        let mut resolver = stub_repo_resolver;
        rescan_with(
            &spool,
            &shared,
            &hub,
            &log,
            &mut ingest,
            &mut history,
            &mut RepoCache::new(),
            &mut guards,
            &mut cards,
            None,
            None,
            &mut resolver,
        );

        let main_key = AgentKey {
            session_id: "sess-live".into(),
            agent_id: String::new(),
        };
        let want_prompt = PromptText {
            text: "SECRET_LIVE_PROMPT".into(),
            truncated: false,
        };
        {
            let s = shared.lock().unwrap();
            let agent = s.state.get(&main_key).unwrap();
            assert_eq!(agent.prompt.as_ref(), Some(&want_prompt));
            assert_eq!(
                s.last_known.get(&main_key).unwrap().prompt.as_ref(),
                Some(&want_prompt)
            );
            let tl_json = serde_json::to_string(&s.state.timeline(&main_key)).unwrap();
            assert!(!tl_json.contains("SECRET_LIVE_PROMPT"), "{tl_json}");
        }

        let msgs = drain_server_msgs(&rx);
        assert!(
            msgs.iter().any(|msg| matches!(
                msg,
                ServerMsg::Status { op: StatusOp::Upsert, agent }
                    if agent.key == main_key && agent.prompt.as_ref() == Some(&want_prompt)
            )),
            "expected upsert broadcast with prompt, got: {msgs:?}"
        );

        let history_text = read_history_text(&home);
        assert!(history_text.contains("UserPromptSubmit"), "{history_text}");
        assert!(
            !history_text.contains("SECRET_LIVE_PROMPT"),
            "prompt leaked into history: {history_text}"
        );
        assert!(
            !history_text.contains(r#""prompt""#),
            "prompt key leaked into history: {history_text}"
        );
    }

    #[test]
    fn rescan_replaces_earlier_prompt_and_leaves_subagents_without_prompt() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().to_path_buf();
        let spool = spool_dir(&home);
        std::fs::create_dir_all(&spool).unwrap();
        let log = RotatingLog::new(&log_path(&home));
        let shared = make_test_shared(&home);
        let mut history = History::open(&history_dir(&home), HISTORY_CAP_BYTES, true);
        let hub = Hub::new();
        let rx = hub.subscribe_for_test();
        let mut ingest = Ingestor::new();
        let mut guards = GuardLoop::new(home.clone(), &log, now_ms());
        let mut cards = Engine::new(home.clone(), 1).with_user_home(None);
        let mut resolver = stub_repo_resolver;

        std::fs::write(
            spool.join("0000000001000-1-0.json"),
            r#"{"v":1,"harness":"claude-code","recv_ms":1000,"kind":"event","event":{"hook_event_name":"SessionStart","session_id":"sess-sub","cwd":"/tmp/r"}}"#,
        )
        .unwrap();
        std::fs::write(
            spool.join("0000000001010-2-0.json"),
            r#"{"v":1,"harness":"claude-code","recv_ms":1010,"kind":"event","event":{"hook_event_name":"UserPromptSubmit","session_id":"sess-sub","cwd":"/tmp/r","prompt":"FIRST_PROMPT"}}"#,
        )
        .unwrap();
        std::fs::write(
            spool.join("0000000001020-3-0.json"),
            r#"{"v":1,"harness":"claude-code","recv_ms":1020,"kind":"event","event":{"hook_event_name":"SubagentStart","session_id":"sess-sub","agent_id":"sub-1","agent_type":"Explore","cwd":"/tmp/r"}}"#,
        )
        .unwrap();
        rescan_with(
            &spool,
            &shared,
            &hub,
            &log,
            &mut ingest,
            &mut history,
            &mut RepoCache::new(),
            &mut guards,
            &mut cards,
            None,
            None,
            &mut resolver,
        );

        let main_key = AgentKey {
            session_id: "sess-sub".into(),
            agent_id: String::new(),
        };
        let sub_key = AgentKey {
            session_id: "sess-sub".into(),
            agent_id: "sub-1".into(),
        };
        {
            let s = shared.lock().unwrap();
            assert_eq!(
                s.state.get(&main_key).unwrap().prompt,
                Some(PromptText {
                    text: "FIRST_PROMPT".into(),
                    truncated: false,
                })
            );
            assert_eq!(s.state.get(&sub_key).unwrap().prompt, None);
        }
        let batch1_msgs = drain_server_msgs(&rx);
        assert!(
            batch1_msgs.iter().any(|msg| matches!(
                msg,
                ServerMsg::Status { op: StatusOp::Upsert, agent }
                    if agent.key == sub_key && agent.prompt.is_none()
            )),
            "expected subagent upsert with no prompt, got: {batch1_msgs:?}"
        );

        std::fs::write(
            spool.join("0000000002000-4-0.json"),
            r#"{"v":1,"harness":"claude-code","recv_ms":2000,"kind":"event","event":{"hook_event_name":"UserPromptSubmit","session_id":"sess-sub","cwd":"/tmp/r","prompt":"SECOND_PROMPT","truncated":true}}"#,
        )
        .unwrap();
        rescan_with(
            &spool,
            &shared,
            &hub,
            &log,
            &mut ingest,
            &mut history,
            &mut RepoCache::new(),
            &mut guards,
            &mut cards,
            None,
            None,
            &mut resolver,
        );

        let second_prompt = PromptText {
            text: "SECOND_PROMPT".into(),
            truncated: true,
        };
        {
            let s = shared.lock().unwrap();
            assert_eq!(
                s.state.get(&main_key).unwrap().prompt.as_ref(),
                Some(&second_prompt)
            );
            assert_eq!(s.state.get(&sub_key).unwrap().prompt, None);
        }
        let batch2_msgs = drain_server_msgs(&rx);
        assert!(
            batch2_msgs.iter().any(|msg| matches!(
                msg,
                ServerMsg::Status { op: StatusOp::Upsert, agent }
                    if agent.key == main_key && agent.prompt.as_ref() == Some(&second_prompt)
            )),
            "expected second prompt broadcast, got: {batch2_msgs:?}"
        );

        let history_text = read_history_text(&home);
        assert!(!history_text.contains("FIRST_PROMPT"), "{history_text}");
        assert!(!history_text.contains("SECOND_PROMPT"), "{history_text}");
        assert!(!history_text.contains(r#""prompt""#), "{history_text}");
    }

    #[test]
    fn cards_off_drops_spooled_prompt_and_skips_card_engine() {
        use rocky_proto::paths::cards_dir;
        use std::collections::BTreeSet;
        use std::sync::atomic::{AtomicUsize, Ordering};

        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().to_path_buf();
        let spool = spool_dir(&home);
        let repo = home.join("repo");
        std::fs::create_dir_all(&spool).unwrap();
        std::fs::create_dir_all(&repo).unwrap();
        settings::save(&settings_path(&home), &Settings::default()).unwrap();

        let log = RotatingLog::new(&log_path(&home));
        let shared = make_test_shared(&home);
        let mut history = History::open(&history_dir(&home), HISTORY_CAP_BYTES, true);
        let hub = Hub::new();
        let rx = hub.subscribe_for_test();
        let mut ingest = Ingestor::new();
        let mut guards = GuardLoop::new(home.clone(), &log, now_ms());
        let builds = Arc::new(AtomicUsize::new(0));
        let builds_ref = Arc::clone(&builds);
        let mut cards = Engine::new_with_build_hook(
            home.clone(),
            1,
            Arc::new(move |_| {
                builds_ref.fetch_add(1, Ordering::SeqCst);
            }),
        )
        .with_user_home(None);
        let mut queries = CardQueryLoop::new(home.clone(), cards.worker_count());
        let owned = BTreeSet::new();
        let mut resolver = stub_repo_resolver;

        let (tx, reply_rx) = mpsc::sync_channel(1);
        let mut translator = Translator::new(home.clone());
        let _ = handle_control(
            Control::Set {
                id: 1,
                name: "cards".into(),
                value: Value::Bool(false),
                reply: tx,
            },
            &shared,
            &mut history,
            &hub,
            &log,
            &home,
            &owned,
            &mut cards,
            &mut queries,
            &mut guards,
            &mut translator,
        );
        assert!(matches!(
            reply_rx.recv_timeout(Duration::from_secs(1)),
            Ok(ServerMsg::Ack {
                id: 1,
                ok: true,
                ..
            })
        ));
        let _ = drain_server_msgs(&rx);

        let cwd = repo.to_string_lossy().into_owned();
        let target = repo.join("src").join("a.rs").to_string_lossy().into_owned();
        let events = [
            serde_json::json!({
                "v": 1, "harness": "claude-code", "recv_ms": 1_000,
                "kind": "event",
                "event": { "hook_event_name": "SessionStart", "session_id": "sess-off", "cwd": cwd }
            }),
            serde_json::json!({
                "v": 1, "harness": "claude-code", "recv_ms": 1_001,
                "kind": "event",
                "event": { "hook_event_name": "UserPromptSubmit", "session_id": "sess-off", "cwd": cwd, "prompt": "DROPPED_PROMPT" }
            }),
            serde_json::json!({
                "v": 1, "harness": "claude-code", "recv_ms": 1_002,
                "kind": "event",
                "event": { "hook_event_name": "PreToolUse", "session_id": "sess-off", "cwd": cwd, "tool_name": "Edit", "tool_use_id": "tu-off", "target_path": target }
            }),
            serde_json::json!({
                "v": 1, "harness": "claude-code", "recv_ms": 1_003,
                "kind": "event",
                "event": { "hook_event_name": "PostToolUse", "session_id": "sess-off", "cwd": cwd, "tool_name": "Edit", "tool_use_id": "tu-off", "target_path": target }
            }),
            serde_json::json!({
                "v": 1, "harness": "claude-code", "recv_ms": 1_004,
                "kind": "event",
                "event": { "hook_event_name": "Stop", "session_id": "sess-off", "cwd": cwd }
            }),
        ];
        for (idx, ev) in events.iter().enumerate() {
            let name = format!("{:013}-1-{idx}.json", 1_000 + idx as u64);
            std::fs::write(spool.join(name), serde_json::to_vec(ev).unwrap()).unwrap();
        }

        rescan_with(
            &spool,
            &shared,
            &hub,
            &log,
            &mut ingest,
            &mut history,
            &mut RepoCache::new(),
            &mut guards,
            &mut cards,
            None,
            None,
            &mut resolver,
        );
        let deadline = Instant::now() + Duration::from_millis(100);
        while Instant::now() < deadline {
            service_cards(&mut cards, &owned, &[], &shared, &hub, &log);
            thread::sleep(Duration::from_millis(10));
        }

        let main_key = AgentKey {
            session_id: "sess-off".into(),
            agent_id: String::new(),
        };
        {
            let s = shared.lock().unwrap();
            assert_eq!(s.state.get(&main_key).unwrap().prompt, None);
            assert_eq!(s.last_known.get(&main_key).unwrap().prompt, None);
        }
        let msgs = drain_server_msgs(&rx);
        assert!(
            !msgs.iter().any(|msg| matches!(
                msg,
                ServerMsg::Status { agent, .. } if agent.prompt.is_some()
            )),
            "expected no status broadcast with a prompt, got: {msgs:?}"
        );
        assert_eq!(builds.load(Ordering::SeqCst), 0);
        assert!(!cards_dir(&home).exists());

        let history_text = read_history_text(&home);
        assert!(history_text.contains("UserPromptSubmit"), "{history_text}");
        assert!(!history_text.contains("DROPPED_PROMPT"), "{history_text}");
        assert!(!history_text.contains(r#""prompt""#), "{history_text}");
    }

    #[test]
    fn cards_on_to_off_clears_held_prompts_and_broadcasts_and_off_to_on_accepts_next() {
        use std::collections::BTreeSet;
        use std::sync::atomic::{AtomicUsize, Ordering};

        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().to_path_buf();
        let spool = spool_dir(&home);
        let repo = home.join("repo");
        std::fs::create_dir_all(&spool).unwrap();
        std::fs::create_dir_all(&repo).unwrap();
        settings::save(&settings_path(&home), &Settings::default()).unwrap();

        let log = RotatingLog::new(&log_path(&home));
        let shared = make_test_shared(&home);
        let hub = Hub::new();
        let rx = hub.subscribe_for_test();
        let mut ingest = Ingestor::new();
        let mut guards = GuardLoop::new(home.clone(), &log, now_ms());
        let builds = Arc::new(AtomicUsize::new(0));
        let builds_ref = Arc::clone(&builds);
        let mut cards = Engine::new_with_build_hook(
            home.clone(),
            1,
            Arc::new(move |_| {
                builds_ref.fetch_add(1, Ordering::SeqCst);
            }),
        )
        .with_user_home(None);
        let mut queries = CardQueryLoop::new(home.clone(), cards.worker_count());
        let owned = BTreeSet::new();
        let mut resolver = stub_repo_resolver;

        let cwd = repo.to_string_lossy().into_owned();
        let target = repo.join("src").join("a.rs").to_string_lossy().into_owned();
        for (seq, (sess, ts, prompt)) in [
            ("sess-1", 1_000_u64, "LIVE_PROMPT_1"),
            ("sess-2", 1_100_u64, "LIVE_PROMPT_2"),
        ]
        .into_iter()
        .enumerate()
        {
            let s_ev = serde_json::json!({
                "v": 1, "harness": "claude-code", "recv_ms": ts,
                "kind": "event",
                "event": { "hook_event_name": "SessionStart", "session_id": sess, "cwd": cwd }
            });
            let p_ev = serde_json::json!({
                "v": 1, "harness": "claude-code", "recv_ms": ts + 1,
                "kind": "event",
                "event": { "hook_event_name": "UserPromptSubmit", "session_id": sess, "cwd": cwd, "prompt": prompt }
            });
            std::fs::write(
                spool.join(format!("{ts:013}-{}-0.json", seq + 1)),
                serde_json::to_vec(&s_ev).unwrap(),
            )
            .unwrap();
            std::fs::write(
                spool.join(format!("{:013}-{}-1.json", ts + 1, seq + 1)),
                serde_json::to_vec(&p_ev).unwrap(),
            )
            .unwrap();
        }
        rescan_with(
            &spool,
            &shared,
            &hub,
            &log,
            &mut ingest,
            &mut disabled_history(),
            &mut RepoCache::new(),
            &mut guards,
            &mut cards,
            None,
            None,
            &mut resolver,
        );

        let k1 = AgentKey {
            session_id: "sess-1".into(),
            agent_id: String::new(),
        };
        let k2 = AgentKey {
            session_id: "sess-2".into(),
            agent_id: String::new(),
        };
        {
            let s = shared.lock().unwrap();
            assert_eq!(
                s.state
                    .get(&k1)
                    .unwrap()
                    .prompt
                    .as_ref()
                    .map(|p| p.text.as_str()),
                Some("LIVE_PROMPT_1")
            );
            assert_eq!(
                s.state
                    .get(&k2)
                    .unwrap()
                    .prompt
                    .as_ref()
                    .map(|p| p.text.as_str()),
                Some("LIVE_PROMPT_2")
            );
        }
        let _ = drain_server_msgs(&rx);

        // Flip on -> off: clears held prompts in state & last_known and broadcasts Status upserts before Settings.
        let (tx, reply_rx) = mpsc::sync_channel(1);
        let mut translator = Translator::new(home.clone());
        let _ = handle_control(
            Control::Set {
                id: 1,
                name: "cards".into(),
                value: Value::Bool(false),
                reply: tx,
            },
            &shared,
            &mut disabled_history(),
            &hub,
            &log,
            &home,
            &owned,
            &mut cards,
            &mut queries,
            &mut guards,
            &mut translator,
        );
        assert!(matches!(
            reply_rx.recv_timeout(Duration::from_secs(1)),
            Ok(ServerMsg::Ack {
                id: 1,
                ok: true,
                ..
            })
        ));
        {
            let s = shared.lock().unwrap();
            assert_eq!(s.state.get(&k1).unwrap().prompt, None);
            assert_eq!(s.state.get(&k2).unwrap().prompt, None);
            assert_eq!(s.last_known.get(&k1).unwrap().prompt, None);
            assert_eq!(s.last_known.get(&k2).unwrap().prompt, None);
        }
        let off_msgs = drain_server_msgs(&rx);
        let settings_idx = off_msgs
            .iter()
            .position(|m| matches!(m, ServerMsg::Settings { settings } if !settings.cards))
            .expect("expected Settings broadcast with cards=false");
        for key in [&k1, &k2] {
            let status_idx = off_msgs
                .iter()
                .position(|m| {
                    matches!(
                        m,
                        ServerMsg::Status { op: StatusOp::Upsert, agent }
                            if &agent.key == key && agent.prompt.is_none()
                    )
                })
                .unwrap_or_else(|| {
                    panic!("expected cleared Status broadcast for {key:?}, got: {off_msgs:?}")
                });
            assert!(
                status_idx < settings_idx,
                "expected Status broadcast before Settings broadcast, got: {off_msgs:?}"
            );
        }

        // Spooled prompt arriving while off is consumed but dropped.
        std::fs::write(
            spool.join("0000000002000-3-0.json"),
            serde_json::to_vec(&serde_json::json!({
                "v": 1, "harness": "claude-code", "recv_ms": 2_000,
                "kind": "event",
                "event": { "hook_event_name": "UserPromptSubmit", "session_id": "sess-1", "cwd": cwd, "prompt": "IGNORED_WHILE_OFF" }
            }))
            .unwrap(),
        )
        .unwrap();
        rescan_with(
            &spool,
            &shared,
            &hub,
            &log,
            &mut ingest,
            &mut disabled_history(),
            &mut RepoCache::new(),
            &mut guards,
            &mut cards,
            None,
            None,
            &mut resolver,
        );
        assert!(std::fs::read_dir(&spool).unwrap().next().is_none());
        assert_eq!(shared.lock().unwrap().state.get(&k1).unwrap().prompt, None);
        let while_off_msgs = drain_server_msgs(&rx);
        assert!(
            !while_off_msgs.iter().any(|m| matches!(
                m,
                ServerMsg::Status { agent, .. } if agent.prompt.is_some()
            )),
            "prompt leaked while off: {while_off_msgs:?}"
        );

        // Flip off -> on: dropped prompt does NOT reappear; next prompt is accepted and feeds card engine.
        let (tx, reply_rx) = mpsc::sync_channel(1);
        let _ = handle_control(
            Control::Set {
                id: 2,
                name: "cards".into(),
                value: Value::Bool(true),
                reply: tx,
            },
            &shared,
            &mut disabled_history(),
            &hub,
            &log,
            &home,
            &owned,
            &mut cards,
            &mut queries,
            &mut guards,
            &mut translator,
        );
        assert!(matches!(
            reply_rx.recv_timeout(Duration::from_secs(1)),
            Ok(ServerMsg::Ack {
                id: 2,
                ok: true,
                ..
            })
        ));
        assert_eq!(shared.lock().unwrap().state.get(&k1).unwrap().prompt, None);
        assert_eq!(shared.lock().unwrap().state.get(&k2).unwrap().prompt, None);
        let _ = drain_server_msgs(&rx);

        let turn_on = [
            serde_json::json!({
                "v": 1, "harness": "claude-code", "recv_ms": 3_000,
                "kind": "event",
                "event": { "hook_event_name": "UserPromptSubmit", "session_id": "sess-1", "cwd": cwd, "prompt": "ACCEPTED_AFTER_ON" }
            }),
            serde_json::json!({
                "v": 1, "harness": "claude-code", "recv_ms": 3_001,
                "kind": "event",
                "event": { "hook_event_name": "PreToolUse", "session_id": "sess-1", "cwd": cwd, "tool_name": "Edit", "tool_use_id": "tu-on", "target_path": target }
            }),
            serde_json::json!({
                "v": 1, "harness": "claude-code", "recv_ms": 3_002,
                "kind": "event",
                "event": { "hook_event_name": "PostToolUse", "session_id": "sess-1", "cwd": cwd, "tool_name": "Edit", "tool_use_id": "tu-on", "target_path": target }
            }),
            serde_json::json!({
                "v": 1, "harness": "claude-code", "recv_ms": 3_003,
                "kind": "event",
                "event": { "hook_event_name": "Stop", "session_id": "sess-1", "cwd": cwd }
            }),
        ];
        for (idx, ev) in turn_on.iter().enumerate() {
            std::fs::write(
                spool.join(format!("{:013}-4-{idx}.json", 3_000 + idx as u64)),
                serde_json::to_vec(ev).unwrap(),
            )
            .unwrap();
        }
        rescan_with(
            &spool,
            &shared,
            &hub,
            &log,
            &mut ingest,
            &mut disabled_history(),
            &mut RepoCache::new(),
            &mut guards,
            &mut cards,
            None,
            None,
            &mut resolver,
        );
        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline && builds.load(Ordering::SeqCst) == 0 {
            service_cards(&mut cards, &owned, &[], &shared, &hub, &log);
            thread::sleep(Duration::from_millis(10));
        }

        let want = PromptText {
            text: "ACCEPTED_AFTER_ON".into(),
            truncated: false,
        };
        assert_eq!(
            shared
                .lock()
                .unwrap()
                .state
                .get(&k1)
                .unwrap()
                .prompt
                .as_ref(),
            Some(&want)
        );
        let after_on_msgs = drain_server_msgs(&rx);
        assert!(
            after_on_msgs.iter().any(|m| matches!(
                m,
                ServerMsg::Status { op: StatusOp::Upsert, agent }
                    if agent.key == k1 && agent.prompt.as_ref() == Some(&want)
            )),
            "expected broadcast for ACCEPTED_AFTER_ON, got: {after_on_msgs:?}"
        );
        assert_eq!(builds.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn remove_clears_held_prompts_and_broadcasts_and_drops_future_prompts() {
        use std::collections::BTreeSet;
        use std::sync::atomic::{AtomicUsize, Ordering};

        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().to_path_buf();
        let spool = spool_dir(&home);
        std::fs::create_dir_all(&spool).unwrap();
        settings::save(&settings_path(&home), &Settings::default()).unwrap();

        let log = RotatingLog::new(&log_path(&home));
        let shared = make_test_shared(&home);
        let hub = Hub::new();
        let rx = hub.subscribe_for_test();
        let mut ingest = Ingestor::new();
        let mut guards = GuardLoop::new(home.clone(), &log, now_ms());
        let builds = Arc::new(AtomicUsize::new(0));
        let builds_ref = Arc::clone(&builds);
        let mut cards = Engine::new_with_build_hook(
            home.clone(),
            1,
            Arc::new(move |_| {
                builds_ref.fetch_add(1, Ordering::SeqCst);
            }),
        )
        .with_user_home(None);
        let mut queries = CardQueryLoop::new(home.clone(), cards.worker_count());
        let owned = BTreeSet::new();
        let mut resolver = stub_repo_resolver;

        std::fs::write(
            spool.join("0000000001000-1-0.json"),
            r#"{"v":1,"harness":"claude-code","recv_ms":1000,"kind":"event","event":{"hook_event_name":"SessionStart","session_id":"sess-rem","cwd":"/tmp/r"}}"#,
        )
        .unwrap();
        std::fs::write(
            spool.join("0000000001001-1-1.json"),
            r#"{"v":1,"harness":"claude-code","recv_ms":1001,"kind":"event","event":{"hook_event_name":"UserPromptSubmit","session_id":"sess-rem","cwd":"/tmp/r","prompt":"BEFORE_REMOVE"}}"#,
        )
        .unwrap();
        rescan_with(
            &spool,
            &shared,
            &hub,
            &log,
            &mut ingest,
            &mut disabled_history(),
            &mut RepoCache::new(),
            &mut guards,
            &mut cards,
            None,
            None,
            &mut resolver,
        );
        let key = AgentKey {
            session_id: "sess-rem".into(),
            agent_id: String::new(),
        };
        assert!(
            shared
                .lock()
                .unwrap()
                .state
                .get(&key)
                .unwrap()
                .prompt
                .is_some()
        );
        let _ = drain_server_msgs(&rx);

        let (reply_tx, _reply_rx) = mpsc::sync_channel(1);
        let mut translator = Translator::new(home.clone());
        let _ = handle_control(
            Control::Setup {
                id: 99,
                action: SetupAction::Remove,
                reply: reply_tx,
            },
            &shared,
            &mut disabled_history(),
            &hub,
            &log,
            &home,
            &owned,
            &mut cards,
            &mut queries,
            &mut guards,
            &mut translator,
        );

        {
            let s = shared.lock().unwrap();
            assert_eq!(s.state.get(&key).unwrap().prompt, None);
            assert_eq!(s.last_known.get(&key).unwrap().prompt, None);
        }
        let rem_msgs = drain_server_msgs(&rx);
        assert!(
            rem_msgs.iter().any(|m| matches!(
                m,
                ServerMsg::Status { op: StatusOp::Upsert, agent }
                    if agent.key == key && agent.prompt.is_none()
            )),
            "expected prompt-cleared broadcast on Remove, got: {rem_msgs:?}"
        );

        std::fs::write(
            spool.join("0000000002000-2-0.json"),
            r#"{"v":1,"harness":"claude-code","recv_ms":2000,"kind":"event","event":{"hook_event_name":"UserPromptSubmit","session_id":"sess-rem","cwd":"/tmp/r","prompt":"AFTER_REMOVE"}}"#,
        )
        .unwrap();
        rescan_with(
            &spool,
            &shared,
            &hub,
            &log,
            &mut ingest,
            &mut disabled_history(),
            &mut RepoCache::new(),
            &mut guards,
            &mut cards,
            None,
            None,
            &mut resolver,
        );
        assert_eq!(shared.lock().unwrap().state.get(&key).unwrap().prompt, None);
        assert_eq!(builds.load(Ordering::SeqCst), 0);
    }

    fn run_command_with_timeout(
        cmd: &mut std::process::Command,
        timeout: Duration,
    ) -> std::process::Output {
        let mut child = cmd
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .expect("spawn child");
        let stdout_pipe = child.stdout.take().expect("piped stdout");
        let stderr_pipe = child.stderr.take().expect("piped stderr");
        let out_t = thread::spawn(move || {
            use std::io::Read;
            let mut buf = Vec::new();
            let mut r = stdout_pipe;
            let _ = r.read_to_end(&mut buf);
            buf
        });
        let err_t = thread::spawn(move || {
            use std::io::Read;
            let mut buf = Vec::new();
            let mut r = stderr_pipe;
            let _ = r.read_to_end(&mut buf);
            buf
        });
        let start = Instant::now();
        let status = loop {
            if let Some(status) = child.try_wait().expect("try_wait child") {
                break status;
            }
            if start.elapsed() >= timeout {
                let _ = child.kill();
                let _ = child.wait();
                let stdout = out_t.join().unwrap_or_default();
                let stderr = err_t.join().unwrap_or_default();
                panic!(
                    "child timed out after {timeout:?}; stdout={}, stderr={}",
                    String::from_utf8_lossy(&stdout),
                    String::from_utf8_lossy(&stderr),
                );
            }
            thread::sleep(Duration::from_millis(10));
        };
        let stdout = out_t.join().unwrap_or_default();
        let stderr = err_t.join().unwrap_or_default();
        std::process::Output {
            status,
            stdout,
            stderr,
        }
    }

    fn seed_ready_id_en_with_sha(home: &Path, sha: &str) {
        use rockyd::translate::marker;

        let engine = marker::engine_dir(home);
        std::fs::create_dir_all(&engine).unwrap();
        std::fs::write(engine.join("bergamot.js"), b"x").unwrap();
        std::fs::write(
            engine.join("installed.json"),
            r#"{"v":1,"files":[{"name":"bergamot.js","size":1}]}"#,
        )
        .unwrap();

        let model = marker::model_dir(home, rocky_proto::translate::TranslatePair::IdEn);
        std::fs::create_dir_all(&model).unwrap();
        std::fs::write(model.join("model.bin"), b"m").unwrap();
        std::fs::write(
            model.join("installed.json"),
            format!(
                r#"{{"v":1,"model_sha256":"{sha}","files":[{{"name":"model.bin","size":1}}]}}"#
            ),
        )
        .unwrap();
    }

    fn seed_cached_translation(
        home: &Path,
        sha: &str,
        to: rocky_proto::translate::QuoteLang,
        from: rocky_proto::translate::QuoteLang,
        original: &str,
        translated: &str,
    ) {
        use rockyd::translate::cache::{Cached, QuoteCache, cache_key};

        let mut cache = QuoteCache::new(home.to_path_buf());
        let key = cache_key(sha, to, original);
        cache
            .put(
                to,
                &key,
                &Cached::Translated {
                    from,
                    text: translated.to_string(),
                },
            )
            .unwrap();
    }

    fn request_card_detail(
        home: &Path,
        shared: &Arc<Mutex<Shared>>,
        id: u64,
        card_id: &str,
        translate_to: Option<rocky_proto::translate::QuoteLang>,
    ) -> (ServerMsg, rockyd::translate::Translator) {
        use rockyd::translate::Translator;
        use std::collections::BTreeSet;

        let hub = Hub::new();
        let log = RotatingLog::new(&log_path(home));
        let mut cards = Engine::new(home.to_path_buf(), 1).with_user_home(None);
        let mut queries = CardQueryLoop::new(home.to_path_buf(), cards.worker_count());
        let mut guards = GuardLoop::new(home.to_path_buf(), &log, now_ms());
        let mut translator = Translator::new(home.to_path_buf());
        let owned = BTreeSet::new();

        let (tx, rx) = mpsc::sync_channel(1);
        let _ = handle_control(
            Control::CardDetail {
                id,
                card_id: card_id.to_string(),
                translate_to,
                reply: tx,
            },
            shared,
            &mut disabled_history(),
            &hub,
            &log,
            home,
            &owned,
            &mut cards,
            &mut queries,
            &mut guards,
            &mut translator,
        );

        let deadline = Instant::now() + Duration::from_secs(20);
        let reply = loop {
            service_queries(&mut queries, shared, &mut translator, &hub, &log);
            if let Ok(msg) = rx.try_recv() {
                break msg;
            }
            assert!(Instant::now() < deadline, "timed out waiting for detail");
            thread::sleep(Duration::from_millis(5));
        };
        (reply, translator)
    }

    #[test]
    fn card_detail_reply_carries_cached_translations() {
        use rocky_proto::cards::Quote;
        use rocky_proto::translate::{QuoteLang, QuoteTranslation, quote_key};

        let sha = "a".repeat(64);
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().to_path_buf();
        seed_ready_id_en_with_sha(&home, &sha);
        seed_cached_translation(&home, &sha, QuoteLang::En, QuoteLang::Id, "Merah.", "Red.");

        let shared = make_test_shared(&home);
        shared.lock().unwrap().settings.translate_quotes = true;
        let mut card = make_test_card(&home, "card-tr-hit");
        card.root.clear();
        card.blocks[0].recorded = false;
        card.blocks[0].before = None;
        card.blocks[0].after = None;
        card.blocks[0].quote = Some(Quote {
            text: "Merah.".to_string(),
            shared: false,
        });
        shared.lock().unwrap().cards.append(&card).unwrap();

        let (reply, _) = request_card_detail(&home, &shared, 1, "card-tr-hit", Some(QuoteLang::En));
        let ServerMsg::CardDetail {
            translations,
            pending,
            ..
        } = reply
        else {
            panic!("expected CardDetail, got {reply:?}");
        };
        assert_eq!(
            translations,
            vec![QuoteTranslation {
                quote_key: quote_key("Merah."),
                from: QuoteLang::Id,
                text: "Red.".to_string(),
            }]
        );
        assert!(pending.is_empty());
    }

    #[test]
    fn card_detail_with_setting_off_has_no_translations() {
        use rocky_proto::cards::Quote;
        use rocky_proto::translate::QuoteLang;

        let sha = "b".repeat(64);
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().to_path_buf();
        seed_ready_id_en_with_sha(&home, &sha);
        seed_cached_translation(&home, &sha, QuoteLang::En, QuoteLang::Id, "Merah.", "Red.");

        let shared = make_test_shared(&home);
        shared.lock().unwrap().settings.translate_quotes = false;
        let mut card = make_test_card(&home, "card-tr-off");
        card.root.clear();
        card.blocks[0].recorded = false;
        card.blocks[0].before = None;
        card.blocks[0].after = None;
        card.blocks[0].quote = Some(Quote {
            text: "Merah.".to_string(),
            shared: false,
        });
        shared.lock().unwrap().cards.append(&card).unwrap();

        let (reply, _) = request_card_detail(&home, &shared, 2, "card-tr-off", Some(QuoteLang::En));
        let ServerMsg::CardDetail {
            translations,
            pending,
            ..
        } = reply
        else {
            panic!("expected CardDetail, got {reply:?}");
        };
        assert!(translations.is_empty());
        assert!(pending.is_empty());
    }

    #[test]
    fn oversized_translations_stay_under_line_cap_and_overflow_is_pushed() {
        use rocky_proto::cards::Quote;
        use rocky_proto::pipe::{LINE_CAP, encode};
        use rocky_proto::translate::QuoteLang;

        let sha = "c".repeat(64);
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().to_path_buf();
        seed_ready_id_en_with_sha(&home, &sha);

        let mut card = make_test_card(&home, "card-tr-big");
        card.root.clear();
        card.blocks.clear();
        for i in 0..10u32 {
            let quote_text = format!("quote-{i}");
            let translated_text = format!("{i}-{}", "x".repeat(498));
            seed_cached_translation(
                &home,
                &sha,
                QuoteLang::En,
                QuoteLang::Id,
                &quote_text,
                &translated_text,
            );
            card.blocks.push(Block {
                seq: i + 1,
                path: format!("src/f{i}.rs"),
                symbol: None,
                labels: Vec::new(),
                importance: Importance::Medium,
                via: BlockVia::Edit,
                tool_use_ids: vec![format!("tu-{i}")],
                bash: None,
                before: None,
                after: None,
                recorded: false,
                line: Some(1),
                added: Some(1),
                removed: Some(0),
                quote: Some(Quote {
                    text: quote_text,
                    shared: false,
                }),
            });
        }
        // Size the prompt so the reply without translations sits close to LINE_CAP.
        let base_msg =
            rockyd::cards::detail::build_card_detail_with(1, &card, |_| ObjectRead::Missing);
        let base_len = encode(&base_msg).len();
        let pad = LINE_CAP.saturating_sub(base_len + 1200);
        card.prompt = "p".repeat(pad);

        let shared = make_test_shared(&home);
        shared.lock().unwrap().settings.translate_quotes = true;
        shared.lock().unwrap().cards.append(&card).unwrap();

        let (reply, mut translator) =
            request_card_detail(&home, &shared, 3, "card-tr-big", Some(QuoteLang::En));
        assert!(encode(&reply).len() <= LINE_CAP);
        let ServerMsg::CardDetail { translations, .. } = reply else {
            panic!("expected CardDetail, got {reply:?}");
        };
        assert!(
            !translations.is_empty() && translations.len() < 10,
            "expected partial inline translations, got {}",
            translations.len()
        );

        // Overflow emits no earlier than the next loop pass.
        assert!(translator.service(true).is_empty());
        let pushed = translator.service(true);
        let quote_pushes: Vec<_> = pushed
            .into_iter()
            .filter(|m| matches!(m, ServerMsg::QuoteTranslated { card_id, .. } if card_id == "card-tr-big"))
            .collect();
        assert_eq!(translations.len() + quote_pushes.len(), 10);
    }

    #[test]
    fn fill_under_cap_stops_at_the_last_item_that_fits() {
        use rocky_proto::pipe::{LINE_CAP, encode};

        let item = |i: usize| QuoteTranslation {
            quote_key: format!("{i:064}"),
            from: QuoteLang::Id,
            text: "t".repeat(300),
        };
        let mut msg = ServerMsg::Cards {
            id: 1,
            items: Vec::new(),
            next: None,
            translations: Vec::new(),
        };
        let mut frame_len = encode(&msg).len();
        let items: Vec<_> = (0..LINE_CAP / 300).map(item).collect();
        let ServerMsg::Cards { translations, .. } = &mut msg else {
            unreachable!();
        };
        let rest = fill_under_cap(&mut frame_len, "translations", translations, items);

        assert!(!rest.is_empty());
        // The estimate runs one byte high: the first item has no comma before it.
        assert_eq!(frame_len, encode(&msg).len() + 1);
        assert!(encode(&msg).len() <= LINE_CAP);
        // The first item left out really did not fit.
        let ServerMsg::Cards { translations, .. } = &mut msg else {
            unreachable!();
        };
        translations.push(rest[0].clone());
        assert!(encode(&msg).len() > LINE_CAP);
    }

    #[test]
    fn card_detail_reply_carries_pending_keys_and_respects_line_cap() {
        use rocky_proto::cards::Quote;
        use rocky_proto::pipe::{LINE_CAP, encode};
        use rocky_proto::translate::{QuoteLang, quote_key};

        let sha = "e".repeat(64);
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().to_path_buf();
        seed_ready_id_en_with_sha(&home, &sha);

        let shared = make_test_shared(&home);
        shared.lock().unwrap().settings.translate_quotes = true;
        let mut card = make_test_card(&home, "card-tr-miss");
        card.root.clear();
        card.blocks[0].recorded = false;
        card.blocks[0].before = None;
        card.blocks[0].after = None;
        card.blocks[0].quote = Some(Quote {
            text: "Belum ada di cache.".to_string(),
            shared: false,
        });
        shared.lock().unwrap().cards.append(&card).unwrap();

        let (reply, _) =
            request_card_detail(&home, &shared, 4, "card-tr-miss", Some(QuoteLang::En));
        let ServerMsg::CardDetail {
            translations,
            pending,
            ..
        } = reply
        else {
            panic!("expected CardDetail, got {reply:?}");
        };
        assert!(translations.is_empty());
        assert_eq!(pending, vec![quote_key("Belum ada di cache.")]);

        // Pending keys that would push the reply past LINE_CAP are dropped cleanly.
        let mut tight = make_test_card(&home, "card-tr-tight");
        tight.root.clear();
        tight.blocks.clear();
        for i in 0..10u32 {
            tight.blocks.push(Block {
                seq: i + 1,
                path: format!("src/p{i}.rs"),
                symbol: None,
                labels: Vec::new(),
                importance: Importance::Medium,
                via: BlockVia::Edit,
                tool_use_ids: vec![format!("tu-p-{i}")],
                bash: None,
                before: None,
                after: None,
                recorded: false,
                line: Some(1),
                added: Some(1),
                removed: Some(0),
                quote: Some(Quote {
                    text: format!("pending-quote-{i}"),
                    shared: false,
                }),
            });
        }
        let base_msg =
            rockyd::cards::detail::build_card_detail_with(1, &tight, |_| ObjectRead::Missing);
        let base_len = encode(&base_msg).len();
        let pad = LINE_CAP.saturating_sub(base_len + 200);
        tight.prompt = "p".repeat(pad);
        shared.lock().unwrap().cards.append(&tight).unwrap();

        let (tight_reply, _) =
            request_card_detail(&home, &shared, 5, "card-tr-tight", Some(QuoteLang::En));
        assert!(encode(&tight_reply).len() <= LINE_CAP);
        let ServerMsg::CardDetail { pending, .. } = tight_reply else {
            panic!("expected CardDetail, got {tight_reply:?}");
        };
        assert!(
            !pending.is_empty() && pending.len() < 10,
            "expected partial pending keys under LINE_CAP, got {}",
            pending.len()
        );
    }

    #[test]
    fn translate_remove_turns_the_setting_off_and_acks() {
        use rockyd::translate::{Translator, marker};
        use std::collections::BTreeSet;

        let sha = "d".repeat(64);
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().to_path_buf();
        seed_ready_id_en_with_sha(&home, &sha);

        let shared = make_test_shared(&home);
        {
            let mut s = shared.lock().unwrap();
            s.settings.translate_quotes = true;
            settings::save(&settings_path(&home), &s.settings).unwrap();
        }
        let hub = Hub::new();
        let rx = hub.subscribe_for_test();
        let log = RotatingLog::new(&log_path(&home));
        let mut cards = Engine::new(home.clone(), 1).with_user_home(None);
        let mut queries = CardQueryLoop::new(home.clone(), cards.worker_count());
        let mut guards = GuardLoop::new(home.clone(), &log, now_ms());
        let mut translator = Translator::new(home.clone());
        let owned = BTreeSet::new();

        let (reply_tx, reply_rx) = mpsc::sync_channel(1);
        let _ = handle_control(
            Control::TranslateRemove {
                id: 42,
                reply: reply_tx,
            },
            &shared,
            &mut disabled_history(),
            &hub,
            &log,
            &home,
            &owned,
            &mut cards,
            &mut queries,
            &mut guards,
            &mut translator,
        );

        let ack = reply_rx.recv_timeout(Duration::from_secs(1)).unwrap();
        assert_eq!(
            ack,
            ServerMsg::Ack {
                id: 42,
                ok: true,
                error: None,
                cleanup_errors: 0,
                notes: Vec::new(),
            }
        );
        assert!(!shared.lock().unwrap().settings.translate_quotes);
        assert!(
            !settings::load(&settings_path(&home))
                .settings
                .translate_quotes
        );
        assert!(!marker::translate_dir(&home).exists());
        let msgs = drain_server_msgs(&rx);
        assert!(msgs.iter().any(|m| matches!(
            m,
            ServerMsg::Settings { settings } if !settings.translate_quotes
        )));
    }

    #[test]
    fn translate_install_while_off_acks_disabled() {
        use rocky_proto::translate::TranslatePair;
        use rockyd::translate::Translator;
        use std::collections::BTreeSet;

        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().to_path_buf();
        let shared = make_test_shared(&home);
        shared.lock().unwrap().settings.translate_quotes = false;
        let hub = Hub::new();
        let rx = hub.subscribe_for_test();
        let log = RotatingLog::new(&log_path(&home));
        let mut cards = Engine::new(home.clone(), 1).with_user_home(None);
        let mut queries = CardQueryLoop::new(home.clone(), cards.worker_count());
        let mut guards = GuardLoop::new(home.clone(), &log, now_ms());
        let mut translator = Translator::new(home.clone());
        let owned = BTreeSet::new();

        let (reply_tx, reply_rx) = mpsc::sync_channel(1);
        let _ = handle_control(
            Control::TranslateInstall {
                id: 43,
                pair: TranslatePair::IdEn,
                reply: reply_tx,
            },
            &shared,
            &mut disabled_history(),
            &hub,
            &log,
            &home,
            &owned,
            &mut cards,
            &mut queries,
            &mut guards,
            &mut translator,
        );

        let ack = reply_rx.recv_timeout(Duration::from_secs(1)).unwrap();
        assert_eq!(
            ack,
            ServerMsg::Ack {
                id: 43,
                ok: false,
                error: Some("disabled".to_string()),
                cleanup_errors: 0,
                notes: Vec::new(),
            }
        );
        // A refused install leaves the status as desks already have it, so nothing is broadcast.
        let msgs = drain_server_msgs(&rx);
        assert!(
            !msgs
                .iter()
                .any(|m| matches!(m, ServerMsg::Translate { .. }))
        );
    }

    #[test]
    fn snapshot_includes_translate_status() {
        use rocky_proto::translate::{TranslateFailure, TranslatePair, TranslateStatus};

        let tmp = tempfile::tempdir().unwrap();
        let shared = make_test_shared(tmp.path());
        let expected = TranslateStatus {
            ready: vec![TranslatePair::IdEn],
            installing: None,
            failed: Some(TranslateFailure::Checksum),
        };
        shared.lock().unwrap().translate = expected.clone();

        let snap = snapshot_of(&shared.lock().unwrap());
        let ServerMsg::Snapshot { translate, .. } = snap else {
            panic!("expected Snapshot, got {snap:?}");
        };
        assert_eq!(translate, expected);
    }

    #[test]
    fn marker_change_reloads_packs_and_snapshots_the_glossary() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().to_path_buf();
        let shared = make_test_shared(&home);
        let hub = Hub::new();
        let rx = hub.subscribe_for_test();
        let log = RotatingLog::new(&log_path(&home));

        reload_syntax_packs(&home, &shared, &hub, &log);
        assert!(rx.try_recv().is_err());

        let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../packs/typescript/1.0.0");
        let installed = home.join("packs/typescript/1.0.0");
        std::fs::create_dir_all(&installed).unwrap();
        for name in ["manifest.json", "concepts.json"] {
            std::fs::copy(source.join(name), installed.join(name)).unwrap();
        }
        std::fs::write(
            home.join("packs/installed.json"),
            r#"{"schema":1,"packs":{"typescript":{"version":"1.0.0","pinned":true}}}"#,
        )
        .unwrap();

        reload_syntax_packs(&home, &shared, &hub, &log);
        let line = rx.try_recv().unwrap();
        let ServerMsg::SyntaxGlossary { glossary } = rocky_proto::pipe::decode(&line).unwrap()
        else {
            panic!("expected a glossary broadcast");
        };
        assert_eq!(glossary.entries.len(), 20);
        assert!(shared.lock().unwrap().packs.covers(rocky_facts::Lang::Tsx));
        let ServerMsg::Snapshot { syntax, .. } = snapshot_of(&shared.lock().unwrap()) else {
            panic!("expected Snapshot");
        };
        assert_eq!(syntax.entries.len(), 20);
    }

    fn request_cards_page(
        home: &Path,
        shared: &Arc<Mutex<Shared>>,
        id: u64,
        translate_to: Option<rocky_proto::translate::QuoteLang>,
    ) -> (ServerMsg, rockyd::translate::Translator) {
        use rockyd::translate::Translator;
        use std::collections::BTreeSet;

        let hub = Hub::new();
        let log = RotatingLog::new(&log_path(home));
        let mut cards = Engine::new(home.to_path_buf(), 1).with_user_home(None);
        let mut queries = CardQueryLoop::new(home.to_path_buf(), cards.worker_count());
        let mut guards = GuardLoop::new(home.to_path_buf(), &log, now_ms());
        let mut translator = Translator::new(home.to_path_buf());
        let owned = BTreeSet::new();

        let (tx, rx) = mpsc::sync_channel(1);
        let _ = handle_control(
            Control::Cards {
                id,
                query: None,
                before: None,
                limit: 20,
                translate_to,
                reply: tx,
            },
            shared,
            &mut disabled_history(),
            &hub,
            &log,
            home,
            &owned,
            &mut cards,
            &mut queries,
            &mut guards,
            &mut translator,
        );

        let deadline = Instant::now() + Duration::from_secs(20);
        let reply = loop {
            service_queries(&mut queries, shared, &mut translator, &hub, &log);
            if let Ok(msg) = rx.try_recv() {
                break msg;
            }
            assert!(Instant::now() < deadline, "timed out waiting for cards");
            thread::sleep(Duration::from_millis(5));
        };
        (reply, translator)
    }

    #[test]
    fn cards_reply_carries_cached_translations_and_never_queues() {
        use rocky_proto::cards::Quote;
        use rocky_proto::translate::{QuoteLang, QuoteTranslation, quote_key};

        let sha = "a".repeat(64);
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().to_path_buf();
        seed_ready_id_en_with_sha(&home, &sha);
        seed_cached_translation(&home, &sha, QuoteLang::En, QuoteLang::Id, "Merah.", "Red.");

        let shared = make_test_shared(&home);
        shared.lock().unwrap().settings.translate_quotes = true;

        let mut hit_card = make_test_card(&home, "card-list-hit");
        hit_card.started_ms = 1_000;
        hit_card.ended_ms = Some(2_000);
        hit_card.blocks[0].quote = Some(Quote {
            text: "Merah.".to_string(),
            shared: false,
        });

        let mut miss_card = make_test_card(&home, "card-list-miss");
        miss_card.started_ms = 2_000;
        miss_card.ended_ms = Some(3_000);
        miss_card.blocks[0].quote = Some(Quote {
            text: "Biru.".to_string(),
            shared: false,
        });

        {
            let mut s = shared.lock().unwrap();
            s.cards.append(&hit_card).unwrap();
            s.cards.append(&miss_card).unwrap();
        }

        let (reply, mut translator) = request_cards_page(&home, &shared, 1, Some(QuoteLang::En));
        let ServerMsg::Cards { translations, .. } = reply else {
            panic!("expected Cards, got {reply:?}");
        };
        assert_eq!(
            translations,
            vec![QuoteTranslation {
                quote_key: quote_key("Merah."),
                from: QuoteLang::Id,
                text: "Red.".to_string(),
            }]
        );
        assert_eq!(translator.pending_len(), 0);
        assert!(!translator.has_job());
        assert!(translator.service(true).is_empty());
        assert!(!translator.has_job());
    }

    #[test]
    fn cards_reply_with_setting_off_attaches_nothing() {
        use rocky_proto::cards::Quote;
        use rocky_proto::translate::QuoteLang;

        let sha = "b".repeat(64);
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().to_path_buf();
        seed_ready_id_en_with_sha(&home, &sha);
        seed_cached_translation(&home, &sha, QuoteLang::En, QuoteLang::Id, "Merah.", "Red.");

        let shared = make_test_shared(&home);
        shared.lock().unwrap().settings.translate_quotes = false;
        let mut card = make_test_card(&home, "card-list-off");
        card.blocks[0].quote = Some(Quote {
            text: "Merah.".to_string(),
            shared: false,
        });
        shared.lock().unwrap().cards.append(&card).unwrap();

        let (reply, translator) = request_cards_page(&home, &shared, 2, Some(QuoteLang::En));
        let ServerMsg::Cards { translations, .. } = reply else {
            panic!("expected Cards, got {reply:?}");
        };
        assert!(translations.is_empty());
        assert_eq!(translator.pending_len(), 0);
        assert!(!translator.has_job());
    }

    #[test]
    fn cards_reply_drops_translations_past_line_cap_without_pushing() {
        use rocky_proto::cards::Quote;
        use rocky_proto::pipe::{LINE_CAP, encode};
        use rocky_proto::translate::QuoteLang;

        let sha = "c".repeat(64);
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().to_path_buf();
        seed_ready_id_en_with_sha(&home, &sha);

        let mut card = make_test_card(&home, "card-list-big");
        card.root.clear();
        card.blocks.clear();
        for i in 0..10u32 {
            let quote_text = format!("list-quote-{i}");
            let translated_text = format!("{i}-{}", "x".repeat(498));
            seed_cached_translation(
                &home,
                &sha,
                QuoteLang::En,
                QuoteLang::Id,
                &quote_text,
                &translated_text,
            );
            card.blocks.push(Block {
                seq: i + 1,
                path: format!("src/f{i}.rs"),
                symbol: None,
                labels: Vec::new(),
                importance: Importance::Medium,
                via: BlockVia::Edit,
                tool_use_ids: vec![format!("tu-{i}")],
                bash: None,
                before: None,
                after: None,
                recorded: false,
                line: Some(1),
                added: Some(1),
                removed: Some(0),
                quote: Some(Quote {
                    text: quote_text,
                    shared: false,
                }),
            });
        }
        let base_msg = rockyd::cards::detail::build_cards_reply(1, vec![card.clone()], None);
        let base_len = encode(&base_msg).len();
        let pad = LINE_CAP.saturating_sub(base_len + 1200);
        card.prompt = "p".repeat(pad);

        let shared = make_test_shared(&home);
        shared.lock().unwrap().settings.translate_quotes = true;
        shared.lock().unwrap().cards.append(&card).unwrap();

        let (reply, mut translator) = request_cards_page(&home, &shared, 3, Some(QuoteLang::En));
        assert!(encode(&reply).len() <= LINE_CAP);
        let ServerMsg::Cards { translations, .. } = reply else {
            panic!("expected Cards, got {reply:?}");
        };
        assert!(
            !translations.is_empty() && translations.len() < 10,
            "expected partial translations under LINE_CAP, got {}",
            translations.len()
        );
        // Dropped hits are never staged for push.
        assert!(translator.service(true).is_empty());
        assert!(translator.service(true).is_empty());
    }

    #[test]
    fn cards_reply_hits_full_quote_beyond_200_chars_keyed_by_shown_text() {
        use rocky_proto::cards::Quote;
        use rocky_proto::translate::{QuoteLang, QuoteTranslation, quote_key};

        let sha = "d".repeat(64);
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().to_path_buf();
        seed_ready_id_en_with_sha(&home, &sha);

        let prefix = "p".repeat(200);
        let full = format!("{prefix} tambahan melebihi dua ratus karakter.");
        // Seed both the full quote and a decoy prefix entry to prove lookup uses `full`.
        seed_cached_translation(
            &home,
            &sha,
            QuoteLang::En,
            QuoteLang::Id,
            &full,
            "Translated full text beyond 200 chars.",
        );
        seed_cached_translation(
            &home,
            &sha,
            QuoteLang::En,
            QuoteLang::Id,
            &prefix,
            "Wrong prefix-only translation.",
        );

        let shared = make_test_shared(&home);
        shared.lock().unwrap().settings.translate_quotes = true;

        let mut card = make_test_card(&home, "card-list-long");
        card.started_ms = 1_000;
        card.ended_ms = Some(2_000);
        let mut second_block = card.blocks[0].clone();
        second_block.seq = 2;
        second_block.path = "src/other.rs".to_string();
        card.blocks[0].quote = Some(Quote {
            text: full.clone(),
            shared: false,
        });
        second_block.quote = Some(Quote {
            text: full,
            shared: false,
        });
        card.blocks.push(second_block);
        shared.lock().unwrap().cards.append(&card).unwrap();

        let (reply, translator) = request_cards_page(&home, &shared, 4, Some(QuoteLang::En));
        let ServerMsg::Cards {
            items,
            translations,
            ..
        } = reply
        else {
            panic!("expected Cards, got {reply:?}");
        };
        assert_eq!(items[0].blocks[0].quote.as_ref().unwrap().text, prefix);
        assert_eq!(
            translations,
            vec![QuoteTranslation {
                quote_key: quote_key(&prefix),
                from: QuoteLang::Id,
                text: "Translated full text beyond 200 chars.".to_string(),
            }]
        );
        assert_eq!(translator.pending_len(), 0);
        assert!(!translator.has_job());
    }

    #[test]
    fn cards_reply_omits_ambiguous_prefix_quotes() {
        use rocky_proto::cards::Quote;
        use rocky_proto::translate::QuoteLang;

        let sha = "e".repeat(64);
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().to_path_buf();
        seed_ready_id_en_with_sha(&home, &sha);

        let prefix = "q".repeat(200);
        let full_a = format!("{prefix} alpha.");
        let full_b = format!("{prefix} beta.");
        // Only `full_a` is cached; `full_b` is uncached and shares the 200-char prefix.
        seed_cached_translation(
            &home,
            &sha,
            QuoteLang::En,
            QuoteLang::Id,
            &full_a,
            "Alpha translation.",
        );

        let shared = make_test_shared(&home);
        shared.lock().unwrap().settings.translate_quotes = true;

        let mut card_a = make_test_card(&home, "card-prefix-a");
        card_a.started_ms = 1_000;
        card_a.ended_ms = Some(2_000);
        card_a.blocks[0].quote = Some(Quote {
            text: full_a,
            shared: false,
        });

        let mut card_b = make_test_card(&home, "card-prefix-b");
        card_b.started_ms = 2_000;
        card_b.ended_ms = Some(3_000);
        card_b.blocks[0].quote = Some(Quote {
            text: full_b,
            shared: false,
        });

        {
            let mut s = shared.lock().unwrap();
            s.cards.append(&card_a).unwrap();
            s.cards.append(&card_b).unwrap();
        }

        let (reply, translator) = request_cards_page(&home, &shared, 5, Some(QuoteLang::En));
        let ServerMsg::Cards {
            items,
            translations,
            ..
        } = reply
        else {
            panic!("expected Cards, got {reply:?}");
        };
        assert_eq!(items.len(), 2);
        assert!(
            translations.is_empty(),
            "expected no translation when two quotes share the 200-char prefix, got {translations:?}"
        );
        assert_eq!(translator.pending_len(), 0);
        assert!(!translator.has_job());
    }

    #[test]
    fn snapshot_stays_unblocked_during_500_file_burst_with_slow_repo_resolution() {
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().to_path_buf();
        let spool = spool_dir(&home);
        std::fs::create_dir_all(&spool).unwrap();
        let log = Arc::new(RotatingLog::new(&log_path(&home)));
        let shared = make_test_shared(&home);
        let hub = Arc::new(Hub::new());
        let sub_rx = hub.subscribe_for_test();

        // Write a 500-file spool burst across 5 distinct cwds (100 sessions, 5 events each).
        for i in 0..500u64 {
            let sid = format!("burst-s{}", i % 100);
            let cwd = format!("/tmp/burst-repo-{}", i % 5);
            let ev_name = if i < 100 {
                "SessionStart"
            } else {
                "UserPromptSubmit"
            };
            let record = serde_json::json!({
                "v": 1,
                "harness": "claude-code",
                "recv_ms": 1_000 + i,
                "kind": "event",
                "event": {
                    "hook_event_name": ev_name,
                    "session_id": sid,
                    "cwd": cwd,
                }
            });
            std::fs::write(
                spool.join(format!("{:013}-{i:04}.json", 1_000 + i)),
                record.to_string(),
            )
            .unwrap();
        }

        let resolve_calls = Arc::new(AtomicUsize::new(0));
        let done = Arc::new(AtomicBool::new(false));
        let (entered_tx, entered_rx) = mpsc::channel::<()>();

        let shared_bg = Arc::clone(&shared);
        let hub_bg = Arc::clone(&hub);
        let log_bg = Arc::clone(&log);
        let home_bg = home.clone();
        let spool_bg = spool.clone();
        let resolve_calls_bg = Arc::clone(&resolve_calls);
        let done_bg = Arc::clone(&done);

        let worker = thread::spawn(move || {
            let mut ingest = Ingestor::new();
            let mut history = History::open(&history_dir(&home_bg), HISTORY_CAP_BYTES, true);
            let mut repo_cache = RepoCache::new();
            let mut guards = GuardLoop::new(home_bg.clone(), &log_bg, now_ms());
            let mut cards = Engine::new(home_bg.clone(), 1).with_user_home(None);
            let mut slow_resolve = |cwd: &str| {
                if resolve_calls_bg.fetch_add(1, Ordering::SeqCst) == 0 {
                    let _ = entered_tx.send(());
                }
                thread::sleep(Duration::from_millis(30));
                stub_repo_resolver(cwd)
            };
            rescan_with(
                &spool_bg,
                &shared_bg,
                &hub_bg,
                &log_bg,
                &mut ingest,
                &mut history,
                &mut repo_cache,
                &mut guards,
                &mut cards,
                None,
                None,
                &mut slow_resolve,
            );
            done_bg.store(true, Ordering::SeqCst);
            (ingest, history, repo_cache, guards, cards)
        });

        // Wait until the worker is actively inside the slow repo resolution.
        entered_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("slow resolver should have started");

        // Measure snapshot() and hub.broadcast() latency continuously while the
        // 500-file burst (slow resolve + apply + batched history + 500 deletes) runs.
        let mut snapshot_samples = Vec::new();
        let mut broadcast_samples = Vec::new();
        while !done.load(Ordering::SeqCst) || snapshot_samples.len() < 5 {
            let t0 = Instant::now();
            let _snap = snapshot_of(&shared.lock().unwrap());
            snapshot_samples.push(t0.elapsed());

            let t1 = Instant::now();
            hub.broadcast(&ServerMsg::Show);
            broadcast_samples.push(t1.elapsed());

            if done.load(Ordering::SeqCst) {
                break;
            }
            thread::sleep(Duration::from_millis(2));
        }

        let (mut ingest, mut history, mut repo_cache, mut guards, mut cards) =
            worker.join().unwrap();
        let first_snapshot = snapshot_samples[0];
        snapshot_samples.sort();
        broadcast_samples.sort();
        let median_snapshot = snapshot_samples[snapshot_samples.len() / 2];
        let median_broadcast = broadcast_samples[broadcast_samples.len() / 2];
        assert!(
            first_snapshot < Duration::from_millis(10),
            "snapshot() during slow resolve stalled for {first_snapshot:?} (expected < 10ms)"
        );
        assert!(
            median_snapshot < Duration::from_millis(10),
            "median snapshot() stalled for {median_snapshot:?} during 500-file burst (expected < 10ms)"
        );
        assert!(
            median_broadcast < Duration::from_millis(10),
            "median hub.broadcast() stalled for {median_broadcast:?} during 500-file burst (expected < 10ms)"
        );
        assert_eq!(resolve_calls.load(Ordering::SeqCst), 5);
        assert_eq!(ingest.health.spool_pending, 0);
        assert_eq!(std::fs::read_dir(&spool).unwrap().count(), 0);
        assert_eq!(shared.lock().unwrap().state.agents().len(), 100);
        assert!(!drain_server_msgs(&sub_rx).is_empty());

        let history_lines = read_history_text(&home).lines().count();
        assert_eq!(history_lines, 500);

        // Second rescan for the same cwds hits the persistent RepoCache without calling resolve.
        std::fs::write(
            spool.join("0000000009000-0001.json"),
            r#"{"v":1,"harness":"claude-code","recv_ms":9000,"kind":"event","event":{"hook_event_name":"SessionStart","session_id":"burst-cached","cwd":"/tmp/burst-repo-0"}}"#,
        )
        .unwrap();
        let mut panic_if_called = |cwd: &str| -> RepoInfo {
            panic!("expected persistent RepoCache hit for {cwd}");
        };
        rescan_with(
            &spool,
            &shared,
            &hub,
            &log,
            &mut ingest,
            &mut history,
            &mut repo_cache,
            &mut guards,
            &mut cards,
            None,
            None,
            &mut panic_if_called,
        );
        assert_eq!(shared.lock().unwrap().state.agents().len(), 101);
    }

    #[test]
    fn startup_replay_uses_repo_cache_and_keeps_snapshot_unblocked() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().to_path_buf();
        let spool = spool_dir(&home);
        std::fs::create_dir_all(&spool).unwrap();
        let log = Arc::new(RotatingLog::new(&log_path(&home)));
        let shared = make_test_shared(&home);
        let now = now_ms();

        // Seed history with multiple sessions sharing two cwds.
        {
            let mut seed_history = History::open(&history_dir(&home), HISTORY_CAP_BYTES, true);
            let lines: Vec<HistoryLine> = (0..10u64)
                .map(|i| HistoryLine {
                    v: HISTORY_VERSION,
                    body: HistoryBody::Event {
                        harness: "claude-code".into(),
                        recv_ms: now.saturating_sub(1_000) + i,
                        event: rocky_proto::hook::HookEvent {
                            hook_event_name: "SessionStart".into(),
                            session_id: format!("replay-s{i}"),
                            cwd: Some(format!("/tmp/replay-repo-{}", i % 2)),
                            ..Default::default()
                        },
                    },
                    src: Some(format!("{i:013}-1.json")),
                })
                .collect();
            seed_history.append_batch(&lines, now).unwrap();
        }

        let resolve_calls = Arc::new(AtomicUsize::new(0));
        let (entered_tx, entered_rx) = mpsc::channel::<()>();

        let shared_bg = Arc::clone(&shared);
        let log_bg = Arc::clone(&log);
        let home_bg = home.clone();
        let spool_bg = spool.clone();
        let resolve_calls_bg = Arc::clone(&resolve_calls);

        let worker = thread::spawn(move || {
            let mut ingest = Ingestor::new();
            let mut repo_cache = RepoCache::new();
            let settings = Settings::default();
            let mut slow_resolve = |cwd: &str| {
                if resolve_calls_bg.fetch_add(1, Ordering::SeqCst) == 0 {
                    let _ = entered_tx.send(());
                }
                thread::sleep(Duration::from_millis(40));
                stub_repo_resolver(cwd)
            };
            let history = startup_replay_with(
                &home_bg,
                &spool_bg,
                &settings,
                now,
                &shared_bg,
                &mut ingest,
                &mut repo_cache,
                &log_bg,
                &mut slow_resolve,
            );
            (ingest, history, repo_cache)
        });

        entered_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("startup replay resolver should have started");

        // Snapshot must not block while startup replay is resolving repos.
        let t0 = Instant::now();
        let _snap = snapshot_of(&shared.lock().unwrap());
        let elapsed = t0.elapsed();
        assert!(
            elapsed < Duration::from_millis(10),
            "snapshot() blocked for {elapsed:?} during startup replay"
        );

        let (mut ingest, mut history, mut repo_cache) = worker.join().unwrap();
        // 10 sessions across 2 cwds -> only 2 resolve calls thanks to RepoCache.
        assert_eq!(resolve_calls.load(Ordering::SeqCst), 2);
        {
            let s = shared.lock().unwrap();
            assert_eq!(s.state.agents().len(), 10);
            assert_eq!(s.last_known.len(), 10);
        }

        // Subsequent rescan reuses the same RepoCache warmed by startup replay.
        std::fs::write(
            spool.join("0000000009999-1.json"),
            r#"{"v":1,"harness":"claude-code","recv_ms":9999,"kind":"event","event":{"hook_event_name":"SessionStart","session_id":"post-replay","cwd":"/tmp/replay-repo-0"}}"#,
        )
        .unwrap();
        let hub = Hub::new();
        let mut guards = GuardLoop::new(home.clone(), &log, now_ms());
        let mut cards = Engine::new(home.clone(), 1).with_user_home(None);
        let mut panic_if_called = |cwd: &str| -> RepoInfo {
            panic!("expected RepoCache warmed by startup replay to hit for {cwd}");
        };
        rescan_with(
            &spool,
            &shared,
            &hub,
            &log,
            &mut ingest,
            &mut history,
            &mut repo_cache,
            &mut guards,
            &mut cards,
            None,
            None,
            &mut panic_if_called,
        );
        assert_eq!(shared.lock().unwrap().state.agents().len(), 11);
    }
}
