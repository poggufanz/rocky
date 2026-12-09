//! Pure model for the Flow view: which files each agent read and changed,
//! built only from the change cards the desk already holds.
//!
//! A lane is one agent (a session's main agent or one of its subagents). A
//! file node is one path in one repo. An edge says a lane read or changed a
//! file, with how many turns did so. Nothing here is inferred: reads come
//! from the card's Read-tool paths, changes from its blocks.

use std::cmp::Reverse;
use std::collections::{BTreeMap, HashMap};
use std::rc::Rc;

use rocky_proto::cards::{Card, CardStatus};
use rocky_proto::pipe::{AgentStatus, Status, TimelineKind};

use crate::atlas_model::ProjectId;
use crate::card_detail_model::{Step, recorded_timeline};
use crate::cards_model::{
    ActivitySummary, CardsModel, card_project, card_repo_locator, prompt_title, repo_name,
    sanitize_single_line, workspace_project,
};
use crate::i18n::UiLang;
use crate::now_model::SessionLinger;
use crate::view::{Model, is_active_status, session_agent_rank};

/// Most lanes drawn; older agents beyond this are counted, not drawn.
pub const MAX_LANES: usize = 8;
/// Most file nodes drawn; the least-touched files beyond this are counted.
pub const MAX_FILES: usize = 14;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionTab {
    pub id: String,
    pub harness: Option<String>,
    pub title: String,
    pub status: Status,
    pub last_ms: u64,
    pub last_step_ms: Option<u64>,
}

pub struct SessionTabs<'a> {
    pub recent: Vec<&'a SessionTab>,
    pub earlier: Vec<&'a SessionTab>,
    pub selected: Option<&'a SessionTab>,
}

#[derive(Debug)]
pub struct WorkspaceProject {
    pub id: ProjectId,
    pub name: Option<String>,
    pub locator: Option<String>,
    pub status: Status,
    pub last_ms: u64,
    pub sessions: Vec<SessionTab>,
}

pub(crate) fn remember_flow_project(
    project: &mut Option<ProjectId>,
    projects: &[WorkspaceProject],
) -> bool {
    if project
        .as_ref()
        .is_some_and(|id| projects.iter().any(|row| row.id == *id))
    {
        return false;
    }
    let next = projects.first().map(|row| row.id.clone());
    let changed = *project != next;
    *project = next;
    changed
}

#[derive(Default)]
struct ProjectSessions {
    name: Option<String>,
    locator: Option<String>,
    sessions: BTreeMap<String, SessionTab>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ProjectsCacheKey {
    history_rev: u64,
    agents_rev: u64,
    timelines_rev: u64,
    linger_rev: u64,
    lang: UiLang,
}

/// Revision-based memoization cache for [`workspace_projects`], eliminating
/// `BTreeMap`/`Vec` allocations and re-sorting during scroll and hover redraws.
#[derive(Debug, Default)]
pub(crate) struct ProjectsCache {
    key: Option<ProjectsCacheKey>,
    valid_until: Option<u64>,
    projects: Rc<Vec<WorkspaceProject>>,
    generation: u64,
    #[cfg(test)]
    rebuilds: usize,
}

impl ProjectsCache {
    pub(crate) fn projects(
        &mut self,
        history: &CardsModel,
        model: &Model,
        linger: &SessionLinger,
        now_ms: u64,
        lang: UiLang,
    ) -> Rc<Vec<WorkspaceProject>> {
        let key = ProjectsCacheKey {
            history_rev: history.revision(),
            agents_rev: model.agents_revision(),
            timelines_rev: model.timelines_revision(),
            linger_rev: linger.revision(),
            lang,
        };
        let expired = self.valid_until.is_some_and(|until| now_ms >= until);
        if expired || self.key.as_ref() != Some(&key) {
            self.projects = Rc::new(workspace_projects(
                history.items(),
                model,
                linger,
                now_ms,
                lang,
            ));
            self.valid_until = linger.next_expiry_after(now_ms);
            self.key = Some(key);
            self.generation = self.generation.wrapping_add(1);
            #[cfg(test)]
            {
                self.rebuilds += 1;
            }
        }
        Rc::clone(&self.projects)
    }

    pub(crate) fn generation(&self) -> u64 {
        self.generation
    }

