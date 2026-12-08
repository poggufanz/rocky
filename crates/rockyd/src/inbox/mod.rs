//! Desktop Inbox two-lane attention router (`risky_changes` + `rule_triage`).
//!
//! Lane 1 classifies recent change cards deterministically in Rust.
//! Lane 2 delegates proposal reads and human lifecycle mutations strictly to Node CLI.
//! Local dismissals, snoozes, and `not_useful` feedback append only to
//! `<ROCKY_HOME>/inbox-state.jsonl`.

pub mod risky;
pub mod state_store;
pub mod triage;
pub mod worker;

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use rocky_proto::cards::Card;
use rocky_proto::inbox::{INBOX_BATCH_MAX, InboxAction, InboxLane, InboxSummary};
use rocky_proto::paths::canonical_path;
use rocky_proto::pipe::ServerMsg;

use self::risky::{build_risky_lane, risky_item_id};
use self::state_store::{
    INBOX_STATE_VERSION, InboxStateRecord, append_inbox_state, clamp_snooze_ms, read_inbox_state,
    sanitize_reason,
};
use self::triage::{
    MAX_TRIAGE_REPOS, NodeTriageCli, RepoProposals, TriageCli, build_triage_lane,
    normalize_triage_item_id,
};

/// Parameters for a single `InboxAct` operation.
#[derive(Debug, Clone)]
pub struct InboxActRequest {
    pub item_id: String,
    pub lane: InboxLane,
    pub action: InboxAction,
    pub snooze_ms: Option<u64>,
    pub reason: Option<String>,
    pub repo_key: Option<String>,
}

/// Parameters for a batch Lane 2 triage operation.
#[derive(Debug, Clone)]
pub struct InboxBatchActRequest {
    pub item_ids: Vec<String>,
    pub action: InboxAction,
    pub reason: Option<String>,
    pub repo_key: Option<String>,
}

/// Stateful attention router coordinating Lane 1, Lane 2, local state, and summary revisions.
pub struct InboxRouter<C: TriageCli = NodeTriageCli> {
    rocky_home: PathBuf,
    cli: C,
    summary: InboxSummary,
    /// Maps normalized Lane 1 item id -> `reason_code` from the most recent scan.
    risky_reasons: HashMap<String, String>,
    /// Maps Lane 2 `rule_id` -> repository root directory from the most recent query.
    rule_repos: HashMap<String, String>,
}

impl InboxRouter<NodeTriageCli> {
    pub fn new(rocky_home: PathBuf) -> Self {
        let cli = NodeTriageCli::new(rocky_home.clone());
        Self::with_cli(rocky_home, cli)
    }
}

impl<C: TriageCli> InboxRouter<C> {
    pub fn with_cli(rocky_home: PathBuf, cli: C) -> Self {
        Self {
            rocky_home,
            cli,
            summary: InboxSummary::default(),
            risky_reasons: HashMap::new(),
            rule_repos: HashMap::new(),
        }
    }

    pub fn summary(&self) -> InboxSummary {
        self.summary.clone()
    }

    /// Evaluates both inbox lanes and returns `(ServerMsg::InboxSnapshot, optional InboxSummary update)`.
    pub fn query(
        &mut self,
        id: u64,
        cards: &[Card],
        known_roots: &[String],
        repo_key: Option<&str>,
        include_snoozed: bool,
        now_ms: u64,
    ) -> (ServerMsg, Option<InboxSummary>) {
        let state = read_inbox_state(&self.rocky_home).unwrap_or_default();
        let (risky_changes, active_risky, reason_map) =
            build_risky_lane(cards, &state, repo_key, include_snoozed, now_ms);
        self.risky_reasons.extend(reason_map);

        let target_roots = select_triage_roots(cards, known_roots, repo_key);
        let mut repo_proposals = Vec::with_capacity(target_roots.len());
        for root in target_roots {
            if let Ok(payload) = self.cli.list_proposals(Path::new(&root)) {
                repo_proposals.push(RepoProposals {
                    repo_root: root,
                    payload,
                });
            }
        }
        let (rule_triage, active_triage, rule_repos) =
            build_triage_lane(repo_proposals, &state, include_snoozed, now_ms);
        self.rule_repos.extend(rule_repos);

        let updated = if repo_key.is_none() {
            self.update_summary(active_risky, active_triage, false)
        } else {
            None
        };

        let msg = ServerMsg::InboxSnapshot {
            id,
            revision: self.summary.revision,
            risky_changes,
            rule_triage,
        };
        (msg, updated)
    }

