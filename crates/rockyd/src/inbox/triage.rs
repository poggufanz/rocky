//! Lane 2 (`rule_triage`) delegation to Rocky's Node CLI.
//!
//! Never reads or writes `memory.jsonl` or `.rocky/invariants.md` directly.
//! Spawns Node with separate argv entries, no shell, bounded stdout, timeout,
//! and agent session env vars stripped so human-only authorization is respected.

use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};
use std::fmt;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

#[cfg(windows)]
use std::os::windows::process::CommandExt;

use rocky_proto::inbox::{
    INBOX_TRIAGE_CAP, InboxAction, InboxLane, RuleTriageItem, RuleTriageKind, RuleTriageLane,
};
use rocky_proto::paths::canonical_path;
use serde::Deserialize;

use crate::guard::records::{CliRecord, read_cli};

use super::risky::repo_display_name;
use super::state_store::{FoldedInboxState, sanitize_reason};

/// Timeout for one inbox Node CLI invocation.
pub const INBOX_NODE_TIMEOUT: Duration = Duration::from_secs(15);

/// Maximum stdout bytes captured from one inbox Node CLI run (512 KiB).
pub const INBOX_STDOUT_CAP: usize = 512 * 1024;

/// Maximum stderr bytes captured for neutral failure reporting (16 KiB).
const INBOX_STDERR_CAP: usize = 16 * 1024;

/// Maximum repositories queried when `repo_key` is omitted.
pub const MAX_TRIAGE_REPOS: usize = 5;

/// Default `--limit` passed to `rocky why --proposals --stale --json`.
pub const DEFAULT_TRIAGE_CLI_LIMIT: u32 = 50;

/// Maximum paginated CLI fetches per repository so local dismissals cannot hide later proposals.
pub const MAX_TRIAGE_PAGES: u32 = 4;

const POLL_INTERVAL: Duration = Duration::from_millis(20);
const READER_GRACE: Duration = Duration::from_secs(5);
const PROPOSALS_JSON_VERSION: u32 = 1;

/// Matches Node `SAFE_ID_PATTERN` (`/^[A-Za-z0-9._:-]{1,128}$/`) and rejects leading `-`
/// so a rule identifier can never be interpreted as a CLI flag.
pub fn is_safe_rule_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && !id.starts_with('-')
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b':' | b'-'))
}

/// Stable Lane 2 item identifier derived from a rule id.
pub fn triage_item_id(rule_id: &str) -> String {
    format!("triage:{rule_id}")
}

/// Normalizes either `"triage:<rule_id>"` or `"<rule_id>"` into `(item_id, rule_id)`,
/// returning `None` if `rule_id` fails validation.
pub fn normalize_triage_item_id(raw: &str) -> Option<(String, String)> {
    let trimmed = raw.trim();
    let rule_id = trimmed.strip_prefix("triage:").unwrap_or(trimmed);
    if !is_safe_rule_id(rule_id) {
        return None;
    }
    Some((triage_item_id(rule_id), rule_id.to_string()))
}

/// One entry inside `rocky why --proposals --stale --json`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProposalJsonEntry {
    pub id: String,
    pub tier: String,
    pub anchor_status: String,
    #[serde(default)]
    pub files: Vec<String>,
    pub excerpt: String,
    pub ts: u64,
}

/// Wire payload emitted by `rocky why --proposals --stale --json`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct ProposalsJson {
    pub v: u32,
    pub cwd: String,
    #[serde(default)]
    pub pending: Vec<ProposalJsonEntry>,
    #[serde(default)]
    pub stale: Vec<ProposalJsonEntry>,
}

/// Failure modes when delegating Lane 2 operations to Node CLI.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TriageCliError {
    NoCli,
    InvalidRuleId,
    InvalidRepoRoot,
    UnsupportedAction,
    Spawn(String),
    Timeout,
    Exit(Option<i32>, String),
    BadOutput(String),
}

