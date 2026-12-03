//! Activity pulse bucketing over a rolling 2-hour window.

use std::collections::{BTreeMap, BTreeSet};

use rocky_proto::cards::CardStatus;
use rocky_proto::pipe::{AgentKey, AgentStatus, Status};

use super::activity::{card_project, matches_scope, workspace_project};
use super::{ActivityRow, CardsModel};
use crate::atlas_model::ProjectId;
use crate::now_model::SessionLinger;
use crate::view::is_active_status;

/// Width of one pulse bucket in milliseconds (5 minutes).
pub const PULSE_BUCKET_MS: u64 = 300_000;

/// Number of buckets in the 2-hour pulse window.
pub const PULSE_BUCKETS: usize = 24;

/// Activity counts per 5-minute bucket from oldest (`0`) to newest (`23`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Pulse {
    pub counts: [u32; PULSE_BUCKETS],
    pub failed: [u32; PULSE_BUCKETS],
    pub total: u32,
    pub failed_total: u32,
}

/// Minimal timestamp and status extracted per scoped activity row for pulse bucketing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PulseEntry {
    pub updated_ms: u64,
    pub status: Status,
}

/// Buckets pre-extracted `(updated_ms, status)` entries within the last 2 hours into 24 slots.
///
/// Entries aged 2 hours or more are skipped. Entries dated in the future are clamped
/// to the newest bucket (`23`).
pub fn pulse_from_entries(entries: impl Iterator<Item = PulseEntry>, now_ms: u64) -> Pulse {
    let mut out = Pulse::default();
    let window_ms = PULSE_BUCKET_MS * (PULSE_BUCKETS as u64);
    for entry in entries {
        let age = now_ms.saturating_sub(entry.updated_ms);
        if age >= window_ms {
            continue;
        }
        let buckets_ago = (age / PULSE_BUCKET_MS) as usize;
        let idx = (PULSE_BUCKETS - 1) - buckets_ago;
        out.counts[idx] = out.counts[idx].saturating_add(1);
        out.total = out.total.saturating_add(1);
        if entry.status == Status::Failed {
            out.failed[idx] = out.failed[idx].saturating_add(1);
            out.failed_total = out.failed_total.saturating_add(1);
        }
    }
    out
}

/// Buckets rows updated within the last 2 hours into 24 five-minute slots.
///
/// Rows aged 2 hours or more are skipped. Rows dated in the future are clamped
/// to the newest bucket (`23`).
pub fn pulse<'a>(rows: impl Iterator<Item = &'a ActivityRow>, now_ms: u64) -> Pulse {
    pulse_from_entries(
        rows.map(|row| PulseEntry {
            updated_ms: row.summary.updated_ms,
            status: row.summary.status,
        }),
        now_ms,
    )
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct PulseCacheKey {
    history_rev: u64,
    agents_rev: u64,
    linger_rev: u64,
    project: Option<ProjectId>,
    session: Option<String>,
}

/// Caches scoped `(updated_ms, status)` pulse inputs across redraws.
///
/// Invalidates on history, live-agent, linger, or scope changes (and when any
/// cached linger entry crosses its expiry). Buckets are computed relative to
/// `now_ms` on every call so aging rows cross 5-minute boundaries without rebuilding.
#[derive(Debug, Default)]
pub struct PulseCache {
    key: Option<PulseCacheKey>,
    valid_until: Option<u64>,
    entries: Vec<PulseEntry>,
    #[cfg(test)]
    rebuilds: usize,
}

impl PulseCache {
    /// Returns the scoped two-hour [`Pulse`] at `now_ms`, reusing cached row inputs when valid.
    pub fn pulse(
        &mut self,
        history: &CardsModel,
        scope: (Option<&ProjectId>, Option<&str>),
        agents: &BTreeMap<AgentKey, AgentStatus>,
        agents_rev: u64,
        linger: &SessionLinger,
        now_ms: u64,
    ) -> Pulse {
        let history_rev = history.revision();
        let linger_rev = linger.revision();
        if !self.matches(history_rev, agents_rev, linger_rev, scope, now_ms) {
            self.entries = collect_pulse_entries(history, scope, agents, linger, now_ms);
            self.valid_until = linger.next_expiry_after(now_ms);
            self.key = Some(PulseCacheKey {
                history_rev,
                agents_rev,
                linger_rev,
                project: scope.0.cloned(),
                session: scope.1.map(str::to_owned),
            });
            #[cfg(test)]
            {
                self.rebuilds += 1;
            }
        }
        pulse_from_entries(self.entries.iter().copied(), now_ms)
    }

    fn matches(
        &self,
        history_rev: u64,
        agents_rev: u64,
        linger_rev: u64,
        (project, session): (Option<&ProjectId>, Option<&str>),
        now_ms: u64,
    ) -> bool {
        let Some(key) = self.key.as_ref() else {
            return false;
        };
        if self.valid_until.is_some_and(|until| now_ms >= until) {
            return false;
        }
        key.history_rev == history_rev
            && key.agents_rev == agents_rev
            && key.linger_rev == linger_rev
            && key.project.as_ref() == project
            && key.session.as_deref() == session
    }

    #[cfg(test)]
    pub(crate) fn rebuilds(&self) -> usize {
        self.rebuilds
    }
}

fn collect_pulse_entries(
    history: &CardsModel,
    (project, session): (Option<&ProjectId>, Option<&str>),
    agents: &BTreeMap<AgentKey, AgentStatus>,
    linger: &SessionLinger,
    now_ms: u64,
) -> Vec<PulseEntry> {
    let mut open = BTreeSet::new();
    let mut entries = Vec::with_capacity(history.items().len());
    for card in history.items() {
        let summary_project = card_project(card);
        if !matches_scope(&summary_project, &card.session_id, project, session) {
            continue;
        }
        let status = match card.status {
            CardStatus::Done => Status::Done,
            CardStatus::Failed => Status::Failed,
            CardStatus::Open => {
                let key = AgentKey {
                    session_id: card.session_id.clone(),
                    agent_id: card.agent_id.clone(),
                };
                open.insert((summary_project.clone(), key.clone()));
                linger
                    .entry(&key, now_ms)
                    .filter(|entry| workspace_project(&entry.agent) == summary_project)
                    .map(|entry| entry.agent.status)
                    .or_else(|| {
                        agents
                            .get(&key)
                            .filter(|agent| workspace_project(agent) == summary_project)
                            .map(|agent| agent.status)
                    })
                    .unwrap_or(Status::Idle)
            }
        };
        entries.push(PulseEntry {
            updated_ms: card.ended_ms.unwrap_or(card.started_ms),
            status,
        });
    }

    let active = agents.values().filter(|a| is_active_status(a.status));
    let grace = linger
        .visible_entries(now_ms)
        .filter(|entry| {
            !history
                .items()
                .iter()
                .any(|card| entry.matches_saved_turn(card))
        })
        .map(|entry| &entry.agent);
    for agent in active.chain(grace) {
        let project_id = workspace_project(agent);
        let scoped_key = (project_id.clone(), agent.key.clone());
        if open.contains(&scoped_key)
            || !matches_scope(&project_id, &agent.key.session_id, project, session)
        {
            continue;
        }
        entries.push(PulseEntry {
            updated_ms: agent.last_event_ms,
            status: agent.status,
        });
    }
    entries
}
