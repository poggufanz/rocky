//! Pure view-model for rocky-desk: grouping, aggregate, tooltip, warnings.

use rocky_proto::inbox::InboxSummary;
use rocky_proto::pipe::{
    AgentKey, AgentStatus, Health, ServerMsg, Status, StatusOp, TimelineEntry,
};
use rocky_proto::settings::Settings;
use rocky_proto::translate::TranslateStatus;
use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet};

use crate::capture_lines::capture_lines;
use crate::i18n::Msg;
use crate::setup_lines::setup_lines;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Conn {
    #[default]
    Connecting,
    Connected,
    Disconnected,
    VersionMismatch,
    ServerUnverified,
    TiedToJob,
    KeepsCrashing,
    Unresponsive,
}

impl Conn {
    /// True when the daemon is not connected and not currently connecting.
    pub const fn is_inactive(self) -> bool {
        matches!(
            self,
            Self::Disconnected
                | Self::VersionMismatch
                | Self::ServerUnverified
                | Self::KeepsCrashing
                | Self::Unresponsive
        )
    }

    /// Connection banner message and whether a manual reconnect can retry it.
    pub fn banner_msg(self) -> Option<(Msg, bool)> {
        match self {
            Self::Connecting | Self::Connected => None,
            Self::TiedToJob => Some((Msg::ConnTiedToJob, false)),
            Self::VersionMismatch => Some((Msg::ConnVersionMismatch, false)),
            Self::ServerUnverified => Some((Msg::ConnUnverified, false)),
            Self::Disconnected => Some((Msg::ConnDisconnected, true)),
            Self::KeepsCrashing => Some((Msg::ConnKeepsCrashing, true)),
            Self::Unresponsive => Some((Msg::ConnUnresponsive, true)),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepoGroup {
    /// Repo name as recorded; empty when the daemon reported none.
    pub name: String,
    pub branch: Option<String>,
    /// Distinct repo roots the group's live agents reported, in first-seen order.
    pub roots: Vec<String>,
}

#[derive(Debug, Default)]
pub struct Model {
    agents: BTreeMap<AgentKey, AgentStatus>,
    agents_revision: u64,
    timelines_revision: u64,
    health: Health,
    conn: Conn,
    daemon_version: Option<String>,
    settings: Option<Settings>,
    /// Timeline entries last received per agent.
    timelines: BTreeMap<AgentKey, Vec<TimelineEntry>>,
    /// Keys the chart draws and the independently selected live inspector key.
    wanted: BTreeSet<AgentKey>,
    inspected: Option<AgentKey>,
    /// Ids of `set` messages awaiting their ack.
    sent: BTreeSet<u64>,
    /// Error from the last failed `set`, shown until the next settings broadcast.
    set_error: Option<String>,
    translate: TranslateStatus,
    inbox_summary: InboxSummary,
}

impl Model {
    pub fn new() -> Self {
        Self::default()
    }

    /// Applies one daemon message and returns the timeline keys to (re)request.
    ///
    /// Keys come back for an upsert of a wanted idle row and for every wanted
    /// row a snapshot still carries. Rows that disappear drop their timeline
    /// on the spot and are not requested again.
    pub fn apply(&mut self, msg: ServerMsg) -> Vec<AgentKey> {
        match msg {
            ServerMsg::Hello { daemon_version, .. } => {
                self.daemon_version = Some(daemon_version);
                Vec::new()
            }
            ServerMsg::Snapshot {
                agents,
                health,
                settings,
                translate,
                inbox,
                ..
            } => {
                self.agents = agents.into_iter().map(|a| (a.key.clone(), a)).collect();
                self.agents_revision = self.agents_revision.wrapping_add(1);
                self.sync_prompts(settings.cards);
                self.health = health;
                self.settings = Some(settings);
                self.translate = translate;
                self.inbox_summary = inbox;
                self.retain_timelines();
                // A snapshot follows every (re)connect, so wanted rows ask again.
                self.wanted_timeline_keys()
                    .filter(|k| self.agents.contains_key(*k))
                    .cloned()
                    .collect()
            }
            ServerMsg::Settings { settings } => {
                self.sync_prompts(settings.cards);
                self.settings = Some(settings);
                self.set_error = None;
                Vec::new()
            }
            ServerMsg::Ack { id, ok, error, .. } => {
                if self.sent.remove(&id) && !ok {
                    self.set_error = Some(error.unwrap_or_default());
                }
                Vec::new()
            }
            ServerMsg::Status { op, mut agent } => match op {
                StatusOp::Upsert => {
                    if self.settings.as_ref().is_some_and(|s| !s.cards) {
                        agent.prompt = None;
                    }
                    let key = agent.key.clone();
                    let idle = !is_active_status(agent.status);
                    self.agents.insert(key.clone(), agent);
                    self.agents_revision = self.agents_revision.wrapping_add(1);
                    self.retain_timelines();
                    // Active rows ask through the debounced fetch scheduler.
                    if idle && self.wants_timeline(&key) {
                        vec![key]
                    } else {
                        Vec::new()
                    }
                }
                StatusOp::Remove => {
                    self.agents.remove(&agent.key);
                    self.agents_revision = self.agents_revision.wrapping_add(1);
                    self.timelines.remove(&agent.key);
                    self.retain_timelines();
                    Vec::new()
                }
            },
            ServerMsg::Timeline { key, entries, .. } => {
                if self.accepts_timeline(&key) {
                    self.timelines.insert(key, entries);
                    self.timelines_revision = self.timelines_revision.wrapping_add(1);
                }
                Vec::new()
            }
            ServerMsg::Health { health } => {
                self.health = health;
                Vec::new()
            }
            ServerMsg::Translate { status } => {
                self.translate = status;
                Vec::new()
            }
            ServerMsg::InboxUpdated { summary } => {
                self.inbox_summary = summary;
                Vec::new()
            }
            ServerMsg::Error { code } if code == "version" => {
                self.conn = Conn::VersionMismatch;
                Vec::new()
            }
            ServerMsg::Cards { .. }
            | ServerMsg::Card { .. }
            | ServerMsg::CardDetail { .. }
            | ServerMsg::BlockDiff { .. } => Vec::new(),
            _ => Vec::new(),
        }
    }

    fn sync_prompts(&mut self, cards_enabled: bool) {
        if !cards_enabled {
            for agent in self.agents.values_mut() {
                agent.prompt = None;
            }
        }
    }

    /// Stores the keys the chart needs timelines for. Returns the newly added
    /// keys that are not active primaries, which the caller requests.
    pub fn set_wanted(&mut self, keys: BTreeSet<AgentKey>) -> Vec<AgentKey> {
        let active = self.active_primary_keys();
        let added = keys
            .iter()
            .filter(|k| !self.wants_timeline(k) && !active.contains(*k))
            .cloned()
            .collect();
        self.wanted = keys;
        self.retain_timelines();
        added
    }

    pub(crate) fn set_inspected(&mut self, key: Option<AgentKey>) -> Option<AgentKey> {
        if self.inspected == key {
            return None;
        }
        let added = key
            .as_ref()
            .filter(|k| self.agents.contains_key(*k) && !self.accepts_timeline(k))
            .cloned();
        self.inspected = key;
        self.retain_timelines();
        added
    }

    fn wants_timeline(&self, key: &AgentKey) -> bool {
        self.inspected.as_ref() == Some(key) || self.wanted.contains(key)
    }

    fn wanted_timeline_keys(&self) -> impl Iterator<Item = &AgentKey> {
        self.wanted.iter().chain(
            self.inspected
                .iter()
                .filter(|key| !self.wanted.contains(*key)),
        )
    }

    pub fn set_conn(&mut self, c: Conn) {
        self.conn = c;
        if c != Conn::Connected {
            self.daemon_version = None;
        }
    }

    pub fn conn(&self) -> Conn {
        self.conn
    }

    pub fn set_daemon_version(&mut self, version: Option<String>) {
        self.daemon_version = version;
    }

    pub fn daemon_version(&self) -> Option<&str> {
        self.daemon_version.as_deref()
    }

    /// The daemon's last health report.
    pub fn health(&self) -> &Health {
        &self.health
    }

    pub fn settings(&self) -> Option<&Settings> {
        self.settings.as_ref()
    }

    pub fn translate_status(&self) -> &TranslateStatus {
        &self.translate
    }

    pub fn inbox_summary(&self) -> &InboxSummary {
        &self.inbox_summary
    }

    /// Record a `set` id so its failed ack can be attributed.
    pub fn set_sent(&mut self, id: u64) {
        self.sent.insert(id);
    }

    /// Error from the last failed `set`, cleared by the next settings broadcast.
    pub fn set_error(&self) -> Option<&str> {
        self.set_error.as_deref()
    }

    /// Settings accept changes only while connected and seeded.
    pub fn editable(&self) -> bool {
        self.conn == Conn::Connected && self.settings.is_some()
    }

    pub fn agents(&self) -> &BTreeMap<AgentKey, AgentStatus> {
        &self.agents
    }

    /// Agents the daemon reports as working or needing the user; ignores UI search and scope.
    pub(crate) fn active_agent_count(&self) -> usize {
        self.agents
            .values()
            .filter(|a| is_active_status(a.status))
            .count()
    }

    /// Monotonic counter incremented whenever live agent state changes.
    pub(crate) fn agents_revision(&self) -> u64 {
        self.agents_revision
    }

    /// Monotonic counter incremented whenever stored agent timelines change.
    pub(crate) fn timelines_revision(&self) -> u64 {
        self.timelines_revision
    }

    pub(crate) fn timeline(&self, key: &AgentKey) -> Option<&[TimelineEntry]> {
        self.timelines.get(key).map(Vec::as_slice)
    }

    fn retain_timelines(&mut self) {
        let active = self.active_primary_keys();
        let before = self.timelines.len();
        self.timelines.retain(|k, _| {
            active.contains(k) || self.wanted.contains(k) || self.inspected.as_ref() == Some(k)
        });
        if self.timelines.len() != before {
            self.timelines_revision = self.timelines_revision.wrapping_add(1);
        }
    }

    pub(crate) fn accepts_timeline(&self, key: &AgentKey) -> bool {
        self.wants_timeline(key) || self.active_primary_keys().contains(key)
    }

    /// Keys whose timeline refreshes on each status event, debounced: active
    /// primaries plus wanted rows that are working or need the user.
    pub(crate) fn active_timeline_keys(&self) -> BTreeSet<AgentKey> {
        let mut keys = self.active_primary_keys();
        keys.extend(
            self.wanted_timeline_keys()
                .filter(|k| {
                    self.agents
                        .get(*k)
                        .is_some_and(|a| is_active_status(a.status))
                })
                .cloned(),
        );
        keys
    }

    pub(crate) fn subagent_tree_enabled(&self) -> bool {
        self.settings.as_ref().is_none_or(|s| s.subagent_tree)
    }

    pub(crate) fn active_primary_keys(&self) -> BTreeSet<AgentKey> {
        let mut by_session: BTreeMap<&str, &AgentStatus> = BTreeMap::new();
        for agent in self.agents.values() {
            by_session
                .entry(agent.key.session_id.as_str())
                .and_modify(|best| {
                    if session_agent_rank(agent) < session_agent_rank(best) {
                        *best = agent;
                    }
                })
                .or_insert(agent);
        }
        by_session
            .into_values()
            .filter(|agent| is_active_status(agent.status))
            .map(|agent| agent.key.clone())
            .collect()
    }

    pub fn aggregate(&self) -> Status {
        self.agents
            .values()
            .filter(|a| a.status != Status::Ended)
            .map(|a| a.status)
            .max_by_key(|s| priority(*s))
            .unwrap_or(Status::Idle)
    }

    pub fn tooltip(&self) -> Msg {
        let mut n = [0u64; 5];
        for a in self.agents.values() {
            if a.status == Status::Ended {
                continue;
            }
            match a.status {
                Status::Working => n[0] += 1,
                Status::NeedsYou => n[1] += 1,
                Status::Failed => n[2] += 1,
                Status::Done => n[3] += 1,
                Status::Idle => n[4] += 1,
                Status::Ended => {}
            }
        }
        Msg::Tooltip {
            working: n[0],
            needs_you: n[1],
            failed: n[2],
            done: n[3],
            idle: n[4],
        }
    }

    /// Health and connection lines in display order. Gap timestamps go through
    /// `fmt_time` so tests can inject UTC and the desk can show local time.
    pub fn warnings(&self, fmt_time: &dyn Fn(u64) -> String) -> Vec<Msg> {
        let mut w = Vec::new();
        let h = &self.health;
        if h.spool_pending > 0 {
            w.push(Msg::SpoolPending { n: h.spool_pending });
        }
        if h.spool_dropped > 0 {
            w.push(Msg::SpoolDropped { n: h.spool_dropped });
        }
        if h.dropped_events > 0 {
            w.push(Msg::DroppedEvents {
                n: h.dropped_events,
            });
        }
        if h.bad_files > 0 {
            w.push(Msg::BadFiles { n: h.bad_files });
        }
        if h.late_events > 0 {
            w.push(Msg::LateEvents { n: h.late_events });
        }
        if h.hook_newer_than_daemon {
            w.push(Msg::HookNewer);
        }
        if h.settings_unreadable {
            w.push(Msg::SettingsUnreadable);
        }
        w.extend(setup_lines(&h.setup));
        w.extend(capture_lines(&h.capture));
        let mut gaps: Vec<_> = h.gaps.iter().collect();
        gaps.sort_by_key(|g| std::cmp::Reverse(g.to_ms));
        for gap in gaps.iter().take(GAP_LINES) {
            w.push(Msg::Gap {
                count: gap.count,
                from: fmt_time(gap.from_ms),
                to: fmt_time(gap.to_ms),
                reason: gap.reason,
            });
        }
        if gaps.len() > GAP_LINES {
            w.push(Msg::EarlierGaps {
                n: (gaps.len() - GAP_LINES) as u64,
            });
        }
        match self.conn {
            Conn::VersionMismatch => w.push(Msg::ConnVersionMismatch),
            Conn::ServerUnverified => w.push(Msg::ConnUnverified),
            Conn::Disconnected => w.push(Msg::ConnDisconnected),
            Conn::TiedToJob => w.push(Msg::ConnTiedToJob),
            Conn::KeepsCrashing => w.push(Msg::ConnKeepsCrashing),
            Conn::Unresponsive => w.push(Msg::ConnUnresponsive),
            Conn::Connecting | Conn::Connected => {}
        }
        w
    }
}

/// Gap lines the strip shows before the "earlier gaps" summary.
const GAP_LINES: usize = 5;

fn priority(s: Status) -> u8 {
    match s {
        Status::NeedsYou => 5,
        Status::Failed => 4,
        Status::Working => 3,
        Status::Done => 2,
        Status::Idle => 1,
        Status::Ended => 0,
    }
}

/// Primary first, then the most active and recent child.
pub(crate) fn session_agent_rank(agent: &AgentStatus) -> (bool, u8, Reverse<u64>, &str) {
    let activity = match agent.status {
        Status::Working | Status::NeedsYou => 0,
        Status::Failed => 1,
        Status::Done => 2,
        Status::Idle => 3,
        Status::Ended => 4,
    };
    (
        !agent.key.agent_id.is_empty(),
        activity,
        Reverse(agent.last_event_ms),
        &agent.key.agent_id,
    )
}

pub(crate) fn is_active_status(status: Status) -> bool {
    matches!(status, Status::NeedsYou | Status::Working)
}

/// First 8 chars, char-safe.
pub(crate) fn short8(s: &str) -> String {
    s.chars().take(8).collect()
}

pub(crate) fn agent_label(a: &AgentStatus) -> Msg {
    if a.key.agent_id.is_empty() {
        return Msg::MainAgent;
    }
    Msg::AgentName {
        label: match a.agent_type.as_deref() {
            Some(t) if !t.is_empty() => format!("{} {}", t, short8(&a.key.agent_id)),
            _ => short8(&a.key.agent_id),
        },
    }
}

pub(crate) fn age_secs(now_ms: u64, last_ms: u64) -> u64 {
    now_ms.saturating_sub(last_ms) / 1000
}

fn action_target_raw(a: &rocky_proto::pipe::Action, repo_root: Option<&str>) -> Option<String> {
    if let Some(command) = a.command.as_deref() {
        return Some(command.to_string());
    }
    let path = a.target_path.as_deref()?.replace('\\', "/");
    let rel = match repo_root {
        Some(root) => {
            let root = root.replace('\\', "/");
            let root = root.trim_end_matches('/');
            // ponytail: empty root can't prefix-match; fall through to full path
            if !root.is_empty()
                && path.len() > root.len()
                && path.as_bytes()[..root.len()].eq_ignore_ascii_case(root.as_bytes())
                && path.as_bytes()[root.len()] == b'/'
            {
                &path[root.len() + 1..]
            } else {
                &path
            }
        }
        None => &path,
    };
    Some(rel.to_string())
}

fn truncate_80(text: String) -> String {
    if text.chars().count() <= 80 {
        text
    } else {
        let head: String = text.chars().take(79).collect();
        format!("{head}…")
    }
}

pub(crate) fn action_target(
    a: &rocky_proto::pipe::Action,
    repo_root: Option<&str>,
) -> Option<String> {
    let raw = action_target_raw(a, repo_root)?;
    let clean = crate::cards_model::sanitize_single_line(&raw)
        .trim()
        .to_string();
    if clean.is_empty() {
        None
    } else {
        Some(truncate_80(clean))
    }
}

pub fn action_text(a: &rocky_proto::pipe::Action, repo_root: Option<&str>) -> String {
    let text = match action_target_raw(a, repo_root) {
        Some(target) => format!("{} {target}", a.tool_name),
        None => a.tool_name.clone(),
    };
    truncate_80(text)
}

#[cfg(test)]
mod tests;