    /// Refreshes Lane 1 counts without spawning Node (used on new risky cards and periodic ticks).
    pub fn refresh_risky_summary(&mut self, cards: &[Card], now_ms: u64) -> Option<InboxSummary> {
        let state = read_inbox_state(&self.rocky_home).unwrap_or_default();
        let (_, active_risky, reason_map) = build_risky_lane(cards, &state, None, false, now_ms);
        self.risky_reasons.extend(reason_map);
        self.update_summary(active_risky, self.summary.triage_count, false)
    }

    /// Executes one user action on a single Lane 1 or Lane 2 item.
    pub fn act(
        &mut self,
        id: u64,
        req: InboxActRequest,
        cards: &[Card],
        known_roots: &[String],
        now_ms: u64,
    ) -> (ServerMsg, Option<InboxSummary>) {
        let clean_item_id = req.item_id.trim();
        if clean_item_id.is_empty() {
            return (
                ack_err(id, "Item identifier is required.", Vec::new()),
                None,
            );
        }

        match req.lane {
            InboxLane::RiskyChange => self.act_risky(id, req, cards, now_ms),
            InboxLane::RuleTriage => self.act_triage(id, req, cards, known_roots, now_ms),
        }
    }

    fn act_risky(
        &mut self,
        id: u64,
        req: InboxActRequest,
        cards: &[Card],
        now_ms: u64,
    ) -> (ServerMsg, Option<InboxSummary>) {
        if !matches!(
            req.action,
            InboxAction::Acknowledge | InboxAction::Snooze | InboxAction::NotUseful
        ) {
            return (
                ack_err(
                    id,
                    "Action is not valid for risky change items.",
                    Vec::new(),
                ),
                None,
            );
        }

        let item_id = normalize_risky_item_id(req.item_id.trim());
        let reason_code = self.resolve_risky_reason_code(&item_id, cards);
        let snoozed_until_ms = if req.action == InboxAction::Snooze {
            Some(now_ms.saturating_add(clamp_snooze_ms(req.snooze_ms)))
        } else {
            None
        };
        let record = InboxStateRecord {
            v: INBOX_STATE_VERSION,
            ts_ms: now_ms,
            item_id,
            lane: InboxLane::RiskyChange,
            action: req.action,
            reason_code,
            snoozed_until_ms,
            reason: sanitize_reason(req.reason.as_deref()),
        };
        if let Err(err) = append_inbox_state(&self.rocky_home, &record) {
            return (
                ack_err(
                    id,
                    &format!("Could not save inbox state: {err}."),
                    Vec::new(),
                ),
                None,
            );
        }

        let state = read_inbox_state(&self.rocky_home).unwrap_or_default();
        let (_, active_risky, reason_map) = build_risky_lane(cards, &state, None, false, now_ms);
        self.risky_reasons.extend(reason_map);
        let updated = self.update_summary(active_risky, self.summary.triage_count, true);
        (ack_ok(id), updated)
    }

