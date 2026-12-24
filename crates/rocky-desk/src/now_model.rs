//! Active timeline fetch scheduling and shared tool-label and path helpers for the desk.
use std::collections::{BTreeMap, BTreeSet};

use rocky_proto::cards::{PromptOrigin, parse_prompt_envelope};
use rocky_proto::pipe::{
    AgentKey, AgentStatus, ServerMsg, Status, StatusOp, TimelineEntry, TimelineKind,
};

use crate::atlas_model::{ProjectId, constellation::step_label};
use crate::cards_model::{
    ActivityId, ActivitySummary, prompt_display, prompt_title, sanitize_single_line,
    workspace_project,
};
use crate::i18n::{UiLang, workspace_text};
use crate::view::{Model, is_active_status};

/// Title shown for the agent's live turn.
pub(crate) fn session_title(agent: &AgentStatus, lang: UiLang) -> String {
    prompt_title(agent.prompt.as_ref().map_or("", |p| p.text.as_str()), lang)
}

pub(crate) struct LiveDetail {
    pub summary: ActivitySummary,
    pub harness: Option<String>,
    pub grace: Option<GraceState>,
    /// Wrapper-stripped prompt body, task body, origin, and removed wrappers,
    /// mirroring `DetailView` for the collapsible "What was asked" section.
    pub prompt_clean: String,
    pub prompt_task: String,
    pub prompt_origin: PromptOrigin,
    pub prompt_wrappers: Vec<String>,
    pub prompt_raw: String,
    pub prompt_expanded: bool,
    pub wrappers_expanded: bool,
    pub status_note: Option<String>,
    pub steps: Option<Vec<(u64, String)>>,
}

impl LiveDetail {
    pub(crate) fn timeline_notice(&self, lang: UiLang) -> Option<&'static str> {
        match &self.steps {
            None if self.grace.is_some() => Some(workspace_text(
                lang,
                "Timeline unavailable",
                "Linimasa tidak tersedia",
            )),
            None => Some(workspace_text(
                lang,
                "Loading timeline…",
                "Memuat linimasa…",
            )),
            Some(steps) if steps.is_empty() => Some(workspace_text(
                lang,
                "No steps recorded",
                "Langkah tidak tercatat",
            )),
            Some(_) => None,
        }
    }
}

fn live_detail(
    agent: &AgentStatus,
    timeline: Option<&[TimelineEntry]>,
    lang: UiLang,
    grace: Option<GraceState>,
    prompt_expanded: bool,
    wrappers_expanded: bool,
) -> LiveDetail {
    let prompt = agent.prompt.as_ref().map_or("", |p| p.text.as_str());
    let steps = timeline.map(|entries| {
        let start = entries
            .iter()
            .rposition(|e| {
                matches!(
                    e.kind,
                    TimelineKind::TurnStart | TimelineKind::SubagentStart
                )
            })
            .unwrap_or(0);
        let mut steps: Vec<_> = entries[start..]
            .iter()
            .rev()
            .filter(|e| matches!(e.kind, TimelineKind::Tool | TimelineKind::NeedsYou))
            .take(12)
            .map(|e| (e.ms, step_label(e, agent.repo.root.as_deref(), None)))
            .collect();
        steps.reverse();
        steps
    });
    let display_prompt = prompt_display(prompt, lang).0;
    let parsed = parse_prompt_envelope(prompt);
    let prompt_clean = if parsed.clean_body.trim().is_empty() {
        display_prompt.clone()
    } else if matches!(parsed.origin, PromptOrigin::SlashCommand { .. }) {
        sanitize_single_line(&parsed.clean_body).trim().to_string()
    } else {
        parsed.clean_body.clone()
    };
    let prompt_task = if parsed.task_body.trim().is_empty() {
        prompt_clean.clone()
    } else {
        parsed.task_body.clone()
    };
    LiveDetail {
        summary: ActivitySummary::agent(agent, lang),
        harness: agent.harness.clone(),
        grace,
        prompt_clean,
        prompt_task,
        prompt_origin: parsed.origin,
        prompt_wrappers: parsed.stripped_wrappers,
        prompt_raw: prompt.to_string(),
        prompt_expanded,
        wrappers_expanded,
        status_note: agent
            .summary
            .as_deref()
            .map(sanitize_single_line)
            .filter(|note| !note.trim().is_empty()),
        steps,
    }
}

