//! Turn and tool-window tracking for change cards.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};

use rocky_proto::failure::is_command_tool;
use rocky_proto::hook::{CursorShellEvent, HookEvent};
use rocky_proto::paths::canonical_path;
use rocky_proto::pipe::{AgentKey, RepoInfo};

use super::attribute::{edit_path_key, is_absolute_edit_target, resolve_edit_target};
use crate::syntax_notes::EditSeen;

/// How long after a turn closes late events still update that turn.
pub const REVISION_WINDOW_MS: u64 = 60_000;

/// Number of expired patch IDs retained across all agents for replay protection.
const EXPIRED_PATCH_ID_CAP: usize = 4_096;

/// Prompt text captured from a `UserPromptSubmit` hook event.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PromptIn {
    pub session_id: String,
    pub text: String,
    pub truncated: bool,
    pub recv_ms: u64,
}

/// Broad classification of a tool call for card attribution.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolKind {
    Edit,
    Bash,
    Other,
}

/// One `PreToolUse`..`PostToolUse` (or failure) window inside a turn.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolWindow {
    pub tool_use_id: String,
    pub agent: AgentKey,
    pub kind: ToolKind,
    pub tool: String,
    pub target_path: Option<String>,
    pub target_was_absolute: bool,
    pub command: Option<String>,
    pub cwd: Option<String>,
    pub description: Option<String>,
    pub pre_ms: u64,
    pub pre_observed: bool,
    pub post_ms: Option<u64>,
    pub ok: Option<bool>,
    pub exit_code: Option<i32>,
    pub error_head: Option<String>,
}

impl ToolWindow {
    fn observed(ev: &HookEvent, agent: &AgentKey, tool: String, recv_ms: u64) -> Self {
        Self {
            tool_use_id: ev.tool_use_id.clone().unwrap_or_default(),
            agent: agent.clone(),
            kind: classify_tool(&tool),
            tool,
            target_path: ev.target_path.clone(),
            target_was_absolute: ev
                .target_path
                .as_deref()
                .is_some_and(is_absolute_edit_target),
            command: ev.command.clone(),
            cwd: ev.cwd.clone(),
            description: ev.description.clone(),
            pre_ms: recv_ms,
            pre_observed: ev.hook_event_name == "PreToolUse",
            post_ms: None,
            ok: None,
            exit_code: None,
            error_head: None,
        }
    }
}

/// Lifecycle state of a tracked turn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TurnEnd {
    Open,
    Done,
    Failed,
    Unclosed,
}

/// One main-agent or subagent turn with its prompt, metadata, and tool windows.
#[derive(Debug, Clone, PartialEq)]
pub struct Turn {
    pub(super) tracking_id: TurnId,
    pub(super) card_id: Option<String>,
    pub agent: AgentKey,
    pub turn_id: Option<String>,
    pub agent_type: String,
    pub parent: Option<AgentKey>,
    pub cwd: Option<String>,
    pub repo: RepoInfo,
    pub prompt: Option<PromptIn>,
    pub started_ms: u64,
    pub ended_ms: Option<u64>,
    pub status: TurnEnd,
    pub transcript_path: Option<String>,
    /// Redacted Stop text available for a shared card quote.
    pub last_assistant_message: Option<String>,
    pub windows: Vec<ToolWindow>,
}

impl Turn {
    pub(super) fn assign_card_id(&mut self) -> &str {
        self.card_id.get_or_insert_with(|| {
            let session = &self.agent.session_id;
            let agent = &self.agent.agent_id;
            if let Some(turn) = self.turn_id.as_deref().filter(|id| !id.is_empty()) {
                super::harness_card_id(session, agent, turn)
            } else {
                super::card_id(session, agent, self.started_ms)
            }
        })
    }
}

/// Signals emitted by [`Tracker::on_event`] for capture flushing and card builds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TrackerSignal {
    EditDone {
        agent: AgentKey,
        started_ms: u64,
        root: String,
        post_ms: u64,
        /// The direct-edit facts a live syntax note needs; `None` when the turn has no stable
        /// card identity yet, so the probe fails open for this edit.
        edit: Option<EditSeen>,
    },
    CommandDone {
        agent: AgentKey,
        started_ms: u64,
        root: String,
        post_ms: u64,
    },
    TurnClosed(AgentKey),
    Late {
        agent: AgentKey,
        started_ms: u64,
    },
}

pub(super) type TurnId = u64;
type TrackedSignal = (TurnId, TrackerSignal);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct WindowRef {
    turn_id: u64,
    window_idx: usize,
}

#[derive(Debug)]
struct CursorShellCompletion {
    turn_id: u64,
    /// Multiple consecutive native completions cannot identify a keyed result.
    window_idx: Option<usize>,
}

#[derive(Debug)]
struct CompletedPatch {
    window: WindowRef,
    standalone: Option<StandalonePatch>,
}

#[derive(Debug)]
struct StandalonePatch {
    /// Keep the original spelling for resolution when the pre-hook supplies a cwd.
    post_target: Option<String>,
    flushed: bool,
}

#[derive(Debug, Default)]
struct ExpiredPatchIds {
    ids: HashSet<(AgentKey, String)>,
    order: VecDeque<(AgentKey, String)>,
}

impl ExpiredPatchIds {
    fn contains(&self, key: &(AgentKey, String)) -> bool {
        self.ids.contains(key)
    }

    fn insert(&mut self, key: (AgentKey, String)) {
        if self.ids.insert(key.clone()) {
            self.order.push_back(key);
            if self.order.len() > EXPIRED_PATCH_ID_CAP
                && let Some(oldest) = self.order.pop_front()
            {
                self.ids.remove(&oldest);
            }
        }
    }
}

/// Tracks open turns per agent and keeps closed turns for their 60 s revision window.
#[derive(Debug, Default)]
pub struct Tracker {
    next_turn_id: u64,
    /// Open and retained-closed turns indexed by unique turn ID.
    turns: HashMap<u64, Turn>,
    /// Currently open turn ID per agent.
    open_by_agent: HashMap<AgentKey, u64>,
    /// Open agents grouped by session ID so SessionEnd touches only that session.
    open_by_session: HashMap<String, HashSet<AgentKey>>,
    /// Retained closed turn IDs per agent ordered by `(started_ms, turn_id)`.
    closed_by_agent: HashMap<AgentKey, BTreeMap<(u64, u64), u64>>,
    /// Retained closed turns ordered by `(ended_ms, turn_id)` for bounded expiration.
    expire_index: BTreeSet<(u64, u64)>,
    /// Outstanding (unclosed) tool windows indexed by `(AgentKey, tool_use_id)`.
    open_windows: HashMap<(AgentKey, String), Vec<WindowRef>>,
    /// First occurrence of each keyed tool window in a turn, including completed windows.
    keyed_windows: HashMap<u64, HashMap<String, usize>>,
    /// Commands eligible for an ID-less completion.
    pending_commands: HashMap<u64, BTreeSet<usize>>,
    /// The window or metadata changed by the most recent tool event.
    tool_update: Option<(u64, Option<usize>)>,
    /// ID-less Cursor completions that the next tool event can identify.
    cursor_shell_completions: HashMap<AgentKey, CursorShellCompletion>,
    /// Completed `apply_patch` IDs across open and retained closed turns.
    completed_patches: HashMap<(AgentKey, String), CompletedPatch>,
    /// Recent completed IDs whose turns can no longer be revised.
    expired_patches: ExpiredPatchIds,
}

impl Tracker {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn open_turn(&self, key: &AgentKey) -> Option<&Turn> {
        self.open_by_agent
            .get(key)
            .and_then(|id| self.turns.get(id))
    }

    pub fn closed_turn(&self, key: &AgentKey) -> Option<&Turn> {
        self.closed_by_agent
            .get(key)
            .and_then(|by_start| by_start.values().next_back())
            .and_then(|id| self.turns.get(id))
    }

    /// Returns the open or retained closed turn for `(key, started_ms)`.
    pub fn turn(&self, key: &AgentKey, started_ms: u64) -> Option<&Turn> {
        self.open_turn(key)
            .filter(|t| t.started_ms == started_ms)
            .or_else(|| self.closed_turn_at(key, started_ms))
    }

    /// Returns the retained closed turn for `(key, started_ms)`.
    pub fn closed_turn_at(&self, key: &AgentKey, started_ms: u64) -> Option<&Turn> {
        self.closed_by_agent
            .get(key)
            .and_then(|by_start| {
                by_start
                    .range((started_ms, 0)..=(started_ms, u64::MAX))
                    .next_back()
            })
            .and_then(|(_, id)| self.turns.get(id))
    }

    /// Returns `(agent, started_ms)` for every currently open turn in `session_id`.
    pub fn open_session_turns(&self, session_id: &str) -> Vec<(AgentKey, u64)> {
        let Some(agents) = self.open_by_session.get(session_id) else {
            return Vec::new();
        };
        agents
            .iter()
            .filter_map(|agent| {
                self.open_by_agent
                    .get(agent)
                    .and_then(|id| self.turns.get(id))
                    .map(|turn| (agent.clone(), turn.started_ms))
            })
            .collect()
    }

    /// Returns the earliest `started_ms` across all open and retained closed turns.
    pub fn min_retained_started_ms(&self) -> Option<u64> {
        self.turns.values().map(|turn| turn.started_ms).min()
    }

    /// Iterates over all currently open and retained closed turns.
    pub fn retained_turns(&self) -> impl Iterator<Item = &Turn> {
        self.turns.values()
    }

    pub(super) fn take_tool_update(&mut self) -> Option<(TurnId, Option<usize>)> {
        self.tool_update.take()
    }

    pub(super) fn turn_by_id(&self, id: TurnId) -> Option<&Turn> {
        self.turns.get(&id)
    }

    pub(super) fn turn_by_id_mut(&mut self, id: TurnId) -> Option<&mut Turn> {
        self.turns.get_mut(&id)
    }

    pub(super) fn reconcilable_cursor_window(&self, id: TurnId) -> Option<usize> {
        let turn = self.turn_by_id(id)?;
        let completion = self.cursor_shell_completions.get(&turn.agent)?;
        (completion.turn_id == id)
            .then_some(completion.window_idx)
            .flatten()
    }

    /// Returns the main turn active at `sub_started_ms` for parent card linking.
    pub fn parent_turn_for(&self, main_key: &AgentKey, sub_started_ms: u64) -> Option<&Turn> {
        if let Some(open) = self.open_turn(main_key)
            && open.started_ms <= sub_started_ms
        {
            return Some(open);
        }
        if let Some(by_start) = self.closed_by_agent.get(main_key)
            && let Some(found) = by_start
                .range(..=(sub_started_ms, u64::MAX))
                .rev()
                .filter_map(|(_, id)| self.turns.get(id))
                .find(|m| {
                    m.started_ms <= sub_started_ms
                        && m.ended_ms.is_none_or(|ended| sub_started_ms <= ended)
                })
        {
            return Some(found);
        }
        self.open_turn(main_key)
    }

    pub(super) fn on_tool_started_turn_event(
        &mut self,
        ev: &HookEvent,
        recv_ms: u64,
        repo: &RepoInfo,
    ) -> Vec<TrackedSignal> {
        match ev.hook_event_name.as_str() {
            "PreToolUse" => self.open_turn_at_first_tool(ev, recv_ms, repo),
            "Stop" | "StopFailure" => {
                // A tool-free turn can stop without ever opening a card turn.
                if self
                    .turn_for_event(&agent_key(ev), recv_ms, ev, false)
                    .is_none_or(|(_, is_late)| is_late)
                {
                    return Vec::new();
                }
            }
            _ => {}
        }
        self.track_event(ev, recv_ms, repo)
    }

    fn open_turn_at_first_tool(&mut self, ev: &HookEvent, recv_ms: u64, repo: &RepoInfo) {
        let key = agent_key(ev);
        if !key.agent_id.is_empty()
            || ev.tool_name.is_none()
            || self.open_by_agent.contains_key(&key)
        {
            return;
        }
        let delayed = if ev.turn_id.is_some() {
            self.turn_for_event(&key, recv_ms, ev, false).is_some()
        } else {
            // A delayed unkeyed start before the previous Stop belongs to that turn.
            self.closed_turn_for(&key, recv_ms).is_some_and(|id| {
                self.turns[&id]
                    .ended_ms
                    .is_some_and(|ended| recv_ms <= ended)
            })
        };
        if delayed {
            return;
        }
        self.insert_primary_turn(key, recv_ms, ev, repo);
    }

    /// Processes one hook event and returns signals for closed turns, late updates, and edits.
    pub fn on_event(
        &mut self,
        ev: &HookEvent,
        recv_ms: u64,
        repo: &RepoInfo,
    ) -> Vec<TrackerSignal> {
        self.track_event(ev, recv_ms, repo)
            .into_iter()
            .map(|(_, signal)| signal)
            .collect()
    }