    fn act_triage(
        &mut self,
        id: u64,
        req: InboxActRequest,
        cards: &[Card],
        known_roots: &[String],
        now_ms: u64,
    ) -> (ServerMsg, Option<InboxSummary>) {
        let Some((item_id, rule_id)) = normalize_triage_item_id(&req.item_id) else {
            return (ack_err(id, "Invalid rule identifier.", Vec::new()), None);
        };

        match req.action {
            InboxAction::Acknowledge => {
                return (
                    ack_err(id, "Action is not valid for rule triage items.", Vec::new()),
                    None,
                );
            }
            InboxAction::Snooze | InboxAction::NotUseful => {
                let snoozed_until_ms = if req.action == InboxAction::Snooze {
                    Some(now_ms.saturating_add(clamp_snooze_ms(req.snooze_ms)))
                } else {
                    None
                };
                let record = InboxStateRecord {
                    v: INBOX_STATE_VERSION,
                    ts_ms: now_ms,
                    item_id,
                    lane: InboxLane::RuleTriage,
                    action: req.action,
                    reason_code: Some("rule_triage".to_string()),
                    snoozed_until_ms,
                    reason: sanitize_reason(req.reason.as_deref()),
                };
                if let Err(err) = append_inbox_state(&self.rocky_home, &record) {
                    return (
                        ack_err(
                            id,
                            &format!("Could not save inbox state: {err}."),
                            Vec::new(),
                        ),
                        None,
                    );
                }
            }
            InboxAction::Accept | InboxAction::Promote | InboxAction::Retire => {
                let Some(repo_root) = self.resolve_rule_repo_root(
                    &rule_id,
                    req.repo_key.as_deref(),
                    cards,
                    known_roots,
                ) else {
                    return (
                        ack_err(
                            id,
                            "Target repository root could not be resolved for this rule.",
                            Vec::new(),
                        ),
                        None,
                    );
                };
                if let Err(err) = self.cli.run_rule_action(
                    Path::new(&repo_root),
                    &rule_id,
                    req.action,
                    req.reason.as_deref(),
                ) {
                    return (ack_err(id, &err.to_string(), Vec::new()), None);
                }
            }
        }

        let updated = self.recompute_full_summary(cards, known_roots, now_ms, true);
        (ack_ok(id), updated)
    }

    /// Executes a batch `accept`, `retire`, or `not_useful` action on up to 20 Lane 2 items.
    pub fn batch_act(
        &mut self,
        id: u64,
        req: InboxBatchActRequest,
        cards: &[Card],
        known_roots: &[String],
        now_ms: u64,
    ) -> (ServerMsg, Option<InboxSummary>) {
        if !matches!(
            req.action,
            InboxAction::Accept | InboxAction::Retire | InboxAction::NotUseful
        ) {
            return (
                ack_err(
                    id,
                    "Batch action supports only accept, retire, or not_useful.",
                    Vec::new(),
                ),
                None,
            );
        }
        if req.item_ids.is_empty() {
            return (
                ack_err(id, "At least one item identifier is required.", Vec::new()),
                None,
            );
        }
        if req.item_ids.len() > INBOX_BATCH_MAX {
            return (
                ack_err(
                    id,
                    &format!("Batch action accepts at most {INBOX_BATCH_MAX} items."),
                    Vec::new(),
                ),
                None,
            );
        }

        let mut seen: HashSet<String> = HashSet::new();
        let mut total = 0usize;
        let mut succeeded = 0usize;
        let mut failures: Vec<String> = Vec::new();

        for raw_id in req.item_ids {
            let trimmed = raw_id.trim();
            if !seen.insert(trimmed.to_string()) {
                continue;
            }
            total += 1;
            let Some((item_id, rule_id)) = normalize_triage_item_id(trimmed) else {
                failures.push(format!("{trimmed}: Invalid rule identifier."));
                continue;
            };
            match req.action {
                InboxAction::NotUseful => {
                    let record = InboxStateRecord {
                        v: INBOX_STATE_VERSION,
                        ts_ms: now_ms,
                        item_id,
                        lane: InboxLane::RuleTriage,
                        action: InboxAction::NotUseful,
                        reason_code: Some("rule_triage".to_string()),
                        snoozed_until_ms: None,
                        reason: sanitize_reason(req.reason.as_deref()),
                    };
                    match append_inbox_state(&self.rocky_home, &record) {
                        Ok(()) => succeeded += 1,
                        Err(err) => {
                            failures.push(format!("{rule_id}: Could not save inbox state: {err}."));
                        }
                    }
                }
                InboxAction::Accept | InboxAction::Retire => {
                    let Some(repo_root) = self.resolve_rule_repo_root(
                        &rule_id,
                        req.repo_key.as_deref(),
                        cards,
                        known_roots,
                    ) else {
                        failures.push(format!(
                            "{rule_id}: Target repository root could not be resolved."
                        ));
                        continue;
                    };
                    match self.cli.run_rule_action(
                        Path::new(&repo_root),
                        &rule_id,
                        req.action,
                        req.reason.as_deref(),
                    ) {
                        Ok(()) => succeeded += 1,
                        Err(err) => failures.push(format!("{rule_id}: {err}")),
                    }
                }
                _ => unreachable!(),
            }
        }

        let updated = if succeeded > 0 {
            self.recompute_full_summary(cards, known_roots, now_ms, true)
        } else {
            None
        };

        if failures.is_empty() {
            (ack_ok(id), updated)
        } else {
            let failed = failures.len();
            let summary = format!("{failed} of {total} batch items failed.");
            (ack_err(id, &summary, failures), updated)
        }
    }