impl fmt::Display for TriageCliError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoCli => write!(f, "Rocky CLI was not found."),
            Self::InvalidRuleId => write!(f, "Invalid rule identifier."),
            Self::InvalidRepoRoot => write!(f, "Target repository directory was not found."),
            Self::UnsupportedAction => write!(f, "Action is not supported for rule triage."),
            Self::Spawn(_) => write!(f, "Rocky CLI could not start."),
            Self::Timeout => write!(f, "Rocky CLI timed out."),
            Self::Exit(Some(code), detail) if !detail.is_empty() => {
                write!(f, "{detail} (exit code {code}).")
            }
            Self::Exit(Some(code), _) => write!(f, "Rocky CLI exited with code {code}."),
            Self::Exit(None, _) => write!(f, "Rocky CLI stopped without an exit code."),
            Self::BadOutput(_) => write!(f, "Rocky CLI output could not be read."),
        }
    }
}

impl std::error::Error for TriageCliError {}

/// Seam for delegating Lane 2 reads and human lifecycle mutations to Node CLI.
pub trait TriageCli: Send + Sync {
    fn list_proposals_page(
        &self,
        repo_root: &Path,
        limit: u32,
        offset: u32,
    ) -> Result<ProposalsJson, TriageCliError>;

    fn run_rule_action(
        &self,
        repo_root: &Path,
        rule_id: &str,
        action: InboxAction,
        reason: Option<&str>,
    ) -> Result<(), TriageCliError>;
}

/// Production Node CLI runner for Lane 2.
#[derive(Debug, Clone)]
pub struct NodeTriageCli {
    rocky_home: PathBuf,
    timeout: Duration,
}

impl NodeTriageCli {
    pub fn new(rocky_home: PathBuf) -> Self {
        Self {
            rocky_home,
            timeout: INBOX_NODE_TIMEOUT,
        }
    }

    pub fn with_timeout(rocky_home: PathBuf, timeout: Duration) -> Self {
        Self {
            rocky_home,
            timeout,
        }
    }

    fn resolve_cli(&self) -> Result<CliRecord, TriageCliError> {
        read_cli(&self.rocky_home).ok_or(TriageCliError::NoCli)
    }
}

impl TriageCli for NodeTriageCli {
    fn list_proposals_page(
        &self,
        repo_root: &Path,
        limit: u32,
        offset: u32,
    ) -> Result<ProposalsJson, TriageCliError> {
        if !repo_root.is_dir() {
            return Err(TriageCliError::InvalidRepoRoot);
        }
        let cli = self.resolve_cli()?;
        let mut args = vec![
            "why".to_string(),
            "--proposals".to_string(),
            "--stale".to_string(),
            "--limit".to_string(),
            limit.clamp(1, DEFAULT_TRIAGE_CLI_LIMIT).to_string(),
        ];
        if offset > 0 {
            args.push("--offset".to_string());
            args.push(offset.to_string());
        }
        args.push("--json".to_string());
        let out = run_node_cli(&cli, &self.rocky_home, repo_root, &args, self.timeout)?;
        if out.code != Some(0) {
            return Err(TriageCliError::Exit(
                out.code,
                summarize_cli_stderr(&out.stderr),
            ));
        }
        parse_proposals_json(&out.stdout)
    }

    fn run_rule_action(
        &self,
        repo_root: &Path,
        rule_id: &str,
        action: InboxAction,
        reason: Option<&str>,
    ) -> Result<(), TriageCliError> {
        if !is_safe_rule_id(rule_id) {
            return Err(TriageCliError::InvalidRuleId);
        }
        if !repo_root.is_dir() {
            return Err(TriageCliError::InvalidRepoRoot);
        }
        let args = build_action_args(rule_id, action, reason)?;
        let cli = self.resolve_cli()?;
        let out = run_node_cli(&cli, &self.rocky_home, repo_root, &args, self.timeout)?;
        if out.code != Some(0) {
            return Err(TriageCliError::Exit(
                out.code,
                summarize_cli_stderr(&out.stderr),
            ));
        }
        Ok(())
    }
}

