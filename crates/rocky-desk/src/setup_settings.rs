//! Model of the Settings setup sections: harness and shell switches, repo
//! decisions, history deletion and Remove Rocky. Rendering lives in
//! `ui/setup_settings.rs`; nothing here touches the wire or the window.

use std::{
    collections::{BTreeMap, BTreeSet},
    io,
};

use rocky_proto::pipe::{
    CaptureHealth, CaptureState, ConsentState, PendingRepo, RepoDecisionState, RepoEntry,
    ServerMsg, SetupHealth, SetupTarget, TargetHealth, TargetState,
};

use crate::i18n::{Msg, SetupMsg, UiLang};
use crate::requests::{Outcome, RequestKind, Requests};
use crate::root_match::same_root;
use crate::settings_view::View;

/// The command that removes the command line itself, which Rocky cannot do.
pub const UNINSTALL_COMMAND: &str = "npm uninstall -g @poggufanz/rocky-cli";

/// The harness id of the shell hook target. Its switch is the shell hook,
/// not a harness switch, so Settings shows it apart from the agent tools.
pub const SHELL_HARNESS: &str = "shell";

/// How much a status asks for the owner's eye, drawn as the color of its chip.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    Ok,
    Warn,
    Bad,
    Neutral,
}

/// One harness in the Settings list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HarnessRow {
    pub harness: String,
    pub on: bool,
    pub state: Msg,
    pub tone: Tone,
    pub paths: Vec<String>,
    /// The config file that holds a rocky entry Rocky did not write.
    pub foreign_path: Option<String>,
    /// Why the harness failed, shown under its row.
    pub error: Option<String>,
    pub diagnostics: Vec<Msg>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HarnessConnection {
    Connected,
    Detected,
    Off,
    NeedsAttention,
}

impl HarnessRow {
    pub fn connection(&self) -> HarnessConnection {
        if !self.on {
            return HarnessConnection::Off;
        }
        match self.tone {
            Tone::Ok => HarnessConnection::Connected,
            Tone::Warn | Tone::Bad => HarnessConnection::NeedsAttention,
            Tone::Neutral => HarnessConnection::Detected,
        }
    }
}

/// The tool's own name for a harness id, so a raw lowercase id never reaches
/// the UI. Mirrors `HarnessKind::display_name`; a future id Rocky does not
/// know yet shows as it is.
pub fn harness_name(id: &str) -> String {
    match id {
        "claude-code" => "Claude Code",
        "codex" => "Codex",
        "copilot-cli" => "Copilot CLI",
        "gemini-cli" => "Gemini CLI",
        "cursor" => "Cursor",
        "antigravity" => "Antigravity",
        "vscode" => "VS Code Local",
        "opencode" => "OpenCode",
        "pi" => "Pi",
        "omp" => "OMP",
        "generic" => "Generic CLI",
        "shell" => "Shell hook",
        "" => "Agent",
        other => other,
    }
    .to_string()
}

fn digest_bytes(mut hash: u64, bytes: &[u8]) -> u64 {
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x100_0000_01b3);
    }
    hash
}

fn digest_field(hash: u64, text: &str) -> u64 {
    digest_bytes(digest_bytes(hash, text.as_bytes()), &[0xff])
}

/// Digest of everything the repo banners draw per pending repo: its identity,
/// which decision request is in flight, and its current error. Any change to
/// the banners (a swap to a different repo at the same count, a button
/// switching to its working label, an error line appearing) changes the
/// digest, so the Activity feed remeasures instead of clipping stale heights.
pub fn repo_banner_digest(
    pending: &[PendingRepo],
    requests: &Requests,
    model: &SetupSettings,
) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325_u64;
    hash = digest_bytes(hash, &(pending.len() as u64).to_le_bytes());
    for repo in pending {
        hash = digest_field(hash, &repo.main);
        hash = digest_field(hash, &repo.key);
        hash = digest_field(hash, &repo.name);
        let allow = requests.pending(&RequestKind::RepoAllow(repo.main.clone()));
        let decline = requests.pending(&RequestKind::RepoDecline(repo.main.clone()));
        hash = digest_bytes(hash, &[u8::from(allow), u8::from(decline)]);
        hash = digest_field(
            hash,
            model
                .error(&Control::Repo(repo.main.clone()))
                .unwrap_or_default(),
        );
    }
    hash
}