    #[cfg(test)]
    pub(crate) fn rebuilds(&self) -> usize {
        self.rebuilds
    }
}

/// Projects stay available through saved cards, even after the daemon drops a session.
pub fn workspace_projects(
    cards: &[Card],
    model: &Model,
    linger: &SessionLinger,
    now_ms: u64,
    lang: UiLang,
) -> Vec<WorkspaceProject> {
    let mut projects = BTreeMap::<ProjectId, ProjectSessions>::new();
    for card in cards {
        let project = projects.entry(card_project(card)).or_default();
        let id = card.session_id.clone();
        let at = card.ended_ms.unwrap_or(card.started_ms);
        let last_step = card
            .flow
            .iter()
            .map(|step| step.end_ms.or(step.start_ms).unwrap_or(at))
            .max()
            .or_else(|| (!card.blocks.is_empty() || !card.reads.is_empty()).then_some(at));
        let existing = project.sessions.get_mut(&id);
        if let Some(tab) = existing
            && tab.last_ms >= at
        {
            tab.last_step_ms = tab.last_step_ms.max(last_step);
            continue;
        }
        let previous_step = project.sessions.get(&id).and_then(|s| s.last_step_ms);
        project.name = project.name.take().or_else(|| repo_name(card));
        project.locator = project.locator.take().or_else(|| card_repo_locator(card));
        project.sessions.insert(
            id.clone(),
            SessionTab {
                id,
                harness: None,
                title: prompt_title(&card.prompt, lang),
                status: if card.status == CardStatus::Failed {
                    Status::Failed
                } else {
                    Status::Done
                },
                last_ms: at,
                last_step_ms: previous_step.max(last_step),
            },
        );
    }
    let mut live_sessions = BTreeMap::<_, (&AgentStatus, Status)>::new();
    for agent in model.agents().values() {
        live_sessions
            .entry((workspace_project(agent), agent.key.session_id.as_str()))
            .and_modify(|best| {
                if session_agent_rank(agent) < session_agent_rank(best.0) {
                    *best = (agent, agent.status);
                }
            })
            .or_insert((agent, agent.status));
    }
    for (agent, _) in linger
        .visible(now_ms)
        .filter(|(a, _)| !model.agents().contains_key(&a.key))
    {
        live_sessions
            .entry((workspace_project(agent), agent.key.session_id.as_str()))
            .or_insert((agent, Status::Ended));
    }
    for ((project, _), (agent, status)) in live_sessions {
        merge_live_session(
            projects.entry(project).or_default(),
            model,
            agent,
            status,
            lang,
        );
    }
    let mut rows: Vec<_> = projects
        .into_iter()
        .map(|(id, group)| {
            let mut sessions: Vec<_> = group.sessions.into_values().collect();
            sessions.sort_by_key(|s| (status_rank(s.status), Reverse(s.last_ms)));
            WorkspaceProject {
                id,
                name: group.name,
                locator: group.locator,
                status: sessions[0].status,
                last_ms: sessions.iter().map(|s| s.last_ms).max().unwrap_or(0),
                sessions,
            }
        })
        .collect();
    rows.sort_by_key(|p| (!is_active_status(p.status), Reverse(p.last_ms)));
    rows
}

pub(crate) fn session_agent<'a>(
    model: &'a Model,
    project: &ProjectId,
    session: &str,
) -> Option<&'a AgentStatus> {
    model
        .agents()
        .values()
        .filter(|a| a.key.session_id == session && workspace_project(a) == *project)
        .min_by(|a, b| session_agent_rank(a).cmp(&session_agent_rank(b)))
}

fn merge_live_session(
    project: &mut ProjectSessions,
    model: &Model,
    agent: &AgentStatus,
    status: Status,
    lang: UiLang,
) {
    let id = agent.key.session_id.clone();
    let summary = ActivitySummary::agent(agent, lang);
    project.name = summary.project.or(project.name.take());
    project.locator = summary.project_locator.or(project.locator.take());
    let tab = project
        .sessions
        .entry(id.clone())
        .or_insert_with(|| SessionTab {
            id,
            harness: None,
            title: summary.title.clone(),
            status,
            last_ms: 0,
            last_step_ms: None,
        });
    if agent
        .prompt
        .as_ref()
        .is_some_and(|p| !p.text.trim().is_empty())
    {
        tab.title = summary.title;
    }
    tab.harness.clone_from(&agent.harness);
    tab.status = status;
    tab.last_ms = tab.last_ms.max(agent.last_event_ms);
    let latest = model
        .timeline(&agent.key)
        .unwrap_or_default()
        .iter()
        .filter(|e| matches!(e.kind, TimelineKind::Tool | TimelineKind::NeedsYou))
        .map(|e| e.ms)
        .max();
    tab.last_step_ms = tab.last_step_ms.max(latest);
}

fn status_rank(status: Status) -> u8 {
    match status {
        Status::NeedsYou => 0,
        Status::Working => 1,
        _ => 2,
    }
}

pub fn session_tabs<'a>(
    sessions: &'a [SessionTab],
    selected: Option<&str>,
    now_ms: u64,
) -> SessionTabs<'a> {
    let (recent, earlier): (Vec<_>, Vec<_>) = sessions.iter().partition(|s| {
        is_active_status(s.status)
            || s.last_step_ms
                .is_some_and(|at| now_ms.saturating_sub(at) < 600_000)
    });
    let selected = match selected {
        Some(id) => sessions.iter().find(|s| s.id == id),
        None => recent.first().copied(),
    };
    SessionTabs {
        recent,
        earlier,
        selected,
    }
}

pub(crate) fn session_cards<'a>(
    cards: &'a [Card],
    project: &ProjectId,
    session: &str,
) -> Vec<&'a Card> {
    cards
        .iter()
        .filter(|c| c.session_id == session && card_project(c) == *project)
        .collect()
}

pub struct RecordedTurn {
    pub card_id: String,
    pub title: String,
    pub started_ms: u64,
    pub steps: Vec<Step>,
    pub more: Option<String>,
}

pub(crate) fn recorded_turns(cards: &[&Card], lang: UiLang) -> Vec<RecordedTurn> {
    let mut turns: Vec<_> = cards
        .iter()
        .map(|card| {
            let (steps, more) = recorded_timeline(card, lang);
            RecordedTurn {
                card_id: card.card_id.clone(),
                title: prompt_title(&card.prompt, lang),
                started_ms: card.started_ms,
                steps,
                more,
            }
        })
        .collect();
    turns.sort_by_key(|turn| Reverse(turn.started_ms));
    turns
}