pub const DEAD_HARNESS_LINGER_MS: u64 = 12_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GraceState {
    JustFinished,
    Stopped,
    Offline,
}

#[derive(Debug)]
pub struct SessionLinger {
    duration_ms: u64,
    capture_prompts: bool,
    capture_tool_text: bool,
    tool_text_off_request_id: u64,
    entries: BTreeMap<AgentKey, GraceEntry>,
    revision: u64,
}

#[derive(Debug, Clone)]
pub(crate) struct GraceEntry {
    pub agent: AgentStatus,
    pub state: GraceState,
    pub finished_ms: Option<u64>,
    until: u64,
    tool_text_scrubbed: bool,
}

impl GraceEntry {
    fn same_turn(&self, other: &Self) -> bool {
        self.until == other.until
            && self.finished_ms == other.finished_ms
            && self.agent.last_event_ms == other.agent.last_event_ms
    }

    fn timeline_at_finish(
        &self,
        entries: &[TimelineEntry],
        cached: &[TimelineEntry],
    ) -> Option<Vec<TimelineEntry>> {
        let end = self.finished_ms.unwrap_or_else(|| {
            let cached_end = cached.iter().map(|entry| entry.ms).max().unwrap_or(0);
            self.agent.last_event_ms.max(cached_end)
        });
        let mut timeline = Vec::new();
        for entry in entries.iter().filter(|entry| entry.ms <= end) {
            timeline.push(entry.clone());
            // A later turn can start in the same millisecond as this finish.
            if self.finished_ms == Some(entry.ms)
                && matches!(
                    entry.kind,
                    TimelineKind::TurnDone
                        | TimelineKind::TurnFailed
                        | TimelineKind::SubagentStop
                        | TimelineKind::SessionEnd
                )
            {
                break;
            }
        }
        (!timeline.is_empty() || entries.is_empty()).then_some(timeline)
    }

    fn scrub_tool_text(&mut self) -> bool {
        let mut changed = !self.tool_text_scrubbed;
        self.tool_text_scrubbed = true;
        if let Some(action) = &mut self.agent.action
            && action.command.take().is_some()
        {
            changed = true;
        }
        if !self.agent.key.agent_id.is_empty() && self.agent.description.take().is_some() {
            changed = true;
        }
        changed
    }
}

pub(crate) struct LiveSelection {
    project: ProjectId,
    key: AgentKey,
    grace: Option<SelectedGrace>,
    /// "What was asked" disclosure state for the live inspector (collapsed
    /// by default, mirroring saved-card detail).
    prompt_expanded: bool,
    wrappers_expanded: bool,
}

struct SelectedGrace {
    entry: GraceEntry,
    timeline: Option<Vec<TimelineEntry>>,
}

fn scrub_timeline(entries: &mut [TimelineEntry]) -> bool {
    let mut changed = false;
    for entry in entries {
        if entry.text.take().is_some() {
            changed = true;
        }
    }
    changed
}

impl LiveSelection {
    pub(crate) fn new(project: ProjectId, key: AgentKey) -> Self {
        Self {
            project,
            key,
            grace: None,
            prompt_expanded: false,
            wrappers_expanded: false,
        }
    }

    /// Flips the full-prompt disclosure for this live selection.
    pub(crate) fn toggle_prompt(&mut self) {
        self.prompt_expanded = !self.prompt_expanded;
        if !self.prompt_expanded {
            self.wrappers_expanded = false;
        }
    }

    /// Flips the wrapper-context disclosure for this live selection.
    pub(crate) fn toggle_wrappers(&mut self) {
        self.wrappers_expanded = !self.wrappers_expanded;
    }