/// Splits the shell hook target off the harness rows.
pub fn split_shell(rows: Vec<HarnessRow>) -> (Vec<HarnessRow>, Option<HarnessRow>) {
    let (shell, tools): (Vec<_>, Vec<_>) =
        rows.into_iter().partition(|r| r.harness == SHELL_HARNESS);
    (tools, shell.into_iter().next())
}

pub(crate) fn unassigned_connection_notices(rows: &[HarnessRow], warnings: &[Msg]) -> Vec<Msg> {
    warnings
        .iter()
        .filter(|msg| !rows.iter().any(|row| row.diagnostics.contains(msg)))
        .cloned()
        .collect()
}

/// `path` with the home folder written as `~`. Windows paths compare without
/// case and with either separator; the rest of the path keeps its spelling.
pub fn home_short(path: &str, home: Option<&str>) -> String {
    const SEPS: [char; 2] = ['/', '\\'];
    let Some(home) = home.map(|h| h.trim_end_matches(SEPS)) else {
        return path.to_string();
    };
    if home.is_empty() || path.len() < home.len() || !path.is_char_boundary(home.len()) {
        return path.to_string();
    }
    let (head, rest) = path.split_at(home.len());
    let same = if cfg!(windows) {
        head.replace('\\', "/")
            .eq_ignore_ascii_case(&home.replace('\\', "/"))
    } else {
        head == home
    };
    if same && (rest.is_empty() || rest.starts_with(SEPS)) {
        format!("~{rest}")
    } else {
        path.to_string()
    }
}

/// `text` with each path that starts at the home folder written from `~`,
/// for sentences that carry a path. A folder that only shares the home's
/// first letters stays whole.
pub fn home_short_text(text: &str, home: Option<&str>) -> String {
    const SEPS: [char; 2] = ['/', '\\'];
    let Some(home) = home
        .map(|h| h.trim_end_matches(SEPS))
        .filter(|h| !h.is_empty())
    else {
        return text.to_string();
    };
    // ASCII lowercasing keeps byte offsets, so indexes found in `hay` cut `text`.
    let fold = |s: &str| {
        if cfg!(windows) {
            s.to_ascii_lowercase()
        } else {
            s.to_string()
        }
    };
    let hay = fold(text);
    let needle = fold(home);
    let mut out = String::with_capacity(text.len());
    let mut from = 0;
    while let Some(found) = hay[from..].find(&needle) {
        let start = from + found;
        let end = start + needle.len();
        let after = &text[end..];
        out.push_str(&text[from..start]);
        if after.is_empty() || after.starts_with(SEPS) {
            out.push('~');
        } else {
            out.push_str(&text[start..end]);
        }
        from = end;
    }
    out.push_str(&text[from..]);
    out
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorktreeRow {
    pub root: String,
    pub size: String,
    /// Raw byte count behind `size`, for combined disclosure summaries.
    pub bytes: u64,
    pub missing: bool,
}

impl WorktreeRow {
    /// A worktree whose folder is gone still has recorded history to delete.
    pub fn offers_delete(&self) -> bool {
        self.missing
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepoRow {
    pub main: String,
    pub name: String,
    pub decision: Msg,
    pub allowed: bool,
    pub declined: bool,
    pub size: String,
    pub capture: Option<Msg>,
    /// Live capture state behind `capture`, when the daemon reported one.
    pub capture_state: Option<CaptureState>,
    /// Tone of the capture state, else of the decision.
    pub tone: Tone,
    /// Why capture failed, shown under the row.
    pub capture_error: Option<String>,
    pub worktrees: Vec<WorktreeRow>,
}

/// What the Allow and second buttons of a repo do right now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepoButtons {
    pub allow_enabled: bool,
    /// Revoke for an allowed repo, "No" for one that was not asked.
    pub second: SetupMsg,
    pub second_enabled: bool,
}

impl RepoRow {
    /// Allow is off once allowed. Revoke needs an allowed repo; a repo not yet
    /// asked offers "No" instead, and a declined one has nothing to revoke.
    pub fn buttons(&self) -> RepoButtons {
        let not_asked = !self.allowed && !self.declined;
        RepoButtons {
            allow_enabled: !self.allowed,
            second: if not_asked {
                SetupMsg::RepoBannerNo
            } else {
                SetupMsg::RepoRevoke
            },
            second_enabled: self.allowed || not_asked,
        }
    }

    /// History exists to delete only for a repo that was decided.
    pub fn offers_delete(&self) -> bool {
        self.allowed || self.declined
    }

    /// Combined byte size of the repo's worktrees.
    pub fn worktree_bytes_total(&self) -> u64 {
        self.worktrees.iter().map(|w| w.bytes).sum()
    }
}

/// Capture-status category a repo row is grouped under in Settings.
/// Ordered by how much the owner's eye they need.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum RepoCategory {
    Failed,
    Partial,
    Capturing,
    Other,
}

impl RepoCategory {
    /// Categories in display (attention-priority) order.
    pub const ORDER: [RepoCategory; 4] = [
        RepoCategory::Failed,
        RepoCategory::Partial,
        RepoCategory::Capturing,
        RepoCategory::Other,
    ];
}

/// The category a repo row belongs to, from its live capture state.
pub fn repo_category(row: &RepoRow) -> RepoCategory {
    match row.capture_state {
        Some(CaptureState::Failed) => RepoCategory::Failed,
        Some(CaptureState::Partial) => RepoCategory::Partial,
        Some(CaptureState::Ok) => RepoCategory::Capturing,
        _ => RepoCategory::Other,
    }
}

/// Localized category header label, sentence-cased for a section header.
/// Failed/Partial/Capturing reuse the per-repo chip copy; Other is the
/// catch-all for starting, polling, elsewhere, undecided, and declined repos.
pub fn repo_category_label(lang: UiLang, category: RepoCategory) -> String {
    let msg = match category {
        RepoCategory::Failed => SetupMsg::CaptureFailed,
        RepoCategory::Partial => SetupMsg::CapturePartial,
        RepoCategory::Capturing => SetupMsg::CaptureOk,
        RepoCategory::Other => SetupMsg::RepoCategoryOther,
    };
    let label = crate::i18n::tr(lang, &Msg::Setup(msg));
    let mut chars = label.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
        None => label,
    }
}

