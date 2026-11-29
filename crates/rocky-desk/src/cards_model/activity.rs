use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet, HashMap};

use rocky_proto::cards::{Card, CardStatus};
use rocky_proto::paths::canonical_path;
use rocky_proto::pipe::{AgentKey, AgentStatus, Status};

use super::{CardsModel, FileChip, repo_name, sanitize_single_line};
use crate::atlas_model::{ProjectId, project_id};
use crate::i18n::UiLang;
use crate::now_model::{GraceState, SessionLinger, session_title};
use crate::view::is_active_status;

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum ActivityId {
    Card(String),
    Live(AgentKey),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActivitySummary {
    pub key: AgentKey,
    pub title: String,
    pub project: Option<String>,
    pub status: Status,
    pub updated_ms: u64,
}

impl ActivitySummary {
    pub(crate) fn card(card: &Card, title: String) -> Self {
        Self {
            key: AgentKey {
                session_id: card.session_id.clone(),
                agent_id: card.agent_id.clone(),
            },
            title,
            project: repo_name(card),
            status: match card.status {
                CardStatus::Open => Status::Working,
                CardStatus::Done => Status::Done,
                CardStatus::Failed => Status::Failed,
            },
            updated_ms: card.ended_ms.unwrap_or(card.started_ms),
        }
    }

    pub(crate) fn agent(agent: &AgentStatus, lang: UiLang) -> Self {
        Self {
            key: agent.key.clone(),
            title: session_title(agent, lang),
            project: agent_project_name(agent),
            status: agent.status,
            updated_ms: agent.last_event_ms,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActivityRow {
    pub id: ActivityId,
    pub summary: ActivitySummary,
    pub harness: Option<String>,
    pub grace: Option<GraceState>,
    pub files: Vec<FileChip>,
    pub files_more: usize,
}

pub(crate) fn workspace_project(agent: &AgentStatus) -> ProjectId {
    let id = project_id(&agent.repo);
    if agent.repo.main_root.is_some() || agent.repo.root.is_some() {
        ProjectId(canonical_path(&id.0, cfg!(windows)))
    } else {
        id
    }
}

pub(crate) fn agent_project_name(agent: &AgentStatus) -> Option<String> {
    agent
        .repo
        .main_root
        .as_deref()
        .and_then(|root| root.split(['/', '\\']).rfind(|name| !name.is_empty()))
        .or_else(|| (!agent.repo.name.is_empty()).then_some(agent.repo.name.as_str()))
        .map(sanitize_single_line)
}

pub(crate) fn card_project(card: &Card) -> ProjectId {
    let root = card.main_root.as_deref().unwrap_or(&card.root);
    ProjectId(canonical_path(root, cfg!(windows)))
}

pub(crate) fn matches_scope(
    project: &ProjectId,
    session: &str,
    selected_project: Option<&ProjectId>,
    selected_session: Option<&str>,
) -> bool {
    selected_project.is_none_or(|p| project == p) && selected_session.is_none_or(|s| s == session)
}

pub(crate) fn harness_for<'a>(
    agents: &'a BTreeMap<AgentKey, AgentStatus>,
    key: &AgentKey,
) -> Option<&'a str> {
    agents
        .get(key)
        .and_then(|agent| agent.harness.as_deref())
        .or_else(|| {
            agents
                .get(&AgentKey {
                    session_id: key.session_id.clone(),
                    agent_id: String::new(),
                })
                .and_then(|agent| agent.harness.as_deref())
        })
}

impl CardsModel {
    /// The scoped feed shares the existing daemon search and nested history projection.
    pub fn activity(
        &self,
        lang: UiLang,
        (project, session): (Option<&ProjectId>, Option<&str>),
        agents: &BTreeMap<AgentKey, AgentStatus>,
        linger: &SessionLinger,
        now_ms: u64,
    ) -> Vec<ActivityRow> {
        let cards: HashMap<&str, &Card> =
            self.items.iter().map(|c| (c.card_id.as_str(), c)).collect();
        let mut open = BTreeSet::new();
        let mut rows = Vec::new();
        for row in self.rows(lang) {
            let card = cards[row.card_id.as_str()];
            if !matches_scope(&card_project(card), &card.session_id, project, session) {
                continue;
            }
            let mut summary = ActivitySummary::card(card, row.title);
            let lingering = (card.status == CardStatus::Open)
                .then(|| linger.get(&summary.key, now_ms))
                .flatten();
            if card.status == CardStatus::Open {
                open.insert(summary.key.clone());
                summary.status = lingering
                    .map(|(agent, _)| agent.status)
                    .or_else(|| agents.get(&summary.key).map(|a| a.status))
                    .unwrap_or(Status::Idle);
            }
            rows.push(ActivityRow {
                id: ActivityId::Card(row.card_id),
                harness: harness_for(agents, &summary.key).map(str::to_owned),
                summary,
                grace: lingering.map(|(_, grace)| grace),
                files: row.files,
                files_more: row.files_more,
            });
        }
        let query = self.query.to_lowercase();
        let active = agents
            .values()
            .filter(|a| is_active_status(a.status))
            .map(|a| (a, None));
        let grace = linger.visible(now_ms).map(|(a, state)| (a, Some(state)));
        for (agent, grace) in active.chain(grace) {
            if open.contains(&agent.key)
                || !matches_scope(
                    &workspace_project(agent),
                    &agent.key.session_id,
                    project,
                    session,
                )
            {
                continue;
            }
            let summary = ActivitySummary::agent(agent, lang);
            if !query.is_empty()
                && !summary.title.to_lowercase().contains(&query)
                && !summary
                    .project
                    .as_ref()
                    .is_some_and(|p| p.to_lowercase().contains(&query))
            {
                continue;
            }
            rows.push(ActivityRow {
                id: ActivityId::Live(agent.key.clone()),
                harness: harness_for(agents, &agent.key)
                    .map(str::to_owned)
                    .or_else(|| agent.harness.clone()),
                summary,
                grace,
                files: Vec::new(),
                files_more: 0,
            });
        }
        rows.sort_by_key(|row| Reverse(row.summary.updated_ms));
        rows
    }
}