    /// Pin the selected turn before the model changes, and accept replies while it is current.
    /// Returns whether the pinned grace state changed.
    pub(crate) fn track_grace(
        &mut self,
        linger: &SessionLinger,
        model: &Model,
        now_ms: u64,
        msg: Option<&ServerMsg>,
    ) -> bool {
        let mut changed = false;
        let entry = self.list_grace(linger, now_ms);
        if let Some(grace) = &mut self.grace {
            if !linger.capture_tool_text {
                changed |= grace.entry.scrub_tool_text();
                if model.settings().is_none_or(|settings| settings.tool_text)
                    && let Some(timeline) = &mut grace.timeline
                {
                    changed |= scrub_timeline(timeline);
                }
            }
            let current = entry.filter(|entry| entry.same_turn(&grace.entry));
            if (!linger.capture_prompts
                || current.is_some_and(|entry| entry.agent.prompt.is_none()))
                && grace.entry.agent.prompt.is_some()
            {
                grace.entry.agent.prompt = None;
                changed = true;
            }
            // An empty reply may come from a daemon that has already dropped the agent.
            if current.is_some()
                && let Some(ServerMsg::Timeline { id, key, entries }) = msg
                && *key == self.key
                && model.accepts_timeline(key)
                && let Some(mut timeline) = grace
                    .entry
                    .timeline_at_finish(entries, grace.timeline.as_deref().unwrap_or_default())
                && (!timeline.is_empty() || grace.timeline.as_ref().is_none_or(Vec::is_empty))
            {
                // Only a request sent after the off broadcast is known to return scrubbed text.
                if grace.entry.tool_text_scrubbed
                    && (linger.capture_tool_text || *id <= linger.tool_text_off_request_id)
                {
                    scrub_timeline(&mut timeline);
                }
                if grace.timeline.as_ref() != Some(&timeline) {
                    grace.timeline = Some(timeline);
                    changed = true;
                }
            }
        } else if let Some(entry) = entry {
            let mut timeline = model
                .agents()
                .get(&self.key)
                .filter(|a| workspace_project(a) == self.project)
                .and_then(|_| model.timeline(&self.key))
                .and_then(|timeline| entry.timeline_at_finish(timeline, timeline));
            if entry.tool_text_scrubbed
                && let Some(timeline) = &mut timeline
            {
                scrub_timeline(timeline);
            }
            self.grace = Some(SelectedGrace {
                entry: entry.clone(),
                timeline,
            });
            changed = true;
        }
        changed
    }

    fn list_grace<'a>(&self, linger: &'a SessionLinger, now_ms: u64) -> Option<&'a GraceEntry> {
        linger
            .entry(&self.key, now_ms)
            .filter(|entry| workspace_project(&entry.agent) == self.project)
    }

    pub(crate) fn grace(&self) -> Option<&GraceEntry> {
        self.grace.as_ref().map(|grace| &grace.entry)
    }

    pub(crate) fn activity_id(&self, linger: &SessionLinger, now_ms: u64) -> Option<ActivityId> {
        if let Some(grace) = self.grace()
            && !self
                .list_grace(linger, now_ms)
                .is_some_and(|entry| entry.same_turn(grace))
        {
            return None;
        }
        Some(ActivityId::Live(self.project.clone(), self.key.clone()))
    }

    fn agent<'a>(&'a self, model: &'a Model, now_ms: u64) -> Option<&'a AgentStatus> {
        if let Some(grace) = self.grace() {
            return (now_ms < grace.until).then_some(&grace.agent);
        }
        model.agents().get(&self.key).filter(|agent| {
            is_active_status(agent.status) && workspace_project(agent) == self.project
        })
    }

    pub(crate) fn is_visible(&self, model: &Model, now_ms: u64) -> bool {
        self.agent(model, now_ms).is_some()
    }

    pub(crate) fn detail(&self, model: &Model, lang: UiLang, now_ms: u64) -> Option<LiveDetail> {
        let agent = self.agent(model, now_ms)?;
        let (timeline, grace) = match &self.grace {
            Some(grace) => (grace.timeline.as_deref(), Some(grace.entry.state)),
            None => (model.timeline(&self.key), None),
        };
        Some(live_detail(
            agent,
            timeline,
            lang,
            grace,
            self.prompt_expanded,
            self.wrappers_expanded,
        ))
    }
}

impl Default for SessionLinger {
    fn default() -> Self {
        Self::new(DEAD_HARNESS_LINGER_MS)
    }
}

impl SessionLinger {
    pub fn new(duration_ms: u64) -> Self {
        Self {
            duration_ms,
            capture_prompts: true,
            capture_tool_text: true,
            tool_text_off_request_id: 0,
            entries: BTreeMap::new(),
            revision: 0,
        }
    }

    /// Monotonic counter incremented whenever linger entries are inserted, removed, or expired.
    pub(crate) fn revision(&self) -> u64 {
        self.revision
    }