    pub(super) fn track_event(
        &mut self,
        ev: &HookEvent,
        recv_ms: u64,
        repo: &RepoInfo,
    ) -> Vec<TrackedSignal> {
        self.tool_update = None;
        let mut signals = Vec::new();
        let key = agent_key(ev);
        let cursor_shell = matches!(
            ev.hook_event_name.as_str(),
            "PreToolUse" | "PostToolUse" | "PostToolUseFailure"
        )
        .then(|| self.cursor_shell_completions.remove(&key))
        .flatten();

        match ev.hook_event_name.as_str() {
            "UserPromptSubmit" => {
                if !key.agent_id.is_empty()
                    || (ev.turn_id.is_some()
                        && self.turn_for_event(&key, recv_ms, ev, false).is_some())
                {
                    return signals;
                }
                if self.close_open_if_not_newer(&key, recv_ms, &mut signals) {
                    self.insert_primary_turn(key, recv_ms, ev, repo);
                }
            }
            "Stop" | "StopFailure" => {
                if !key.agent_id.is_empty() {
                    return signals;
                }
                let status = if ev.hook_event_name == "Stop" {
                    TurnEnd::Done
                } else {
                    TurnEnd::Failed
                };
                self.handle_terminal(
                    key,
                    recv_ms,
                    status,
                    ev.transcript_path.as_ref(),
                    ev,
                    repo,
                    &mut signals,
                );
            }
            "Interrupt" => {
                if ev.turn_id.is_some() {
                    self.handle_terminal(
                        key,
                        recv_ms,
                        TurnEnd::Failed,
                        None,
                        ev,
                        repo,
                        &mut signals,
                    );
                } else if let Some(turn_id) = self.open_turn_for(&key, recv_ms) {
                    self.move_open_to_closed(&key, turn_id, recv_ms, TurnEnd::Failed);
                    signals.push((turn_id, TrackerSignal::TurnClosed(key)));
                }
            }
            "SubagentStart" => {
                if key.agent_id.is_empty()
                    || (ev.turn_id.is_some()
                        && self.turn_for_event(&key, recv_ms, ev, false).is_some())
                {
                    return signals;
                }
                if self.close_open_if_not_newer(&key, recv_ms, &mut signals) {
                    let parent = AgentKey {
                        session_id: ev.session_id.clone(),
                        agent_id: String::new(),
                    };
                    self.insert_open_turn(Turn {
                        tracking_id: 0,
                        card_id: None,
                        agent: key,
                        turn_id: ev.turn_id.clone(),
                        agent_type: ev.agent_type.clone().unwrap_or_default(),
                        parent: Some(parent),
                        cwd: ev.cwd.clone(),
                        repo: repo.clone(),
                        prompt: None,
                        started_ms: recv_ms,
                        ended_ms: None,
                        status: TurnEnd::Open,
                        transcript_path: None,
                        last_assistant_message: None,
                        windows: Vec::new(),
                    });
                }
            }
            "SubagentStop" => {
                if key.agent_id.is_empty() {
                    return signals;
                }
                self.handle_terminal(
                    key,
                    recv_ms,
                    TurnEnd::Done,
                    ev.agent_transcript_path.as_ref(),
                    ev,
                    repo,
                    &mut signals,
                );
            }
            "SessionEnd" => {
                let Some(agents) = self.open_by_session.remove(&ev.session_id) else {
                    return signals;
                };
                let mut kept = HashSet::new();
                for k in agents {
                    let Some(&turn_id) = self.open_by_agent.get(&k) else {
                        continue;
                    };
                    if self
                        .turns
                        .get(&turn_id)
                        .is_some_and(|t| recv_ms < t.started_ms)
                    {
                        kept.insert(k);
                        continue;
                    }
                    self.move_open_to_closed(&k, turn_id, recv_ms, TurnEnd::Unclosed);
                    if let Some(turn) = self.turns.get_mut(&turn_id) {
                        if k.agent_id.is_empty()
                            && turn.transcript_path.is_none()
                            && ev.transcript_path.is_some()
                        {
                            turn.transcript_path = ev.transcript_path.clone();
                        }
                        fill_metadata(turn, ev, repo);
                    }
                    signals.push((turn_id, TrackerSignal::TurnClosed(k)));
                }
                if !kept.is_empty() {
                    self.open_by_session.insert(ev.session_id.clone(), kept);
                }
            }
            "PreToolUse" => {
                let Some(tool) = ev.tool_name.clone() else {
                    return signals;
                };
                if tool == "apply_patch"
                    && let Some(id) = ev.tool_use_id.as_deref().filter(|id| !id.is_empty())
                {
                    let lookup_key = (key.clone(), id.to_owned());
                    if let Some(patch) = self.completed_patches.get_mut(&lookup_key) {
                        let WindowRef {
                            turn_id,
                            window_idx,
                        } = patch.window;
                        if let Some(turn) = self.turns.get_mut(&turn_id)
                            && (turn.status == TurnEnd::Open
                                || within_revision_window(turn, recv_ms))
                            && let Some(standalone) = patch.standalone.take()
                        {
                            let edit_signal = reconcile_patch_pre(
                                turn, window_idx, ev, recv_ms, repo, standalone,
                            );
                            self.tool_update = Some((turn_id, Some(window_idx)));
                            if turn.status != TurnEnd::Open {
                                signals.push((
                                    turn_id,
                                    TrackerSignal::Late {
                                        agent: key,
                                        started_ms: turn.started_ms,
                                    },
                                ));
                            }
                            signals.extend(edit_signal.map(|signal| (turn_id, signal)));
                        }
                        return signals;
                    }
                    if self.open_windows.contains_key(&lookup_key)
                        || self.expired_patches.contains(&lookup_key)
                    {
                        return signals;
                    }
                }
                let Some((turn_id, is_late)) = self.turn_for_event(&key, recv_ms, ev, true) else {
                    return signals;
                };
                if let Some(turn) = self.turns.get_mut(&turn_id) {
                    if is_command_tool(&tool)
                        && let Some(id) = ev.tool_use_id.as_deref().filter(|id| !id.is_empty())
                        && let Some(&idx) =
                            self.keyed_windows.get(&turn_id).and_then(|map| map.get(id))
                        && let Some(window) = turn
                            .windows
                            .get_mut(idx)
                            .filter(|win| win.kind == ToolKind::Bash && !win.pre_observed)
                    {
                        if window.post_ms.is_some_and(|post| recv_ms <= post) {
                            window.pre_ms = recv_ms;
                            window.pre_observed = true;
                            window.cwd = ev.cwd.clone().or(window.cwd.take());
                            window.command = ev.command.clone().or(window.command.take());
                            window.description =
                                ev.description.clone().or(window.description.take());
                            fill_metadata(turn, ev, repo);
                            self.tool_update = Some((turn_id, Some(idx)));
                            if is_late {
                                signals.push((
                                    turn_id,
                                    TrackerSignal::Late {
                                        agent: key,
                                        started_ms: turn.started_ms,
                                    },
                                ));
                            }
                        }
                        return signals;
                    }
                    let mut window = ToolWindow::observed(ev, &key, tool, recv_ms);
                    resolve_patch_target(&mut window, None, turn.cwd.as_deref());
                    fill_metadata(turn, ev, repo);
                    let window_idx = turn.windows.len();
                    if !window.tool_use_id.is_empty() {
                        self.keyed_windows
                            .entry(turn_id)
                            .or_default()
                            .entry(window.tool_use_id.clone())
                            .or_insert(window_idx);
                        self.open_windows
                            .entry((key.clone(), window.tool_use_id.clone()))
                            .or_default()
                            .push(WindowRef {
                                turn_id,
                                window_idx,
                            });
                    }
                    if window.kind == ToolKind::Bash {
                        self.pending_commands
                            .entry(turn_id)
                            .or_default()
                            .insert(window_idx);
                    }
                    turn.windows.push(window);
                    self.tool_update = Some((turn_id, Some(window_idx)));
                    if is_late {
                        signals.push((
                            turn_id,
                            TrackerSignal::Late {
                                agent: key,
                                started_ms: turn.started_ms,
                            },
                        ));
                    }
                }
            }
            "PostToolUse" | "PostToolUseFailure" => {
                let failed_hook = ev.hook_event_name == "PostToolUseFailure";
                let mut ok = !failed_hook && ev.exit_code.is_none_or(|code| code == 0);
                let lookup_key = ev
                    .tool_use_id
                    .as_ref()
                    .filter(|id| !id.is_empty())
                    .map(|id| (key.clone(), id.clone()));
                let cursor_native = lookup_key.is_none()
                    && ev.cursor_shell_event == Some(CursorShellEvent::AfterShellExecution);
                let mut completion_ms = recv_ms;
                if lookup_key.as_ref().is_some_and(|lookup| {
                    self.completed_patches.contains_key(lookup)
                        || self.expired_patches.contains(lookup)
                }) {
                    return signals;
                }
                let open = lookup_key.as_ref().and_then(|lookup| {
                    self.open_windows.get_mut(lookup).map(|refs| (lookup, refs))
                });
                let (wref, standalone) = match open {
                    Some((lookup, refs)) => {
                        let Some(pos) = refs.iter().rposition(|wref| {
                            self.turns.get(&wref.turn_id).is_some_and(|turn| {
                                (turn.status == TurnEnd::Open
                                    || within_revision_window(turn, recv_ms))
                                    && (ev.turn_id.is_none()
                                        || turn.turn_id.is_none()
                                        || ev.turn_id == turn.turn_id)
                            })
                        }) else {
                            return signals;
                        };
                        let wref = refs.remove(pos);
                        if refs.is_empty() {
                            self.open_windows.remove(lookup);
                        }
                        (wref, false)
                    }
                    None => {
                        let Some(tool) = ev.tool_name.as_deref().filter(|tool| {
                            is_command_tool(tool)
                                || (*tool == "apply_patch"
                                    && ev.hook_event_name == "PostToolUse"
                                    && lookup_key.is_some())
                        }) else {
                            return signals;
                        };
                        let Some((turn_id, _)) = self.turn_for_event(&key, recv_ms, ev, true)
                        else {
                            return signals;
                        };
                        let Some(turn) = self.turns.get_mut(&turn_id) else {
                            return signals;
                        };
                        if let Some((_, id)) = &lookup_key
                            && self
                                .keyed_windows
                                .get(&turn_id)
                                .is_some_and(|map| map.contains_key(id))
                        {
                            return signals;
                        }
                        let matched = match lookup_key.as_ref() {
                            Some((_, id)) => {
                                if ev.cursor_shell_event == Some(CursorShellEvent::ToolCompletion)
                                    && let Some(idx) = cursor_shell
                                        .as_ref()
                                        .filter(|w| w.turn_id == turn_id)
                                        .and_then(|w| w.window_idx)
                                    && let Some(window) = turn.windows.get_mut(idx)
                                    && let Some(post_ms) =
                                        window.post_ms.filter(|post| *post <= recv_ms)
                                    && command_observations_agree(window, ev, tool)
                                    && (!failed_hook || same_command_text(window, ev))
                                {
                                    // The native hook already observed completion and requested capture.
                                    completion_ms = post_ms;
                                    window.tool_use_id.clone_from(id);
                                    window.exit_code = ev.exit_code.or(window.exit_code);
                                    ok &= window.exit_code.is_none_or(|code| code == 0);
                                    if ev.error_head.is_some() {
                                        window.error_head.clone_from(&ev.error_head);
                                    }
                                    Some(idx)
                                } else {
                                    None
                                }
                            }
                            None => {
                                let mut pending = self
                                    .pending_commands
                                    .get(&turn_id)
                                    .into_iter()
                                    .flatten()
                                    .map(|&idx| (idx, &turn.windows[idx]))
                                    .filter(|(_, w)| {
                                        w.pre_ms <= recv_ms
                                            && command_observations_agree(w, ev, tool)
                                    });
                                if cursor_native
                                    && pending.clone().any(|(_, w)| !w.tool_use_id.is_empty())
                                {
                                    // Leave keyed windows for Cursor's keyed completion to close.
                                    if fill_metadata(turn, ev, repo) {
                                        self.tool_update = Some((turn_id, None));
                                    }
                                    signals.extend(
                                        command_done_signal(turn, recv_ms)
                                            .map(|signal| (turn_id, signal)),
                                    );
                                    return signals;
                                }
                                pending.next().and_then(|(idx, w)| {
                                    (w.tool_use_id.is_empty()
                                        && same_command_text(w, ev)
                                        && pending.next().is_none())
                                    .then_some(idx)
                                })
                            }
                        };
                        let window_idx = matched.unwrap_or_else(|| {
                            let idx = turn.windows.len();
                            turn.windows
                                .push(ToolWindow::observed(ev, &key, tool.into(), recv_ms));
                            idx
                        });
                        (
                            WindowRef {
                                turn_id,
                                window_idx,
                            },
                            true,
                        )
                    }
                };
                let Some(turn) = self.turns.get_mut(&wref.turn_id) else {
                    return signals;
                };
                let is_late = turn.status != TurnEnd::Open;
                let started_ms = turn.started_ms;
                let flush = close_window_at(turn, wref.window_idx, completion_ms, ok, ev, repo);
                self.tool_update = Some((wref.turn_id, Some(wref.window_idx)));
                if let Some(commands) = self.pending_commands.get_mut(&wref.turn_id) {
                    commands.remove(&wref.window_idx);
                }
                if let Some((_, id)) = &lookup_key {
                    self.keyed_windows
                        .entry(wref.turn_id)
                        .or_default()
                        .entry(id.clone())
                        .or_insert(wref.window_idx);
                }
                if cursor_native {
                    let unique = cursor_shell.is_none_or(|w| w.turn_id != wref.turn_id);
                    self.cursor_shell_completions.insert(
                        key.clone(),
                        CursorShellCompletion {
                            turn_id: wref.turn_id,
                            window_idx: unique.then_some(wref.window_idx),
                        },
                    );
                }
                if turn.windows[wref.window_idx].tool == "apply_patch"
                    && let Some(lookup_key) = lookup_key
                {
                    self.completed_patches.insert(
                        lookup_key,
                        CompletedPatch {
                            window: wref,
                            standalone: standalone.then(|| StandalonePatch {
                                post_target: ev.target_path.clone(),
                                flushed: flush.is_some(),
                            }),
                        },
                    );
                }
                if is_late {
                    signals.push((
                        wref.turn_id,
                        TrackerSignal::Late {
                            agent: key,
                            started_ms,
                        },
                    ));
                }
                if let Some(sig) = flush {
                    signals.push((wref.turn_id, sig));
                }
            }
            _ => {}
        }

        signals
    }

    /// Attaches `p` to the session's open main turn, or drops it when no main turn is open.
    pub fn on_prompt(&mut self, p: PromptIn) {
        let key = AgentKey {
            session_id: p.session_id.clone(),
            agent_id: String::new(),
        };
        if let Some(&turn_id) = self.open_by_agent.get(&key)
            && let Some(turn) = self.turns.get_mut(&turn_id)
        {
            turn.prompt = Some(p);
        }
    }

    /// Removes and returns closed turns that have passed the 60 s revision window.
    pub fn expire(&mut self, now_ms: u64) -> Vec<Turn> {
        let Some(cutoff) = now_ms.checked_sub(REVISION_WINDOW_MS) else {
            return Vec::new();
        };
        let mut expired = Vec::new();
        while let Some(&(ended_ms, turn_id)) = self.expire_index.first() {
            if ended_ms > cutoff {
                break;
            }
            self.expire_index.pop_first();
            let Some(turn) = self.turns.remove(&turn_id) else {
                continue;
            };
            self.keyed_windows.remove(&turn_id);
            self.pending_commands.remove(&turn_id);
            if self
                .cursor_shell_completions
                .get(&turn.agent)
                .is_some_and(|w| w.turn_id == turn_id)
            {
                self.cursor_shell_completions.remove(&turn.agent);
            }
            if let Some(by_start) = self.closed_by_agent.get_mut(&turn.agent) {
                by_start.remove(&(turn.started_ms, turn_id));
                if by_start.is_empty() {
                    self.closed_by_agent.remove(&turn.agent);
                }
            }
            for w in &turn.windows {
                if w.tool_use_id.is_empty() {
                    continue;
                }
                if w.post_ms.is_none() {
                    let lookup = (turn.agent.clone(), w.tool_use_id.clone());
                    if let Some(refs) = self.open_windows.get_mut(&lookup) {
                        refs.retain(|wref| wref.turn_id != turn_id);
                        if refs.is_empty() {
                            self.open_windows.remove(&lookup);
                        }
                    }
                } else if w.tool == "apply_patch"
                    && let Some((key, _)) = self
                        .completed_patches
                        .remove_entry(&(turn.agent.clone(), w.tool_use_id.clone()))
                {
                    self.expired_patches.insert(key);
                }
            }
            expired.push(turn);
        }
        expired
    }