    fn recompute_full_summary(
        &mut self,
        cards: &[Card],
        known_roots: &[String],
        now_ms: u64,
        force_bump: bool,
    ) -> Option<InboxSummary> {
        let state = read_inbox_state(&self.rocky_home).unwrap_or_default();
        let (_, active_risky, reason_map) = build_risky_lane(cards, &state, None, false, now_ms);
        self.risky_reasons.extend(reason_map);

        let target_roots = select_triage_roots(cards, known_roots, None);
        let mut repo_proposals = Vec::with_capacity(target_roots.len());
        for root in target_roots {
            if let Ok(payload) = self.cli.list_proposals(Path::new(&root)) {
                repo_proposals.push(RepoProposals {
                    repo_root: root,
                    payload,
                });
            }
        }
        let (_, active_triage, rule_repos) =
            build_triage_lane(repo_proposals, &state, false, now_ms);
        self.rule_repos.extend(rule_repos);

        self.update_summary(active_risky, active_triage, force_bump)
    }

    fn update_summary(
        &mut self,
        risky_count: u32,
        triage_count: u32,
        force_bump: bool,
    ) -> Option<InboxSummary> {
        let counts_changed =
            self.summary.risky_count != risky_count || self.summary.triage_count != triage_count;
        if !counts_changed && !force_bump {
            return None;
        }
        self.summary.revision = self.summary.revision.saturating_add(1);
        self.summary.risky_count = risky_count;
        self.summary.triage_count = triage_count;
        Some(self.summary.clone())
    }

    fn resolve_risky_reason_code(&self, item_id: &str, cards: &[Card]) -> Option<String> {
        if let Some(code) = self.risky_reasons.get(item_id) {
            return Some(code.clone());
        }
        let card_id = item_id.strip_prefix("risky:").unwrap_or(item_id);
        cards
            .iter()
            .filter(|card| card.card_id == card_id)
            .max_by_key(|card| card.rev)
            .and_then(risky::classify_card)
            .map(|matched| matched.reason_code.to_string())
    }

    fn resolve_rule_repo_root(
        &self,
        rule_id: &str,
        repo_key: Option<&str>,
        cards: &[Card],
        known_roots: &[String],
    ) -> Option<String> {
        if let Some(key) = repo_key.map(str::trim).filter(|s| !s.is_empty()) {
            if let Some(matched) = find_matching_root(key, cards, known_roots) {
                return Some(matched);
            }
            if Path::new(key).is_dir() {
                return Some(key.to_string());
            }
        }
        if let Some(cached) = self.rule_repos.get(rule_id)
            && Path::new(cached).is_dir()
        {
            return Some(cached.clone());
        }
        select_triage_roots(cards, known_roots, None)
            .into_iter()
            .next()
    }
}

fn normalize_risky_item_id(raw: &str) -> String {
    if raw.starts_with("risky:") {
        raw.to_string()
    } else {
        risky_item_id(raw)
    }
}