/// Groups repo rows by capture-status category in attention order
/// (Failed, Partial, Capturing, Other), omitting empty categories and
/// preserving the input order inside each category.
pub fn group_repo_rows(rows: Vec<RepoRow>) -> Vec<(RepoCategory, Vec<RepoRow>)> {
    let mut groups: Vec<(RepoCategory, Vec<RepoRow>)> = Vec::new();
    for category in RepoCategory::ORDER {
        let members: Vec<RepoRow> = rows
            .iter()
            .filter(|r| repo_category(r) == category)
            .cloned()
            .collect();
        if !members.is_empty() {
            groups.push((category, members));
        }
    }
    groups
}

/// One control that owns a request pair and can show its own error.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Control {
    Harness(String),
    Shell,
    ProposeRule,
    Reinstall,
    /// Allow and Revoke for one main root.
    Repo(String),
    Purge(String),
}

impl Control {
    /// Every request kind that makes this control wait.
    pub fn kinds(&self) -> Vec<RequestKind> {
        match self {
            Control::Harness(h) => vec![
                RequestKind::HarnessOn(h.clone()),
                RequestKind::HarnessOff(h.clone()),
            ],
            Control::Shell => vec![RequestKind::ShellOn, RequestKind::ShellOff],
            Control::ProposeRule => {
                vec![
                    RequestKind::ProposeRule(true),
                    RequestKind::ProposeRule(false),
                ]
            }
            Control::Reinstall => vec![RequestKind::Apply],
            Control::Repo(root) => vec![
                RequestKind::RepoAllow(root.clone()),
                RequestKind::RepoDecline(root.clone()),
            ],
            Control::Purge(root) => vec![RequestKind::RepoPurge(root.clone())],
        }
    }

    /// True while a request of this control is in flight.
    pub fn busy(&self, requests: &Requests) -> bool {
        requests.busy(&self.kinds())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RemoveFlow {
    Idle,
    Confirm,
    Removing,
    Failed(String),
}

/// What the app does after an outcome reached the model.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Step {
    pub send_plan: bool,
    pub send_repo_list: bool,
    pub refresh_cards: bool,
    pub show_removed: bool,
}

/// What closing the window does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CloseAction {
    Hide,
    Quit,
}

/// Closing the window hides it, except on the final screen, which quits.
pub fn close_action(view: View) -> CloseAction {
    match view {
        View::Removed => CloseAction::Quit,
        View::Agents | View::Settings | View::Onboarding | View::CardDetail | View::BlockDiff => {
            CloseAction::Hide
        }
    }
}

const BYTES_PER_MIB: f64 = 1_048_576.0;

/// Size as MiB with one decimal.
pub fn format_mib(bytes: u64) -> String {
    format!("{:.1} MiB", bytes as f64 / BYTES_PER_MIB)
}

