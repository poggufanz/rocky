//! Active timeline fetch scheduling and shared tool-label and path helpers for the desk.
use std::collections::{BTreeMap, BTreeSet};

use rocky_proto::pipe::{
    AgentKey, AgentStatus, ServerMsg, Status, StatusOp, TimelineEntry, TimelineKind,
};

use crate::atlas_model::constellation::step_label;
use crate::cards_model::{
    ActivitySummary, prompt_display, prompt_title, sanitize_single_line, workspace_project,
};
use crate::i18n::UiLang;
use crate::view::is_active_status;

/// Title shown for the agent's live turn.
pub(crate) fn session_title(agent: &AgentStatus, lang: UiLang) -> String {
    prompt_title(agent.prompt.as_ref().map_or("", |p| p.text.as_str()), lang)
}

pub(crate) struct LiveDetail {
    pub summary: ActivitySummary,
    pub harness: Option<String>,
    pub grace: Option<GraceState>,
    pub prompt: String,
    pub status_note: Option<String>,
    pub steps: Vec<(u64, String)>,
}

pub(crate) fn live_detail(
    agent: &AgentStatus,
    timeline: &[TimelineEntry],
    lang: UiLang,
    grace: Option<GraceState>,
) -> LiveDetail {
    let prompt = agent.prompt.as_ref().map_or("", |p| p.text.as_str());
    let start = timeline
        .iter()
        .rposition(|e| e.kind == TimelineKind::TurnStart)
        .unwrap_or(0);
    let steps = timeline[start..]
        .iter()
        .rev()
        .filter(|e| matches!(e.kind, TimelineKind::Tool | TimelineKind::NeedsYou))
        .take(12)
        .map(|e| (e.ms, step_label(e, agent.repo.root.as_deref(), None)))
        .collect::<Vec<_>>();
    LiveDetail {
        summary: ActivitySummary::agent(agent, lang),
        harness: agent.harness.clone(),
        grace,
        prompt: prompt_display(prompt, lang).0,
        status_note: agent
            .summary
            .as_deref()
            .map(sanitize_single_line)
            .filter(|note| !note.trim().is_empty()),
        steps: steps.into_iter().rev().collect(),
    }
}

pub const DEAD_HARNESS_LINGER_MS: u64 = 12_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GraceState {
    JustFinished,
    Offline,
}

#[derive(Debug)]
pub struct SessionLinger {
    duration_ms: u64,
    capture_prompts: bool,
    entries: BTreeMap<AgentKey, GraceEntry>,
}

#[derive(Debug)]
pub(crate) struct GraceEntry {
    pub agent: AgentStatus,
    pub state: GraceState,
    pub finished_ms: Option<u64>,
    until: u64,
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
            entries: BTreeMap::new(),
        }
    }

    /// Observe the transition before the live model replaces or drops the row.
    pub fn observe(
        &mut self,
        msg: &ServerMsg,
        previous: &BTreeMap<AgentKey, AgentStatus>,
        now_ms: u64,
    ) {
        if let ServerMsg::Snapshot { settings, .. } | ServerMsg::Settings { settings } = msg {
            self.capture_prompts = settings.cards;
            if !settings.cards {
                for entry in self.entries.values_mut() {
                    entry.agent.prompt = None;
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
            self.entries.remove(&agent.key);
        } else if matches!(agent.status, Status::Done | Status::Failed | Status::Ended)
            && let Some(old) = old
        {
            self.insert(
                old,
                GraceState::JustFinished,
                Some(agent.last_event_ms),
                now_ms,
            );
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
        self.entries.insert(
            agent.key.clone(),
            GraceEntry {
                agent,
                state,
                finished_ms,
                until: now_ms.saturating_add(self.duration_ms),
            },
        );
    }

    pub fn expire(&mut self, now_ms: u64) -> bool {
        let before = self.entries.len();
        self.entries.retain(|_, entry| now_ms < entry.until);
        self.entries.len() != before
    }

    pub fn get(&self, key: &AgentKey, now_ms: u64) -> Option<(&AgentStatus, GraceState)> {
        self.entry(key, now_ms)
            .map(|entry| (&entry.agent, entry.state))
    }

    pub(crate) fn entry(&self, key: &AgentKey, now_ms: u64) -> Option<&GraceEntry> {
        self.retained_entry(key)
            .filter(|entry| now_ms < entry.until)
    }

    /// The inbox reconciles saved cards before sweeping expired grace entries.
    pub(crate) fn retained_entry(&self, key: &AgentKey) -> Option<&GraceEntry> {
        self.entries.get(key)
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