    fn insert_open_turn(&mut self, mut turn: Turn) -> TurnId {
        let turn_id = self.next_turn_id;
        self.next_turn_id += 1;
        let key = turn.agent.clone();
        turn.tracking_id = turn_id;
        self.turns.insert(turn_id, turn);
        self.open_by_agent.insert(key.clone(), turn_id);
        self.open_by_session
            .entry(key.session_id.clone())
            .or_default()
            .insert(key);
        turn_id
    }

    fn insert_primary_turn(
        &mut self,
        key: AgentKey,
        recv_ms: u64,
        ev: &HookEvent,
        repo: &RepoInfo,
    ) {
        self.insert_open_turn(Turn {
            tracking_id: 0,
            card_id: None,
            agent: key,
            turn_id: ev.turn_id.clone(),
            agent_type: ev.agent_type.clone().unwrap_or_default(),
            parent: None,
            cwd: ev.cwd.clone(),
            repo: repo.clone(),
            prompt: None,
            started_ms: recv_ms,
            ended_ms: None,
            status: TurnEnd::Open,
            transcript_path: ev.transcript_path.clone(),
            last_assistant_message: None,
            windows: Vec::new(),
        });
    }

    /// Closes an open turn as Unclosed if it started at or before `recv_ms`.
    /// Returns `false` when an existing open turn is newer than `recv_ms`.
    fn close_open_if_not_newer(
        &mut self,
        key: &AgentKey,
        recv_ms: u64,
        signals: &mut Vec<TrackedSignal>,
    ) -> bool {
        if let Some(&prev_id) = self.open_by_agent.get(key) {
            if self
                .turns
                .get(&prev_id)
                .is_some_and(|prev| recv_ms < prev.started_ms)
            {
                return false;
            }
            self.move_open_to_closed(key, prev_id, recv_ms, TurnEnd::Unclosed);
            signals.push((prev_id, TrackerSignal::TurnClosed(key.clone())));
        }
        true
    }

    fn move_open_to_closed(
        &mut self,
        key: &AgentKey,
        turn_id: u64,
        ended_ms: u64,
        status: TurnEnd,
    ) {
        self.open_by_agent.remove(key);
        if let Some(agents) = self.open_by_session.get_mut(&key.session_id) {
            agents.remove(key);
            if agents.is_empty() {
                self.open_by_session.remove(&key.session_id);
            }
        }
        let Some(turn) = self.turns.get_mut(&turn_id) else {
            return;
        };
        turn.ended_ms = Some(ended_ms);
        turn.status = status;
        self.closed_by_agent
            .entry(key.clone())
            .or_default()
            .insert((turn.started_ms, turn_id), turn_id);
        self.expire_index.insert((ended_ms, turn_id));
    }

    fn open_turn_for(&self, key: &AgentKey, recv_ms: u64) -> Option<u64> {
        let &turn_id = self.open_by_agent.get(key)?;
        self.turns
            .get(&turn_id)
            .is_some_and(|turn| turn.started_ms <= recv_ms)
            .then_some(turn_id)
    }

    fn closed_turn_for(&self, key: &AgentKey, recv_ms: u64) -> Option<u64> {
        let &turn_id = self
            .closed_by_agent
            .get(key)?
            .range(..=(recv_ms, u64::MAX))
            .next_back()?
            .1;
        let turn = self.turns.get(&turn_id)?;
        within_revision_window(turn, recv_ms).then_some(turn_id)
    }

    /// ID-bearing events match an identified turn before any timestamp fallback.
    /// Tool events may identify an open turn whose prompt did not include an ID.
    fn turn_for_event(
        &self,
        key: &AgentKey,
        recv_ms: u64,
        ev: &HookEvent,
        bind_open: bool,
    ) -> Option<(u64, bool)> {
        let open = self.open_turn_for(key, recv_ms);
        let Some(id) = &ev.turn_id else {
            return open
                .map(|id| (id, false))
                .or_else(|| self.closed_turn_for(key, recv_ms).map(|id| (id, true)));
        };
        if let Some(open) = open
            && self.turns[&open].turn_id.as_ref() == Some(id)
        {
            return Some((open, false));
        }
        if let Some(closed) = self.closed_by_agent.get(key).and_then(|turns| {
            turns
                .range(..=(recv_ms, u64::MAX))
                .rev()
                .find_map(|(_, &candidate)| {
                    let turn = self.turns.get(&candidate)?;
                    (turn.turn_id.as_ref() == Some(id) && within_revision_window(turn, recv_ms))
                        .then_some(candidate)
                })
        }) {
            return Some((closed, true));
        }
        open.filter(|id| bind_open && self.turns[id].turn_id.is_none())
            .map(|id| (id, false))
    }

    #[allow(clippy::too_many_arguments)]
    fn handle_terminal(
        &mut self,
        key: AgentKey,
        recv_ms: u64,
        status: TurnEnd,
        transcript_path: Option<&String>,
        ev: &HookEvent,
        repo: &RepoInfo,
        signals: &mut Vec<TrackedSignal>,
    ) {
        let Some((turn_id, is_late)) = self.turn_for_event(&key, recv_ms, ev, false) else {
            return;
        };
        let signal = if is_late {
            let Some(turn) = self.turns.get_mut(&turn_id) else {
                return;
            };
            if let Some(old_ended) = turn.ended_ms {
                self.expire_index.remove(&(old_ended, turn_id));
            }
            turn.ended_ms = Some(recv_ms);
            turn.status = status;
            self.expire_index.insert((recv_ms, turn_id));
            TrackerSignal::Late {
                agent: key,
                started_ms: turn.started_ms,
            }
        } else {
            self.move_open_to_closed(&key, turn_id, recv_ms, status);
            TrackerSignal::TurnClosed(key)
        };

        if let Some(turn) = self.turns.get_mut(&turn_id) {
            if let Some(path) = transcript_path {
                turn.transcript_path = Some(path.clone());
            }
            if ev.hook_event_name == "Stop" && ev.last_assistant_message.is_some() {
                turn.last_assistant_message = ev.last_assistant_message.clone();
            }
            fill_metadata(turn, ev, repo);
        }
        signals.push((turn_id, signal));
    }
}

fn agent_key(ev: &HookEvent) -> AgentKey {
    AgentKey {
        session_id: ev.session_id.clone(),
        agent_id: ev.agent_id.clone().unwrap_or_default(),
    }
}

fn classify_tool(name: &str) -> ToolKind {
    match name {
        "Edit" | "Write" | "MultiEdit" | "NotebookEdit" | "apply_patch" => ToolKind::Edit,
        _ if is_command_tool(name) => ToolKind::Bash,
        _ => ToolKind::Other,
    }
}

fn within_revision_window(turn: &Turn, recv_ms: u64) -> bool {
    turn.ended_ms
        .is_some_and(|ended| recv_ms.saturating_sub(ended) < REVISION_WINDOW_MS)
}

fn fill_metadata(turn: &mut Turn, ev: &HookEvent, repo: &RepoInfo) -> bool {
    let bind_turn = turn.turn_id.is_none() && ev.turn_id.is_some();
    let bind_cwd = turn.cwd.is_none() && ev.cwd.is_some();
    let bind_repo = turn.repo.root.is_none() && repo.root.is_some();
    if bind_turn {
        turn.turn_id = ev.turn_id.clone();
    }
    if bind_cwd {
        turn.cwd = ev.cwd.clone();
    }
    if bind_repo {
        turn.repo = repo.clone();
    }
    bind_turn || bind_cwd || bind_repo
}

fn resolve_patch_target(window: &mut ToolWindow, cwd: Option<&str>, turn_cwd: Option<&str>) {
    if window.tool == "apply_patch"
        && let Some(path) = window.target_path.as_deref()
    {
        window.target_path = Some(resolve_edit_target(
            path,
            [cwd, window.cwd.as_deref(), turn_cwd],
        ));
    }
}

fn confirm_absolute_patch_target(window: &mut ToolWindow, observed: Option<&str>) {
    if window.tool == "apply_patch"
        && !window.target_was_absolute
        && let Some(target) = observed
        && is_absolute_edit_target(target)
        && let Some(absolute) = normalize_absolute_lexical(target)
        && window
            .target_path
            .as_deref()
            .and_then(normalize_absolute_lexical)
            .as_ref()
            == Some(&absolute)
    {
        window.target_was_absolute = true;
    }
}

fn reconcile_patch_pre(
    turn: &mut Turn,
    window_idx: usize,
    ev: &HookEvent,
    recv_ms: u64,
    repo: &RepoInfo,
    standalone: StandalonePatch,
) -> Option<TrackerSignal> {
    let window = &mut turn.windows[window_idx];
    window.pre_ms = window.pre_ms.min(recv_ms);
    window.pre_observed = true;
    let post_target = standalone.post_target.as_deref();
    let post_cwd = window.cwd.as_deref();
    let pre_cwd = ev.cwd.as_deref();
    let post_target_is_specific = post_target.is_some_and(|target| {
        normalize_absolute_lexical(target).is_some()
            || post_cwd.and_then(normalize_absolute_lexical).is_some()
    });
    if !post_target_is_specific {
        let pre_target = ev.target_path.as_deref().filter(|target| {
            post_target.is_none()
                || normalize_absolute_lexical(target).is_some()
                || pre_cwd.and_then(normalize_absolute_lexical).is_some()
        });
        let target = pre_target.or(post_target);
        window.target_was_absolute = target.is_some_and(is_absolute_edit_target);
        window.target_path =
            target.map(|path| resolve_edit_target(path, [pre_cwd, post_cwd, turn.cwd.as_deref()]));
    }
    confirm_absolute_patch_target(window, ev.target_path.as_deref());
    if ev.cwd.is_some() {
        window.cwd = ev.cwd.clone();
    }
    if window.command.is_none() {
        window.command = ev.command.clone();
    }
    if window.description.is_none() {
        window.description = ev.description.clone();
    }
    fill_metadata(turn, ev, repo);

    if standalone.flushed {
        None
    } else {
        edit_done_signal(turn, &turn.windows[window_idx])
    }
}

/// Closes the window at `window_idx` and requests capture for a command or in-repo edit.
fn close_window_at(
    turn: &mut Turn,
    window_idx: usize,
    recv_ms: u64,
    ok: bool,
    ev: &HookEvent,
    repo: &RepoInfo,
) -> Option<TrackerSignal> {
    let window = turn.windows.get_mut(window_idx)?;
    window.post_ms = Some(recv_ms);
    window.ok = Some(ok);
    if window.target_path.is_none() && ev.target_path.is_some() {
        window.target_path = ev.target_path.clone();
        window.target_was_absolute = ev
            .target_path
            .as_deref()
            .is_some_and(is_absolute_edit_target);
    }
    resolve_patch_target(window, ev.cwd.as_deref(), turn.cwd.as_deref());
    confirm_absolute_patch_target(window, ev.target_path.as_deref());
    if window.command.is_none() && ev.command.is_some() {
        window.command = ev.command.clone();
    }
    if window.description.is_none() && ev.description.is_some() {
        window.description = ev.description.clone();
    }
    if !ok && (window.kind == ToolKind::Bash || window.tool == "apply_patch") {
        if window.exit_code.is_none() && ev.exit_code.is_some() {
            window.exit_code = ev.exit_code;
        }
        if window.error_head.is_none() && ev.error_head.is_some() {
            window.error_head = ev.error_head.clone();
        }
    }
    fill_metadata(turn, ev, repo);
    let window = &turn.windows[window_idx];
    if window.kind == ToolKind::Bash {
        return command_done_signal(turn, recv_ms);
    }
    edit_done_signal(turn, window)
}

fn command_observations_agree(window: &ToolWindow, ev: &HookEvent, tool: &str) -> bool {
    window.tool == tool
        && !matches!((&window.command, &ev.command), (Some(pre), Some(post)) if pre != post)
        && !matches!((&window.cwd, &ev.cwd), (Some(pre), Some(post))
            if canonical_path(pre, cfg!(windows)) != canonical_path(post, cfg!(windows)))
}

fn same_command_text(window: &ToolWindow, ev: &HookEvent) -> bool {
    ev.command.as_deref().is_some_and(|cmd| !cmd.is_empty()) && window.command == ev.command
}

fn command_done_signal(turn: &Turn, post_ms: u64) -> Option<TrackerSignal> {
    let root = turn
        .repo
        .root
        .as_deref()
        .map(str::trim)
        .filter(|r| !r.is_empty())?;
    Some(TrackerSignal::CommandDone {
        agent: turn.agent.clone(),
        started_ms: turn.started_ms,
        root: root.to_owned(),
        post_ms,
    })
}

fn edit_done_signal(turn: &Turn, window: &ToolWindow) -> Option<TrackerSignal> {
    let root = turn.repo.root.as_deref()?;
    let target = window.target_path.as_deref()?;
    if window.ok != Some(true) || window.kind != ToolKind::Edit || !path_under_root(target, root) {
        return None;
    }
    let post_ms = window.post_ms?;
    // Only an observed pre event widens the version window. A window first seen at
    // `PostToolUse` has no earlier boundary, so the post time stays the conservative start.
    let pre_ms = if window.pre_observed {
        window.pre_ms.min(post_ms)
    } else {
        post_ms
    };
    Some(TrackerSignal::EditDone {
        agent: turn.agent.clone(),
        started_ms: turn.started_ms,
        root: root.to_string(),
        post_ms,
        edit: probe_edit(turn, root, target, pre_ms, post_ms),
    })
}

