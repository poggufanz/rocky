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
            if let Some(meta) = item.attempt_meta.as_mut()
                && meta.primary_cmd.len() > 120
            {
                meta.primary_cmd =
                    truncate_with_marker(&meta.primary_cmd, meta.primary_cmd.len() / 2);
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

const ATTEMPT_MIN_ROWS_BEFORE_SIGNATURE_TRIM: usize = 5;
const ATTEMPT_SIG_MAX_LINES: usize = 4;
const ATTEMPT_SIG_MAX_LINE_BYTES: usize = 240;

/// Ensures `ServerMsg::KnowledgeDetail` fits below `KNOWLEDGE_WIRE_CAP` (56 KiB),
/// progressively trimming `body` fallback, older `attempt_group.attempts`,
/// `attempt_group.signature`, and remaining fields as needed.
pub fn cap_knowledge_detail_msg(id: u64, mut detail: KnowledgeDetail) -> ServerMsg {
    loop {
        let candidate = ServerMsg::KnowledgeDetail {
            id,
            detail: detail.clone(),
        };
        if encode(&candidate).len() <= KNOWLEDGE_WIRE_CAP {
            return candidate;
        }

        // Step 1: When structured `attempt_group` is present, trim the plain-text
        // `body` fallback first so structured rows retain wire budget.
        if detail.attempt_group.is_some() && !detail.body.is_empty() {
            if detail.body.len() > 256 {
                let next_cap = (detail.body.len() / 2).max(200);
                detail.body = truncate_with_marker(&detail.body, next_cap);
            } else {
                detail.body.clear();
            }
            continue;
        }

        if let Some(group) = detail.attempt_group.as_mut() {
            // Step 2: Drop oldest attempts while preserving at least 5 newest where possible.
            if group.attempts.len() > ATTEMPT_MIN_ROWS_BEFORE_SIGNATURE_TRIM {
                let excess = group.attempts.len() - ATTEMPT_MIN_ROWS_BEFORE_SIGNATURE_TRIM;
                let drop_n = (excess / 2).max(1);
                group.attempts.drain(..drop_n);
                group.truncated_attempts = group
                    .truncated_attempts
                    .saturating_add(u32::try_from(drop_n).unwrap_or(u32::MAX));
                continue;
            }

            // Step 3: Trim signature to at most 4 lines and 240 bytes per line.
            if group.signature.len() > ATTEMPT_SIG_MAX_LINES {
                group.signature.truncate(ATTEMPT_SIG_MAX_LINES);
                continue;
            }
            let mut trimmed_sig_line = false;
            for line in &mut group.signature {
                if line.len() > ATTEMPT_SIG_MAX_LINE_BYTES {
                    *line = truncate_with_marker(line, ATTEMPT_SIG_MAX_LINE_BYTES);
                    trimmed_sig_line = true;
                }
            }
            if trimmed_sig_line {
                continue;
            }

            // Step 4: Extreme fallback to strictly guarantee <= KNOWLEDGE_WIRE_CAP.
            let mut trimmed_row_files = false;
            for row in &mut group.attempts {
                if !row.change_files.is_empty() {
                    let dropped = u32::try_from(row.change_files.len()).unwrap_or(u32::MAX);
                    row.change_files.clear();
                    row.change_more = row.change_more.saturating_add(dropped);
                    trimmed_row_files = true;
                }
            }
            if trimmed_row_files {
                continue;
            }

            let mut trimmed_row_cmd = false;
            for row in &mut group.attempts {
                if row.cmd.len() > 240 {
                    row.cmd = truncate_with_marker(&row.cmd, (row.cmd.len() / 2).max(120));
                    trimmed_row_cmd = true;
                }
            }
            if trimmed_row_cmd {
                continue;
            }

            if group.primary_cmd.len() > 240 {
                group.primary_cmd = truncate_with_marker(
                    &group.primary_cmd,
                    (group.primary_cmd.len() / 2).max(120),
                );
                continue;
            }

            if !group.signature.is_empty() {
                group.signature.pop();
                continue;
            }

            if !group.attempts.is_empty() {
                group.attempts.remove(0);
                group.truncated_attempts = group.truncated_attempts.saturating_add(1);
                continue;
            }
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

#[cfg(test)]
mod tests {
    use super::*;
    use rocky_proto::knowledge::{
        AttemptChangeState, AttemptKeyStrength, AttemptOutcome, KnowledgeAttemptGroup,
        KnowledgeAttemptRow,
    };

    fn make_attempt_detail(
        row_count: usize,
        cmd_len: usize,
        sig_lines: usize,
        sig_line_len: usize,
        body_len: usize,
    ) -> KnowledgeDetail {
        let primary_cmd = format!("cargo test {}", "a".repeat(cmd_len));
        let attempts = (0..row_count)
            .map(|i| KnowledgeAttemptRow {
                failure_id: format!("fail-{i}"),
                ts_ms: 1_700_000_000_000 + i as u64 * 1_000,
                cmd: format!("cargo test --case {i} {}", "c".repeat(cmd_len)),
                same_as_primary_cmd: false,
                outcome: if i + 1 == row_count {
                    AttemptOutcome::NoLaterRun
                } else {
                    AttemptOutcome::SameFailure
                },
                change_state: AttemptChangeState::Observed,
                change_files: vec![format!("src/file_{i}.rs"), "src/lib.rs".into()],
                change_more: 1,
                card_id: Some(format!("card-{i}")),
            })
            .collect::<Vec<_>>();
        KnowledgeDetail {
            id: "prob-huge".into(),
            kind: KnowledgeKind::Attempts,
            repo_key: "c:/work/rocky".into(),
            repo_name: "rocky".into(),
            title: "Huge attempt group".into(),
            body: "x".repeat(body_len),
            status: "failed".into(),
            tier: None,
            anchor_status: None,
            files: vec!["src/lib.rs".into()],
            symbols: Vec::new(),
            citations: Vec::new(),
            allowed_actions: Vec::new(),
            created_ms: 1_700_000_000_000,
            updated_ms: Some(1_700_000_200_000),
            attempt_group: Some(KnowledgeAttemptGroup {
                problem_id: "prob-huge".into(),
                key_strength: AttemptKeyStrength::Output,
                primary_cmd,
                signature: (0..sig_lines)
                    .map(|i| format!("sig-{i}: {}", "s".repeat(sig_line_len)))
                    .collect(),
                first_seen_ms: 1_700_000_000_000,
                last_seen_ms: 1_700_000_200_000,
                total_attempts: row_count as u32,
                latest_outcome: AttemptOutcome::NoLaterRun,
                truncated_attempts: 0,
                attempts,
            }),
        }
    }

    #[test]
    fn cap_knowledge_detail_msg_trims_hundreds_of_attempts_under_56kib() {
        let detail = make_attempt_detail(200, 180, 10, 400, 32 * 1024);
        let msg = cap_knowledge_detail_msg(42, detail);
        let wire = encode(&msg);
        assert!(
            wire.len() <= KNOWLEDGE_WIRE_CAP,
            "wire {} exceeded 56 KiB cap",
            wire.len()
        );

        let ServerMsg::KnowledgeDetail { detail, .. } = msg else {
            panic!("expected KnowledgeDetail");
        };
        let group = detail
            .attempt_group
            .as_ref()
            .expect("attempt_group preserved");
        assert!(
            group.attempts.len() >= ATTEMPT_MIN_ROWS_BEFORE_SIGNATURE_TRIM,
            "expected at least 5 newest attempts kept, got {}",
            group.attempts.len()
        );
        assert_eq!(
            group.truncated_attempts as usize + group.attempts.len(),
            group.total_attempts as usize,
            "truncated_attempts + attempts.len() must equal total_attempts"
        );
        // Newest attempt must be retained at the tail.
        assert_eq!(group.attempts.last().unwrap().failure_id, "fail-199");
        // Body fallback should have been trimmed first.
        assert!(detail.body.len() < 32 * 1024);
    }

    #[test]
    fn cap_knowledge_detail_msg_enforces_hard_cap_on_extreme_attempt_payload() {
        let detail = make_attempt_detail(40, 8_000, 20, 2_000, 40 * 1024);
        let msg = cap_knowledge_detail_msg(99, detail);
        let wire = encode(&msg);
        assert!(
            wire.len() <= KNOWLEDGE_WIRE_CAP,
            "extreme wire {} exceeded 56 KiB cap",
            wire.len()
        );
        let ServerMsg::KnowledgeDetail { detail, .. } = msg else {
            panic!("expected KnowledgeDetail");
        };
        let group = detail
            .attempt_group
            .as_ref()
            .expect("attempt_group preserved");
        assert!(group.signature.len() <= ATTEMPT_SIG_MAX_LINES);
        assert!(
            group
                .signature
                .iter()
                .all(|line| line.len() <= ATTEMPT_SIG_MAX_LINE_BYTES)
        );
        assert_eq!(
            group.truncated_attempts as usize + group.attempts.len(),
            group.total_attempts as usize
        );
    }
}