/// What one config entry says about its harness, from the plan or live health.
struct Probe {
    state: TargetState,
    error: Option<String>,
    repaired_ms: Option<u64>,
    path: String,
}

/// What a harness row shows about its worst config entry.
struct ProbeView {
    state: Msg,
    tone: Tone,
    foreign_path: Option<String>,
    error: Option<String>,
}

impl ProbeView {
    fn plain(state: SetupMsg, tone: Tone) -> Self {
        ProbeView {
            state: Msg::Setup(state),
            tone,
            foreign_path: None,
            error: None,
        }
    }
}

/// How much a state needs the owner's eye; the worst entry names the harness.
fn rank(state: TargetState) -> u8 {
    match state {
        TargetState::Foreign | TargetState::Refused | TargetState::Error | TargetState::Changed => {
            3
        }
        TargetState::Missing | TargetState::Stale | TargetState::NotConsented => 2,
        TargetState::Ok | TargetState::Written => 1,
    }
}

/// Counts enabled agent tools whose worst reported target is healthy.
pub(crate) fn connected_agent_count(targets: &[TargetHealth], harness_off: &[String]) -> usize {
    let mut worst_by_harness = BTreeMap::<&str, u8>::new();
    for target in targets.iter().filter(|t| {
        !t.harness.is_empty() && t.harness != SHELL_HARNESS && !harness_off.contains(&t.harness)
    }) {
        let worst = worst_by_harness.entry(&target.harness).or_default();
        *worst = (*worst).max(rank(target.state));
    }
    worst_by_harness
        .values()
        .filter(|&&worst| worst == rank(TargetState::Ok))
        .count()
}

fn probe_view(probes: &[Probe], fmt_time: &dyn Fn(u64) -> String) -> ProbeView {
    let Some(worst) = probes.iter().reduce(|best, p| {
        if rank(p.state) > rank(best.state) {
            p
        } else {
            best
        }
    }) else {
        return ProbeView::plain(SetupMsg::HarnessNotInstalled, Tone::Neutral);
    };
    let failed = |error: &Option<String>| ProbeView {
        error: error.clone().filter(|e| !e.trim().is_empty()),
        ..ProbeView::plain(
            SetupMsg::HarnessFailed {
                error: error.clone().unwrap_or_default(),
            },
            Tone::Bad,
        )
    };
    match worst.state {
        TargetState::Foreign => ProbeView {
            foreign_path: Some(worst.path.clone()),
            ..ProbeView::plain(SetupMsg::HarnessForeign, Tone::Warn)
        },
        TargetState::Refused | TargetState::Error | TargetState::Changed => failed(&worst.error),
        TargetState::Missing | TargetState::Stale if worst.error.is_some() => failed(&worst.error),
        TargetState::Missing | TargetState::Stale | TargetState::NotConsented => {
            ProbeView::plain(SetupMsg::HarnessNotInstalled, Tone::Neutral)
        }
        TargetState::Ok | TargetState::Written => {
            match probes.iter().filter_map(|p| p.repaired_ms).max() {
                Some(ms) => {
                    ProbeView::plain(SetupMsg::HarnessRestored { time: fmt_time(ms) }, Tone::Ok)
                }
                None => ProbeView::plain(SetupMsg::HarnessOk, Tone::Ok),
            }
        }
    }
}

/// One row per harness seen in the plan or switched off. The state reads from
/// live health when it has targets for the harness, else from the plan.
pub fn harness_rows(
    plan_targets: &[SetupTarget],
    harness_off: &[String],
    setup: &SetupHealth,
    fmt_time: &dyn Fn(u64) -> String,
) -> Vec<HarnessRow> {
    let mut names: Vec<&str> = plan_targets
        .iter()
        .map(|t| t.harness.as_str())
        .chain(harness_off.iter().map(String::as_str))
        .chain(setup.targets.iter().map(|t| t.harness.as_str()))
        .filter(|name| !name.is_empty())
        .collect();
    names.sort_unstable();
    names.dedup();
    names
        .into_iter()
        .map(|name| {
            let off = harness_off.iter().any(|h| h == name);
            let live: Vec<Probe> = setup
                .targets
                .iter()
                .filter(|t| t.harness == name)
                .map(|t| Probe {
                    state: t.state,
                    error: t.error.clone(),
                    repaired_ms: t.last_repair_ms,
                    path: t.path.clone(),
                })
                .collect();
            let planned: Vec<&SetupTarget> =
                plan_targets.iter().filter(|t| t.harness == name).collect();
            let view = if off {
                ProbeView::plain(SetupMsg::HarnessOff, Tone::Neutral)
            } else if live.is_empty() {
                let probes: Vec<Probe> = planned
                    .iter()
                    .map(|t| Probe {
                        state: t.state,
                        error: t.detail.clone(),
                        repaired_ms: None,
                        path: t.path.clone(),
                    })
                    .collect();
                probe_view(&probes, fmt_time)
            } else {
                probe_view(&live, fmt_time)
            };
            let mut paths: Vec<String> = planned
                .iter()
                .map(|t| t.path.clone())
                .chain(live.iter().map(|t| t.path.clone()))
                .filter(|p| !p.is_empty())
                .collect();
            paths.sort();
            paths.dedup();
            let diagnostics = setup
                .targets
                .iter()
                .filter(|target| {
                    target.harness == name
                        || (target.harness.is_empty() && paths.contains(&target.path))
                })
                .filter_map(crate::setup_lines::target_line)
                .collect();
            HarnessRow {
                harness: name.to_string(),
                on: !off,
                state: view.state,
                tone: view.tone,
                paths,
                foreign_path: view.foreign_path,
                error: view.error,
                diagnostics,
            }
        })
        .collect()
}