/// Builds the exact argv passed to Node CLI for a Lane 2 lifecycle action.
pub fn build_action_args(
    rule_id: &str,
    action: InboxAction,
    reason: Option<&str>,
) -> Result<Vec<String>, TriageCliError> {
    if !is_safe_rule_id(rule_id) {
        return Err(TriageCliError::InvalidRuleId);
    }
    match action {
        InboxAction::Accept => Ok(vec![
            "why".to_string(),
            "--accept".to_string(),
            rule_id.to_string(),
        ]),
        InboxAction::Promote => Ok(vec![
            "invariants".to_string(),
            "--promote".to_string(),
            rule_id.to_string(),
            "--yes".to_string(),
        ]),
        InboxAction::Retire => {
            let mut args = vec![
                "why".to_string(),
                "--retire".to_string(),
                rule_id.to_string(),
            ];
            if let Some(clean) = sanitize_reason(reason)
                && !clean.starts_with("--")
            {
                args.push("--reason".to_string());
                args.push(clean);
            }
            Ok(args)
        }
        InboxAction::Acknowledge | InboxAction::Snooze | InboxAction::NotUseful => {
            Err(TriageCliError::UnsupportedAction)
        }
    }
}

/// Parses the last non-empty JSON line emitted by `rocky why --proposals --stale --json`.
pub fn parse_proposals_json(stdout: &str) -> Result<ProposalsJson, TriageCliError> {
    let line = stdout
        .lines()
        .rev()
        .find(|line| !line.trim().is_empty())
        .ok_or_else(|| TriageCliError::BadOutput("no json line".to_string()))?;
    let parsed: ProposalsJson = serde_json::from_str(line.trim())
        .map_err(|err| TriageCliError::BadOutput(err.to_string()))?;
    if parsed.v != PROPOSALS_JSON_VERSION {
        return Err(TriageCliError::BadOutput(format!(
            "unsupported proposals json version {}",
            parsed.v
        )));
    }
    Ok(parsed)
}

struct CliRunOutput {
    code: Option<i32>,
    stdout: String,
    stderr: String,
}

struct Captured {
    bytes: Vec<u8>,
    truncated: bool,
}

fn drain_capped(mut pipe: impl Read, cap: usize) -> Captured {
    let mut bytes = Vec::new();
    let mut truncated = false;
    let mut chunk = [0_u8; 8192];
    loop {
        match pipe.read(&mut chunk) {
            Ok(0) => break,
            Ok(read) => {
                let room = cap - bytes.len();
                bytes.extend_from_slice(&chunk[..read.min(room)]);
                truncated |= read > room;
            }
            Err(err) if err.kind() == io::ErrorKind::Interrupted => {}
            Err(_) => break,
        }
    }
    Captured { bytes, truncated }
}

fn wait_for_exit(child: &mut Child, timeout: Duration) -> Result<ExitStatus, TriageCliError> {
    let started = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return Ok(status),
            Ok(None) if started.elapsed() < timeout => thread::sleep(POLL_INTERVAL),
            Ok(None) => {
                stop_child(child);
                return Err(TriageCliError::Timeout);
            }
            Err(err) => {
                stop_child(child);
                return Err(TriageCliError::Spawn(err.to_string()));
            }
        }
    }
}

fn stop_child(child: &mut Child) {
    let _ = child.kill();
    let _ = child.wait();
}