/// The direct-edit facts a live syntax note needs, or `None` when the probe must fail open.
///
/// The card identity is read, never reserved: an already reserved [`Turn::card_id`] wins,
/// otherwise the existing native-key computation names it when `turn_id` is present. A turn
/// with neither is skipped, because reserving the legacy timestamp fallback here would change
/// the card a later harness key would otherwise name. A closed turn is skipped too: its card
/// may still be unpublished while the same [`AgentKey`] is already running the next turn, and a
/// note shown on that live row would carry a previous turn's text. The edit flush itself stays
/// unchanged; only the live candidate is suppressed.
fn probe_edit(
    turn: &Turn,
    root: &str,
    target: &str,
    pre_ms: u64,
    post_ms: u64,
) -> Option<EditSeen> {
    if turn.status != TurnEnd::Open {
        return None;
    }
    let card_id = match &turn.card_id {
        Some(id) => id.clone(),
        None => {
            let turn_id = turn.turn_id.as_deref().filter(|id| !id.is_empty())?;
            super::harness_card_id(&turn.agent.session_id, &turn.agent.agent_id, turn_id)
        }
    };
    Some(EditSeen {
        agent: turn.agent.clone(),
        card_id,
        root: root.to_string(),
        pre_ms,
        post_ms,
        file_rel: edit_path_key(target, root)?,
    })
}

fn normalize_absolute_lexical(path: &str) -> Option<String> {
    let canon = canonical_path(path, cfg!(windows));
    if canon.is_empty() {
        return None;
    }
    let bytes = canon.as_bytes();
    let prefix_len = if canon.starts_with("//") {
        2
    } else if canon.starts_with('/') {
        1
    } else if bytes.first().is_some_and(u8::is_ascii_alphabetic)
        && bytes.get(1) == Some(&b':')
        && bytes.get(2) == Some(&b'/')
    {
        3
    } else {
        return None;
    };

    let prefix = &canon[..prefix_len];
    let rest = &canon[prefix_len..];
    let mut stack: Vec<&str> = Vec::new();
    for seg in rest.split('/').filter(|s| !s.is_empty()) {
        if seg == ".." {
            stack.pop()?;
        } else {
            stack.push(seg);
        }
    }

    let mut out = String::with_capacity(canon.len());
    out.push_str(prefix);
    for (idx, seg) in stack.iter().enumerate() {
        if idx > 0 {
            out.push('/');
        }
        out.push_str(seg);
    }
    Some(out)
}