    /// Earliest linger expiry strictly after `now_ms`, if any entry is still live.
    pub(crate) fn next_expiry_after(&self, now_ms: u64) -> Option<u64> {
        self.entries
            .values()
            .map(|entry| entry.until)
            .filter(|&until| until > now_ms)
            .min()
    }

    /// Observe the transition before the live model replaces or drops the row.
    pub fn observe(
        &mut self,
        msg: &ServerMsg,
        previous: &BTreeMap<AgentKey, AgentStatus>,
        now_ms: u64,
    ) {
        self.observe_inbox(msg, previous, now_ms, 0);
    }

    pub(crate) fn observe_inbox(
        &mut self,
        msg: &ServerMsg,
        previous: &BTreeMap<AgentKey, AgentStatus>,
        now_ms: u64,
        last_request_id: u64,
    ) {
        if let ServerMsg::Snapshot { settings, .. } | ServerMsg::Settings { settings } = msg {
            self.capture_prompts = settings.cards;
            if self.capture_tool_text && !settings.tool_text {
                self.tool_text_off_request_id = last_request_id;
            }
            self.capture_tool_text = settings.tool_text;
            if !settings.cards || !settings.tool_text {
                for entry in self.entries.values_mut() {
                    if !settings.cards {
                        entry.agent.prompt = None;
                    }
                    if !settings.tool_text {
                        entry.scrub_tool_text();
                    }
                }
            }
        }
        let active = |agent: &AgentStatus| {
            previous.get(&agent.key).filter(|old| {
                is_active_status(old.status) && workspace_project(old) == workspace_project(agent)
            })
        };
        match msg {
            ServerMsg::Status {
                op: StatusOp::Upsert,
                agent,
            } => {
                self.upsert(agent, active(agent), now_ms);
            }
            ServerMsg::Status {
                op: StatusOp::Remove,
                agent,
            } => {
                let old = active(agent).or_else(|| {
                    (!previous.contains_key(&agent.key) && is_active_status(agent.status))
                        .then_some(agent)
                });
                if let Some(old) = old
                    && !self.entries.contains_key(&agent.key)
                {
                    self.insert(old, GraceState::Offline, None, now_ms);
                }
                self.clear_prompt_if_missing(agent);
            }
            ServerMsg::Snapshot { agents, .. } => {
                let keys: BTreeSet<_> = agents.iter().map(|a| &a.key).collect();
                for old in previous.values().filter(|a| is_active_status(a.status)) {
                    if !keys.contains(&old.key) {
                        self.insert(old, GraceState::Offline, None, now_ms);
                    }
                }
                for agent in agents {
                    self.upsert(agent, active(agent), now_ms);
                }
            }
            _ => {}
        }
    }

    fn upsert(&mut self, agent: &AgentStatus, old: Option<&AgentStatus>, now_ms: u64) {
        if is_active_status(agent.status) {
            if self.entries.remove(&agent.key).is_some() {
                self.revision = self.revision.wrapping_add(1);
            }
        } else if let Some(old) = old {
            let state = if agent.status == Status::Idle {
                GraceState::Stopped
            } else {
                GraceState::JustFinished
            };
            self.insert(old, state, Some(agent.last_event_ms), now_ms);
        }
        self.clear_prompt_if_missing(agent);
    }

    fn clear_prompt_if_missing(&mut self, agent: &AgentStatus) {
        if agent.prompt.is_none()
            && let Some(entry) = self.entries.get_mut(&agent.key)
            && workspace_project(&entry.agent) == workspace_project(agent)
        {
            entry.agent.prompt = None;
        }
    }

    fn insert(
        &mut self,
        agent: &AgentStatus,
        state: GraceState,
        finished_ms: Option<u64>,
        now_ms: u64,
    ) {
        let mut agent = agent.clone();
        if !self.capture_prompts {
            agent.prompt = None;
        }
        let mut entry = GraceEntry {
            agent,
            state,
            finished_ms,
            until: now_ms.saturating_add(self.duration_ms),
            tool_text_scrubbed: false,
        };
        if !self.capture_tool_text {
            entry.scrub_tool_text();
        }
        self.entries.insert(entry.agent.key.clone(), entry);
        self.revision = self.revision.wrapping_add(1);
    }

    pub fn expire(&mut self, now_ms: u64) -> bool {
        let before = self.entries.len();
        self.entries.retain(|_, entry| now_ms < entry.until);
        let expired = self.entries.len() != before;
        if expired {
            self.revision = self.revision.wrapping_add(1);
        }
        expired
    }