/// Identity of one agent across its turns.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct LaneKey {
    pub session_id: String,
    pub agent_id: String,
}

/// Identity of one file: repo label plus display path.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct FileKey {
    pub repo: String,
    pub path: String,
}

/// What an agent did to a file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum EdgeKind {
    Read,
    Change,
}

/// One agent row on the left.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Lane {
    pub key: LaneKey,
    /// Repo name for a main agent, agent type for a subagent.
    pub label: String,
    /// Short session id, so two sessions in one repo stay apart.
    pub short_id: String,
    /// Index of the main-agent lane this subagent branched from.
    pub parent: Option<usize>,
    /// The agent's latest turn is still open.
    pub working: bool,
    /// Latest card of this agent; clicking the lane opens it.
    pub latest_card: String,
    pub last_ms: u64,
}

/// One file row on the right.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileNode {
    pub key: FileKey,
    /// Path as shown: last two segments, with the repo when several repos show.
    pub label: String,
    /// Full display path for the tooltip.
    pub full: String,
    /// Distinct lanes that read the file.
    pub readers: u32,
    /// Distinct lanes that changed the file.
    pub changers: u32,
    /// Latest card that touched this file; clicking the row opens it.
    pub latest_card: String,
}

/// True when two or more distinct lanes changed this file.
pub fn is_shared_hotspot(node: &FileNode) -> bool {
    node.changers >= 2
}

/// One lane-to-file link.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Edge {
    pub lane: usize,
    pub file: usize,
    pub kind: EdgeKind,
    /// Turns of this lane that touched the file this way.
    pub turns: u32,
}

/// Everything the Flow view draws.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FlowGraph {
    pub lanes: Vec<Lane>,
    pub files: Vec<FileNode>,
    pub edges: Vec<Edge>,
    /// Agents with activity that did not fit.
    pub hidden_lanes: usize,
    /// Files with activity that did not fit.
    pub hidden_files: usize,
    /// Turns the graph was built from.
    pub turns: usize,
}

impl FlowGraph {
    pub fn is_empty(&self) -> bool {
        self.edges.is_empty()
    }
}

struct LaneAcc {
    key: LaneKey,
    label: String,
    working: bool,
    latest_card: String,
    last_ms: u64,
}

struct FileAcc {
    key: FileKey,
    last_ms: u64,
    latest_card: String,
}

/// Builds the graph from cards. Order of `cards` does not matter. `working`
/// lists agents the live status shows working: a turn still open has no
/// card in the list yet, so its lane is marked from the status instead.
pub fn build(cards: &[Card], working: &[LaneKey]) -> FlowGraph {
    build_from(cards, working)
}