fn find_matching_root(key: &str, cards: &[Card], known_roots: &[String]) -> Option<String> {
    let want = canonical_path(key, cfg!(windows));
    if want.is_empty() {
        return None;
    }
    for root in known_roots {
        if canonical_path(root, cfg!(windows)) == want && Path::new(root).is_dir() {
            return Some(root.clone());
        }
    }
    for card in cards {
        for candidate in card.main_root.iter().chain(std::iter::once(&card.root)) {
            if canonical_path(candidate, cfg!(windows)) == want && Path::new(candidate).is_dir() {
                return Some(candidate.clone());
            }
        }
    }
    None
}

/// Selects up to [`MAX_TRIAGE_REPOS`] existing repository root directories to query for Lane 2.
pub fn select_triage_roots(
    cards: &[Card],
    known_roots: &[String],
    repo_key: Option<&str>,
) -> Vec<String> {
    if let Some(key) = repo_key.map(str::trim).filter(|s| !s.is_empty()) {
        if let Some(matched) = find_matching_root(key, cards, known_roots) {
            return vec![matched];
        }
        if Path::new(key).is_dir() {
            return vec![key.to_string()];
        }
        return Vec::new();
    }

    let mut ordered: Vec<(u64, String)> = Vec::new();
    for card in cards {
        let ts = card.ended_ms.unwrap_or(card.started_ms);
        if !card.root.trim().is_empty() {
            ordered.push((ts, card.root.clone()));
        }
        if let Some(main) = card.main_root.as_deref().filter(|s| !s.trim().is_empty()) {
            ordered.push((ts, main.to_string()));
        }
    }
    ordered.sort_by(|a, b| b.0.cmp(&a.0));

    let mut seen: HashSet<String> = HashSet::new();
    let mut roots: Vec<String> = Vec::new();

    let candidates = ordered
        .into_iter()
        .map(|(_, root)| root)
        .chain(known_roots.iter().cloned());

    for candidate in candidates {
        if roots.len() >= MAX_TRIAGE_REPOS {
            break;
        }
        let canon = canonical_path(&candidate, cfg!(windows));
        if canon.is_empty() || !seen.insert(canon) {
            continue;
        }
        if Path::new(&candidate).is_dir() {
            roots.push(candidate);
        }
    }
    roots
}

fn ack_ok(id: u64) -> ServerMsg {
    ServerMsg::Ack {
        id,
        ok: true,
        error: None,
        cleanup_errors: 0,
        notes: Vec::new(),
    }
}