    pub fn get(&self, key: &AgentKey, now_ms: u64) -> Option<(&AgentStatus, GraceState)> {
        self.entry(key, now_ms)
            .map(|entry| (&entry.agent, entry.state))
    }

    pub(crate) fn entry(&self, key: &AgentKey, now_ms: u64) -> Option<&GraceEntry> {
        self.entries.get(key).filter(|entry| now_ms < entry.until)
    }

    pub fn visible(&self, now_ms: u64) -> impl Iterator<Item = (&AgentStatus, GraceState)> {
        self.visible_entries(now_ms)
            .map(|entry| (&entry.agent, entry.state))
    }

    pub(crate) fn visible_entries(&self, now_ms: u64) -> impl Iterator<Item = &GraceEntry> {
        self.entries
            .values()
            .filter(move |entry| now_ms < entry.until)
    }
}

/// Minimum interval between timeline fetches for the same active agent key.
pub const TIMELINE_DEBOUNCE_MS: u64 = 500;

/// Tracks per-key active state, 500 ms request cooldowns, and deferred trailing refreshes.
#[derive(Debug, Default)]
pub struct TimelineFetch {
    active: BTreeSet<AgentKey>,
    last_sent: BTreeMap<AgentKey, u64>,
    pending: BTreeSet<AgentKey>,
}

impl TimelineFetch {
    /// Creates an empty timeline request scheduler.
    pub fn new() -> Self {
        Self::default()
    }

    /// Clears active tracking, cooldowns, and pending refreshes (used on pipe disconnect).
    pub fn reset(&mut self) {
        self.active.clear();
        self.last_sent.clear();
        self.pending.clear();
    }

    /// Inspects an incoming daemon message after `model.apply` and returns due timeline keys.
    pub fn on_msg(
        &mut self,
        msg: &ServerMsg,
        active_keys: &BTreeSet<AgentKey>,
        now_ms: u64,
    ) -> Vec<AgentKey> {
        self.prune_inactive(active_keys, now_ms);
        match msg {
            ServerMsg::Snapshot { .. } => {
                self.active = active_keys.clone();
                let mut due = Vec::new();
                for key in active_keys {
                    if self.request_or_defer(key, now_ms) {
                        due.push(key.clone());
                    }
                }
                due
            }
            ServerMsg::Status { op, agent } => {
                let prev_active = std::mem::replace(&mut self.active, active_keys.clone());
                let mut due = Vec::new();
                for key in active_keys {
                    if !prev_active.contains(key) && self.request_or_defer(key, now_ms) {
                        due.push(key.clone());
                    }
                }
                if *op == StatusOp::Upsert
                    && active_keys.contains(&agent.key)
                    && prev_active.contains(&agent.key)
                    && !due.contains(&agent.key)
                    && self.request_or_defer(&agent.key, now_ms)
                {
                    due.push(agent.key.clone());
                }
                due
            }
            _ => Vec::new(),
        }
    }

    /// Asks for a newly wanted key's timeline, enforcing the 500 ms cooldown for
    /// active keys: a key inside its cooldown is queued for [`Self::poll`] and
    /// returns `false`. Keys outside `active_keys` bypass the scheduler.
    pub fn on_wanted(
        &mut self,
        key: &AgentKey,
        active_keys: &BTreeSet<AgentKey>,
        now_ms: u64,
    ) -> bool {
        self.prune_inactive(active_keys, now_ms);
        if active_keys.contains(key) {
            self.active.insert(key.clone());
            self.request_or_defer(key, now_ms)
        } else {
            true
        }
    }

    /// Flushes any deferred keys whose 500 ms cooldown has elapsed by `now_ms`.
    pub fn poll(&mut self, active_keys: &BTreeSet<AgentKey>, now_ms: u64) -> Vec<AgentKey> {
        self.prune_inactive(active_keys, now_ms);
        let ready: Vec<AgentKey> = self
            .pending
            .iter()
            .filter(|k| self.cooldown_ready(k, now_ms))
            .cloned()
            .collect();
        for key in &ready {
            self.pending.remove(key);
            self.last_sent.insert(key.clone(), now_ms);
        }
        ready
    }