pub(crate) fn build_from<'a>(
    cards: impl IntoIterator<Item = &'a Card>,
    working: &[LaneKey],
) -> FlowGraph {
    let mut lanes: HashMap<LaneKey, LaneAcc> = HashMap::new();
    let mut files: HashMap<FileKey, FileAcc> = HashMap::new();
    let mut edges: HashMap<(LaneKey, FileKey, EdgeKind), u32> = HashMap::new();
    let mut turns = 0usize;

    for card in cards {
        let repo = repo_name(card).unwrap_or_default();
        let lane_key = LaneKey {
            session_id: card.session_id.clone(),
            agent_id: card.agent_id.clone(),
        };
        let at = card.ended_ms.unwrap_or(card.started_ms);
        let mut touched: Vec<(FileKey, EdgeKind)> = Vec::new();
        for block in &card.blocks {
            touched.push((file_key(&repo, &block.path), EdgeKind::Change));
        }
        for path in &card.reads {
            touched.push((file_key(&repo, path), EdgeKind::Read));
        }
        touched.retain(|(k, _)| !k.path.is_empty());
        touched.sort();
        touched.dedup();
        let working = card.status == CardStatus::Open;
        if touched.is_empty() && !working {
            continue;
        }
        turns += 1;

        let lane = lanes.entry(lane_key.clone()).or_insert_with(|| LaneAcc {
            key: lane_key.clone(),
            label: lane_label(card, &repo),
            working: false,
            latest_card: card.card_id.clone(),
            last_ms: 0,
        });
        if at >= lane.last_ms {
            lane.last_ms = at;
            lane.latest_card = card.card_id.clone();
            lane.working = working;
        }

        for (fk, kind) in touched {
            let file = files.entry(fk.clone()).or_insert_with(|| FileAcc {
                key: fk.clone(),
                last_ms: 0,
                latest_card: card.card_id.clone(),
            });
            if at >= file.last_ms {
                file.last_ms = at;
                file.latest_card = card.card_id.clone();
            }
            *edges.entry((lane_key.clone(), fk, kind)).or_default() += 1;
        }
    }

    let (mut lane_order, hidden_lanes) = order_lanes(lanes.into_values().collect());
    for lane in lane_order.iter_mut() {
        lane.working |= working.contains(&lane.key);
    }
    let lane_index: HashMap<LaneKey, usize> = lane_order
        .iter()
        .enumerate()
        .map(|(i, l)| (l.key.clone(), i))
        .collect();

    // Score files only by edges of drawn lanes; a change weighs more than a read.
    let mut score: HashMap<FileKey, u32> = HashMap::new();
    for ((lk, fk, kind), n) in &edges {
        if lane_index.contains_key(lk) {
            let w = match kind {
                EdgeKind::Change => 3,
                EdgeKind::Read => 1,
            };
            *score.entry(fk.clone()).or_default() += w * n;
        }
    }
    let mut ranked: Vec<FileAcc> = files
        .into_values()
        .filter(|f| score.contains_key(&f.key))
        .collect();
    ranked.sort_by(|a, b| {
        score[&b.key]
            .cmp(&score[&a.key])
            .then(b.last_ms.cmp(&a.last_ms))
            .then(a.key.cmp(&b.key))
    });
    let hidden_files = ranked.len().saturating_sub(MAX_FILES);
    let ranked = keep_files(ranked, &edges, &lane_order);

    // Barycenter order: each file sits near the lanes that touch it, so
    // strands cross less. Ties keep the rank order.
    let mut placed: Vec<(f32, usize, FileAcc)> = ranked
        .into_iter()
        .enumerate()
        .map(|(rank, f)| {
            let (sum, n) = edges
                .keys()
                .filter(|(_, fk, _)| fk == &f.key)
                .filter_map(|(lk, _, _)| lane_index.get(lk))
                .fold((0usize, 0usize), |(s, n), i| (s + i, n + 1));
            let center = if n == 0 { 0.0 } else { sum as f32 / n as f32 };
            (center, rank, f)
        })
        .collect();
    placed.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));

    let multi_repo = {
        let mut repos: Vec<&str> = placed.iter().map(|(_, _, f)| f.key.repo.as_str()).collect();
        repos.sort_unstable();
        repos.dedup();
        repos.len() > 1
    };
    let file_index: HashMap<FileKey, usize> = placed
        .iter()
        .enumerate()
        .map(|(i, (_, _, f))| (f.key.clone(), i))
        .collect();

    let mut out_edges: Vec<Edge> = edges
        .iter()
        .filter_map(|((lk, fk, kind), n)| {
            Some(Edge {
                lane: *lane_index.get(lk)?,
                file: *file_index.get(fk)?,
                kind: *kind,
                turns: *n,
            })
        })
        .collect();
    out_edges.sort_by_key(|e| (e.lane, e.file, e.kind));

    let file_nodes: Vec<FileNode> = placed
        .into_iter()
        .map(|(_, _, f)| {
            let readers = count_lanes(&out_edges, file_index[&f.key], EdgeKind::Read);
            let changers = count_lanes(&out_edges, file_index[&f.key], EdgeKind::Change);
            let short = short_path(&f.key.path);
            let (label, full) = if multi_repo && !f.key.repo.is_empty() {
                (
                    format!("{} \u{203a} {short}", f.key.repo),
                    format!("{} \u{203a} {}", f.key.repo, f.key.path),
                )
            } else {
                (short, f.key.path.clone())
            };
            FileNode {
                key: f.key,
                label,
                full,
                readers,
                changers,
                latest_card: f.latest_card,
            }
        })
        .collect();

    FlowGraph {
        lanes: lane_order,
        files: file_nodes,
        edges: out_edges,
        hidden_lanes,
        hidden_files,
        turns,
    }
}

/// Keeps `MAX_FILES` of the ranked files. Each drawn lane first keeps its own
/// best-ranked file, so no agent shows without a strand; the rest go by rank.
fn keep_files(
    ranked: Vec<FileAcc>,
    edges: &HashMap<(LaneKey, FileKey, EdgeKind), u32>,
    lanes: &[Lane],
) -> Vec<FileAcc> {
    if ranked.len() <= MAX_FILES {
        return ranked;
    }
    let mut keep = vec![false; ranked.len()];
    let mut kept = 0usize;
    for lane in lanes {
        if kept == MAX_FILES {
            break;
        }
        let best = ranked.iter().position(|f| {
            edges
                .keys()
                .any(|(lk, fk, _)| lk == &lane.key && fk == &f.key)
        });
        if let Some(i) = best
            && !keep[i]
        {
            keep[i] = true;
            kept += 1;
        }
    }
    for flag in keep.iter_mut() {
        if kept == MAX_FILES {
            break;
        }
        if !*flag {
            *flag = true;
            kept += 1;
        }
    }
    ranked
        .into_iter()
        .zip(keep)
        .filter_map(|(f, k)| k.then_some(f))
        .collect()
}

fn count_lanes(edges: &[Edge], file: usize, kind: EdgeKind) -> u32 {
    let n = edges
        .iter()
        .filter(|e| e.file == file && e.kind == kind)
        .count();
    u32::try_from(n).unwrap_or(u32::MAX)
}

fn file_key(repo: &str, path: &str) -> FileKey {
    FileKey {
        repo: repo.to_string(),
        path: sanitize_single_line(path).replace('\\', "/"),
    }
}

/// Empty for a main agent outside any repo: the view names it in the UI
/// language.
fn lane_label(card: &Card, repo: &str) -> String {
    if card.agent_id.is_empty() {
        repo.to_string()
    } else {
        let kind = sanitize_single_line(&card.agent_type);
        let kind = kind.trim();
        if kind.is_empty() {
            "subagent".to_string()
        } else {
            kind.to_string()
        }
    }
}