/// A repo row's capture status: a short message, its tone, and why it failed.
struct CaptureView {
    msg: Msg,
    tone: Tone,
    error: Option<String>,
    state: CaptureState,
}

fn capture_view(row: &CaptureHealth) -> CaptureView {
    let (msg, tone) = match row.state {
        CaptureState::Starting => (SetupMsg::CaptureStarting, Tone::Neutral),
        CaptureState::Ok => (SetupMsg::CaptureOk, Tone::Ok),
        CaptureState::Partial => (SetupMsg::CapturePartial, Tone::Warn),
        CaptureState::Elsewhere => (SetupMsg::CaptureElsewhere, Tone::Neutral),
        CaptureState::Polling => (SetupMsg::CapturePolling, Tone::Warn),
        CaptureState::Failed => (SetupMsg::CaptureFailed, Tone::Bad),
    };
    let error = if row.state == CaptureState::Failed {
        row.error.clone().filter(|e| !e.trim().is_empty())
    } else {
        None
    };
    CaptureView {
        msg: Msg::Setup(msg),
        tone,
        error,
        state: row.state,
    }
}

/// A repo row's chip fields from its capture status, else from its decision:
/// a repo still waiting for an answer asks for one, a decided repo is quiet.
fn repo_status(
    cap: Option<CaptureView>,
    decided: bool,
) -> (Option<Msg>, Option<CaptureState>, Tone, Option<String>) {
    match cap {
        Some(c) => (Some(c.msg), Some(c.state), c.tone, c.error),
        None if decided => (None, None, Tone::Neutral, None),
        None => (None, None, Tone::Warn, None),
    }
}

/// Decided repos, then repos still waiting for an answer.
pub fn repo_rows(
    repos: &[RepoEntry],
    pending: &[PendingRepo],
    capture: &[CaptureHealth],
) -> Vec<RepoRow> {
    let capture_of = |main: &str| {
        capture
            .iter()
            .find(|c| same_root(&c.root, main, cfg!(windows)))
            .map(capture_view)
    };
    let decided = repos.iter().map(|r| {
        let (decision, allowed, declined) = match r.decision {
            RepoDecisionState::Allowed => (SetupMsg::RepoAllowed, true, false),
            RepoDecisionState::Declined => (SetupMsg::RepoDeclined, false, true),
            RepoDecisionState::Undecided => (SetupMsg::RepoNotAsked, false, false),
        };
        let (capture, capture_state, tone, capture_error) =
            repo_status(capture_of(&r.main), allowed || declined);
        RepoRow {
            main: r.main.clone(),
            name: r.name.clone(),
            decision: Msg::Setup(decision),
            allowed,
            declined,
            size: format_mib(r.bytes),
            capture,
            capture_state,
            tone,
            capture_error,
            worktrees: r
                .worktrees
                .iter()
                .map(|w| WorktreeRow {
                    root: w.root.clone(),
                    size: format_mib(w.bytes),
                    bytes: w.bytes,
                    missing: !w.exists,
                })
                .collect(),
        }
    });
    let waiting = pending
        .iter()
        .filter(|p| !repos.iter().any(|r| r.key == p.key))
        .map(|p| {
            let (capture, capture_state, tone, capture_error) =
                repo_status(capture_of(&p.main), false);
            RepoRow {
                main: p.main.clone(),
                name: p.name.clone(),
                decision: Msg::Setup(SetupMsg::RepoNotAsked),
                allowed: false,
                declined: false,
                size: format_mib(0),
                capture,
                capture_state,
                tone,
                capture_error,
                worktrees: Vec::new(),
            }
        });
    decided.chain(waiting).collect()
}

