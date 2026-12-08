//! Background worker and wire-bounded router for the Knowledge Explorer (`rules`, `invariants`, `attempts`, `memory`).

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender, SyncSender};
use std::thread;
use std::time::Duration;

use rocky_proto::inbox::{InboxAction, InboxLane};
use rocky_proto::knowledge::{
    KNOWLEDGE_LIMIT_DEFAULT, KNOWLEDGE_LIMIT_MAX, KNOWLEDGE_WIRE_CAP, KnowledgeAction,
    KnowledgeDetail, KnowledgeItem, KnowledgeKind, KnowledgeStatusFilter,
};
use rocky_proto::paths::canonical_path;
use rocky_proto::pipe::{ServerMsg, encode};
use serde::Deserialize;

use crate::cli_bridge::{
    CliRunError, last_non_empty_line, run_node_cli_with_stdin, summarize_cli_stderr,
};
use crate::guard::records::read_cli;
use crate::inbox::state_store::{INBOX_STATE_VERSION, InboxStateRecord, append_inbox_state};
use crate::inbox::triage::{is_safe_rule_id, triage_item_id};

pub const KNOWLEDGE_QUERY_TIMEOUT: Duration = Duration::from_millis(3_000);
pub const KNOWLEDGE_ACTION_TIMEOUT: Duration = Duration::from_millis(10_000);
pub const KNOWLEDGE_REASON_MAX_CHARS: usize = 200;
const TRUNCATED_SUFFIX: &str = "… [truncated]";

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KnowledgeListJson {
    pub items: Vec<KnowledgeItem>,
    pub total_estimate: u32,
    pub next_cursor: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct KnowledgeDetailJson {
    pub detail: KnowledgeDetail,
}

#[derive(Debug, Clone)]
pub struct KnowledgeQueryRequest {
    pub repo_key: Option<String>,
    pub kind: KnowledgeKind,
    pub status: KnowledgeStatusFilter,
    pub search: Option<String>,
    pub cursor: Option<String>,
    pub limit: u32,
}

#[derive(Debug, Clone)]
pub struct KnowledgeDetailRequest {
    pub kind: KnowledgeKind,
    pub item_id: String,
    pub repo_key: Option<String>,
}

#[derive(Debug, Clone)]
pub struct KnowledgeActRequest {
    pub item_id: String,
    pub action: KnowledgeAction,
    pub reason: Option<String>,
    pub repo_key: Option<String>,
}

pub trait KnowledgeCli: Send + Sync {
    fn list_knowledge(
        &self,
        kind: KnowledgeKind,
        repo_root: Option<&Path>,
        status: KnowledgeStatusFilter,
        search: Option<&str>,
        cursor: Option<&str>,
        limit: u32,
    ) -> Result<KnowledgeListJson, CliRunError>;

    fn knowledge_detail(
        &self,
        kind: KnowledgeKind,
        item_id: &str,
        repo_root: Option<&Path>,
    ) -> Result<KnowledgeDetailJson, CliRunError>;

    fn run_rule_action(
        &self,
        repo_root: &Path,
        rule_id: &str,
        action: KnowledgeAction,
        reason: Option<&str>,
    ) -> Result<(), CliRunError>;
}

#[derive(Debug, Clone)]
pub struct NodeKnowledgeCli {
    rocky_home: PathBuf,
    query_timeout: Duration,
    action_timeout: Duration,
}

impl NodeKnowledgeCli {
    pub fn new(rocky_home: PathBuf) -> Self {
        Self {
            rocky_home,
            query_timeout: KNOWLEDGE_QUERY_TIMEOUT,
            action_timeout: KNOWLEDGE_ACTION_TIMEOUT,
        }
    }

    pub fn with_timeouts(
        rocky_home: PathBuf,
        query_timeout: Duration,
        action_timeout: Duration,
    ) -> Self {
        Self {
            rocky_home,
            query_timeout,
            action_timeout,
        }
    }
}

fn kind_arg(kind: KnowledgeKind) -> &'static str {
    match kind {
        KnowledgeKind::Rules => "rules",
        KnowledgeKind::Invariants => "invariants",
        KnowledgeKind::Attempts => "attempts",
        KnowledgeKind::Memory => "memory",
    }
}