fn run_node_cli(
    cli: &CliRecord,
    rocky_home: &Path,
    repo_root: &Path,
    args: &[String],
    timeout: Duration,
) -> Result<CliRunOutput, TriageCliError> {
    let mut command = Command::new(&cli.node);
    command
        .arg(&cli.entry)
        .args(args)
        .current_dir(repo_root)
        .env("ROCKY_HOME", rocky_home)
        // Strip agent session markers so human desktop actions pass human-only guards.
        .env_remove("ROCKY_AGENT_SESSION")
        .env_remove("ROCKY_WRAPPED_AGENT")
        // No terminal here: tell the CLI a person confirmed this in Rocky Desk.
        .env("ROCKY_DESK_ACTION", "1")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    command.creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW);

    let mut child = command
        .spawn()
        .map_err(|err| TriageCliError::Spawn(err.to_string()))?;
    let Some(stdout) = child.stdout.take() else {
        stop_child(&mut child);
        return Err(TriageCliError::Spawn(
            "stdout pipe was not set up".to_string(),
        ));
    };
    let Some(stderr) = child.stderr.take() else {
        stop_child(&mut child);
        return Err(TriageCliError::Spawn(
            "stderr pipe was not set up".to_string(),
        ));
    };

    let (out_tx, out_rx) = mpsc::channel();
    let out_reader = thread::Builder::new().spawn(move || {
        let _ = out_tx.send(drain_capped(stdout, INBOX_STDOUT_CAP));
    });
    if let Err(err) = out_reader {
        stop_child(&mut child);
        return Err(TriageCliError::Spawn(err.to_string()));
    }

    let (err_tx, err_rx) = mpsc::channel();
    let err_reader = thread::Builder::new().spawn(move || {
        let _ = err_tx.send(drain_capped(stderr, INBOX_STDERR_CAP));
    });
    if let Err(err) = err_reader {
        stop_child(&mut child);
        return Err(TriageCliError::Spawn(err.to_string()));
    }

    let status = wait_for_exit(&mut child, timeout)?;
    let out_cap = out_rx
        .recv_timeout(READER_GRACE)
        .map_err(|_| TriageCliError::BadOutput("stdout did not close".to_string()))?;
    if out_cap.truncated {
        return Err(TriageCliError::BadOutput(
            "stdout passed the size cap".to_string(),
        ));
    }
    let err_cap = err_rx.recv_timeout(READER_GRACE).unwrap_or(Captured {
        bytes: Vec::new(),
        truncated: false,
    });

    Ok(CliRunOutput {
        code: status.code(),
        stdout: String::from_utf8_lossy(&out_cap.bytes).into_owned(),
        stderr: String::from_utf8_lossy(&err_cap.bytes).into_owned(),
    })
}

fn summarize_cli_stderr(stderr: &str) -> String {
    let first = stderr
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or_default();
    let stripped = first.strip_prefix("rocky:").map(str::trim).unwrap_or(first);
    let cleaned = sanitize_reason(Some(stripped)).unwrap_or_default();
    cleaned.trim_end_matches('.').to_string()
}

/// Raw proposals payload paired with the repository root it was queried from.
#[derive(Debug, Clone)]
pub struct RepoProposals {
    pub repo_root: String,
    pub payload: ProposalsJson,
}

/// Fetches up to [`MAX_TRIAGE_PAGES`] pages of proposals for one repository so local
/// `not_useful` / `snooze` exclusions cannot starve later entries in the queue.
pub fn fetch_repo_proposals(
    cli: &impl TriageCli,
    repo_root: &Path,
    page_limit: u32,
) -> Option<RepoProposals> {
    let limit = page_limit.max(1);
    let mut combined: Option<ProposalsJson> = None;
    for page in 0..MAX_TRIAGE_PAGES {
        let offset = page.saturating_mul(limit);
        let Ok(chunk) = cli.list_proposals_page(repo_root, limit, offset) else {
            break;
        };
        let has_more = chunk.pending.len() >= limit as usize || chunk.stale.len() >= limit as usize;
        match &mut combined {
            Some(acc) => {
                acc.pending.extend(chunk.pending);
                acc.stale.extend(chunk.stale);
            }
            None => combined = Some(chunk),
        }
        if !has_more {
            break;
        }
    }
    combined.map(|payload| RepoProposals {
        repo_root: repo_root.to_string_lossy().into_owned(),
        payload,
    })
}

fn triage_priority(item: &RuleTriageItem) -> u8 {
    match (item.kind, item.tier.as_str()) {
        (RuleTriageKind::Proposal, "test-anchored") => 0,
        (RuleTriageKind::Stale, _) => 1,
        (RuleTriageKind::Proposal, "candidate") => 2,
        (RuleTriageKind::Proposal, _) => 3,
    }
}