/// Plan, repo list, pending repos, errors and the two confirmations.
#[derive(Debug)]
pub struct SetupSettings {
    pub remove: RemoveFlow,
    plan: Option<Plan>,
    repos: Vec<RepoEntry>,
    pending: Vec<PendingRepo>,
    errors: Vec<(Control, String)>,
    notes: Vec<String>,
    harness_notes: BTreeMap<String, Vec<String>>,
    purge_ask: Option<String>,
    /// Harness id awaiting disconnect confirmation, if any.
    disconnect_ask: Option<String>,
    removed_cleanup_errors: u32,
    /// Repo main roots whose worktree disclosure is open (collapsed by
    /// default for every repo; keyed by root so repos stay independent).
    worktrees_expanded: BTreeSet<String>,
    /// Capture-status categories collapsed in the Repos list. Failed,
    /// Partial, and Capturing start expanded; Other starts collapsed.
    collapsed_repo_categories: BTreeSet<RepoCategory>,
}

#[derive(Debug, Clone)]
struct Plan {
    consent: ConsentState,
    targets: Vec<SetupTarget>,
    harness_off: Vec<String>,
    shell_hook: bool,
}

impl Default for SetupSettings {
    fn default() -> Self {
        Self {
            remove: RemoveFlow::Idle,
            plan: None,
            repos: Vec::new(),
            pending: Vec::new(),
            errors: Vec::new(),
            notes: Vec::new(),
            harness_notes: BTreeMap::new(),
            purge_ask: None,
            disconnect_ask: None,
            removed_cleanup_errors: 0,
            worktrees_expanded: BTreeSet::new(),
            collapsed_repo_categories: [RepoCategory::Other].into_iter().collect(),
        }
    }
}

impl SetupSettings {
    pub(crate) fn harness_notes(&self, harness: &str) -> &[String] {
        self.harness_notes.get(harness).map_or(&[], Vec::as_slice)
    }

    pub(crate) fn connection_rows(&self, health: &SetupHealth) -> Vec<HarnessRow> {
        let mut rows = harness_rows(
            self.targets(),
            self.harness_off(),
            health,
            &crate::clock::local_hhmm,
        );
        if let Some(on) = self.shell_hook() {
            if let Some(shell) = rows.iter_mut().find(|row| row.harness == SHELL_HARNESS) {
                shell.on = on;
            } else {
                rows.push(HarnessRow {
                    harness: SHELL_HARNESS.into(),
                    on,
                    state: Msg::Setup(SetupMsg::HarnessNotInstalled),
                    tone: Tone::Neutral,
                    paths: Vec::new(),
                    foreign_path: None,
                    error: None,
                    diagnostics: Vec::new(),
                });
            }
        }
        rows
    }

    pub fn notes(&self) -> &[String] {
        &self.notes
    }

    /// Non-target card cleanup error count carried by the completed Remove ack.
    pub fn removed_cleanup_errors(&self) -> u32 {
        self.removed_cleanup_errors
    }

    pub fn targets(&self) -> &[SetupTarget] {
        self.plan.as_ref().map_or(&[], |p| &p.targets)
    }

    pub fn harness_off(&self) -> &[String] {
        self.plan.as_ref().map_or(&[], |p| &p.harness_off)
    }

    /// The shell hook switch as of the last plan; `None` before one arrived.
    pub fn shell_hook(&self) -> Option<bool> {
        self.plan.as_ref().map(|p| p.shell_hook)
    }

    pub fn consent(&self) -> Option<ConsentState> {
        self.plan.as_ref().map(|p| p.consent)
    }

    pub fn repos(&self) -> &[RepoEntry] {
        &self.repos
    }

    pub fn pending(&self) -> &[PendingRepo] {
        &self.pending
    }

    /// The error last shown on a control, until its next request starts.
    pub fn error(&self, control: &Control) -> Option<&str> {
        self.errors
            .iter()
            .find(|(c, _)| c == control)
            .map(|(_, e)| e.as_str())
    }

    /// Repos waiting for a decision arrive in the snapshot and on their own message.
    pub fn on_server_msg(&mut self, msg: &ServerMsg) {
        match msg {
            ServerMsg::Snapshot { repo_pending, .. } => self.pending = repo_pending.clone(),
            ServerMsg::RepoPending { repos } => self.pending = repos.clone(),
            _ => {}
        }
    }