fn status_arg(status: KnowledgeStatusFilter) -> &'static str {
    match status {
        KnowledgeStatusFilter::All => "all",
        KnowledgeStatusFilter::Active => "active",
        KnowledgeStatusFilter::NeedsReview => "needs_review",
        KnowledgeStatusFilter::Stale => "stale",
        KnowledgeStatusFilter::Retired => "retired",
    }
}

/// Sanitizes an optional reason string and bounds it to [`KNOWLEDGE_REASON_MAX_CHARS`] chars.
pub fn sanitize_knowledge_reason(reason: Option<&str>) -> Option<String> {
    let raw = reason?;
    let mut cleaned = String::with_capacity(raw.len().min(KNOWLEDGE_REASON_MAX_CHARS));
    let mut prev_space = false;
    let mut char_count = 0usize;
    for ch in raw.chars() {
        let mapped = if ch.is_control() || ch.is_whitespace() {
            ' '
        } else {
            ch
        };
        if mapped == ' ' {
            if !prev_space && !cleaned.is_empty() {
                if char_count + 1 > KNOWLEDGE_REASON_MAX_CHARS {
                    break;
                }
                cleaned.push(' ');
                char_count += 1;
                prev_space = true;
            }
        } else {
            if char_count + 1 > KNOWLEDGE_REASON_MAX_CHARS {
                break;
            }
            cleaned.push(mapped);
            char_count += 1;
            prev_space = false;
        }
    }
    let trimmed = cleaned.trim().to_string();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed)
    }
}