fn path_under_root(target: &str, root: &str) -> bool {
    let Some(t) = normalize_absolute_lexical(target) else {
        return false;
    };
    let Some(r) = normalize_absolute_lexical(root) else {
        return false;
    };
    if r.ends_with('/') {
        t.starts_with(&r) && t.len() > r.len()
    } else {
        t.starts_with(&r) && t.as_bytes().get(r.len()) == Some(&b'/') && t.len() > r.len() + 1
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use rocky_proto::hook::HookEvent;
    use rocky_proto::pipe::{AgentKey, RepoInfo};

    use super::{PromptIn, ToolKind, Tracker, TrackerSignal, TurnEnd, classify_tool};

    fn repo(root: Option<&str>) -> RepoInfo {
        RepoInfo {
            root: root.map(str::to_string),
            main_root: root.map(str::to_string),
            name: "repo".into(),
            branch: Some("main".into()),
        }
    }

    fn key(sid: &str, aid: &str) -> AgentKey {
        AgentKey {
            session_id: sid.into(),
            agent_id: aid.into(),
        }
    }

    fn ev(name: &str, sid: &str, aid: Option<&str>) -> HookEvent {
        HookEvent {
            hook_event_name: name.into(),
            session_id: sid.into(),
            cwd: Some("C:/repo".into()),
            agent_id: aid.map(str::to_string),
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

    fn tool_ev(
        name: &str,
        sid: &str,
        aid: Option<&str>,
        tool: &str,
        id: &str,
        target: Option<&str>,
        command: Option<&str>,
    ) -> HookEvent {
        let mut e = ev(name, sid, aid);
        e.tool_name = Some(tool.into());
        e.tool_use_id = Some(id.into());
        e.target_path = target.map(str::to_string);
        e.command = command.map(str::to_string);
        e
    }

    #[test]
    fn standalone_command_completion_flushes_before_turn_closed() {
        let mut tracker = Tracker::new();
        let repo = repo(Some("C:/repo"));
        let agent = key("s", "");
        tracker.on_event(&ev("UserPromptSubmit", "s", None), 100, &repo);
        let post = tool_ev(
            "PostToolUse",
            "s",
            None,
            "Bash",
            "cmd",
            None,
            Some("sed -i s/a/b/ file.ts"),
        );

        let signals = tracker.on_event(&post, 200, &repo);
        assert_eq!(
            signals,
            [TrackerSignal::CommandDone {
                agent: agent.clone(),
                started_ms: 100,
                root: "C:/repo".into(),
                post_ms: 200,
            }]
        );
        let windows = &tracker.open_turn(&agent).unwrap().windows;
        assert_eq!(windows.len(), 1);
        assert_eq!(windows[0].kind, ToolKind::Bash);
        assert!(!windows[0].pre_observed);
        assert_eq!(windows[0].pre_ms, 200);
        assert_eq!(windows[0].post_ms, Some(200));
        assert!(tracker.on_event(&post, 201, &repo).is_empty());

        assert_eq!(
            tracker.on_event(&ev("Stop", "s", None), 300, &repo),
            vec![TrackerSignal::TurnClosed(agent.clone())]
        );
        let pre = tool_ev("PreToolUse", "s", None, "Bash", "cmd", None, None);
        assert_eq!(
            tracker.on_event(&pre, 150, &repo),
            [TrackerSignal::Late {
                agent: agent.clone(),
                started_ms: 100
            }]
        );
        let windows = &tracker.closed_turn(&agent).unwrap().windows;
        assert_eq!(windows.len(), 1);
        assert!(windows[0].pre_observed);
        assert_eq!((windows[0].pre_ms, windows[0].post_ms), (150, Some(200)));
    }

    #[test]
    fn consecutive_cursor_native_completions_cannot_identify_a_keyed_result() {
        use rocky_proto::hook::CursorShellEvent;

        let mut tracker = Tracker::new();
        let repo = repo(Some("C:/repo"));
        tracker.on_event(&ev("UserPromptSubmit", "s", None), 100, &repo);
        for (ts, cmd) in [(200, "echo first"), (300, "echo second")] {
            let mut native = tool_ev("PostToolUse", "s", None, "Bash", "", None, Some(cmd));
            native.tool_use_id = None;
            native.cursor_shell_event = Some(CursorShellEvent::AfterShellExecution);
            tracker.on_event(&native, ts, &repo);
        }
        let mut keyed = tool_ev("PostToolUse", "s", None, "Bash", "cmd", None, None);
        keyed.cursor_shell_event = Some(CursorShellEvent::ToolCompletion);
        tracker.on_event(&keyed, 400, &repo);
        let windows = &tracker.open_turn(&key("s", "")).unwrap().windows;
        assert_eq!(windows.len(), 3);
        assert!(windows[..2].iter().all(|w| w.tool_use_id.is_empty()));
        assert_eq!(windows[2].tool_use_id, "cmd");
    }

    #[test]
    fn review_r2_cursor_unidentified_failure_is_a_distinct_command() {
        use rocky_proto::hook::{Capture, parse_hook_payload_for_with_event};
        use serde_json::{Value, from_str, to_vec};

        let fixture =
            include_str!("../../../../src/test/fixtures/harnesses/desk-wave2-hook-events.json")
                .replace("<WORKSPACE>", "/work/demo");
        let replay: BTreeMap<String, Vec<(String, Value)>> = from_str(&fixture).unwrap();
        let repo = repo(Some("/work/demo"));
        let mut tracker = Tracker::new();
        for (i, (name, raw)) in replay["cursor"].iter().enumerate() {
            if matches!(name.as_str(), "preToolUse" | "postToolUse") {
                continue;
            }
            let event = parse_hook_payload_for_with_event(
                "cursor",
                &to_vec(raw).unwrap(),
                Capture {
                    tool_text: true,
                    prompt: true,
                },
                Some(name),
            )
            .unwrap();
            tracker.on_event(&event, 1_000 + i as u64, &repo);
        }

        let turn = tracker.closed_turn(&key("cursor-session", "")).unwrap();
        let [completed, failed] = turn.windows.as_slice() else {
            panic!("expected two candidate commands, got {:?}", turn.windows);
        };
        assert_eq!(completed.command.as_deref(), Some("npm test"));
        assert!(completed.tool_use_id.is_empty());
        assert_eq!(completed.ok, Some(true));
        assert_eq!(failed.tool_use_id, "unobserved");
        assert_eq!(failed.ok, Some(false));
        assert_eq!(failed.error_head.as_deref(), Some("a separate tool failed"));
    }

    #[test]
    fn installed_cursor_and_copilot_events_close_desk_turns_and_match_tool_completions() {
        use rocky_proto::hook::{Capture, parse_hook_payload_for_with_event};
        use serde_json::{Value, from_str, to_vec};

        let fixture =
            include_str!("../../../../src/test/fixtures/harnesses/desk-wave2-hook-events.json")
                .replace("<WORKSPACE>", "/work/demo");
        let replay: BTreeMap<String, Vec<(String, Value)>> = from_str(&fixture).unwrap();
        assert_eq!(replay.len(), 2);
        let capture = Capture {
            tool_text: true,
            prompt: true,
        };
        let repo = repo(Some("/work/demo"));
        for (harness, session, stop, exit_code, error) in [
            ("cursor", "cursor-session", "stop", 0, None),
            (
                "copilot-cli",
                "copilot-session",
                "agentStop",
                7,
                Some("error: test failed"),
            ),
        ] {
            let agent = key(session, "");
            let mut tracker = Tracker::new();
            for (i, (installed_event, payload)) in replay[harness].iter().enumerate() {
                let event = parse_hook_payload_for_with_event(
                    harness,
                    &to_vec(payload).unwrap(),
                    capture,
                    Some(installed_event),
                )
                .unwrap();
                if installed_event == "postToolUse" {
                    assert_eq!(event.exit_code, Some(exit_code));
                }
                let now = 1000 + i as u64;
                let signals = tracker.on_event(&event, now, &repo);
                if installed_event == stop {
                    assert_eq!(signals, vec![TrackerSignal::TurnClosed(agent.clone())]);
                    assert_eq!(tracker.closed_turn(&agent).unwrap().ended_ms, Some(now));
                }
            }
            let turn = tracker.closed_turn(&agent).unwrap();
            assert_eq!(turn.status, TurnEnd::Done);
            let [window, independent_failure] = turn.windows.as_slice() else {
                panic!(
                    "expected paired shell hooks and a separate failed command: {:?}",
                    turn.windows
                )
            };
            assert_eq!(window.tool_use_id, "shell-1");
            assert_eq!(window.command.as_deref(), Some("npm test"));
            assert_eq!(window.ok, Some(exit_code == 0));
            assert_eq!(window.exit_code, (exit_code != 0).then_some(exit_code));
            assert_eq!(window.error_head.as_deref(), error);
            assert_eq!(independent_failure.tool_use_id, "unobserved");
            assert_eq!(independent_failure.ok, Some(false));
            assert!(!independent_failure.pre_observed);
        }
    }

    #[test]
    fn vendor_aliases_are_classified_only_after_normalization() {
        use rocky_proto::hook::{Capture, parse_hook_payload_for};

        for (tool, kind) in [("write_file", ToolKind::Edit), ("bash", ToolKind::Bash)] {
            let bytes = serde_json::to_vec(&serde_json::json!({
                "hook_event_name": "PreToolUse", "session_id": "s", "tool_name": tool,
            }))
            .unwrap();
            let capture = Capture {
                tool_text: false,
                prompt: false,
            };
            for harness in ["claude-code", "codex", "droid"] {
                let event = parse_hook_payload_for(harness, &bytes, capture).unwrap();
                let expected = if harness == "droid" {
                    kind
                } else {
                    ToolKind::Other
                };
                assert_eq!(
                    classify_tool(event.tool_name.as_deref().unwrap()),
                    expected,
                    "{harness}: {tool}"
                );
            }
        }
    }

    #[test]
    fn normalized_gemini_edit_closes_a_card_window() {
        gemini_edit_window(r#","tool_use_id":"t""#, Some(true));
    }

    #[test]
    fn gemini_edit_without_tool_use_id_has_unknown_outcome() {
        gemini_edit_window("", None);
    }

    fn gemini_edit_window(tool_use_id: &str, expected_outcome: Option<bool>) {
        use rocky_proto::hook::{Capture, parse_hook_payload_for};

        let mut tracker = Tracker::new();
        let r = repo(Some("/work/demo"));
        let capture = Capture {
            tool_text: false,
            prompt: false,
        };
        for (i, bytes) in [
            r#"{"hook_event_name":"BeforeAgent","session_id":"s","cwd":"/work/demo"}"#.to_owned(),
            format!(r#"{{"hook_event_name":"BeforeTool","session_id":"s","tool_name":"write_file"{tool_use_id},"tool_input":{{"file_path":"/work/demo/a.txt"}}}}"#),
            format!(r#"{{"hook_event_name":"AfterTool","session_id":"s","tool_name":"write_file"{tool_use_id}}}"#),
            r#"{"hook_event_name":"AfterAgent","session_id":"s"}"#.to_owned(),
        ].into_iter().enumerate() {
            let event = parse_hook_payload_for("gemini-cli", bytes.as_bytes(), capture).unwrap();
            tracker.on_event(&event, 1000 + i as u64, &r);
        }
        let closed = tracker.closed_turn(&key("s", "")).unwrap();
        assert_eq!(closed.status, TurnEnd::Done);
        assert_eq!(closed.windows.len(), 1);
        assert_eq!(closed.windows[0].kind, ToolKind::Edit);
        assert_eq!(closed.windows[0].ok, expected_outcome);
        assert_eq!(
            closed.windows[0].target_path.as_deref(),
            Some("/work/demo/a.txt")
        );
    }

    #[test]
    fn codex_tracks_patch_flush_failed_command_and_terminal_events() {
        let mut tracker = Tracker::new();
        let r = repo(Some("/work/demo"));
        let agent = key("codex-session", "");
        let mut prompt = ev("UserPromptSubmit", &agent.session_id, None);
        prompt.cwd = Some("/work/demo/sub".into());
        tracker.on_event(&prompt, 1_000, &r);

        let mut patch = tool_ev(
            "PreToolUse",
            &agent.session_id,
            None,
            "apply_patch",
            "patch-1",
            Some("../src/./sample.txt"),
            None,
        );
        patch.cwd = None;
        tracker.on_event(&patch, 1_100, &r);
        patch.hook_event_name = "PostToolUse".into();
        assert_eq!(
            tracker.on_event(&patch, 1_200, &r),
            vec![TrackerSignal::EditDone {
                agent: agent.clone(),
                started_ms: 1_000,
                root: "/work/demo".into(),
                post_ms: 1_200,
                edit: None,
            }]
        );

        let mut cmd = tool_ev(
            "PreToolUse",
            &agent.session_id,
            None,
            "exec_command",
            "cmd-1",
            None,
            Some("cargo test"),
        );
        tracker.on_event(&cmd, 1_300, &r);
        cmd.hook_event_name = "PostToolUse".into();
        cmd.exit_code = Some(1);
        cmd.error_head = Some("test failed".into());
        tracker.on_event(&cmd, 1_400, &r);

        let mut stop = ev("Stop", &agent.session_id, None);
        stop.last_assistant_message = Some("Updated sample.txt.".into());
        assert_eq!(
            tracker.on_event(&stop, 1_500, &r),
            vec![TrackerSignal::TurnClosed(agent.clone())]
        );
        let closed = tracker.closed_turn(&agent).expect("closed Codex turn");
        assert_eq!(closed.status, TurnEnd::Done);
        assert_eq!(
            closed.last_assistant_message.as_deref(),
            Some("Updated sample.txt.")
        );
        assert_eq!(closed.windows[0].kind, ToolKind::Edit);
        assert_eq!(
            closed.windows[0].target_path.as_deref(),
            Some("/work/demo/src/sample.txt")
        );
        assert_eq!(closed.windows[1].ok, Some(false));
        assert_eq!(closed.windows[1].exit_code, Some(1));
        assert_eq!(closed.windows[1].error_head.as_deref(), Some("test failed"));

        tracker.on_event(&prompt, 2_000, &r);
        assert_eq!(
            tracker.on_event(&ev("Interrupt", &agent.session_id, None), 2_100, &r),
            vec![TrackerSignal::TurnClosed(agent.clone())]
        );
        assert!(tracker.open_turn(&agent).is_none());
        let interrupted = tracker.closed_turn(&agent).expect("interrupted Codex turn");
        assert_eq!(interrupted.status, TurnEnd::Failed);
        assert_eq!(interrupted.ended_ms, Some(2_100));
    }

    #[test]
    fn codex_parsed_failures_produce_failed_windows_without_flushing_edits() {
        use rocky_proto::hook::{Capture, parse_hook_payload_for};

        let parse = |raw: &str| {
            parse_hook_payload_for(
                "codex",
                raw.as_bytes(),
                Capture {
                    tool_text: true,
                    prompt: true,
                },
            )
            .unwrap()
        };
        let mut tracker = Tracker::new();
        let repo = repo(Some("/work/demo"));
        tracker.on_event(&parse(r#"{"hook_event_name":"UserPromptSubmit","session_id":"s","turn_id":"a","cwd":"/work/demo"}"#), 1000, &repo);
        tracker.on_event(&parse(r#"{"hook_event_name":"PreToolUse","session_id":"s","turn_id":"a","tool_name":"exec_command","tool_use_id":"exec","tool_input":{"cmd":"npm test"}}"#), 1100, &repo);
        tracker.on_event(&parse(r#"{"hook_event_name":"PostToolUse","session_id":"s","turn_id":"a","tool_name":"exec_command","tool_use_id":"exec","tool_response":{"metadata":{"exit_code":7}}}"#), 1200, &repo);
        assert!(tracker.on_event(&parse(r#"{"hook_event_name":"PostToolUse","session_id":"s","turn_id":"a","tool_name":"apply_patch","tool_use_id":"patch","tool_input":{"command":"*** Update File: file.txt\n"},"tool_response":"Exit code: 1\nOutput:\nPatch rejected"}"#), 1300, &repo).is_empty());
        assert!(tracker.on_event(&parse(r#"{"hook_event_name":"PreToolUse","session_id":"s","turn_id":"a","tool_name":"apply_patch","tool_use_id":"patch","tool_input":{"command":"*** Update File: file.txt\n"}}"#), 1250, &repo).is_empty());

        let windows = &tracker.open_turn(&key("s", "")).unwrap().windows;
        assert_eq!(windows[0].command.as_deref(), Some("npm test"));
        assert_eq!(
            (windows[0].ok, windows[0].exit_code),
            (Some(false), Some(7))
        );
        assert_eq!(
            (windows[1].ok, windows[1].exit_code),
            (Some(false), Some(1))
        );
        assert_eq!(
            windows[1].target_path.as_deref(),
            Some("/work/demo/file.txt")
        );
    }

    #[test]
    fn delayed_codex_terminal_events_match_their_own_turn_id() {
        for terminal in ["Stop", "Interrupt"] {
            let mut tracker = Tracker::new();
            let repo = repo(Some("/work/demo"));
            let agent = key("s", "");
            let mut prompt = ev("UserPromptSubmit", "s", None);
            prompt.turn_id = Some("t-a".into());
            tracker.on_event(&prompt, 1_000, &repo);
            prompt.turn_id = Some("t-b".into());
            tracker.on_event(&prompt, 2_000, &repo);

            let mut delayed = ev(terminal, "s", None);
            delayed.turn_id = Some("t-a".into());
            delayed.last_assistant_message = Some("A's quote".into());
            assert_eq!(
                tracker.on_event(&delayed, 2_100, &repo),
                [TrackerSignal::Late {
                    agent: agent.clone(),
                    started_ms: 1_000
                }]
            );
            let open = tracker.open_turn(&agent).unwrap();
            assert_eq!(open.turn_id.as_deref(), Some("t-b"));
            assert_eq!(open.last_assistant_message, None);
            let closed = tracker.closed_turn(&agent).unwrap();
            assert_eq!(
                closed.last_assistant_message.as_deref(),
                (terminal == "Stop").then_some("A's quote")
            );

            delayed.turn_id = Some("unknown".into());
            assert!(tracker.on_event(&delayed, 2_200, &repo).is_empty());
            delayed.turn_id = Some("t-b".into());
            delayed.last_assistant_message = None;
            assert_eq!(
                tracker.on_event(&delayed, 2_300, &repo),
                [TrackerSignal::TurnClosed(agent)]
            );
        }
    }

    #[test]
    fn codex_post_relative_patch_target_uses_paired_tool_cwd() {
        let mut tracker = Tracker::new();
        let r = repo(Some("/repo"));
        let agent = key("codex-session", "");
        let mut prompt = ev("UserPromptSubmit", &agent.session_id, None);
        prompt.cwd = Some("/repo".into());
        tracker.on_event(&prompt, 1_000, &r);

        let mut patch = tool_ev(
            "PreToolUse",
            &agent.session_id,
            None,
            "apply_patch",
            "patch-1",
            None,
            None,
        );
        patch.cwd = Some("/repo/sub".into());
        tracker.on_event(&patch, 1_100, &r);

        patch.hook_event_name = "PostToolUse".into();
        patch.cwd = None;
        patch.target_path = Some("sample.txt".into());
        tracker.on_event(&patch, 1_200, &r);

        let turn = tracker.open_turn(&agent).unwrap();
        assert_eq!(turn.windows.len(), 1);
        assert_eq!(
            turn.windows[0].target_path.as_deref(),
            Some("/repo/sub/sample.txt")
        );
    }

    #[test]
    fn codex_replayed_patch_completion_does_not_edit_the_next_turn() {
        for with_pre in [false, true] {
            let mut tracker = Tracker::new();
            let r = repo(Some("C:/repo"));
            let agent = key("codex-session", "");
            let prompt = ev("UserPromptSubmit", &agent.session_id, None);
            tracker.on_event(&prompt, 1_000, &r);
            let mut patch = tool_ev(
                "PreToolUse",
                &agent.session_id,
                None,
                "apply_patch",
                "patch-1",
                Some("sample.txt"),
                None,
            );
            if with_pre {
                tracker.on_event(&patch, 1_100, &r);
            }
            patch.hook_event_name = "PostToolUse".into();
            assert!(matches!(
                tracker.on_event(&patch, 1_200, &r).as_slice(),
                [TrackerSignal::EditDone {
                    started_ms: 1_000,
                    ..
                }]
            ));
            tracker.on_event(&ev("Stop", &agent.session_id, None), 1_300, &r);
            tracker.on_event(&prompt, 1_400, &r);

            assert!(tracker.on_event(&patch, 1_500, &r).is_empty());
            assert!(tracker.open_turn(&agent).unwrap().windows.is_empty());
            assert_eq!(tracker.closed_turn(&agent).unwrap().windows.len(), 1);
        }
    }

    #[test]
    fn codex_replayed_patch_stays_ignored_after_its_turn_expires() {
        let mut tracker = Tracker::new();
        let r = repo(Some("C:/repo"));
        let agent = key("codex-session", "");
        let prompt = ev("UserPromptSubmit", &agent.session_id, None);
        tracker.on_event(&prompt, 1_000, &r);
        let mut patch = tool_ev(
            "PostToolUse",
            &agent.session_id,
            None,
            "apply_patch",
            "patch-1",
            Some("sample.txt"),
            None,
        );
        assert!(matches!(
            tracker.on_event(&patch, 1_200, &r).as_slice(),
            [TrackerSignal::EditDone {
                started_ms: 1_000,
                ..
            }]
        ));
        tracker.on_event(&ev("Stop", &agent.session_id, None), 1_300, &r);
        tracker.on_event(&prompt, 1_400, &r);
        let expired_at = 1_301 + super::REVISION_WINDOW_MS;
        let expired = tracker.expire(expired_at);
        assert_eq!(expired.len(), 1);
        assert_eq!(expired[0].started_ms, 1_000);
        assert!(tracker.closed_turn(&agent).is_none());

        assert!(tracker.on_event(&patch, expired_at + 1, &r).is_empty());
        patch.hook_event_name = "PreToolUse".into();
        assert!(tracker.on_event(&patch, expired_at + 2, &r).is_empty());
        let open = tracker.open_turn(&agent).unwrap();
        assert_eq!(open.started_ms, 1_400);
        assert!(open.windows.is_empty());
    }

    #[test]
    fn codex_delayed_relative_patch_pre_keeps_absolute_completion_target() {
        let mut tracker = Tracker::new();
        let r = repo(Some("/repo"));
        let agent = key("codex-session", "");
        let mut prompt = ev("UserPromptSubmit", &agent.session_id, None);
        prompt.cwd = Some("/repo".into());
        tracker.on_event(&prompt, 1_000, &r);

        let mut patch = tool_ev(
            "PostToolUse",
            &agent.session_id,
            None,
            "apply_patch",
            "patch-1",
            Some("/repo/sub/sample.txt"),
            None,
        );
        patch.cwd = Some("/repo/sub".into());
        assert!(matches!(
            tracker.on_event(&patch, 1_200, &r).as_slice(),
            [TrackerSignal::EditDone { .. }]
        ));

        patch.hook_event_name = "PreToolUse".into();
        patch.cwd = None;
        patch.target_path = Some("sample.txt".into());
        assert!(tracker.on_event(&patch, 1_100, &r).is_empty());

        let turn = tracker.open_turn(&agent).unwrap();
        assert_eq!(turn.windows.len(), 1);
        let window = &turn.windows[0];
        assert_eq!(window.target_path.as_deref(), Some("/repo/sub/sample.txt"));
        assert_eq!(window.cwd.as_deref(), Some("/repo/sub"));
        assert_eq!((window.pre_ms, window.post_ms), (1_100, Some(1_200)));
    }

    #[test]
    fn codex_delayed_patch_pre_enriches_the_original_completed_window() {
        for (pre_ms, post_path) in [
            (1_100, Some("sample.txt")),
            (1_500, Some("sample.txt")),
            (1_100, None),
        ] {
            let mut tracker = Tracker::new();
            let r = repo(Some("/repo"));
            let agent = key("codex-session", "");
            let mut prompt = ev("UserPromptSubmit", &agent.session_id, None);
            prompt.cwd = Some("/repo".into());
            tracker.on_event(&prompt, 1_000, &r);
            let mut post = tool_ev(
                "PostToolUse",
                &agent.session_id,
                None,
                "apply_patch",
                "patch-1",
                post_path,
                None,
            );
            post.cwd = None;
            let flush = TrackerSignal::EditDone {
                agent: agent.clone(),
                started_ms: 1_000,
                root: "/repo".into(),
                post_ms: 1_200,
                edit: None,
            };
            let initial = tracker.on_event(&post, 1_200, &r);
            assert_eq!(initial, post_path.map(|_| flush.clone()).as_slice());
            tracker.on_event(&ev("Stop", &agent.session_id, None), 1_300, &r);
            tracker.on_event(&prompt, 1_400, &r);

            let mut pre = post.clone();
            pre.hook_event_name = "PreToolUse".into();
            pre.cwd = Some("/repo/sub".into());
            pre.target_path = post_path.is_none().then(|| "sample.txt".into());
            pre.description = Some("Update sample".into());
            let mut expected = vec![TrackerSignal::Late {
                agent: agent.clone(),
                started_ms: 1_000,
            }];
            if post_path.is_none() {
                expected.push(flush);
            }
            assert_eq!(tracker.on_event(&pre, pre_ms, &r), expected);
            assert!(tracker.open_turn(&agent).unwrap().windows.is_empty());

            let turn = tracker.closed_turn(&agent).unwrap();
            assert_eq!(turn.windows.len(), 1);
            let window = &turn.windows[0];
            assert_eq!(window.pre_ms, pre_ms.min(1_200));
            assert_eq!(window.post_ms, Some(1_200));
            assert_eq!(window.ok, Some(true));
            assert_eq!(window.cwd.as_deref(), Some("/repo/sub"));
            assert_eq!(window.target_path.as_deref(), Some("/repo/sub/sample.txt"));
            assert_eq!(window.description.as_deref(), Some("Update sample"));
            assert!(tracker.on_event(&post, 1_600, &r).is_empty());
        }
    }

    #[test]
    fn main_turn_opens_and_closes() {
        let mut tracker = Tracker::new();
        let r = repo(Some("C:/repo"));
        assert!(
            tracker
                .on_event(&ev("UserPromptSubmit", "S1", None), 1_000, &r)
                .is_empty()
        );
        let open = tracker.open_turn(&key("S1", "")).expect("open main turn");
        assert_eq!(open.status, TurnEnd::Open);
        assert_eq!(open.started_ms, 1_000);
        assert_eq!(open.ended_ms, None);
        assert_eq!(open.parent, None);

        let mut stop = ev("Stop", "S1", None);
        stop.transcript_path = Some("C:/cfg/projects/repo/S1.jsonl".into());
        let sigs = tracker.on_event(&stop, 2_500, &r);
        assert_eq!(sigs, vec![TrackerSignal::TurnClosed(key("S1", ""))]);
        assert!(tracker.open_turn(&key("S1", "")).is_none());

        let closed = tracker
            .closed_turn(&key("S1", ""))
            .expect("closed main turn");
        assert_eq!(closed.status, TurnEnd::Done);
        assert_eq!(closed.ended_ms, Some(2_500));
        assert_eq!(
            closed.transcript_path.as_deref(),
            Some("C:/cfg/projects/repo/S1.jsonl")
        );

        tracker.on_event(&ev("UserPromptSubmit", "S2", None), 3_000, &r);
        let sigs = tracker.on_event(&ev("StopFailure", "S2", None), 3_500, &r);
        assert_eq!(sigs, vec![TrackerSignal::TurnClosed(key("S2", ""))]);
        let failed = tracker
            .closed_turn(&key("S2", ""))
            .expect("closed failed turn");
        assert_eq!(failed.status, TurnEnd::Failed);
        assert_eq!(failed.ended_ms, Some(3_500));
    }

    #[test]
    fn subagent_turn_has_parent_and_transcript() {
        let mut tracker = Tracker::new();
        let r = repo(Some("C:/repo"));
        tracker.on_event(&ev("UserPromptSubmit", "S1", None), 1_000, &r);

        let mut start = ev("SubagentStart", "S1", Some("A1"));
        start.agent_type = Some("Explore".into());
        assert!(tracker.on_event(&start, 1_500, &r).is_empty());

        let open = tracker
            .open_turn(&key("S1", "A1"))
            .expect("open subagent turn");
        assert_eq!(open.parent, Some(key("S1", "")));
        assert_eq!(open.agent_type, "Explore");
        assert_eq!(open.status, TurnEnd::Open);

        let mut stop = ev("SubagentStop", "S1", Some("A1"));
        stop.transcript_path = Some("C:/cfg/projects/repo/S1.jsonl".into());
        stop.agent_transcript_path =
            Some("C:/cfg/projects/repo/S1/subagents/agent-A1.jsonl".into());
        let sigs = tracker.on_event(&stop, 2_000, &r);
        assert_eq!(sigs, vec![TrackerSignal::TurnClosed(key("S1", "A1"))]);

        let closed = tracker
            .closed_turn(&key("S1", "A1"))
            .expect("closed subagent turn");
        assert_eq!(closed.status, TurnEnd::Done);
        assert_eq!(closed.ended_ms, Some(2_000));
        assert_eq!(
            closed.transcript_path.as_deref(),
            Some("C:/cfg/projects/repo/S1/subagents/agent-A1.jsonl")
        );

        let helper_stop = ev("SubagentStop", "S1", Some("A_helper"));
        assert!(tracker.on_event(&helper_stop, 2_100, &r).is_empty());
        assert!(tracker.closed_turn(&key("S1", "A_helper")).is_none());
    }

    #[test]
    fn session_end_closes_unclosed() {
        let mut tracker = Tracker::new();
        let r = repo(Some("C:/repo"));
        tracker.on_event(&ev("UserPromptSubmit", "S1", None), 1_000, &r);
        let mut sub = ev("SubagentStart", "S1", Some("A1"));
        sub.agent_type = Some("general-purpose".into());
        tracker.on_event(&sub, 1_500, &r);

        let sigs = tracker.on_event(&ev("SessionEnd", "S1", None), 3_000, &r);
        assert_eq!(sigs.len(), 2);
        assert!(sigs.contains(&TrackerSignal::TurnClosed(key("S1", ""))));
        assert!(sigs.contains(&TrackerSignal::TurnClosed(key("S1", "A1"))));
        assert!(tracker.open_turn(&key("S1", "")).is_none());
        assert!(tracker.open_turn(&key("S1", "A1")).is_none());

        let main_closed = tracker.closed_turn(&key("S1", "")).unwrap();
        assert_eq!(main_closed.status, TurnEnd::Unclosed);
        assert_eq!(main_closed.ended_ms, Some(3_000));

        let sub_closed = tracker.closed_turn(&key("S1", "A1")).unwrap();
        assert_eq!(sub_closed.status, TurnEnd::Unclosed);
        assert_eq!(sub_closed.ended_ms, Some(3_000));
    }

    #[test]
    fn windows_pair_by_tool_use_id_with_times() {
        let mut tracker = Tracker::new();
        let r = repo(Some("C:/repo"));
        tracker.on_event(&ev("UserPromptSubmit", "S1", None), 1_000, &r);

        assert!(
            tracker
                .on_event(
                    &tool_ev(
                        "PreToolUse",
                        "S1",
                        None,
                        "Read",
                        "t1",
                        Some("C:/repo/a.ts"),
                        None
                    ),
                    1_100,
                    &r
                )
                .is_empty()
        );
        assert!(
            tracker
                .on_event(
                    &tool_ev(
                        "PreToolUse",
                        "S1",
                        None,
                        "Edit",
                        "t2",
                        Some("C:/repo/b.ts"),
                        None
                    ),
                    1_200,
                    &r
                )
                .is_empty()
        );
        assert!(
            tracker
                .on_event(
                    &tool_ev(
                        "PreToolUse",
                        "S1",
                        None,
                        "Bash",
                        "t3",
                        None,
                        Some("npm test")
                    ),
                    1_300,
                    &r
                )
                .is_empty()
        );

        assert!(
            tracker
                .on_event(
                    &tool_ev("PostToolUse", "S1", None, "Read", "t1", None, None),
                    1_400,
                    &r
                )
                .is_empty()
        );
        assert_eq!(
            tracker.on_event(
                &tool_ev("PostToolUse", "S1", None, "Bash", "t3", None, None),
                1_500,
                &r,
            ),
            [TrackerSignal::CommandDone {
                agent: key("S1", ""),
                started_ms: 1_000,
                root: "C:/repo".into(),
                post_ms: 1_500,
            }]
        );
        let edit_sigs = tracker.on_event(
            &tool_ev(
                "PostToolUse",
                "S1",
                None,
                "Edit",
                "t2",
                Some("C:/repo/b.ts"),
                None,
            ),
            1_600,
            &r,
        );
        assert_eq!(
            edit_sigs,
            vec![TrackerSignal::EditDone {
                agent: key("S1", ""),
                started_ms: 1_000,
                root: "C:/repo".into(),
                post_ms: 1_600,
                edit: None,
            }]
        );

        for (i, tool) in ["Write", "MultiEdit", "NotebookEdit"].iter().enumerate() {
            let id = format!("e{i}");
            let ts = 1_700 + i as u64 * 100;
            tracker.on_event(
                &tool_ev(
                    "PreToolUse",
                    "S1",
                    None,
                    tool,
                    &id,
                    Some("C:/repo/c.ts"),
                    None,
                ),
                ts,
                &r,
            );
            let sigs = tracker.on_event(
                &tool_ev(
                    "PostToolUse",
                    "S1",
                    None,
                    tool,
                    &id,
                    Some("C:/repo/c.ts"),
                    None,
                ),
                ts + 50,
                &r,
            );
            assert_eq!(
                sigs,
                vec![TrackerSignal::EditDone {
                    agent: key("S1", ""),
                    started_ms: 1_000,
                    root: "C:/repo".into(),
                    post_ms: ts + 50,
                    edit: None,
                }]
            );
        }

        let turn = tracker.open_turn(&key("S1", "")).unwrap();
        assert_eq!(turn.windows.len(), 6);
        assert_eq!(turn.windows[0].tool_use_id, "t1");
        assert_eq!(turn.windows[0].kind, ToolKind::Other);
        assert_eq!(turn.windows[0].pre_ms, 1_100);
        assert_eq!(turn.windows[0].post_ms, Some(1_400));
        assert_eq!(turn.windows[0].ok, Some(true));

        assert_eq!(turn.windows[1].tool_use_id, "t2");
        assert_eq!(turn.windows[1].kind, ToolKind::Edit);
        assert_eq!(turn.windows[1].pre_ms, 1_200);
        assert_eq!(turn.windows[1].post_ms, Some(1_600));
        assert_eq!(turn.windows[1].ok, Some(true));

        assert_eq!(turn.windows[2].tool_use_id, "t3");
        assert_eq!(turn.windows[2].kind, ToolKind::Bash);
        assert_eq!(turn.windows[2].command.as_deref(), Some("npm test"));
        assert_eq!(turn.windows[2].pre_ms, 1_300);
        assert_eq!(turn.windows[2].post_ms, Some(1_500));
        assert_eq!(turn.windows[2].ok, Some(true));
    }

    #[test]
    fn failure_closes_window_not_ok() {
        let mut tracker = Tracker::new();
        let r = repo(Some("C:/repo"));
        tracker.on_event(&ev("UserPromptSubmit", "S1", None), 1_000, &r);
        tracker.on_event(
            &tool_ev(
                "PreToolUse",
                "S1",
                None,
                "Bash",
                "t1",
                None,
                Some("cargo test"),
            ),
            1_100,
            &r,
        );
        let sigs = tracker.on_event(
            &tool_ev("PostToolUseFailure", "S1", None, "Bash", "t1", None, None),
            1_200,
            &r,
        );
        assert_eq!(
            sigs,
            [TrackerSignal::CommandDone {
                agent: key("S1", ""),
                started_ms: 1_000,
                root: "C:/repo".into(),
                post_ms: 1_200,
            }]
        );

        tracker.on_event(
            &tool_ev(
                "PreToolUse",
                "S1",
                None,
                "Edit",
                "t2",
                Some("C:/repo/a.ts"),
                None,
            ),
            1_300,
            &r,
        );
        let edit_fail_sigs = tracker.on_event(
            &tool_ev(
                "PostToolUseFailure",
                "S1",
                None,
                "Edit",
                "t2",
                Some("C:/repo/a.ts"),
                None,
            ),
            1_400,
            &r,
        );
        assert!(edit_fail_sigs.is_empty());

        let turn = tracker.open_turn(&key("S1", "")).unwrap();
        assert_eq!(turn.windows.len(), 2);
        assert_eq!(turn.windows[0].post_ms, Some(1_200));
        assert_eq!(turn.windows[0].ok, Some(false));
        assert_eq!(turn.windows[1].post_ms, Some(1_400));
        assert_eq!(turn.windows[1].ok, Some(false));
    }

    #[test]
    fn late_post_within_60s_updates_closed_turn() {
        let mut tracker = Tracker::new();
        let r = repo(Some("C:/repo"));
        tracker.on_event(&ev("UserPromptSubmit", "S1", None), 1_000, &r);
        tracker.on_event(
            &tool_ev(
                "PreToolUse",
                "S1",
                None,
                "Edit",
                "t1",
                Some("C:/repo/a.ts"),
                None,
            ),
            1_100,
            &r,
        );
        assert_eq!(
            tracker.on_event(&ev("Stop", "S1", None), 2_000, &r),
            vec![TrackerSignal::TurnClosed(key("S1", ""))]
        );

        let late_ms = 2_000 + 59_999;
        let sigs = tracker.on_event(
            &tool_ev(
                "PostToolUse",
                "S1",
                None,
                "Edit",
                "t1",
                Some("C:/repo/a.ts"),
                None,
            ),
            late_ms,
            &r,
        );
        assert!(sigs.contains(&TrackerSignal::Late {
            agent: key("S1", ""),
            started_ms: 1_000,
        }));
        assert!(sigs.contains(&TrackerSignal::EditDone {
            agent: key("S1", ""),
            started_ms: 1_000,
            root: "C:/repo".into(),
            post_ms: late_ms,
            edit: None,
        }));

        let closed = tracker.closed_turn(&key("S1", "")).unwrap();
        assert_eq!(closed.windows[0].post_ms, Some(late_ms));
        assert_eq!(closed.windows[0].ok, Some(true));

        assert!(tracker.expire(late_ms).is_empty());
        let expired = tracker.expire(2_000 + 60_000);
        assert_eq!(expired.len(), 1);
        assert_eq!(expired[0].windows[0].post_ms, Some(late_ms));
        assert!(tracker.closed_turn(&key("S1", "")).is_none());
    }

    #[test]
    fn event_after_60s_is_ignored() {
        let mut tracker = Tracker::new();
        let r = repo(Some("C:/repo"));
        tracker.on_event(&ev("UserPromptSubmit", "S1", None), 1_000, &r);
        tracker.on_event(
            &tool_ev(
                "PreToolUse",
                "S1",
                None,
                "Read",
                "t1",
                Some("C:/repo/a.ts"),
                None,
            ),
            1_100,
            &r,
        );
        tracker.on_event(&ev("Stop", "S1", None), 2_000, &r);

        assert!(
            tracker
                .on_event(
                    &tool_ev("PostToolUse", "S1", None, "Read", "t1", None, None),
                    2_000 + 60_000,
                    &r
                )
                .is_empty()
        );
        assert!(
            tracker
                .on_event(
                    &tool_ev("PostToolUse", "S1", None, "Read", "t1", None, None),
                    2_000 + 65_000,
                    &r
                )
                .is_empty()
        );
        let closed = tracker.closed_turn(&key("S1", "")).unwrap();
        assert_eq!(closed.windows[0].post_ms, None);
        assert_eq!(closed.windows[0].ok, None);
    }

    #[test]
    fn prompt_attaches_to_open_main_turn() {
        let mut tracker = Tracker::new();
        let r = repo(Some("C:/repo"));
        tracker.on_event(&ev("UserPromptSubmit", "S1", None), 1_000, &r);
        let prompt = PromptIn {
            session_id: "S1".into(),
            text: "fix the cart".into(),
            truncated: false,
            recv_ms: 1_000,
        };
        tracker.on_prompt(prompt.clone());

        let open = tracker.open_turn(&key("S1", "")).unwrap();
        assert_eq!(open.prompt.as_ref(), Some(&prompt));

        tracker.on_event(&ev("Stop", "S1", None), 2_000, &r);
        let closed = tracker.closed_turn(&key("S1", "")).unwrap();
        assert_eq!(closed.prompt.as_ref(), Some(&prompt));
    }

    #[test]
    fn prompt_without_turn_is_dropped() {
        let mut tracker = Tracker::new();
        let r = repo(Some("C:/repo"));
        tracker.on_prompt(PromptIn {
            session_id: "S1".into(),
            text: "before turn".into(),
            truncated: false,
            recv_ms: 500,
        });
        assert!(tracker.open_turn(&key("S1", "")).is_none());

        tracker.on_event(&ev("UserPromptSubmit", "S1", None), 1_000, &r);
        tracker.on_event(&ev("Stop", "S1", None), 2_000, &r);
        tracker.on_prompt(PromptIn {
            session_id: "S1".into(),
            text: "after stop".into(),
            truncated: false,
            recv_ms: 2_500,
        });
        let closed = tracker.closed_turn(&key("S1", "")).unwrap();
        assert_eq!(closed.prompt, None);
    }

    #[test]
    fn edit_outside_repo_emits_no_flush() {
        let mut tracker = Tracker::new();
        let r = repo(Some("C:/repo"));
        tracker.on_event(&ev("UserPromptSubmit", "S1", None), 1_000, &r);

        for (i, path) in [
            "C:/other/a.ts",
            "C:/repo-other/a.ts",
            "C:/repo/../other/a.ts",
        ]
        .iter()
        .enumerate()
        {
            let id = format!("t{i}");
            let ts = 1_100 + i as u64 * 100;
            tracker.on_event(
                &tool_ev("PreToolUse", "S1", None, "Write", &id, Some(path), None),
                ts,
                &r,
            );
            let sigs = tracker.on_event(
                &tool_ev("PostToolUse", "S1", None, "Write", &id, Some(path), None),
                ts + 50,
                &r,
            );
            assert!(sigs.is_empty(), "unexpected flush for {path}: {sigs:?}");
        }

        let no_repo = repo(None);
        tracker.on_event(&ev("UserPromptSubmit", "S2", None), 2_000, &no_repo);
        tracker.on_event(
            &tool_ev(
                "PreToolUse",
                "S2",
                None,
                "Edit",
                "t9",
                Some("C:/repo/a.ts"),
                None,
            ),
            2_100,
            &no_repo,
        );
        let sigs = tracker.on_event(
            &tool_ev(
                "PostToolUse",
                "S2",
                None,
                "Edit",
                "t9",
                Some("C:/repo/a.ts"),
                None,
            ),
            2_200,
            &no_repo,
        );
        assert!(sigs.is_empty());
    }

    #[test]
    fn delayed_stop_after_next_prompt_closes_earlier_turn() {
        let mut tracker = Tracker::new();
        let r = repo(Some("C:/repo"));

        tracker.on_event(&ev("UserPromptSubmit", "S1", None), 1_000, &r);
        tracker.on_prompt(PromptIn {
            session_id: "S1".into(),
            text: "first prompt".into(),
            truncated: false,
            recv_ms: 1_000,
        });
        tracker.on_event(
            &tool_ev(
                "PreToolUse",
                "S1",
                None,
                "Edit",
                "t1",
                Some("C:/repo/a.ts"),
                None,
            ),
            1_200,
            &r,
        );
        tracker.on_event(
            &tool_ev(
                "PostToolUse",
                "S1",
                None,
                "Edit",
                "t1",
                Some("C:/repo/a.ts"),
                None,
            ),
            1_400,
            &r,
        );

        let next_sigs = tracker.on_event(&ev("UserPromptSubmit", "S1", None), 3_000, &r);
        assert_eq!(next_sigs, vec![TrackerSignal::TurnClosed(key("S1", ""))]);
        tracker.on_prompt(PromptIn {
            session_id: "S1".into(),
            text: "second prompt".into(),
            truncated: false,
            recv_ms: 3_000,
        });

        let mut delayed_stop = ev("Stop", "S1", None);
        delayed_stop.transcript_path = Some("C:/cfg/projects/repo/S1.jsonl".into());
        let late_sigs = tracker.on_event(&delayed_stop, 2_000, &r);
        assert_eq!(
            late_sigs,
            vec![TrackerSignal::Late {
                agent: key("S1", ""),
                started_ms: 1_000,
            }]
        );

        // Newer open turn remains open and untouched.
        let open = tracker
            .open_turn(&key("S1", ""))
            .expect("second turn still open");
        assert_eq!(open.started_ms, 3_000);
        assert_eq!(open.ended_ms, None);
        assert_eq!(open.status, TurnEnd::Open);
        assert_eq!(
            open.prompt.as_ref().map(|p| p.text.as_str()),
            Some("second prompt")
        );

        // Stray Stop earlier than any turn start is ignored while the turn is open.
        assert!(
            tracker
                .on_event(&ev("Stop", "S1", None), 500, &r)
                .is_empty()
        );
        assert!(tracker.open_turn(&key("S1", "")).is_some());

        // Close the second turn at 4_000 and verify expiration of Turn 1 uses revised ended_ms 2_000.
        assert_eq!(
            tracker.on_event(&ev("Stop", "S1", None), 4_000, &r),
            vec![TrackerSignal::TurnClosed(key("S1", ""))]
        );
        let expired_first = tracker.expire(2_000 + 60_000);
        assert_eq!(expired_first.len(), 1);
        assert_eq!(expired_first[0].started_ms, 1_000);
        assert_eq!(expired_first[0].ended_ms, Some(2_000));
        assert_eq!(expired_first[0].status, TurnEnd::Done);
        assert_eq!(
            expired_first[0].transcript_path.as_deref(),
            Some("C:/cfg/projects/repo/S1.jsonl")
        );
        assert_eq!(
            expired_first[0].prompt.as_ref().map(|p| p.text.as_str()),
            Some("first prompt")
        );

        let kept_second = tracker
            .closed_turn(&key("S1", ""))
            .expect("second turn retained");
        assert_eq!(kept_second.started_ms, 3_000);
        assert_eq!(kept_second.ended_ms, Some(4_000));
        assert_eq!(kept_second.status, TurnEnd::Done);

        assert_eq!(tracker.expire(4_000 + 60_000).len(), 1);
    }

    #[test]
    fn terminal_correction_after_session_end_revises_retained_turn() {
        let mut tracker = Tracker::new();
        let r = repo(Some("C:/repo"));

        tracker.on_event(&ev("UserPromptSubmit", "S1", None), 1_000, &r);
        let mut sub_start = ev("SubagentStart", "S1", Some("A1"));
        sub_start.agent_type = Some("Explore".into());
        tracker.on_event(&sub_start, 1_500, &r);

        let end_sigs = tracker.on_event(&ev("SessionEnd", "S1", None), 3_000, &r);
        assert_eq!(end_sigs.len(), 2);

        // Late Stop arriving after SessionEnd (within 60 s) updates status, end time, and transcript.
        let mut late_stop = ev("Stop", "S1", None);
        late_stop.transcript_path = Some("C:/cfg/projects/repo/S1.jsonl".into());
        let main_late = tracker.on_event(&late_stop, 3_500, &r);
        assert_eq!(
            main_late,
            vec![TrackerSignal::Late {
                agent: key("S1", ""),
                started_ms: 1_000,
            }]
        );

        let main_closed = tracker.closed_turn(&key("S1", "")).unwrap();
        assert_eq!(main_closed.status, TurnEnd::Done);
        assert_eq!(main_closed.ended_ms, Some(3_500));
        assert_eq!(
            main_closed.transcript_path.as_deref(),
            Some("C:/cfg/projects/repo/S1.jsonl")
        );

        // Delayed SubagentStop timestamped before SessionEnd revises the retained subagent turn too.
        let mut late_sub = ev("SubagentStop", "S1", Some("A1"));
        late_sub.agent_transcript_path =
            Some("C:/cfg/projects/repo/S1/subagents/agent-A1.jsonl".into());
        let sub_late = tracker.on_event(&late_sub, 2_500, &r);
        assert_eq!(
            sub_late,
            vec![TrackerSignal::Late {
                agent: key("S1", "A1"),
                started_ms: 1_500,
            }]
        );

        let sub_closed = tracker.closed_turn(&key("S1", "A1")).unwrap();
        assert_eq!(sub_closed.status, TurnEnd::Done);
        assert_eq!(sub_closed.ended_ms, Some(2_500));
        assert_eq!(
            sub_closed.transcript_path.as_deref(),
            Some("C:/cfg/projects/repo/S1/subagents/agent-A1.jsonl")
        );

        // StopFailure after SessionEnd revises status to Failed.
        tracker.on_event(&ev("UserPromptSubmit", "S2", None), 1_000, &r);
        tracker.on_event(&ev("SessionEnd", "S2", None), 3_000, &r);
        assert_eq!(
            tracker.on_event(&ev("StopFailure", "S2", None), 3_200, &r),
            vec![TrackerSignal::Late {
                agent: key("S2", ""),
                started_ms: 1_000,
            }]
        );
        let failed = tracker.closed_turn(&key("S2", "")).unwrap();
        assert_eq!(failed.status, TurnEnd::Failed);
        assert_eq!(failed.ended_ms, Some(3_200));

        // Expired terminal correction (>= 60 s after SessionEnd) is ignored.
        tracker.on_event(&ev("UserPromptSubmit", "S3", None), 1_000, &r);
        tracker.on_event(&ev("SessionEnd", "S3", None), 3_000, &r);
        let mut expired_stop = ev("Stop", "S3", None);
        expired_stop.transcript_path = Some("C:/cfg/projects/repo/S3.jsonl".into());
        assert!(
            tracker
                .on_event(&expired_stop, 3_000 + 60_000, &r)
                .is_empty()
        );
        let s3_closed = tracker.closed_turn(&key("S3", "")).unwrap();
        assert_eq!(s3_closed.status, TurnEnd::Unclosed);
        assert_eq!(s3_closed.ended_ms, Some(3_000));
        assert_eq!(s3_closed.transcript_path, None);
    }

    #[test]
    fn out_of_order_tool_completions_across_multiple_retained_turns() {
        let mut tracker = Tracker::new();
        let r = repo(Some("C:/repo"));

        // Populate unrelated sessions with both retained closed turns and open turns.
        for i in 0..20 {
            let sid = format!("OTHER_{i}");
            tracker.on_event(&ev("UserPromptSubmit", &sid, None), 500, &r);
            tracker.on_event(
                &tool_ev(
                    "PreToolUse",
                    &sid,
                    None,
                    "Read",
                    &format!("o_closed_{i}"),
                    Some("C:/repo/x.ts"),
                    None,
                ),
                600,
                &r,
            );
            tracker.on_event(&ev("Stop", &sid, None), 700, &r);
            tracker.on_event(&ev("UserPromptSubmit", &sid, None), 800, &r);
            tracker.on_event(
                &tool_ev(
                    "PreToolUse",
                    &sid,
                    None,
                    "Read",
                    &format!("o_open_{i}"),
                    Some("C:/repo/y.ts"),
                    None,
                ),
                900,
                &r,
            );
        }

        // S1 Turn 1 (1_000..2_000) with two unclosed windows t1, t2.
        tracker.on_event(&ev("UserPromptSubmit", "S1", None), 1_000, &r);
        tracker.on_event(
            &tool_ev(
                "PreToolUse",
                "S1",
                None,
                "Edit",
                "t1",
                Some("C:/repo/one.ts"),
                None,
            ),
            1_100,
            &r,
        );
        tracker.on_event(
            &tool_ev(
                "PreToolUse",
                "S1",
                None,
                "Bash",
                "t2",
                None,
                Some("cargo test"),
            ),
            1_200,
            &r,
        );
        tracker.on_event(&ev("Stop", "S1", None), 2_000, &r);

        // S1 Turn 2 (3_000..4_000) with unclosed window t3.
        tracker.on_event(&ev("UserPromptSubmit", "S1", None), 3_000, &r);
        tracker.on_event(
            &tool_ev(
                "PreToolUse",
                "S1",
                None,
                "Write",
                "t3",
                Some("C:/repo/two.ts"),
                None,
            ),
            3_100,
            &r,
        );
        tracker.on_event(&ev("Stop", "S1", None), 4_000, &r);

        // S1 Turn 3 (5_000..open) with window t4.
        tracker.on_event(&ev("UserPromptSubmit", "S1", None), 5_000, &r);
        tracker.on_event(
            &tool_ev(
                "PreToolUse",
                "S1",
                None,
                "Read",
                "t4",
                Some("C:/repo/three.ts"),
                None,
            ),
            5_100,
            &r,
        );

        // Delayed PreToolUse timestamped inside Turn 2 attaches to Turn 2, not open Turn 3.
        let late_pre = tracker.on_event(
            &tool_ev(
                "PreToolUse",
                "S1",
                None,
                "Edit",
                "t5",
                Some("C:/repo/four.ts"),
                None,
            ),
            3_200,
            &r,
        );
        assert_eq!(
            late_pre,
            vec![TrackerSignal::Late {
                agent: key("S1", ""),
                started_ms: 3_000,
            }]
        );

        // Out-of-order completions across Turn 2, Turn 1, and open Turn 3.
        assert_eq!(
            tracker.on_event(
                &tool_ev("PostToolUse", "S1", None, "Write", "t3", None, None),
                5_200,
                &r
            ),
            vec![
                TrackerSignal::Late {
                    agent: key("S1", ""),
                    started_ms: 3_000,
                },
                TrackerSignal::EditDone {
                    agent: key("S1", ""),
                    started_ms: 3_000,
                    root: "C:/repo".into(),
                    post_ms: 5_200,
                    edit: None,
                },
            ]
        );
        assert_eq!(
            tracker.on_event(
                &tool_ev("PostToolUse", "S1", None, "Edit", "t5", None, None),
                5_250,
                &r
            ),
            vec![
                TrackerSignal::Late {
                    agent: key("S1", ""),
                    started_ms: 3_000,
                },
                TrackerSignal::EditDone {
                    agent: key("S1", ""),
                    started_ms: 3_000,
                    root: "C:/repo".into(),
                    post_ms: 5_250,
                    edit: None,
                },
            ]
        );
        assert_eq!(
            tracker.on_event(
                &tool_ev("PostToolUseFailure", "S1", None, "Bash", "t2", None, None),
                5_300,
                &r
            ),
            vec![
                TrackerSignal::Late {
                    agent: key("S1", ""),
                    started_ms: 1_000,
                },
                TrackerSignal::CommandDone {
                    agent: key("S1", ""),
                    started_ms: 1_000,
                    root: "C:/repo".into(),
                    post_ms: 5_300,
                },
            ]
        );
        assert_eq!(
            tracker.on_event(
                &tool_ev("PostToolUse", "S1", None, "Edit", "t1", None, None),
                5_400,
                &r
            ),
            vec![
                TrackerSignal::Late {
                    agent: key("S1", ""),
                    started_ms: 1_000,
                },
                TrackerSignal::EditDone {
                    agent: key("S1", ""),
                    started_ms: 1_000,
                    root: "C:/repo".into(),
                    post_ms: 5_400,
                    edit: None,
                },
            ]
        );
        assert!(
            tracker
                .on_event(
                    &tool_ev("PostToolUse", "S1", None, "Read", "t4", None, None),
                    5_500,
                    &r
                )
                .is_empty()
        );

        let open_turn3 = tracker.open_turn(&key("S1", "")).unwrap();
        assert_eq!(open_turn3.windows.len(), 1);
        assert_eq!(open_turn3.windows[0].tool_use_id, "t4");
        assert_eq!(open_turn3.windows[0].post_ms, Some(5_500));

        let closed_turn2 = tracker.closed_turn(&key("S1", "")).unwrap();
        assert_eq!(closed_turn2.started_ms, 3_000);
        assert_eq!(closed_turn2.windows.len(), 2);
        assert_eq!(closed_turn2.windows[0].post_ms, Some(5_200));
        assert_eq!(closed_turn2.windows[1].post_ms, Some(5_250));

        // SessionEnd closes S1's open Turn 3 without affecting OTHER_* sessions.
        let end_sigs = tracker.on_event(&ev("SessionEnd", "S1", None), 6_000, &r);
        assert_eq!(end_sigs, vec![TrackerSignal::TurnClosed(key("S1", ""))]);
        assert!(tracker.open_turn(&key("S1", "")).is_none());
        assert!(tracker.open_turn(&key("OTHER_0", "")).is_some());

        // Turn 1 expires at 2_000 + 60_000 while Turn 2 (4_000) and Turn 3 (6_000) remain.
        // Note: OTHER_* turns closed at 700 also expire here; filter for S1 to verify Turn 1 fields.
        let expired = tracker.expire(2_000 + 60_000);
        let s1_expired: Vec<_> = expired
            .into_iter()
            .filter(|t| t.agent == key("S1", ""))
            .collect();
        assert_eq!(s1_expired.len(), 1);
        assert_eq!(s1_expired[0].started_ms, 1_000);
        assert_eq!(s1_expired[0].windows[0].tool_use_id, "t1");
        assert_eq!(s1_expired[0].windows[0].post_ms, Some(5_400));
        assert_eq!(s1_expired[0].windows[0].ok, Some(true));
        assert_eq!(s1_expired[0].windows[1].tool_use_id, "t2");
        assert_eq!(s1_expired[0].windows[1].post_ms, Some(5_300));
        assert_eq!(s1_expired[0].windows[1].ok, Some(false));

        // Unclosed window from an expired OTHER_* turn is cleaned from the index.
        assert!(
            tracker
                .on_event(
                    &tool_ev(
                        "PostToolUse",
                        "OTHER_0",
                        None,
                        "Read",
                        "o_closed_0",
                        None,
                        None
                    ),
                    2_000 + 60_001,
                    &r
                )
                .is_empty()
        );
    }

    #[test]
    fn turn_lookup_helpers_distinguish_multiple_closed_and_open_turns() {
        let mut tracker = Tracker::new();
        let r = repo(Some("C:/repo"));
        assert_eq!(tracker.min_retained_started_ms(), None);

        tracker.on_event(&ev("UserPromptSubmit", "S1", None), 1_000, &r);
        tracker.on_event(&ev("Stop", "S1", None), 2_000, &r);

        tracker.on_event(&ev("UserPromptSubmit", "S1", None), 3_000, &r);
        let mut sub_start = ev("SubagentStart", "S1", Some("A1"));
        sub_start.agent_type = Some("Explore".into());
        tracker.on_event(&sub_start, 3_200, &r);
        tracker.on_event(&ev("SubagentStop", "S1", Some("A1")), 3_800, &r);
        tracker.on_event(&ev("Stop", "S1", None), 4_000, &r);

        tracker.on_event(&ev("UserPromptSubmit", "S1", None), 5_000, &r);

        let k_main = key("S1", "");
        assert_eq!(
            tracker.turn(&k_main, 1_000).map(|t| t.ended_ms),
            Some(Some(2_000))
        );
        assert_eq!(
            tracker.closed_turn_at(&k_main, 1_000).map(|t| t.ended_ms),
            Some(Some(2_000))
        );
        assert_eq!(
            tracker.turn(&k_main, 3_000).map(|t| t.ended_ms),
            Some(Some(4_000))
        );
        assert!(tracker.closed_turn_at(&k_main, 5_000).is_none());
        assert_eq!(
            tracker.turn(&k_main, 5_000).map(|t| t.status),
            Some(TurnEnd::Open)
        );
        assert_eq!(
            tracker.open_session_turns("S1"),
            vec![(k_main.clone(), 5_000)]
        );
        assert_eq!(tracker.min_retained_started_ms(), Some(1_000));
        assert_eq!(
            tracker
                .parent_turn_for(&k_main, 3_200)
                .map(|t| t.started_ms),
            Some(3_000)
        );
    }

    #[test]
    fn powershell_counts_as_command() {
        assert_eq!(classify_tool("PowerShell"), ToolKind::Bash);

        let mut tracker = Tracker::new();
        let r = repo(Some("C:/repo"));
        tracker.on_event(&ev("UserPromptSubmit", "S1", None), 1_000, &r);
        tracker.on_event(
            &tool_ev(
                "PreToolUse",
                "S1",
                None,
                "PowerShell",
                "ps-1",
                None,
                Some("Get-ChildItem"),
            ),
            1_200,
            &r,
        );
        tracker.on_event(
            &tool_ev("PostToolUse", "S1", None, "PowerShell", "ps-1", None, None),
            1_500,
            &r,
        );
        tracker.on_event(&ev("Stop", "S1", None), 2_000, &r);

        let turn = tracker
            .closed_turn(&key("S1", ""))
            .expect("closed turn")
            .clone();
        let card = crate::cards::attribute::build_card(
            &crate::cards::attribute::BuildInput {
                turn,
                card_id: "card-ps".to_string(),
                rev: 1,
                session_root: Some("C:/repo".to_string()),
                recorded: true,
                versions: Vec::new(),
                results: Vec::new(),
                other_bash: Vec::new(),
                other_edits: Vec::new(),
                quotes: crate::cards::transcript::TranscriptRead {
                    quotes: BTreeMap::new(),
                    first_user_text: None,
                    complete: true,
                },
                gaps: Vec::new(),
                capture_state: None,
                store_error: false,
                tail_cut: false,
                user_home: None,
                parent_card_id: None,
            },
            &|_| crate::cards::store::ObjectRead::Missing,
            &|_| None,
        );
        assert_eq!(card.flow.len(), 1);
        assert_eq!(card.flow[0].kind, rocky_proto::cards::FlowKind::Cmd);
        assert_eq!(card.flow[0].text, "Get-ChildItem");
        assert!(card.flow[0].ok);
    }

    fn run_bash_pair(
        tracker: &mut Tracker,
        r: &RepoInfo,
        id: &str,
        pre: (u64, &str, Option<&str>, Option<&str>),
        post: (u64, &str, Option<&str>, Option<&str>),
    ) {
        let mut a = tool_ev("PreToolUse", "S1", None, "Bash", id, None, Some(pre.1));
        a.cwd = pre.2.map(str::to_owned);
        a.description = pre.3.map(str::to_owned);
        tracker.on_event(&a, pre.0, r);
        let mut b = tool_ev(post.1, "S1", None, "Bash", id, None, None);
        b.cwd = post.2.map(str::to_owned);
        b.description = post.3.map(str::to_owned);
        tracker.on_event(&b, post.0, r);
    }

    #[test]
    fn tool_window_tracks_pre_cwd_and_backfills_description_only() {
        let (mut tracker, r) = (Tracker::new(), repo(Some("C:/repo")));
        tracker.on_event(&ev("UserPromptSubmit", "S1", None), 1_000, &r);

        // b-1: Pre sets cwd, omits desc; PostFailure backfills desc without changing cwd.
        run_bash_pair(
            &mut tracker,
            &r,
            "b-1",
            (1_100, "npm test", Some("C:/repo/sub"), None),
            (
                1_400,
                "PostToolUseFailure",
                Some("C:/repo/other"),
                Some("Run tests"),
            ),
        );
        // b-2: Pre omits cwd, sets desc; Post neither fills cwd nor overwrites desc.
        run_bash_pair(
            &mut tracker,
            &r,
            "b-2",
            (1_500, "cargo test", None, Some("Original desc")),
            (
                1_800,
                "PostToolUse",
                Some("C:/repo/post-only"),
                Some("Later desc"),
            ),
        );

        let turn = tracker.open_turn(&key("S1", "")).expect("open turn");
        assert_eq!(turn.windows.len(), 2);
        assert_eq!(turn.windows[0].cwd.as_deref(), Some("C:/repo/sub"));
        assert_eq!(turn.windows[0].description.as_deref(), Some("Run tests"));
        assert_eq!(turn.windows[1].cwd, None);
        assert_eq!(
            turn.windows[1].description.as_deref(),
            Some("Original desc")
        );
    }

    #[test]
    fn late_native_key_skips_the_probe_and_keeps_the_harness_card() {
        let mut tracker = Tracker::new();
        let r = repo(Some("/repo"));
        let agent = key("s", "");

        tracker.on_event(&ev("UserPromptSubmit", "s", None), 1_000, &r);
        tracker.on_event(
            &tool_ev(
                "PreToolUse",
                "s",
                None,
                "Edit",
                "e1",
                Some("/repo/sample.txt"),
                None,
            ),
            1_100,
            &r,
        );
        let sigs = tracker.on_event(
            &tool_ev(
                "PostToolUse",
                "s",
                None,
                "Edit",
                "e1",
                Some("/repo/sample.txt"),
                None,
            ),
            1_200,
            &r,
        );
        assert_eq!(
            sigs,
            vec![TrackerSignal::EditDone {
                agent: agent.clone(),
                started_ms: 1_000,
                root: "/repo".into(),
                post_ms: 1_200,
                edit: None,
            }],
            "a turn with no stable card identity skips the probe"
        );
        let open = tracker.open_turn(&agent).unwrap();
        assert!(
            open.card_id.is_none(),
            "a read-only probe must not reserve the timestamp fallback"
        );
        let tid = open.tracking_id;

        let mut keyed = tool_ev("PreToolUse", "s", None, "Read", "r1", None, None);
        keyed.turn_id = Some("native-1".into());
        tracker.on_event(&keyed, 1_250, &r);
        assert_eq!(
            tracker.turn_by_id_mut(tid).unwrap().assign_card_id(),
            crate::cards::harness_card_id("s", "", "native-1"),
            "the late native key names the card the probe never touched"
        );
    }

    #[test]
    fn reserved_fallback_card_id_stays_on_the_probe_note() {
        let mut tracker = Tracker::new();
        let r = repo(Some("/repo"));
        let agent = key("s", "");

        tracker.on_event(&ev("UserPromptSubmit", "s", None), 1_000, &r);
        let tid = tracker.open_turn(&agent).unwrap().tracking_id;
        let fallback = tracker
            .turn_by_id_mut(tid)
            .unwrap()
            .assign_card_id()
            .to_owned();

        tracker.on_event(
            &tool_ev(
                "PreToolUse",
                "s",
                None,
                "Edit",
                "e1",
                Some("/repo/sample.txt"),
                None,
            ),
            1_100,
            &r,
        );
        let sigs = tracker.on_event(
            &tool_ev(
                "PostToolUse",
                "s",
                None,
                "Edit",
                "e1",
                Some("/repo/sample.txt"),
                None,
            ),
            1_200,
            &r,
        );
        let [
            TrackerSignal::EditDone {
                edit: Some(seen), ..
            },
        ] = sigs.as_slice()
        else {
            panic!("expected the probe edit, got {sigs:?}");
        };
        assert_eq!(seen.card_id, fallback, "the reserved identity is the card");
        assert_eq!(seen.agent, agent);
        assert_eq!(seen.root, "/repo");
        assert_eq!(seen.pre_ms, 1_100);
        assert_eq!(seen.post_ms, 1_200);
        assert_eq!(seen.file_rel, "sample.txt");

        let mut keyed = tool_ev("PreToolUse", "s", None, "Read", "r1", None, None);
        keyed.turn_id = Some("native-1".into());
        tracker.on_event(&keyed, 1_250, &r);
        assert_eq!(
            tracker.turn_by_id_mut(tid).unwrap().assign_card_id(),
            fallback,
            "a later native key cannot rename the reserved card"
        );
    }

    #[test]
    fn late_edit_on_a_closed_turn_keeps_the_flush_but_not_the_probe_edit() {
        let mut tracker = Tracker::new();
        let r = repo(Some("C:/repo"));
        let agent = key("s", "");

        let mut prompt = ev("UserPromptSubmit", "s", None);
        prompt.turn_id = Some("turn-1".into());
        tracker.on_event(&prompt, 1_000, &r);
        let mut pre = tool_ev(
            "PreToolUse",
            "s",
            None,
            "Edit",
            "e1",
            Some("C:/repo/a.ts"),
            None,
        );
        pre.turn_id = Some("turn-1".into());
        tracker.on_event(&pre, 1_100, &r);
        tracker.on_event(&ev("Stop", "s", None), 1_200, &r);
        assert!(tracker.open_turn(&agent).is_none(), "the turn is closed");

        let mut late = pre.clone();
        late.hook_event_name = "PostToolUse".into();
        let sigs = tracker.on_event(&late, 1_300, &r);

        assert!(sigs.contains(&TrackerSignal::Late {
            agent: agent.clone(),
            started_ms: 1_000,
        }));
        assert!(
            sigs.contains(&TrackerSignal::EditDone {
                agent,
                started_ms: 1_000,
                root: "C:/repo".into(),
                post_ms: 1_300,
                edit: None,
            }),
            "a closed turn still flushes capture but offers no live candidate: {sigs:?}"
        );
        assert_eq!(
            tracker.closed_turn(&key("s", "")).unwrap().windows[0].post_ms,
            Some(1_300)
        );
    }
}