    /// The request for a switch's next state: the opposite of `on`.
    pub fn harness_request(harness: &str, on: bool) -> RequestKind {
        if on {
            RequestKind::HarnessOff(harness.to_string())
        } else {
            RequestKind::HarnessOn(harness.to_string())
        }
    }

    /// The request for the shell switch's next state: the opposite of `on`.
    pub fn shell_request(on: bool) -> RequestKind {
        if on {
            RequestKind::ShellOff
        } else {
            RequestKind::ShellOn
        }
    }

    /// The request for the `propose_rule` switch's next state: the opposite of `on`.
    pub fn propose_rule_request(on: bool) -> RequestKind {
        RequestKind::ProposeRule(!on)
    }

    /// The agent tools section (harness rows, shell, reinstall) shows only once
    /// the owner approved setup.
    pub fn shows_agent_tools(&self) -> bool {
        self.consent() == Some(ConsentState::Approved)
    }

    /// A control's request is about to start: its old error goes away.
    pub fn clear_error(&mut self, control: &Control) {
        self.errors.retain(|(c, _)| c != control);
    }

    fn apply_notes(&mut self, kind: &RequestKind, notes: Vec<String>) {
        const CODEX_TRUST: &str =
            "Review and trust Rocky's command hooks through Codex /hooks before they run.";
        let harness = match kind {
            RequestKind::HarnessOn(id) | RequestKind::HarnessOff(id) => Some(id.as_str()),
            RequestKind::Apply | RequestKind::Approve => None,
            _ => return,
        };
        if let Some(harness) = harness {
            self.harness_notes.remove(harness);
        } else {
            self.notes.clear();
        }
        for note in notes {
            let target = if note == CODEX_TRUST {
                Some("codex")
            } else {
                harness
            };
            if let Some(target) = target {
                let notes = self.harness_notes.entry(target.to_string()).or_default();
                if !notes.contains(&note) {
                    notes.push(note);
                }
            } else {
                self.notes.push(note);
            }
        }
    }

    /// Show an error on a control, replacing the one it had.
    pub fn show_error(&mut self, control: Control, error: String) {
        self.clear_error(&control);
        self.errors.push((control, error));
    }

    pub fn ask_purge(&mut self, root: &str) {
        self.purge_ask = Some(root.to_string());
    }

    pub fn cancel_purge(&mut self) {
        self.purge_ask = None;
    }

    /// The root awaiting its second step, if any.
    pub fn purge_asked(&self) -> Option<&str> {
        self.purge_ask.as_deref()
    }

    /// Whether `main`'s worktree disclosure is open (collapsed by default).
    pub fn worktrees_expanded(&self, main: &str) -> bool {
        self.worktrees_expanded.contains(main)
    }

    /// Flips one repo's worktree disclosure without affecting any other repo.
    pub fn toggle_worktrees(&mut self, main: &str) {
        if !self.worktrees_expanded.remove(main) {
            self.worktrees_expanded.insert(main.to_string());
        }
    }

    /// Whether a repo status category strip is expanded. Failed, Partial,
    /// and Capturing start expanded; Other starts collapsed.
    pub fn repo_category_expanded(&self, category: RepoCategory) -> bool {
        !self.collapsed_repo_categories.contains(&category)
    }

    /// Flips one category strip without affecting the others.
    pub fn toggle_repo_category(&mut self, category: RepoCategory) {
        if !self.collapsed_repo_categories.remove(&category) {
            self.collapsed_repo_categories.insert(category);
        }
    }

    pub fn ask_disconnect(&mut self, harness: &str) {
        self.disconnect_ask = Some(harness.to_string());
    }

    pub fn cancel_disconnect(&mut self) {
        self.disconnect_ask = None;
    }

    /// The harness id awaiting its second step, if any.
    pub fn disconnect_asked(&self) -> Option<&str> {
        self.disconnect_ask.as_deref()
    }

    /// Second step. True only when `harness` was asked first.
    pub fn confirm_disconnect(&mut self, harness: &str) -> bool {
        if self.disconnect_ask.as_deref() == Some(harness) {
            self.disconnect_ask = None;
            return true;
        }
        false
    }

    /// Second step. True only when `root` was asked first.
    pub fn confirm_purge(&mut self, root: &str) -> bool {
        if self.purge_ask.as_deref() == Some(root) {
            self.purge_ask = None;
            return true;
        }
        false
    }