    fn prune_inactive(&mut self, active_keys: &BTreeSet<AgentKey>, now_ms: u64) {
        self.active.retain(|k| active_keys.contains(k));
        self.pending.retain(|k| active_keys.contains(k));
        self.last_sent.retain(|k, &mut last| {
            active_keys.contains(k) || now_ms.saturating_sub(last) < TIMELINE_DEBOUNCE_MS
        });
    }

    fn cooldown_ready(&self, key: &AgentKey, now_ms: u64) -> bool {
        self.last_sent
            .get(key)
            .is_none_or(|&last| now_ms.saturating_sub(last) >= TIMELINE_DEBOUNCE_MS)
    }

    fn request_or_defer(&mut self, key: &AgentKey, now_ms: u64) -> bool {
        if self.cooldown_ready(key, now_ms) {
            self.pending.remove(key);
            self.last_sent.insert(key.clone(), now_ms);
            true
        } else {
            self.pending.insert(key.clone());
            false
        }
    }
}

/// Maps a tool name to its short display label (at most 9 chars).
pub(crate) fn tool_label(tool_name: &str) -> String {
    let clean = sanitize_single_line(tool_name);
    let trimmed = clean.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let lower = trimmed.to_lowercase();
    if lower == "bash" || lower == "powershell" || lower.contains("shell") {
        return "cmd".to_string();
    }
    match lower.as_str() {
        "edit" | "write" | "multiedit" | "notebookedit" => "edit".to_string(),
        "read" => "read".to_string(),
        "grep" | "glob" => "find".to_string(),
        "webfetch" | "websearch" => "web".to_string(),
        "task" | "agent" => "agent".to_string(),
        _ => {
            let mut chars = lower.chars();
            let head: String = chars.by_ref().take(8).collect();
            if chars.next().is_some() {
                format!("{head}\u{2026}")
            } else {
                lower
            }
        }
    }
}

/// Shortens a step path relative to `root`, or `~/` under `home`, using `/` separators.
pub(crate) fn short_path(path: &str, root: Option<&str>, home: Option<&str>) -> String {
    let norm_path = normalize_path(path);
    let norm_root = root.map(normalize_path).filter(|b| !b.is_empty());
    let norm_home = home.map(normalize_path).filter(|b| !b.is_empty());
    if norm_root.as_deref().is_some_and(|r| path_eq(&norm_path, r))
        || norm_home.as_deref().is_some_and(|h| path_eq(&norm_path, h))
    {
        return path.to_string();
    }
    if let Some(rel) = norm_root
        .as_deref()
        .and_then(|r| strip_path_prefix(&norm_path, r))
    {
        return rel;
    }
    if let Some(rel) = norm_home
        .as_deref()
        .and_then(|h| strip_path_prefix(&norm_path, h))
    {
        return format!("~/{rel}");
    }
    path.to_string()
}

fn normalize_path(raw: &str) -> String {
    let replaced = raw.replace('\\', "/");
    let unprefixed = if let Some(rest) = replaced
        .strip_prefix("//?/UNC/")
        .or_else(|| replaced.strip_prefix("//?/unc/"))
    {
        format!("//{rest}")
    } else if let Some(rest) = replaced.strip_prefix("//?/") {
        rest.to_string()
    } else {
        replaced
    };
    let trimmed = unprefixed.trim_end_matches('/');
    if trimmed.is_empty() && !unprefixed.is_empty() {
        "/".to_string()
    } else {
        trimmed.to_string()
    }
}

fn strip_path_prefix(norm_path: &str, norm_base: &str) -> Option<String> {
    if norm_base.is_empty() || norm_base == "/" {
        return None;
    }
    let path_segs: Vec<&str> = norm_path.split('/').collect();
    let base_segs: Vec<&str> = norm_base.split('/').collect();
    if path_segs.len() <= base_segs.len() {
        return None;
    }
    let matches_base = path_segs
        .iter()
        .zip(base_segs.iter())
        .all(|(p, b)| path_eq(p, b));
    if !matches_base {
        return None;
    }
    let rel: Vec<&str> = path_segs[base_segs.len()..]
        .iter()
        .copied()
        .filter(|s| !s.is_empty())
        .collect();
    if rel.is_empty() {
        None
    } else {
        Some(rel.join("/"))
    }
}

fn path_eq(a: &str, b: &str) -> bool {
    if cfg!(windows) {
        a.to_lowercase() == b.to_lowercase()
    } else {
        a == b
    }
}

#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_timeline;
