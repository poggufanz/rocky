use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::rc::Rc;

use rocky_proto::cards::{Card, CardStatus};
use rocky_proto::paths::canonical_path;
use rocky_proto::pipe::{AgentKey, AgentStatus, Status};

use super::{
    CardsModel, FileChip, StatusFilter, WorkspaceCards, card_location, card_repo_locator,
    repo_name, sanitize_single_line,
};
use crate::atlas_model::{ProjectId, project_id};
use crate::i18n::UiLang;
use crate::now_model::{GraceEntry, GraceState, SessionLinger, session_title};
use crate::view::is_active_status;

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum ActivityId {
    Card(String),
    Live(ProjectId, AgentKey),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActivitySummary {
    pub key: AgentKey,
    pub project_id: ProjectId,
    pub title: String,
    pub project: Option<String>,
    pub project_locator: Option<String>,
    /// True when `project` is a plain working folder (non-git `cwd` fallback)
    /// rather than a git repository name.
    pub project_is_folder: bool,
    pub status: Status,
    pub updated_ms: u64,
}

impl ActivitySummary {
    pub(crate) fn card(card: &Card, title: String) -> Self {
        Self {
            project_id: card_project(card),
            key: AgentKey {
                session_id: card.session_id.clone(),
                agent_id: card.agent_id.clone(),
            },
            title,
            project: repo_name(card),
            project_locator: card_repo_locator(card),
            project_is_folder: card_location(card).is_some_and(|(_, _, folder)| folder),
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
            project_id: workspace_project(agent),
            key: agent.key.clone(),
            title: session_title(agent, lang),
            project: agent_project_name(agent),
            project_locator: agent_project_locator(agent),
            project_is_folder: false,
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

/// One partition drives the list and both sets of filter counts.
#[derive(Debug, Default)]
pub(crate) struct ActivityGroups {
    groups: [Vec<ActivityRow>; 3],
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ActivityCacheKey {
    history_rev: u64,
    search_gen: u64,
    search_rev: Option<u64>,
    agents_rev: u64,
    linger_rev: u64,
    project: Option<ProjectId>,
    session: Option<String>,
    lang: UiLang,
}

/// Revision-based memoization cache for [`WorkspaceCards::activity`] and [`ActivityGroups`].
///
/// Rebuilds only when source revisions, scope, search state, language, or a cached
/// linger expiry changes — zero allocations or sorting on scroll/hover frames.
#[derive(Debug, Default)]
pub(crate) struct ActivityCache {
    key: Option<ActivityCacheKey>,
    valid_until: Option<u64>,
    groups: Rc<ActivityGroups>,
    generation: u64,
    #[cfg(test)]
    rebuilds: usize,
}

impl ActivityCache {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn groups(
        &mut self,
        cards: &WorkspaceCards,
        lang: UiLang,
        scope: (Option<&ProjectId>, Option<&str>),
        agents: &BTreeMap<AgentKey, AgentStatus>,
        agents_rev: u64,
        linger: &SessionLinger,
        now_ms: u64,
    ) -> Rc<ActivityGroups> {
        let history_rev = cards.history.revision();
        let search_gen = cards.search_generation();
        let search_rev = cards.search.as_ref().map(CardsModel::revision);
        let linger_rev = linger.revision();
        if !self.matches(
            history_rev,
            search_gen,
            search_rev,
            agents_rev,
            linger_rev,
            scope,
            lang,
            now_ms,
        ) {
            let rows = cards.activity(lang, scope, agents, linger, now_ms);
            self.groups = Rc::new(ActivityGroups::new(rows));
            self.valid_until = linger.next_expiry_after(now_ms);
            self.key = Some(ActivityCacheKey {
                history_rev,
                search_gen,
                search_rev,
                agents_rev,
                linger_rev,
                project: scope.0.cloned(),
                session: scope.1.map(str::to_owned),
                lang,
            });
            self.generation = self.generation.wrapping_add(1);
            #[cfg(test)]
            {
                self.rebuilds += 1;
            }
        }
        Rc::clone(&self.groups)
    }

    pub(crate) fn generation(&self) -> u64 {
        self.generation
    }

    pub(crate) fn current(&self) -> Rc<ActivityGroups> {
        Rc::clone(&self.groups)
    }

    #[allow(clippy::too_many_arguments)]
    fn matches(
        &self,
        history_rev: u64,
        search_gen: u64,
        search_rev: Option<u64>,
        agents_rev: u64,
        linger_rev: u64,
        (project, session): (Option<&ProjectId>, Option<&str>),
        lang: UiLang,
        now_ms: u64,
    ) -> bool {
        let Some(key) = self.key.as_ref() else {
            return false;
        };
        if self.valid_until.is_some_and(|until| now_ms >= until) {
            return false;
        }
        key.history_rev == history_rev
            && key.search_gen == search_gen
            && key.search_rev == search_rev
            && key.agents_rev == agents_rev
            && key.linger_rev == linger_rev
            && key.project.as_ref() == project
            && key.session.as_deref() == session
            && key.lang == lang
    }

    #[cfg(test)]
    pub(crate) fn rebuilds(&self) -> usize {
        self.rebuilds
    }
}

impl ActivityGroups {
    pub(crate) fn new(rows: Vec<ActivityRow>) -> Self {
        let mut groups: [Vec<ActivityRow>; 3] = Default::default();
        for row in rows {
            let index = match StatusFilter::group(row.summary.status) {
                StatusFilter::Live => 0,
                StatusFilter::Failed => 1,
                StatusFilter::Done | StatusFilter::All => 2,
            };
            groups[index].push(row);
        }
        groups[0].sort_by_key(|row| row.summary.status != Status::NeedsYou);
        Self { groups }
    }

    pub(crate) fn counts(&self) -> impl Iterator<Item = (StatusFilter, usize)> {
        let [live, failed, done] = self.groups.each_ref().map(Vec::len);
        StatusFilter::ALL
            .into_iter()
            .zip([live + failed + done, live, failed, done])
    }

    pub(crate) fn counts_array(&self) -> [usize; 4] {
        let [live, failed, done] = self.groups.each_ref().map(Vec::len);
        [live + failed + done, live, failed, done]
    }

    pub(crate) fn slice(&self, group: StatusFilter) -> &[ActivityRow] {
        match group {
            StatusFilter::Live => &self.groups[0],
            StatusFilter::Failed => &self.groups[1],
            StatusFilter::Done | StatusFilter::All => &self.groups[2],
        }
    }

    pub(crate) fn visible(
        &self,
        filter: StatusFilter,
    ) -> impl Iterator<Item = (StatusFilter, &[ActivityRow])> {
        StatusFilter::GROUPS
            .into_iter()
            .zip(self.groups.iter().map(Vec::as_slice))
            .filter(move |(group, rows)| {
                !rows.is_empty() && (filter == StatusFilter::All || filter == *group)
            })
    }

    pub(crate) fn rows(&self) -> impl Iterator<Item = &ActivityRow> {
        self.groups.iter().flatten()
    }

    pub(crate) fn find(&self, id: &ActivityId) -> Option<&ActivityRow> {
        self.rows().find(|row| &row.id == id)
    }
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
    if let Some(root) = agent.repo.main_root.as_deref() {
        if let Some(formatted) = crate::ui::url_label::format_url(root) {
            return Some(sanitize_single_line(&formatted.compact_title));
        }
        if let Some(seg) = root.split(['/', '\\']).rfind(|name| !name.is_empty()) {
            let clean = seg
                .strip_suffix(".git")
                .or_else(|| seg.strip_suffix(".GIT"))
                .unwrap_or(seg);
            if !clean.is_empty() {
                return Some(sanitize_single_line(clean));
            }
        }
    }
    if !agent.repo.name.is_empty() {
        if let Some(formatted) = crate::ui::url_label::format_url(&agent.repo.name) {
            return Some(sanitize_single_line(&formatted.compact_title));
        }
        return Some(sanitize_single_line(&agent.repo.name));
    }
    None
}

pub(crate) fn agent_project_locator(agent: &AgentStatus) -> Option<String> {
    agent
        .repo
        .main_root
        .as_deref()
        .or(agent.repo.root.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            let name = agent.repo.name.trim();
            (crate::ui::url_label::format_url(name).is_some()).then_some(name)
        })
        .map(str::to_string)
}

pub(crate) fn card_project(card: &Card) -> ProjectId {
    let root = card.main_root.as_deref().unwrap_or(&card.root);
    ProjectId(canonical_path(root, cfg!(windows)))
}

impl GraceEntry {
    pub(crate) fn matches_saved_turn(&self, card: &Card) -> bool {
        let Some(ended) = card.ended_ms.filter(|_| card.status != CardStatus::Open) else {
            return false;
        };
        if card.session_id != self.agent.key.session_id
            || card.agent_id != self.agent.key.agent_id
            || card_project(card) != workspace_project(&self.agent)
        {
            return false;
        }
        match self.finished_ms {
            Some(finished) => ended == finished,
            // Offline has no terminal event. The saved turn must contain the last live one.
            None => (card.started_ms..=ended).contains(&self.agent.last_event_ms),
        }
    }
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
    project: &ProjectId,
    key: &AgentKey,
) -> Option<&'a str> {
    let in_project = |agent: &&AgentStatus| workspace_project(agent) == *project;
    agents
        .get(key)
        .filter(in_project)
        .and_then(|agent| agent.harness.as_deref())
        .or_else(|| {
            agents
                .get(&AgentKey {
                    session_id: key.session_id.clone(),
                    agent_id: String::new(),
                })
                .filter(in_project)
                .and_then(|agent| agent.harness.as_deref())
        })
}

impl WorkspaceCards {
    pub(crate) fn saved_turn(&self, entry: &GraceEntry) -> Option<&Card> {
        self.history
            .items()
            .iter()
            .chain(self.search.iter().flat_map(|search| search.items()))
            .find(|card| entry.matches_saved_turn(card))
    }

    pub(crate) fn activity(
        &self,
        lang: UiLang,
        scope: (Option<&ProjectId>, Option<&str>),
        agents: &BTreeMap<AgentKey, AgentStatus>,
        linger: &SessionLinger,
        now_ms: u64,
    ) -> Vec<ActivityRow> {
        self.activity_list().activity_with_saved_turns(
            lang,
            scope,
            agents,
            linger,
            now_ms,
            |entry| self.saved_turn(entry).is_some(),
        )
    }
}

impl CardsModel {
    /// The scoped feed shares the existing daemon search and nested history projection.
    pub fn activity(
        &self,
        lang: UiLang,
        scope: (Option<&ProjectId>, Option<&str>),
        agents: &BTreeMap<AgentKey, AgentStatus>,
        linger: &SessionLinger,
        now_ms: u64,
    ) -> Vec<ActivityRow> {
        self.activity_with_saved_turns(lang, scope, agents, linger, now_ms, |entry| {
            self.items.iter().any(|card| entry.matches_saved_turn(card))
        })
    }

    fn activity_with_saved_turns(
        &self,
        lang: UiLang,
        (project, session): (Option<&ProjectId>, Option<&str>),
        agents: &BTreeMap<AgentKey, AgentStatus>,
        linger: &SessionLinger,
        now_ms: u64,
        has_saved_turn: impl Fn(&GraceEntry) -> bool,
    ) -> Vec<ActivityRow> {
        let cards: HashMap<&str, &Card> =
            self.items.iter().map(|c| (c.card_id.as_str(), c)).collect();
        let mut open = BTreeSet::new();
        let mut rows = Vec::new();
        for row in self.rows(lang) {
            let card = cards[row.card_id.as_str()];
            let summary_project = card_project(card);
            if !matches_scope(&summary_project, &card.session_id, project, session) {
                continue;
            }
            let mut summary = ActivitySummary::card(card, row.title);
            let lingering = linger
                .entry(&summary.key, now_ms)
                .filter(|entry| workspace_project(&entry.agent) == summary_project);
            if card.status == CardStatus::Open {
                open.insert((summary_project.clone(), summary.key.clone()));
                summary.status = lingering
                    .map(|entry| entry.agent.status)
                    .or_else(|| {
                        agents
                            .get(&summary.key)
                            .filter(|agent| workspace_project(agent) == summary_project)
                            .map(|agent| agent.status)
                    })
                    .unwrap_or(Status::Idle);
            }
            rows.push(ActivityRow {
                id: ActivityId::Card(row.card_id),
                harness: harness_for(agents, &summary_project, &summary.key).map(str::to_owned),
                summary,
                grace: lingering
                    .filter(|_| card.status == CardStatus::Open)
                    .map(|entry| entry.state),
                files: row.files,
                files_more: row.files_more,
            });
        }
        let query = self.query.to_lowercase();
        let active = agents
            .values()
            .filter(|a| is_active_status(a.status))
            .map(|a| (a, None));
        let grace = linger
            .visible_entries(now_ms)
            .filter(|entry| !has_saved_turn(entry))
            .map(|entry| (&entry.agent, Some(entry.state)));
        for (agent, grace) in active.chain(grace) {
            let project_id = workspace_project(agent);
            let scoped_key = (project_id.clone(), agent.key.clone());
            if open.contains(&scoped_key)
                || !matches_scope(&project_id, &agent.key.session_id, project, session)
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
                id: ActivityId::Live(project_id.clone(), agent.key.clone()),
                harness: harness_for(agents, &project_id, &agent.key)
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

#[cfg(test)]
mod cache_tests {
    use super::*;
    use rocky_proto::cards::{CardStatus, Coverage, CoverageState, Importance};
    use rocky_proto::pipe::ClientMsg;

    fn sample_card(id: &str, root: &str, session_id: &str, started_ms: u64) -> Card {
        Card {
            v: 1,
            card_id: id.into(),
            rev: 1,
            repo_id: "r".into(),
            session_id: session_id.into(),
            agent_id: String::new(),
            agent_type: String::new(),
            parent_card_id: None,
            root: root.into(),
            main_root: None,
            branch: None,
            status: CardStatus::Done,
            started_ms,
            ended_ms: Some(started_ms + 500),
            prompt: format!("Prompt {id}"),
            prompt_truncated: false,
            importance: Importance::None,
            blocks: Vec::new(),
            more_count: 0,
            reads: Vec::new(),
            reads_more: 0,
            flow: Vec::new(),
            flow_more: 0,
            outside_count: 0,
            coverage: Coverage {
                state: CoverageState::Full,
                reasons: Vec::new(),
            },
            sequence: None,
            cwd: None,
        }
    }

    #[test]
    fn activity_cache_reuses_groups_and_invalidates_on_revisions_scope_search_and_lang() {
        let mut cards = WorkspaceCards::default();
        let req_id = match cards.history.request_first_page(1) {
            ClientMsg::Cards { id, .. } => id,
            _ => unreachable!(),
        };
        cards.history.on_cards(
            req_id,
            vec![
                sample_card("c1", "/repo-a", "s1", 1_000),
                sample_card("c2", "/repo-b", "s2", 2_000),
            ],
            None,
            Vec::new(),
        );
        let agents = BTreeMap::new();
        let linger = SessionLinger::default();
        let mut cache = ActivityCache::default();

        let g1 = cache.groups(&cards, UiLang::En, (None, None), &agents, 0, &linger, 5_000);
        let g2 = cache.groups(&cards, UiLang::En, (None, None), &agents, 0, &linger, 6_000);
        assert_eq!(cache.rebuilds(), 1);
        assert!(Rc::ptr_eq(&g1, &g2));
        assert_eq!(g1.rows().count(), 2);

        // Scope change invalidates.
        let repo_a = ProjectId(rocky_proto::paths::canonical_path("/repo-a", cfg!(windows)));
        let g3 = cache.groups(
            &cards,
            UiLang::En,
            (Some(&repo_a), None),
            &agents,
            0,
            &linger,
            6_000,
        );
        assert_eq!(cache.rebuilds(), 2);
        assert_eq!(g3.rows().count(), 1);

        // Language change invalidates.
        let _ = cache.groups(
            &cards,
            UiLang::Id,
            (Some(&repo_a), None),
            &agents,
            0,
            &linger,
            6_000,
        );
        assert_eq!(cache.rebuilds(), 3);

        // Search change invalidates even before reply arrives (search_generation bumps).
        let _ = cards.search("foo".into(), None, 2);
        let _ = cache.groups(
            &cards,
            UiLang::Id,
            (Some(&repo_a), None),
            &agents,
            0,
            &linger,
            6_000,
        );
        assert_eq!(cache.rebuilds(), 4);

        // Agent revision change invalidates.
        let _ = cache.groups(
            &cards,
            UiLang::Id,
            (Some(&repo_a), None),
            &agents,
            1,
            &linger,
            6_000,
        );
        assert_eq!(cache.rebuilds(), 5);
    }
}