    pub fn ask_remove(&mut self) {
        if self.remove == RemoveFlow::Idle {
            self.remove = RemoveFlow::Confirm;
        }
    }

    pub fn cancel_remove(&mut self) {
        if self.remove == RemoveFlow::Confirm {
            self.remove = RemoveFlow::Idle;
        }
    }

    /// Second step, or Retry after a failure. Autostart goes off first.
    /// Returns None when no removal may start from here. Otherwise the caller
    /// must now send `Remove`, and the inner error, if any, is a failed
    /// autostart write to log: it never blocks the removal, because the rest
    /// of the removal matters more than a stale sign-in entry.
    pub fn begin_remove(
        &mut self,
        disable: &mut dyn FnMut() -> io::Result<()>,
    ) -> Option<Option<io::Error>> {
        if !matches!(self.remove, RemoveFlow::Confirm | RemoveFlow::Failed(_)) {
            return None;
        }
        let error = disable().err();
        self.removed_cleanup_errors = 0;
        self.notes.clear();
        self.remove = RemoveFlow::Removing;
        Some(error)
    }

    /// The Remove request could not be started.
    pub fn remove_not_sent(&mut self, error: String) {
        self.remove = RemoveFlow::Failed(error);
    }

    /// Route one request outcome. `expired` is the error shown when the daemon
    /// never answered. Kinds this section does not own are ignored.
    pub fn route(&mut self, kind: RequestKind, outcome: Outcome, expired: &str) -> Step {
        let outcome = match outcome {
            Outcome::Expired => Outcome::Done {
                ok: false,
                error: Some(expired.to_string()),
                cleanup_errors: 0,
                notes: Vec::new(),
            },
            other => other,
        };
        let mut step = Step::default();
        match (kind, outcome) {
            (
                RequestKind::Plan,
                Outcome::Plan {
                    consent,
                    targets,
                    harness_off,
                    shell_hook,
                    ..
                },
            ) => {
                self.plan = Some(Plan {
                    consent,
                    targets,
                    harness_off,
                    shell_hook,
                });
            }
            (RequestKind::RepoList, Outcome::Repos(repos)) => self.repos = repos,
            (RequestKind::Approve, Outcome::Done { notes, .. }) => {
                self.apply_notes(&RequestKind::Approve, notes);
            }
            (
                RequestKind::Remove,
                Outcome::Done {
                    ok,
                    error,
                    cleanup_errors,
                    notes,
                },
            ) => {
                self.notes = notes;
                if ok {
                    self.remove = RemoveFlow::Idle;
                    self.removed_cleanup_errors = cleanup_errors;
                    step.show_removed = true;
                } else {
                    self.removed_cleanup_errors = 0;
                    self.remove = RemoveFlow::Failed(error.unwrap_or_default());
                }
            }
            (
                kind,
                Outcome::Done {
                    ok, error, notes, ..
                },
            ) => {
                let Some(control) = control_of(&kind) else {
                    return step;
                };
                self.apply_notes(&kind, notes);
                if ok {
                    self.clear_error(&control);
                } else {
                    self.show_error(control, error.unwrap_or_default());
                }
                match kind {
                    RequestKind::RepoAllow(_) | RequestKind::RepoDecline(_) => {
                        step.send_repo_list = true;
                    }
                    RequestKind::RepoPurge(_) => {
                        step.send_repo_list = true;
                        step.refresh_cards = ok;
                    }
                    _ => step.send_plan = true,
                }
            }
            _ => {}
        }
        step
    }
}

/// The control a switch or button request belongs to.
fn control_of(kind: &RequestKind) -> Option<Control> {
    match kind {
        RequestKind::HarnessOn(h) | RequestKind::HarnessOff(h) => Some(Control::Harness(h.clone())),
        RequestKind::ShellOn | RequestKind::ShellOff => Some(Control::Shell),
        RequestKind::ProposeRule(_) => Some(Control::ProposeRule),
        RequestKind::Apply => Some(Control::Reinstall),
        RequestKind::RepoAllow(r) | RequestKind::RepoDecline(r) => Some(Control::Repo(r.clone())),
        RequestKind::RepoPurge(r) => Some(Control::Purge(r.clone())),
        RequestKind::Plan
        | RequestKind::Approve
        | RequestKind::Later
        | RequestKind::Remove
        | RequestKind::RepoList
        | RequestKind::TranslateInstall(_)
        | RequestKind::TranslateRemove => None,
    }
}

#[cfg(test)]
mod tests;