/// Builds Lane 2 from per-repo proposals JSON and local inbox state.
///
/// Returns `(lane, active_unsnoozed_count, rule_repo_roots_by_rule_id)`.
pub fn build_triage_lane(
    repos: Vec<RepoProposals>,
    state: &FoldedInboxState,
    include_snoozed: bool,
    now_ms: u64,
) -> (RuleTriageLane, u32, HashMap<String, String>) {
    let mut seen_rule_ids: HashSet<String> = HashSet::new();
    let mut rule_repo_roots: HashMap<String, String> = HashMap::new();
    let mut candidates: Vec<RuleTriageItem> = Vec::new();
    let mut snoozed_count: u32 = 0;
    let mut active_unsnoozed_count: u32 = 0;

    for repo in repos {
        let effective_root = if repo.payload.cwd.trim().is_empty() {
            repo.repo_root
        } else {
            repo.payload.cwd
        };
        let repo_key = canonical_path(&effective_root, cfg!(windows));
        let repo_name = repo_display_name(&effective_root);

        let entries = repo
            .payload
            .pending
            .into_iter()
            .map(|entry| (RuleTriageKind::Proposal, entry))
            .chain(
                repo.payload
                    .stale
                    .into_iter()
                    .map(|entry| (RuleTriageKind::Stale, entry)),
            );

        for (kind, entry) in entries {
            if !is_safe_rule_id(&entry.id) || !seen_rule_ids.insert(entry.id.clone()) {
                continue;
            }
            let item_id = triage_item_id(&entry.id);
            rule_repo_roots.insert(entry.id.clone(), effective_root.clone());

            if state.is_dismissed(InboxLane::RuleTriage, &item_id) {
                continue;
            }
            let active_snooze = state.active_snooze_until(InboxLane::RuleTriage, &item_id, now_ms);
            if active_snooze.is_some() {
                snoozed_count += 1;
                if !include_snoozed {
                    continue;
                }
            } else {
                active_unsnoozed_count += 1;
            }

            let available_actions = match kind {
                RuleTriageKind::Proposal => vec![
                    InboxAction::Accept,
                    InboxAction::Promote,
                    InboxAction::Retire,
                    InboxAction::Snooze,
                    InboxAction::NotUseful,
                ],
                RuleTriageKind::Stale => vec![
                    InboxAction::Retire,
                    InboxAction::Snooze,
                    InboxAction::NotUseful,
                ],
            };

            candidates.push(RuleTriageItem {
                id: item_id,
                rule_id: entry.id,
                repo_key: repo_key.clone(),
                repo_name: repo_name.clone(),
                kind,
                tier: entry.tier,
                anchor_status: entry.anchor_status,
                statement: entry.excerpt,
                files: entry.files,
                created_ms: entry.ts,
                snoozed_until_ms: active_snooze,
                available_actions,
            });
        }
    }

    candidates.sort_by(|a, b| {
        (
            a.snoozed_until_ms.is_some(),
            triage_priority(a),
            Reverse(a.created_ms),
            a.rule_id.as_str(),
        )
            .cmp(&(
                b.snoozed_until_ms.is_some(),
                triage_priority(b),
                Reverse(b.created_ms),
                b.rule_id.as_str(),
            ))
    });

    let cap = INBOX_TRIAGE_CAP as usize;
    let overflow_count = candidates.len().saturating_sub(cap) as u32;
    candidates.truncate(cap);

    let lane = RuleTriageLane {
        cap: INBOX_TRIAGE_CAP,
        items: candidates,
        overflow_count,
        snoozed_count,
        batchable: true,
    };
    (lane, active_unsnoozed_count, rule_repo_roots)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::inbox::state_store::{INBOX_STATE_VERSION, InboxStateRecord};

    #[test]
    fn rule_id_validation_rejects_flags_and_shell_metacharacters() {
        assert!(is_safe_rule_id("rat-abc123"));
        assert!(is_safe_rule_id("r_1.2:3"));
        assert!(!is_safe_rule_id(""));
        assert!(!is_safe_rule_id("--accept"));
        assert!(!is_safe_rule_id("-v"));
        assert!(!is_safe_rule_id("rat;rm -rf"));
        assert!(!is_safe_rule_id("../escape"));
        assert!(!is_safe_rule_id(&"a".repeat(129)));
    }

    #[test]
    fn build_action_args_maps_accept_promote_retire_and_rejects_flag_reasons() {
        assert_eq!(
            build_action_args("rat-1", InboxAction::Accept, None).unwrap(),
            vec!["why", "--accept", "rat-1"]
        );
        assert_eq!(
            build_action_args("rat-1", InboxAction::Promote, None).unwrap(),
            vec!["invariants", "--promote", "rat-1", "--yes"]
        );
        assert_eq!(
            build_action_args("rat-1", InboxAction::Retire, Some("Replaced by new API.")).unwrap(),
            vec![
                "why",
                "--retire",
                "rat-1",
                "--reason",
                "Replaced by new API."
            ]
        );
        // Leading `--` in reason must not be passed to --reason.
        assert_eq!(
            build_action_args("rat-1", InboxAction::Retire, Some("--force")).unwrap(),
            vec!["why", "--retire", "rat-1"]
        );
        assert_eq!(
            build_action_args("--bad", InboxAction::Accept, None),
            Err(TriageCliError::InvalidRuleId)
        );
        assert_eq!(
            build_action_args("rat-1", InboxAction::Acknowledge, None),
            Err(TriageCliError::UnsupportedAction)
        );
    }

    #[test]
    fn triage_lane_orders_test_anchored_then_stale_then_candidate_and_caps_at_two() {
        let now = 1_800_000_000_000;
        let payload = ProposalsJson {
            v: 1,
            cwd: "/work/rocky".into(),
            pending: vec![
                ProposalJsonEntry {
                    id: "r-cand-new".into(),
                    tier: "candidate".into(),
                    anchor_status: "fresh".into(),
                    files: vec!["src/a.ts".into()],
                    excerpt: "Candidate rule.".into(),
                    ts: now - 1_000,
                },
                ProposalJsonEntry {
                    id: "r-test-1".into(),
                    tier: "test-anchored".into(),
                    anchor_status: "fresh".into(),
                    files: vec!["src/a.ts".into(), "src/a.test.ts".into()],
                    excerpt: "Test-anchored rule.".into(),
                    ts: now - 5_000,
                },
                ProposalJsonEntry {
                    id: "r-snoozed".into(),
                    tier: "test-anchored".into(),
                    anchor_status: "fresh".into(),
                    files: vec!["src/b.ts".into()],
                    excerpt: "Snoozed rule.".into(),
                    ts: now - 500,
                },
            ],
            stale: vec![ProposalJsonEntry {
                id: "r-stale-1".into(),
                tier: "candidate".into(),
                anchor_status: "stale".into(),
                files: vec!["src/old.ts".into()],
                excerpt: "Stale rule.".into(),
                ts: now - 3_000,
            }],
        };

        let mut state = FoldedInboxState::default();
        state.apply(&InboxStateRecord {
            v: INBOX_STATE_VERSION,
            ts_ms: now - 100,
            item_id: "triage:r-snoozed".into(),
            lane: InboxLane::RuleTriage,
            action: InboxAction::Snooze,
            reason_code: None,
            snoozed_until_ms: Some(now + 60_000),
            reason: None,
        });

        let (lane, active, _) = build_triage_lane(
            vec![RepoProposals {
                repo_root: "/work/rocky".into(),
                payload,
            }],
            &state,
            false,
            now,
        );
        assert_eq!(lane.cap, INBOX_TRIAGE_CAP);
        assert!(lane.batchable);
        assert_eq!(active, 3);
        assert_eq!(lane.overflow_count, 1);
        assert_eq!(lane.snoozed_count, 1);
        assert_eq!(lane.items.len(), 2);
        assert_eq!(lane.items[0].rule_id, "r-test-1");
        assert_eq!(lane.items[0].kind, RuleTriageKind::Proposal);
        assert_eq!(
            lane.items[0].available_actions,
            vec![
                InboxAction::Accept,
                InboxAction::Promote,
                InboxAction::Retire,
                InboxAction::Snooze,
                InboxAction::NotUseful,
            ]
        );
        assert_eq!(lane.items[1].rule_id, "r-stale-1");
        assert_eq!(lane.items[1].kind, RuleTriageKind::Stale);
        assert_eq!(
            lane.items[1].available_actions,
            vec![
                InboxAction::Retire,
                InboxAction::Snooze,
                InboxAction::NotUseful,
            ]
        );
    }
}