impl KnowledgeCli for NodeKnowledgeCli {
    fn list_knowledge(
        &self,
        kind: KnowledgeKind,
        repo_root: Option<&Path>,
        status: KnowledgeStatusFilter,
        search: Option<&str>,
        cursor: Option<&str>,
        limit: u32,
    ) -> Result<KnowledgeListJson, CliRunError> {
        let cli = read_cli(&self.rocky_home).ok_or(CliRunError::NoCli)?;
        let clamped_limit = if limit == 0 {
            KNOWLEDGE_LIMIT_DEFAULT
        } else {
            limit.clamp(1, KNOWLEDGE_LIMIT_MAX)
        };
        let mut args = vec![
            "knowledge".to_string(),
            "list".to_string(),
            "--kind".to_string(),
            kind_arg(kind).to_string(),
            "--status".to_string(),
            status_arg(status).to_string(),
            "--limit".to_string(),
            clamped_limit.to_string(),
        ];
        if let Some(root) = repo_root {
            args.push("--repo".to_string());
            args.push(root.to_string_lossy().into_owned());
        }
        if let Some(q) = search.map(str::trim).filter(|s| !s.is_empty()) {
            args.push("--search".to_string());
            args.push(q.to_string());
        }
        if let Some(c) = cursor
            .map(str::trim)
            .filter(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
        {
            args.push("--cursor".to_string());
            args.push(c.to_string());
        }
        args.push("--json".to_string());

        let cwd = repo_root.unwrap_or(&self.rocky_home);
        let out =
            run_node_cli_with_stdin(&cli, &self.rocky_home, cwd, &args, None, self.query_timeout)?;
        if out.code != Some(0) {
            return Err(CliRunError::Exit(
                out.code,
                summarize_cli_stderr(&out.stderr),
            ));
        }
        let line = last_non_empty_line(&out.stdout)?;
        serde_json::from_str::<KnowledgeListJson>(line)
            .map_err(|err| CliRunError::BadOutput(err.to_string()))
    }

    fn knowledge_detail(
        &self,
        kind: KnowledgeKind,
        item_id: &str,
        repo_root: Option<&Path>,
    ) -> Result<KnowledgeDetailJson, CliRunError> {
        if !is_safe_rule_id(item_id) {
            return Err(CliRunError::BadOutput(
                "Invalid knowledge item identifier.".to_string(),
            ));
        }
        let cli = read_cli(&self.rocky_home).ok_or(CliRunError::NoCli)?;
        let mut args = vec![
            "knowledge".to_string(),
            "detail".to_string(),
            "--kind".to_string(),
            kind_arg(kind).to_string(),
            "--id".to_string(),
            item_id.to_string(),
        ];
        if let Some(root) = repo_root {
            args.push("--repo".to_string());
            args.push(root.to_string_lossy().into_owned());
        }
        args.push("--json".to_string());

        let cwd = repo_root.unwrap_or(&self.rocky_home);
        let out =
            run_node_cli_with_stdin(&cli, &self.rocky_home, cwd, &args, None, self.query_timeout)?;
        if out.code != Some(0) {
            return Err(CliRunError::Exit(
                out.code,
                summarize_cli_stderr(&out.stderr),
            ));
        }
        let line = last_non_empty_line(&out.stdout)?;
        serde_json::from_str::<KnowledgeDetailJson>(line)
            .map_err(|err| CliRunError::BadOutput(err.to_string()))
    }

    fn run_rule_action(
        &self,
        repo_root: &Path,
        rule_id: &str,
        action: KnowledgeAction,
        reason: Option<&str>,
    ) -> Result<(), CliRunError> {
        if !is_safe_rule_id(rule_id) {
            return Err(CliRunError::BadOutput(
                "Invalid rule identifier.".to_string(),
            ));
        }
        if !repo_root.is_dir() {
            return Err(CliRunError::BadOutput(
                "Target repository directory was not found.".to_string(),
            ));
        }
        let args = build_knowledge_action_args(rule_id, action, reason)?;
        let cli = read_cli(&self.rocky_home).ok_or(CliRunError::NoCli)?;
        let out = run_node_cli_with_stdin(
            &cli,
            &self.rocky_home,
            repo_root,
            &args,
            None,
            self.action_timeout,
        )?;
        if out.code != Some(0) {
            return Err(CliRunError::Exit(
                out.code,
                summarize_cli_stderr(&out.stderr),
            ));
        }
        Ok(())
    }
}

pub fn build_knowledge_action_args(
    rule_id: &str,
    action: KnowledgeAction,
    reason: Option<&str>,
) -> Result<Vec<String>, CliRunError> {
    if !is_safe_rule_id(rule_id) {
        return Err(CliRunError::BadOutput(
            "Invalid rule identifier.".to_string(),
        ));
    }
    match action {
        KnowledgeAction::Accept => Ok(vec![
            "why".to_string(),
            "--accept".to_string(),
            rule_id.to_string(),
        ]),
        KnowledgeAction::Promote => Ok(vec![
            "invariants".to_string(),
            "--promote".to_string(),
            rule_id.to_string(),
            "--yes".to_string(),
        ]),
        KnowledgeAction::Retire => {
            let mut args = vec![
                "why".to_string(),
                "--retire".to_string(),
                rule_id.to_string(),
            ];
            if let Some(clean) = sanitize_knowledge_reason(reason)
                && !clean.starts_with("--")
            {
                args.push("--reason".to_string());
                args.push(clean);
            }
            Ok(args)
        }
        KnowledgeAction::NotUseful => Err(CliRunError::BadOutput(
            "not_useful is recorded locally in inbox-state.jsonl.".to_string(),
        )),
    }
}

fn truncate_with_marker(text: &str, max_bytes: usize) -> String {
    if text.len() <= max_bytes {
        return text.to_string();
    }
    let keep = max_bytes.saturating_sub(TRUNCATED_SUFFIX.len());
    let mut end = keep.min(text.len());
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    let mut out = text[..end].trim_end().to_string();
    out.push_str(TRUNCATED_SUFFIX);
    out
}

/// Ensures `ServerMsg::KnowledgeList` fits below `KNOWLEDGE_WIRE_CAP` (56 KiB),
/// trimming trailing items and rewinding `next_cursor` when needed.
pub fn cap_knowledge_list_msg(
    id: u64,
    kind: KnowledgeKind,
    mut items: Vec<KnowledgeItem>,
    total_estimate: u32,
    orig_next_cursor: Option<String>,
    offset: usize,
    revision: u64,
) -> ServerMsg {
    let orig_len = items.len();
    let mut next_cursor = orig_next_cursor;

    loop {
        let candidate = ServerMsg::KnowledgeList {
            id,
            kind,
            items: items.clone(),
            total_estimate,
            next_cursor: next_cursor.clone(),
            revision,
        };
        if encode(&candidate).len() <= KNOWLEDGE_WIRE_CAP {
            return candidate;
        }
        if items.len() > 1 {
            items.pop();
            next_cursor = Some((offset + items.len()).to_string());
            continue;
        }
        if let Some(item) = items.first_mut() {
            if item.excerpt.len() > 120 {
                item.excerpt = truncate_with_marker(&item.excerpt, item.excerpt.len() / 2);
                continue;
            }
            if item.title.len() > 64 {
                item.title = truncate_with_marker(&item.title, item.title.len() / 2);
                continue;
            }
            if !item.files.is_empty() {
                item.files.pop();
                continue;
            }
        }
        let _ = orig_len;
        return candidate;
    }
}

/// Ensures `ServerMsg::KnowledgeDetail` fits below `KNOWLEDGE_WIRE_CAP` (56 KiB),
/// trimming citations and truncating `body` with `… [truncated]` when needed.
pub fn cap_knowledge_detail_msg(id: u64, mut detail: KnowledgeDetail) -> ServerMsg {
    loop {
        let candidate = ServerMsg::KnowledgeDetail {
            id,
            detail: detail.clone(),
        };
        if encode(&candidate).len() <= KNOWLEDGE_WIRE_CAP {
            return candidate;
        }
        if !detail.citations.is_empty() {
            detail.citations.pop();
            continue;
        }
        if detail.body.len() > 256 {
            let next_cap = (detail.body.len() / 2).max(200);
            detail.body = truncate_with_marker(&detail.body, next_cap);
            continue;
        }
        if !detail.files.is_empty() {
            detail.files.pop();
            continue;
        }
        if !detail.symbols.is_empty() {
            detail.symbols.pop();
            continue;
        }
        if detail.title.len() > 64 {
            detail.title = truncate_with_marker(&detail.title, detail.title.len() / 2);
            continue;
        }
        return candidate;
    }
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

fn ack_err(id: u64, message: &str) -> ServerMsg {
    ServerMsg::Ack {
        id,
        ok: false,
        error: Some(message.to_string()),
        cleanup_errors: 0,
        notes: Vec::new(),
    }
}

fn resolve_repo_root(repo_key: Option<&str>, known_roots: &[String]) -> Option<PathBuf> {
    let raw = repo_key.map(str::trim).filter(|s| !s.is_empty())?;
    let target = canonical_path(raw, cfg!(windows));
    for candidate in known_roots {
        if canonical_path(candidate, cfg!(windows)) == target {
            return Some(PathBuf::from(candidate));
        }
    }
    let direct = PathBuf::from(raw);
    if direct.is_dir() {
        return Some(direct);
    }
    None
}

pub struct KnowledgeRouter<C: KnowledgeCli = NodeKnowledgeCli> {
    rocky_home: PathBuf,
    cli: C,
    revision: u64,
    rule_repos: HashMap<String, String>,
}

impl KnowledgeRouter<NodeKnowledgeCli> {
    pub fn new(rocky_home: PathBuf) -> Self {
        let cli = NodeKnowledgeCli::new(rocky_home.clone());
        Self::with_cli(rocky_home, cli)
    }
}

impl<C: KnowledgeCli> KnowledgeRouter<C> {
    pub fn with_cli(rocky_home: PathBuf, cli: C) -> Self {
        Self {
            rocky_home,
            cli,
            revision: 0,
            rule_repos: HashMap::new(),
        }
    }

    pub fn query(
        &mut self,
        id: u64,
        req: KnowledgeQueryRequest,
        known_roots: &[String],
    ) -> ServerMsg {
        let repo_root = resolve_repo_root(req.repo_key.as_deref(), known_roots);
        if req
            .repo_key
            .as_deref()
            .is_some_and(|k| !k.trim().is_empty())
            && repo_root.is_none()
        {
            return cap_knowledge_list_msg(id, req.kind, Vec::new(), 0, None, 0, self.revision);
        }
        let limit = if req.limit == 0 {
            KNOWLEDGE_LIMIT_DEFAULT
        } else {
            req.limit.clamp(1, KNOWLEDGE_LIMIT_MAX)
        };
        let offset = req
            .cursor
            .as_deref()
            .and_then(|c| c.trim().parse::<usize>().ok())
            .unwrap_or(0);

        match self.cli.list_knowledge(
            req.kind,
            repo_root.as_deref(),
            req.status,
            req.search.as_deref(),
            req.cursor.as_deref(),
            limit,
        ) {
            Ok(list) => {
                if req.kind == KnowledgeKind::Rules {
                    for item in &list.items {
                        if !item.repo_key.is_empty() {
                            self.rule_repos
                                .insert(item.id.clone(), item.repo_key.clone());
                        }
                    }
                }
                cap_knowledge_list_msg(
                    id,
                    req.kind,
                    list.items,
                    list.total_estimate,
                    list.next_cursor,
                    offset,
                    self.revision,
                )
            }
            Err(err) => ack_err(id, &err.to_string()),
        }
    }

    pub fn detail(
        &mut self,
        id: u64,
        req: KnowledgeDetailRequest,
        known_roots: &[String],
    ) -> ServerMsg {
        let clean_id = req.item_id.trim();
        if !is_safe_rule_id(clean_id) {
            return ack_err(id, "Invalid knowledge item identifier.");
        }
        let repo_root = resolve_repo_root(req.repo_key.as_deref(), known_roots);
        match self
            .cli
            .knowledge_detail(req.kind, clean_id, repo_root.as_deref())
        {
            Ok(res) => {
                if req.kind == KnowledgeKind::Rules && !res.detail.repo_key.is_empty() {
                    self.rule_repos
                        .insert(res.detail.id.clone(), res.detail.repo_key.clone());
                }
                cap_knowledge_detail_msg(id, res.detail)
            }
            Err(err) => ack_err(id, &err.to_string()),
        }
    }

    pub fn act(
        &mut self,
        id: u64,
        req: KnowledgeActRequest,
        known_roots: &[String],
        now_ms: u64,
    ) -> (ServerMsg, Option<u64>) {
        let clean_id = req.item_id.trim();
        if !is_safe_rule_id(clean_id) {
            return (ack_err(id, "Invalid rule identifier."), None);
        }
        let clean_reason = sanitize_knowledge_reason(req.reason.as_deref());

        if req.action == KnowledgeAction::NotUseful {
            let record = InboxStateRecord {
                v: INBOX_STATE_VERSION,
                ts_ms: now_ms,
                item_id: triage_item_id(clean_id),
                lane: InboxLane::RuleTriage,
                action: InboxAction::NotUseful,
                reason_code: Some("rule_triage".to_string()),
                snoozed_until_ms: None,
                reason: clean_reason,
            };
            if let Err(err) = append_inbox_state(&self.rocky_home, &record) {
                return (
                    ack_err(id, &format!("Could not save feedback state: {err}.")),
                    None,
                );
            }
            self.revision = self.revision.saturating_add(1);
            return (ack_ok(id), Some(self.revision));
        }

        let resolved_root =
            self.resolve_action_repo_root(clean_id, req.repo_key.as_deref(), known_roots);
        let Some(repo_root) = resolved_root else {
            return (
                ack_err(
                    id,
                    "Target repository root could not be resolved for this rule.",
                ),
                None,
            );
        };

        match self
            .cli
            .run_rule_action(&repo_root, clean_id, req.action, clean_reason.as_deref())
        {
            Ok(()) => {
                self.revision = self.revision.saturating_add(1);
                (ack_ok(id), Some(self.revision))
            }
            Err(err) => (ack_err(id, &err.to_string()), None),
        }
    }

    fn resolve_action_repo_root(
        &mut self,
        rule_id: &str,
        repo_key: Option<&str>,
        known_roots: &[String],
    ) -> Option<PathBuf> {
        if let Some(root) = resolve_repo_root(repo_key, known_roots) {
            return Some(root);
        }
        if let Some(cached_key) = self.rule_repos.get(rule_id).cloned()
            && let Some(root) = resolve_repo_root(Some(&cached_key), known_roots)
        {
            return Some(root);
        }
        if let Ok(detail) = self
            .cli
            .knowledge_detail(KnowledgeKind::Rules, rule_id, None)
            && !detail.detail.repo_key.is_empty()
        {
            self.rule_repos
                .insert(rule_id.to_string(), detail.detail.repo_key.clone());
            if let Some(root) = resolve_repo_root(Some(&detail.detail.repo_key), known_roots) {
                return Some(root);
            }
        }
        known_roots
            .iter()
            .map(PathBuf::from)
            .find(|path| path.is_dir())
    }
}

enum Work {
    Query {
        id: u64,
        req: KnowledgeQueryRequest,
        known_roots: Vec<String>,
        reply: SyncSender<ServerMsg>,
    },
    Detail {
        id: u64,
        req: KnowledgeDetailRequest,
        known_roots: Vec<String>,
        reply: SyncSender<ServerMsg>,
    },
    Act {
        id: u64,
        req: KnowledgeActRequest,
        known_roots: Vec<String>,
        now_ms: u64,
        reply: SyncSender<ServerMsg>,
    },
}

/// Non-blocking handle owned by the daemon main loop.
pub struct KnowledgeWorker {
    tx: Sender<Work>,
    updates: Receiver<(u64, Vec<String>, u64)>,
}

impl KnowledgeWorker {
    pub fn new(rocky_home: PathBuf) -> Self {
        let (tx, rx) = mpsc::channel::<Work>();
        let (upd_tx, updates) = mpsc::channel::<(u64, Vec<String>, u64)>();

        let _ = thread::Builder::new()
            .name("rocky-knowledge-worker".into())
            .spawn(move || {
                let mut router = KnowledgeRouter::new(rocky_home);
                while let Ok(work) = rx.recv() {
                    match work {
                        Work::Query {
                            id,
                            req,
                            known_roots,
                            reply,
                        } => {
                            let msg = router.query(id, req, &known_roots);
                            let _ = reply.send(msg);
                        }
                        Work::Detail {
                            id,
                            req,
                            known_roots,
                            reply,
                        } => {
                            let msg = router.detail(id, req, &known_roots);
                            let _ = reply.send(msg);
                        }
                        Work::Act {
                            id,
                            req,
                            mut known_roots,
                            now_ms,
                            reply,
                        } => {
                            let repo_hint = req.repo_key.clone();
                            let (msg, updated_rev) = router.act(id, req, &known_roots, now_ms);
                            let _ = reply.send(msg);
                            if let Some(rev) = updated_rev {
                                if let Some(hint) = repo_hint
                                    && !hint.trim().is_empty()
                                    && !known_roots.iter().any(|r| {
                                        canonical_path(r, cfg!(windows))
                                            == canonical_path(&hint, cfg!(windows))
                                    })
                                {
                                    known_roots.push(hint);
                                }
                                let _ = upd_tx.send((rev, known_roots, now_ms));
                            }
                        }
                    }
                }
            });

        Self { tx, updates }
    }

    pub fn query(
        &self,
        id: u64,
        req: KnowledgeQueryRequest,
        known_roots: Vec<String>,
        reply: SyncSender<ServerMsg>,
    ) {
        let _ = self.tx.send(Work::Query {
            id,
            req,
            known_roots,
            reply,
        });
    }

    pub fn detail(
        &self,
        id: u64,
        req: KnowledgeDetailRequest,
        known_roots: Vec<String>,
        reply: SyncSender<ServerMsg>,
    ) {
        let _ = self.tx.send(Work::Detail {
            id,
            req,
            known_roots,
            reply,
        });
    }

    pub fn act(
        &self,
        id: u64,
        req: KnowledgeActRequest,
        known_roots: Vec<String>,
        now_ms: u64,
        reply: SyncSender<ServerMsg>,
    ) {
        let _ = self.tx.send(Work::Act {
            id,
            req,
            known_roots,
            now_ms,
            reply,
        });
    }

    /// Drains `(new_revision, known_roots, now_ms)` tuples produced by successful `KnowledgeAct` calls.
    pub fn drain_updates(&self) -> Vec<(u64, Vec<String>, u64)> {
        let mut out = Vec::new();
        while let Ok(item) = self.updates.try_recv() {
            out.push(item);
        }
        out
    }
}