fn ack_err(id: u64, message: &str, notes: Vec<String>) -> ServerMsg {
    ServerMsg::Ack {
        id,
        ok: false,
        error: Some(message.to_string()),
        cleanup_errors: 0,
        notes,
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::sync::{Arc, Mutex};

    use rocky_proto::cards::{
        Block, BlockVia, CARD_VERSION, CardStatus, Coverage, CoverageState, Importance, Label,
    };
    use rocky_proto::inbox::{InboxAction, InboxLane, RuleTriageKind};
    use tempfile::TempDir;

    use super::triage::{ProposalJsonEntry, ProposalsJson, TriageCliError};
    use super::*;

    #[derive(Clone, Debug, PartialEq, Eq)]
    struct RecordedAction {
        repo_key: String,
        rule_id: String,
        action: InboxAction,
        reason: Option<String>,
    }

    #[derive(Clone, Default)]
    struct FakeTriageCli {
        proposals: Arc<Mutex<HashMap<String, ProposalsJson>>>,
        actions: Arc<Mutex<Vec<RecordedAction>>>,
        fail_rule_id: Arc<Mutex<Option<String>>>,
    }

    impl TriageCli for FakeTriageCli {
        fn list_proposals(&self, repo_root: &Path) -> Result<ProposalsJson, TriageCliError> {
            let key = canonical_path(&repo_root.to_string_lossy(), cfg!(windows));
            self.proposals
                .lock()
                .unwrap()
                .get(&key)
                .cloned()
                .ok_or(TriageCliError::InvalidRepoRoot)
        }

        fn run_rule_action(
            &self,
            repo_root: &Path,
            rule_id: &str,
            action: InboxAction,
            reason: Option<&str>,
        ) -> Result<(), TriageCliError> {
            if self.fail_rule_id.lock().unwrap().as_deref() == Some(rule_id) {
                return Err(TriageCliError::Exit(
                    Some(1),
                    format!("No recorded reason found with id {rule_id}"),
                ));
            }
            let key = canonical_path(&repo_root.to_string_lossy(), cfg!(windows));
            self.actions.lock().unwrap().push(RecordedAction {
                repo_key: key.clone(),
                rule_id: rule_id.to_string(),
                action,
                reason: reason.map(str::to_string),
            });
            if let Some(p) = self.proposals.lock().unwrap().get_mut(&key) {
                p.pending.retain(|e| e.id != rule_id);
                p.stale.retain(|e| e.id != rule_id);
            }
            Ok(())
        }
    }

    fn real_temp_dir() -> (TempDir, PathBuf) {
        let dir = TempDir::new().unwrap();
        let canonical = fs::canonicalize(dir.path()).unwrap();
        (dir, canonical)
    }

    fn risky_card(card_id: &str, root: &str, ts: u64) -> Card {
        Card {
            v: CARD_VERSION,
            card_id: card_id.into(),
            rev: 1,
            repo_id: "r1".into(),
            root: root.into(),
            main_root: Some(root.into()),
            branch: Some("main".into()),
            session_id: "s1".into(),
            agent_id: String::new(),
            agent_type: "claude".into(),
            parent_card_id: None,
            started_ms: ts.saturating_sub(500),
            ended_ms: Some(ts),
            status: CardStatus::Done,
            prompt: "Update auth".into(),
            prompt_truncated: false,
            importance: Importance::High,
            blocks: vec![Block {
                seq: 1,
                path: "src/auth.rs".into(),
                symbol: None,
                labels: vec![Label::ErrorHandlingRemoved {}],
                importance: Importance::High,
                via: BlockVia::Edit,
                tool_use_ids: Vec::new(),
                bash: None,
                before: None,
                after: None,
                recorded: true,
                line: Some(12),
                added: Some(0),
                removed: Some(3),
                quote: None,
            }],
            more_count: 0,
            flow: Vec::new(),
            flow_more: 0,
            outside_count: 0,
            coverage: Coverage {
                state: CoverageState::Full,
                reasons: Vec::new(),
            },
            reads: Vec::new(),
            reads_more: 0,
            sequence: None,
        }
    }

    #[test]
    fn router_handles_query_actions_batch_and_revision_updates() {
        let (_tmp, root) = real_temp_dir();
        let home = root.join("home");
        let repo = root.join("repo");
        fs::create_dir_all(&repo).unwrap();
        let repo_str = repo.to_string_lossy().into_owned();
        let repo_key = canonical_path(&repo_str, cfg!(windows));
        let now = 1_800_000_000_000;

        let cli = FakeTriageCli::default();
        cli.proposals.lock().unwrap().insert(
            repo_key.clone(),
            ProposalsJson {
                v: 1,
                cwd: repo_str.clone(),
                pending: vec![ProposalJsonEntry {
                    id: "rat-1".into(),
                    tier: "test-anchored".into(),
                    anchor_status: "fresh".into(),
                    files: vec!["src/auth.rs".into()],
                    excerpt: "Keep auth guard.".into(),
                    ts: now - 2_000,
                }],
                stale: vec![ProposalJsonEntry {
                    id: "rat-2".into(),
                    tier: "candidate".into(),
                    anchor_status: "stale".into(),
                    files: vec!["src/old.rs".into()],
                    excerpt: "Legacy rule.".into(),
                    ts: now - 3_000,
                }],
            },
        );

        let cards = vec![risky_card("c1", &repo_str, now - 1_000)];
        let roots = vec![repo_str.clone()];
        let mut router = InboxRouter::with_cli(home.clone(), cli.clone());

        let (snap, updated) = router.query(1, &cards, &roots, None, false, now);
        assert_eq!(
            updated,
            Some(InboxSummary {
                revision: 1,
                risky_count: 1,
                triage_count: 2,
            })
        );
        let ServerMsg::InboxSnapshot {
            revision,
            risky_changes,
            rule_triage,
            ..
        } = snap
        else {
            panic!("expected InboxSnapshot");
        };
        assert_eq!(revision, 1);
        assert_eq!(risky_changes.items.len(), 1);
        assert_eq!(rule_triage.items.len(), 2);
        assert_eq!(rule_triage.items[0].kind, RuleTriageKind::Proposal);
        assert_eq!(rule_triage.items[1].kind, RuleTriageKind::Stale);

        // Lane 1 NotUseful persists to inbox-state.jsonl with reason_code.
        let (ack, upd2) = router.act(
            2,
            InboxActRequest {
                item_id: "risky:c1".into(),
                lane: InboxLane::RiskyChange,
                action: InboxAction::NotUseful,
                snooze_ms: None,
                reason: Some("Intentional cleanup.".into()),
                repo_key: None,
            },
            &cards,
            &roots,
            now + 100,
        );
        assert!(matches!(
            ack,
            ServerMsg::Ack {
                id: 2,
                ok: true,
                ..
            }
        ));
        assert_eq!(
            upd2,
            Some(InboxSummary {
                revision: 2,
                risky_count: 0,
                triage_count: 2,
            })
        );
        let folded = read_inbox_state(&home).unwrap();
        assert_eq!(
            folded.not_useful_count(InboxLane::RiskyChange, "error_handling_removed"),
            1
        );

        // Lane 2 Promote delegates to CLI.
        let (ack_p, upd3) = router.act(
            3,
            InboxActRequest {
                item_id: "triage:rat-1".into(),
                lane: InboxLane::RuleTriage,
                action: InboxAction::Promote,
                snooze_ms: None,
                reason: None,
                repo_key: None,
            },
            &cards,
            &roots,
            now + 200,
        );
        assert!(matches!(
            ack_p,
            ServerMsg::Ack {
                id: 3,
                ok: true,
                ..
            }
        ));
        assert_eq!(
            upd3,
            Some(InboxSummary {
                revision: 3,
                risky_count: 0,
                triage_count: 1,
            })
        );

        // Batch retire handles partial failures and rejects > 20 ids or unsupported actions.
        let (bad_action, _) = router.batch_act(
            4,
            InboxBatchActRequest {
                item_ids: vec!["triage:rat-2".into()],
                action: InboxAction::Promote,
                reason: None,
                repo_key: None,
            },
            &cards,
            &roots,
            now + 300,
        );
        assert!(matches!(
            bad_action,
            ServerMsg::Ack {
                id: 4,
                ok: false,
                ..
            }
        ));

        let (too_many, _) = router.batch_act(
            5,
            InboxBatchActRequest {
                item_ids: (0..21).map(|i| format!("triage:r-{i}")).collect(),
                action: InboxAction::Retire,
                reason: None,
                repo_key: None,
            },
            &cards,
            &roots,
            now + 300,
        );
        assert!(matches!(
            too_many,
            ServerMsg::Ack {
                id: 5,
                ok: false,
                ..
            }
        ));

        *cli.fail_rule_id.lock().unwrap() = Some("rat-missing".into());
        let (partial, upd4) = router.batch_act(
            6,
            InboxBatchActRequest {
                item_ids: vec!["triage:rat-2".into(), "triage:rat-missing".into()],
                action: InboxAction::Retire,
                reason: Some("Stale".into()),
                repo_key: None,
            },
            &cards,
            &roots,
            now + 400,
        );
        let ServerMsg::Ack {
            ok, error, notes, ..
        } = partial
        else {
            panic!("expected Ack");
        };
        assert!(!ok);
        assert_eq!(error.as_deref(), Some("1 of 2 batch items failed."));
        assert_eq!(notes.len(), 1);
        assert_eq!(
            upd4,
            Some(InboxSummary {
                revision: 4,
                risky_count: 0,
                triage_count: 0,
            })
        );
        assert!(!home.join("memory.jsonl").exists());
    }
}