/// Main agents newest first, each followed by its subagents newest first.
/// Subagents whose main agent has no card become their own top-level lane.
fn order_lanes(all: Vec<LaneAcc>) -> (Vec<Lane>, usize) {
    let total = all.len();
    let mut mains: Vec<LaneAcc> = Vec::new();
    let mut subs: Vec<LaneAcc> = Vec::new();
    for l in all {
        if l.key.agent_id.is_empty() {
            mains.push(l);
        } else {
            subs.push(l);
        }
    }
    let main_sessions: Vec<String> = mains.iter().map(|m| m.key.session_id.clone()).collect();
    let (attached, orphans): (Vec<LaneAcc>, Vec<LaneAcc>) = subs
        .into_iter()
        .partition(|s| main_sessions.contains(&s.key.session_id));
    mains.extend(orphans);
    let newest_first = |a: &LaneAcc, b: &LaneAcc| b.last_ms.cmp(&a.last_ms).then(a.key.cmp(&b.key));
    mains.sort_by(newest_first);
    let mut attached = attached;
    attached.sort_by(newest_first);

    let mut out: Vec<Lane> = Vec::new();
    for m in mains {
        if out.len() >= MAX_LANES {
            break;
        }
        let parent_idx = out.len();
        let is_main = m.key.agent_id.is_empty();
        let session = m.key.session_id.clone();
        out.push(to_lane(m, None));
        if !is_main {
            continue;
        }
        for s in attached.iter().filter(|s| s.key.session_id == session) {
            if out.len() >= MAX_LANES {
                break;
            }
            out.push(to_lane_ref(s, Some(parent_idx)));
        }
    }
    let hidden = total.saturating_sub(out.len());
    (out, hidden)
}

fn to_lane(l: LaneAcc, parent: Option<usize>) -> Lane {
    to_lane_ref(&l, parent)
}

fn to_lane_ref(l: &LaneAcc, parent: Option<usize>) -> Lane {
    Lane {
        key: l.key.clone(),
        label: l.label.clone(),
        short_id: l.key.session_id.chars().take(6).collect(),
        parent,
        working: l.working,
        latest_card: l.latest_card.clone(),
        last_ms: l.last_ms,
    }
}

/// Last two path segments, so the file name always shows.
fn short_path(path: &str) -> String {
    let segs: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
    if segs.len() <= 2 {
        segs.join("/")
    } else {
        format!("\u{2026}/{}", segs[segs.len() - 2..].join("/"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rocky_proto::cards::{
        BashInfo, Block, BlockVia, Coverage, CoverageState, FlowKind, FlowStep, Importance,
    };

    #[test]
    fn command_edit_counts_distinct_recorded_paths_per_timeline_step() {
        let mut card = card("commands", "session", "", 1_000, &[], &[]);
        let bash = |seq, path| Block {
            seq,
            via: BlockVia::Bash,
            bash: Some(BashInfo {
                cmd: "same command text".into(),
                candidates: 1,
            }),
            ..block(path)
        };
        card.blocks = vec![
            bash(1, "src/a.rs"),
            bash(2, "src/a.rs"),
            bash(3, "tests/a.rs"),
            Block {
                seq: 4,
                ..block("src/direct.rs")
            },
            Block {
                recorded: false,
                ..bash(5, "src/unrecorded.rs")
            },
            Block {
                tool_use_ids: vec!["legacy-id".into()],
                ..bash(6, "src/other.rs")
            },
        ];
        let step = |kind, seqs, tool_use_id: Option<&str>| FlowStep {
            kind,
            text: "same command text".into(),
            ok: true,
            dur_ms: 50,
            seqs,
            exit_code: None,
            error: None,
            start_ms: None,
            end_ms: None,
            cwd: None,
            tool_use_id: tool_use_id.map(str::to_owned),
            desc: None,
        };
        card.flow = vec![
            step(FlowKind::Cmd, vec![1, 2, 2, 3, 4, 5, 99], Some("legacy-id")),
            step(FlowKind::Cmd, vec![], None),
            step(FlowKind::Cmd, vec![6], None),
            step(FlowKind::Edit, vec![4], None),
        ];
        let turns = recorded_turns(&[&card], UiLang::En);
        assert_eq!(
            turns[0]
                .steps
                .iter()
                .map(|step| step.edited_files)
                .collect::<Vec<_>>(),
            [2, 0, 1, 0]
        );
    }

    #[test]
    fn workspace_round_two_flow_falls_back_only_when_the_selected_project_disappears() {
        let project = |id: &str| WorkspaceProject {
            id: ProjectId(id.into()),
            name: Some(id.into()),
            locator: None,
            status: Status::Done,
            last_ms: 0,
            sessions: Vec::new(),
        };
        let mut remembered = None;
        remember_flow_project(&mut remembered, &[project("live"), project("archived")]);
        assert_eq!(remembered, Some(ProjectId("live".into())));
        remember_flow_project(&mut remembered, &[project("archived"), project("live")]);
        assert_eq!(remembered, Some(ProjectId("live".into())));
        remember_flow_project(&mut remembered, &[project("archived")]);
        assert_eq!(remembered, Some(ProjectId("archived".into())));
        remember_flow_project(&mut remembered, &[]);
        assert_eq!(remembered, None);
    }

    #[test]
    fn workspace_review_activity_search_keeps_flow_history_cursor_and_project_selection() {
        use crate::cards_model::WorkspaceCards;
        use rocky_proto::pipe::{ClientMsg, ServerMsg};

        let mut lists = WorkspaceCards::default();
        let archived = card("archive", "first", "", 100, &["a.rs"], &[]);
        let first_project = card_project(&archived);
        lists.history.request_first_page(1);
        lists
            .history
            .on_cards(1, vec![archived], Some("before:100".into()), Vec::new());
        let projects = |lists: &WorkspaceCards| {
            workspace_projects(
                lists.history.items(),
                &Model::new(),
                &SessionLinger::default(),
                100,
                UiLang::En,
            )
        };
        let mut selected = None;
        remember_flow_project(&mut selected, &projects(&lists));
        assert_eq!(selected.as_ref(), Some(&first_project));
        assert!(matches!(
            lists.search("no matches".into(), None, 2),
            Some(ClientMsg::Cards { query: Some(_), .. })
        ));
        let response = ServerMsg::Cards {
            id: 2,
            items: Vec::new(),
            next: None,
            translations: Vec::new(),
        };
        lists
            .listing_for(&response)
            .on_cards(2, Vec::new(), None, Vec::new());
        assert!(lists.activity_list().items().is_empty());
        assert_eq!(
            session_cards(lists.history.items(), &first_project, "first").len(),
            1
        );

        let mut newer = card("new", "second", "", 200, &["b.rs"], &[]);
        newer.root = "C:/work/other".into();
        let push = ServerMsg::Card {
            item: newer.clone(),
        };
        lists.listing_for(&push).on_push(newer);
        let reordered = projects(&lists);
        assert_ne!(reordered[0].id, first_project);
        remember_flow_project(&mut selected, &reordered);
        assert_eq!(selected.as_ref(), Some(&first_project));
        assert!(
            matches!(lists.request_more(true, 3), Some(ClientMsg::Cards { query: None, before: Some(cursor), .. }) if cursor == "before:100")
        );
        assert!(lists.search(String::new(), None, 4).is_none());
        assert_eq!(lists.activity_list().items().len(), 2);
    }

    #[test]
    fn workspace_history_tabs_and_charts_stay_within_the_selected_project() {
        let mut picked = card("picked", "session", "", 680_000, &["src/a.rs"], &[]);
        picked.prompt = "[T3 Code: the agent in T3 thread \"abc\" sent this message, not the user.]\n\nReview the patch.".into();
        let mut other_repo = card("other-project", "session", "", 690_000, &["src/b.rs"], &[]);
        other_repo.root = "C:/work/notes".into();
        let cards = [
            picked,
            other_repo,
            card("other-session", "second", "", 100_000, &["src/c.rs"], &[]),
        ];
        let model = Model::new();
        let projects = workspace_projects(
            &cards,
            &model,
            &SessionLinger::default(),
            700_000,
            UiLang::En,
        );
        let project = projects
            .iter()
            .find(|p| p.name.as_deref() == Some("rocky"))
            .unwrap();
        let tabs = session_tabs(&project.sessions, Some("session"), 700_000);
        assert_eq!(tabs.selected.unwrap().title, "Review the patch.");
        assert_eq!(tabs.recent.len(), 1);
        assert_eq!(tabs.earlier[0].id, "second");
        assert!(
            session_tabs(&project.sessions, Some("unavailable"), 700_000)
                .selected
                .is_none()
        );
        let chosen = session_cards(&cards, &project.id, "session");
        assert_eq!(
            chosen
                .iter()
                .map(|c| c.card_id.as_str())
                .collect::<Vec<_>>(),
            ["picked"]
        );
        assert_eq!(
            recorded_turns(&chosen, UiLang::En)[0].title,
            "Review the patch."
        );
        let graph = build_from(chosen, &[]);
        assert_eq!(graph.lanes.len(), 1);
        assert_eq!(graph.files[0].key.path, "src/a.rs");
    }

    #[test]
    fn workspace_flow_tabs_hide_idle_sessions_with_no_recent_steps_until_selected() {
        let session = |id: &str, status, last_step_ms| SessionTab {
            id: id.into(),
            harness: None,
            title: id.into(),
            status,
            last_ms: 700_000,
            last_step_ms,
        };
        let sessions = [
            session("past", Status::Idle, Some(100_000)),
            session("current", Status::Done, Some(100_001)),
            session("running", Status::Working, None),
            session("empty", Status::Idle, None),
        ];
        let tabs = session_tabs(&sessions, None, 700_000);
        assert_eq!(
            tabs.recent
                .iter()
                .map(|s| s.id.as_str())
                .collect::<Vec<_>>(),
            ["current", "running"]
        );
        assert_eq!(
            tabs.earlier
                .iter()
                .map(|s| s.id.as_str())
                .collect::<Vec<_>>(),
            ["past", "empty"]
        );
        assert_eq!(tabs.selected.map(|s| s.id.as_str()), Some("current"));
        let earlier = session_tabs(&sessions, Some("past"), 700_000);
        assert_eq!(earlier.selected.map(|s| s.id.as_str()), Some("past"));
        assert!(
            session_tabs(&sessions[..1], None, 700_000)
                .selected
                .is_none()
        );
    }

    fn block(path: &str) -> Block {
        Block {
            seq: 1,
            path: path.to_string(),
            symbol: None,
            labels: Vec::new(),
            importance: Importance::None,
            via: BlockVia::Edit,
            tool_use_ids: Vec::new(),
            bash: None,
            before: None,
            after: None,
            recorded: true,
            line: None,
            added: None,
            removed: None,
            quote: None,
        }
    }

    fn card(
        id: &str,
        session: &str,
        agent: &str,
        at: u64,
        changed: &[&str],
        read: &[&str],
    ) -> Card {
        Card {
            v: 1,
            card_id: id.to_string(),
            rev: 1,
            repo_id: "r".to_string(),
            root: "C:/work/rocky".to_string(),
            main_root: None,
            branch: None,
            session_id: session.to_string(),
            agent_id: agent.to_string(),
            agent_type: if agent.is_empty() {
                String::new()
            } else {
                "Explore".to_string()
            },
            parent_card_id: None,
            started_ms: at,
            ended_ms: Some(at),
            status: CardStatus::Done,
            prompt: String::new(),
            prompt_truncated: false,
            importance: Importance::None,
            blocks: changed.iter().map(|p| block(p)).collect(),
            more_count: 0,
            flow: Vec::new(),
            flow_more: 0,
            outside_count: 0,
            coverage: Coverage {
                state: CoverageState::Full,
                reasons: Vec::new(),
            },
            reads: read.iter().map(|p| p.to_string()).collect(),
            reads_more: 0,
            sequence: None,
            cwd: None,
        }
    }

    #[test]
    fn empty_cards_make_empty_graph() {
        let g = build(&[], &[]);
        assert!(g.is_empty());
        assert_eq!(g.turns, 0);
    }

    #[test]
    fn reads_and_changes_become_separate_edges() {
        let g = build(
            &[card(
                "c1",
                "s1",
                "",
                10,
                &["src/a.ts"],
                &["src/a.ts", "src/b.ts"],
            )],
            &[],
        );
        assert_eq!(g.lanes.len(), 1);
        assert_eq!(g.lanes[0].label, "rocky");
        assert_eq!(g.files.len(), 2);
        let kinds: Vec<EdgeKind> = g.edges.iter().map(|e| e.kind).collect();
        assert_eq!(kinds.iter().filter(|k| **k == EdgeKind::Change).count(), 1);
        assert_eq!(kinds.iter().filter(|k| **k == EdgeKind::Read).count(), 2);
        let a = g.files.iter().find(|f| f.key.path == "src/a.ts").unwrap();
        assert_eq!((a.readers, a.changers), (1, 1));
    }

    #[test]
    fn turns_of_one_agent_add_up_on_one_edge() {
        let g = build(
            &[
                card("c1", "s1", "", 10, &["src/a.ts"], &[]),
                card("c2", "s1", "", 20, &["src/a.ts"], &[]),
            ],
            &[],
        );
        assert_eq!(g.lanes.len(), 1);
        assert_eq!(g.lanes[0].latest_card, "c2");
        assert_eq!(g.edges.len(), 1);
        assert_eq!(g.edges[0].turns, 2);
        assert_eq!(g.files[0].latest_card, "c2");
    }

    #[test]
    fn subagent_lane_branches_from_its_main_agent() {
        let g = build(
            &[
                card("c1", "s1", "", 30, &["src/a.ts"], &[]),
                card("c2", "s1", "ag1", 20, &[], &["src/b.ts"]),
                card("c3", "s2", "", 40, &["src/c.ts"], &[]),
            ],
            &[],
        );
        let labels: Vec<(&str, Option<usize>)> = g
            .lanes
            .iter()
            .map(|l| (l.label.as_str(), l.parent))
            .collect();
        // s2 is newest, then s1 with its Explore subagent under it.
        assert_eq!(
            labels,
            vec![("rocky", None), ("rocky", None), ("Explore", Some(1))]
        );
        assert_eq!(g.lanes[0].key.session_id, "s2");
    }

    #[test]
    fn orphan_subagent_stands_alone() {
        let g = build(&[card("c2", "s1", "ag1", 20, &["src/b.ts"], &[])], &[]);
        assert_eq!(g.lanes.len(), 1);
        assert_eq!(g.lanes[0].parent, None);
        assert_eq!(g.lanes[0].label, "Explore");
    }

    #[test]
    fn every_drawn_lane_keeps_a_file_when_files_overflow() {
        // s1 changes many files and outranks s2's single read; s2 still
        // keeps that read so its lane is not left without a strand.
        let many: Vec<String> = (0..MAX_FILES + 4).map(|i| format!("a/{i}.ts")).collect();
        let many_refs: Vec<&str> = many.iter().map(String::as_str).collect();
        let g = build(
            &[
                card("c1", "s1", "", 20, &many_refs, &[]),
                card("c2", "s2", "", 10, &[], &["b/only.ts"]),
            ],
            &[],
        );
        assert_eq!(g.files.len(), MAX_FILES);
        let s2 = g
            .lanes
            .iter()
            .position(|l| l.key.session_id == "s2")
            .unwrap();
        assert!(g.edges.iter().any(|e| e.lane == s2));
    }

    #[test]
    fn repo_less_main_agent_label_is_left_to_the_view() {
        let mut c = card("c1", "s1", "", 10, &["x.ts"], &[]);
        c.root = String::new();
        let g = build(&[c], &[]);
        assert_eq!(g.lanes[0].label, "");
    }

    #[test]
    fn idle_turn_without_files_is_skipped_but_open_turn_shows() {
        let mut open = card("c2", "s2", "", 20, &[], &[]);
        open.status = CardStatus::Open;
        open.ended_ms = None;
        let g = build(&[card("c1", "s1", "", 10, &[], &[]), open], &[]);
        assert_eq!(g.turns, 1);
        assert_eq!(g.lanes.len(), 1);
        assert!(g.lanes[0].working);
        assert!(g.is_empty());
    }

    #[test]
    fn files_capped_with_changes_ranked_over_reads() {
        let reads: Vec<String> = (0..MAX_FILES + 5).map(|i| format!("r/{i}.ts")).collect();
        let read_refs: Vec<&str> = reads.iter().map(String::as_str).collect();
        let g = build(
            &[card("c1", "s1", "", 10, &["z/changed.ts"], &read_refs)],
            &[],
        );
        assert_eq!(g.files.len(), MAX_FILES);
        assert_eq!(g.hidden_files, 6);
        assert!(g.files.iter().any(|f| f.key.path == "z/changed.ts"));
    }

    #[test]
    fn lanes_capped_and_counted() {
        let cards: Vec<Card> = (0..MAX_LANES + 2)
            .map(|i| {
                card(
                    &format!("c{i}"),
                    &format!("s{i}"),
                    "",
                    i as u64,
                    &["src/a.ts"],
                    &[],
                )
            })
            .collect();
        let g = build(&cards, &[]);
        assert_eq!(g.lanes.len(), MAX_LANES);
        assert_eq!(g.hidden_lanes, 2);
        // Newest sessions win the space.
        assert_eq!(g.lanes[0].key.session_id, format!("s{}", MAX_LANES + 1));
    }

    #[test]
    fn several_repos_prefix_file_labels() {
        let mut other = card("c2", "s2", "", 20, &["src/a.ts"], &[]);
        other.root = "C:/work/notes".to_string();
        let g = build(&[card("c1", "s1", "", 10, &["src/a.ts"], &[]), other], &[]);
        assert_eq!(g.files.len(), 2);
        assert!(g.files.iter().all(|f| f.label.contains(" \u{203a} ")));
    }

    #[test]
    fn short_path_keeps_file_name() {
        assert_eq!(short_path("a.ts"), "a.ts");
        assert_eq!(short_path("src/a.ts"), "src/a.ts");
        assert_eq!(short_path("crates/desk/src/a.rs"), "\u{2026}/src/a.rs");
    }

    #[test]
    fn files_sit_near_the_lanes_that_touch_them() {
        let g = build(
            &[
                card("c1", "s1", "", 30, &["top.ts"], &[]),
                card("c2", "s2", "", 20, &["bottom.ts"], &[]),
            ],
            &[],
        );
        assert_eq!(g.files[0].key.path, "top.ts");
        assert_eq!(g.files[1].key.path, "bottom.ts");
    }

    #[test]
    fn live_working_status_marks_the_lane() {
        let working = [LaneKey {
            session_id: "s1".to_string(),
            agent_id: String::new(),
        }];
        let cards = [
            card("c1", "s1", "", 10, &["a.ts"], &[]),
            card("c2", "s2", "", 20, &["b.ts"], &[]),
        ];
        let g = build(&cards, &working);
        let lit: Vec<(&str, bool)> = g
            .lanes
            .iter()
            .map(|l| (l.key.session_id.as_str(), l.working))
            .collect();
        assert_eq!(lit, vec![("s2", false), ("s1", true)]);
    }

    #[test]
    fn shared_hotspot_needs_two_changers() {
        let node = |readers, changers| FileNode {
            key: FileKey {
                repo: "r".into(),
                path: "src/a.rs".into(),
            },
            label: "src/a.rs".into(),
            full: "src/a.rs".into(),
            readers,
            changers,
            latest_card: "c1".into(),
        };
        assert!(!is_shared_hotspot(&node(1, 1)));
        assert!(is_shared_hotspot(&node(0, 2)));
    }

    #[test]
    fn projects_cache_memoizes_and_invalidates_on_revision_or_lang() {
        let mut history = CardsModel::new();
        let req = history.request_first_page(1);
        let id = match req {
            rocky_proto::pipe::ClientMsg::Cards { id, .. } => id,
            _ => unreachable!(),
        };
        history.on_cards(
            id,
            vec![card("c1", "s1", "", 1_000, &["a.rs"], &[])],
            None,
            vec![],
        );
        let model = Model::new();
        let linger = SessionLinger::default();
        let mut cache = ProjectsCache::default();

        let first = cache.projects(&history, &model, &linger, 2_000, UiLang::En);
        let second = cache.projects(&history, &model, &linger, 3_000, UiLang::En);
        assert_eq!(cache.rebuilds(), 1);
        assert!(Rc::ptr_eq(&first, &second));

        // Changing language invalidates.
        let third = cache.projects(&history, &model, &linger, 3_000, UiLang::Id);
        assert_eq!(cache.rebuilds(), 2);
        assert!(!Rc::ptr_eq(&second, &third));

        // Pushing a new card bumps history revision and invalidates.
        history.on_push(card("c2", "s2", "", 4_000, &["b.rs"], &[]));
        let fourth = cache.projects(&history, &model, &linger, 4_000, UiLang::Id);
        assert_eq!(cache.rebuilds(), 3);
        assert_eq!(fourth[0].sessions.len(), 2);
    }
}
