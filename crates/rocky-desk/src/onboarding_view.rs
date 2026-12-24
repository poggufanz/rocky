//! Pure model for Rocky onboarding, upgrade verification, live setup checks,
//! and the interactive quick tour. Rendering lives in `ui/onboarding.rs`.

use std::io;

use rocky_proto::pipe::{
    ConsentState, LegacyHook, PROTOCOL_VERSION, SetupHealth, SetupTarget, TargetHealth, TargetState,
};
use rocky_proto::settings::{CURRENT_ONBOARDING_VERSION, Settings};

use crate::i18n::{CardMsg, Msg, SetupMsg, UiLang, tr, workspace_text};
use crate::requests::{Outcome, RequestKind};
use crate::settings_view::View;
use crate::setup_lines::target_line;
use crate::setup_settings::SHELL_HARNESS;
use crate::view::Conn;

/// Which onboarding experience is active.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum OnboardingMode {
    #[default]
    Fresh,
    Upgrade,
    Reopen,
}

/// Active panel step inside the onboarding screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum OnboardingStep {
    #[default]
    Setup,
    Verify,
    WhatsNew,
    Tour,
}

/// Freely clickable tabs in the interactive 1-screen tour.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TourTab {
    #[default]
    ActivityCards,
    TimelineAtlas,
    LiveSyntaxNotes,
    AttentionRules,
}

impl TourTab {
    pub const ALL: [TourTab; 4] = [
        TourTab::ActivityCards,
        TourTab::TimelineAtlas,
        TourTab::LiveSyntaxNotes,
        TourTab::AttentionRules,
    ];

    pub const fn id(self) -> &'static str {
        match self {
            Self::ActivityCards => "tour-tab-activity",
            Self::TimelineAtlas => "tour-tab-timeline",
            Self::LiveSyntaxNotes => "tour-tab-syntax",
            Self::AttentionRules => "tour-tab-attention",
        }
    }

    pub const fn title(self) -> SetupMsg {
        match self {
            Self::ActivityCards => SetupMsg::OnboardingTourTabActivity,
            Self::TimelineAtlas => SetupMsg::OnboardingTourTabTimeline,
            Self::LiveSyntaxNotes => SetupMsg::OnboardingTourTabSyntax,
            Self::AttentionRules => SetupMsg::OnboardingTourTabAttention,
        }
    }

    pub const fn description(self) -> SetupMsg {
        match self {
            Self::ActivityCards => SetupMsg::OnboardingTourTabActivityDesc,
            Self::TimelineAtlas => SetupMsg::OnboardingTourTabTimelineDesc,
            Self::LiveSyntaxNotes => SetupMsg::OnboardingTourTabSyntaxDesc,
            Self::AttentionRules => SetupMsg::OnboardingTourTabAttentionDesc,
        }
    }
}

/// Pure deterministic derivation of automatic onboarding launch at startup.
pub fn derive_auto_onboarding_mode(
    tray_start: bool,
    consent: ConsentState,
    settings: Option<&Settings>,
) -> Option<OnboardingMode> {
    if tray_start {
        return None;
    }
    match consent {
        ConsentState::None | ConsentState::Removed | ConsentState::Invalid => {
            Some(OnboardingMode::Fresh)
        }
        ConsentState::Approved => {
            let s = settings?;
            if s.onboarding_version < CURRENT_ONBOARDING_VERSION
                && s.onboarding_dismissed_version < CURRENT_ONBOARDING_VERSION
            {
                Some(OnboardingMode::Upgrade)
            } else {
                None
            }
        }
        ConsentState::Later => None,
    }
}

/// True when the slim dismissible upgrade-reminder banner should appear in Activity.
pub fn show_upgrade_banner(
    consent: ConsentState,
    settings: Option<&Settings>,
    session_dismissed: bool,
) -> bool {
    if session_dismissed || consent != ConsentState::Approved {
        return false;
    }
    settings.is_some_and(|s| {
        s.onboarding_version < CURRENT_ONBOARDING_VERSION
            && s.onboarding_dismissed_version >= CURRENT_ONBOARDING_VERSION
    })
}

/// The one-time sign-in question stays hidden on the onboarding screen, which
/// carries it itself, and once the owner answered consent this run.
pub fn autostart_banner_hidden(view: View, answered: bool) -> bool {
    view == View::Onboarding || answered
}

/// The settings "Install" row shows until setup is approved.
pub fn show_install_row(consent: ConsentState) -> bool {
    matches!(
        consent,
        ConsentState::None | ConsentState::Later | ConsentState::Removed
    )
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlanRow {
    pub harness: String,
    pub kind: String,
    pub path: String,
    pub installed: bool,
    pub failure: Option<Msg>,
}

/// One legacy hook entry tracked across pre-apply detection and post-apply cleanup.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LegacyHookRow {
    pub kind: String,
    pub path: String,
    pub cleaned: bool,
}

/// Localized label for one `LegacyHook.kind`.
pub fn legacy_hook_label(kind: &str) -> SetupMsg {
    match kind {
        "claude_code_agent_event" => SetupMsg::OnboardingLegacyClaudeEvent,
        other => SetupMsg::OnboardingLegacyGeneric {
            kind: humanize_kind(other),
        },
    }
}

/// One daemon target kind as words a person would use, in both languages.
/// Known kinds map to friendly labels; anything else is spelled out with
/// separators removed instead of showing the raw slug.
pub fn target_kind_label(lang: UiLang, kind: &str) -> String {
    match kind {
        "agent-hooks" => workspace_text(lang, "Agent hooks", "Hook agen"),
        "desk-hooks" => workspace_text(lang, "Desk hooks", "Hook desk"),
        "mcp" => workspace_text(lang, "MCP server", "Server MCP"),
        "shell-hook" => workspace_text(lang, "Shell hook", "Hook shell"),
        "hooks" => workspace_text(lang, "Hooks", "Hook"),
        other => return humanize_kind(other),
    }
    .to_string()
}

/// A raw kind slug as a readable phrase: separators become spaces and the
/// first letter is capitalized.
pub fn humanize_kind(kind: &str) -> String {
    let spaced: String = kind
        .chars()
        .map(|c| if c == '_' || c == '-' { ' ' } else { c })
        .collect();
    let trimmed = spaced.trim();
    let mut chars = trimmed.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
        None => String::new(),
    }
}

/// One detected harness shown in Upgrade mode for quick opt-in / opt-out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpgradeHarnessRow {
    pub harness: String,
    pub enabled: bool,
    pub installed: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CheckStatus {
    Pending,
    Checking,
    Ok,
    Warning,
    Failed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CheckRowId {
    Daemon,
    Hooks,
    Mcp,
    Activity,
}

impl CheckRowId {
    pub const fn id(self) -> &'static str {
        match self {
            Self::Daemon => "check-daemon",
            Self::Hooks => "check-hooks",
            Self::Mcp => "check-mcp",
            Self::Activity => "check-activity",
        }
    }
}

/// Action triggered when clicking a row's Retry button.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CheckRetryAction {
    Reconnect,
    Apply,
    Plan,
    HarnessOn(String),
    RepoList,
}

/// One live verification row derived from daemon state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckRow {
    pub id: CheckRowId,
    pub title: SetupMsg,
    pub detail: SetupMsg,
    pub status: CheckStatus,
    pub blocking: bool,
    pub retry: Option<CheckRetryAction>,
}

/// Live inputs used to compute the 4-row verification checklist.
pub struct ChecklistContext<'a> {
    pub conn: Conn,
    pub daemon_version: Option<&'a str>,
    pub setup_health: &'a SetupHealth,
    pub plan_targets: &'a [SetupTarget],
    /// True when the latest `SetupHealth` arrived after the latest `ConsentPlan`.
    pub health_newer_than_plan: bool,
    pub harness_off: &'a [String],
    pub legacy_hooks: &'a [LegacyHook],
    pub propose_rule_enabled: bool,
    pub has_activity: bool,
    pub busy_plan: bool,
    pub busy_apply: bool,
    pub stage: &'a Stage,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct TargetSample<'a> {
    harness: &'a str,
    kind: &'a str,
    path: &'a str,
    state: TargetState,
}

fn active_target_samples<'a>(
    health: &'a SetupHealth,
    plan_targets: &'a [SetupTarget],
    health_newer_than_plan: bool,
    harness_off: &[String],
) -> Vec<TargetSample<'a>> {
    let keep = |harness: &str| !harness_off.iter().any(|off| off == harness);
    let plan_samples: Vec<TargetSample<'a>> = plan_targets
        .iter()
        .filter(|t| keep(&t.harness))
        .map(|t| TargetSample {
            harness: t.harness.as_str(),
            kind: t.kind.as_str(),
            path: t.path.as_str(),
            state: t.state,
        })
        .collect();
    let health_samples: Vec<TargetSample<'a>> = health
        .targets
        .iter()
        .filter(|t| keep(&t.harness))
        .map(|t| TargetSample {
            harness: t.harness.as_str(),
            kind: t.kind.as_str(),
            path: t.path.as_str(),
            state: t.state,
        })
        .collect();

    if plan_samples.is_empty() {
        return health_samples;
    }
    if health_samples.is_empty() || !health_newer_than_plan {
        // Fresh ConsentPlan inspection overrides stale cached SetupHealth entries
        // and includes newly detected targets absent from the cached health list.
        return plan_samples;
    }

    // Health arrived after the last Plan: start from plan_samples so newly detected
    // targets stay visible, then overlay fresher states (and any extra entries) from health.
    let mut merged = plan_samples;
    for h in health_samples {
        if let Some(existing) = merged
            .iter_mut()
            .find(|p| p.harness == h.harness && p.kind == h.kind && p.path == h.path)
        {
            existing.state = h.state;
        } else {
            merged.push(h);
        }
    }
    merged
}

fn is_target_ok(state: TargetState) -> bool {
    matches!(state, TargetState::Ok | TargetState::Written)
}

fn is_target_failed(state: TargetState) -> bool {
    matches!(
        state,
        TargetState::Refused | TargetState::Error | TargetState::Changed
    )
}

/// Honest localized explanation for an inactive daemon connection state.
pub fn conn_failure_msg(conn: Conn) -> Option<SetupMsg> {
    match conn {
        Conn::VersionMismatch => Some(SetupMsg::OnboardingDaemonVersionMismatch {
            expected: PROTOCOL_VERSION,
        }),
        Conn::ServerUnverified => Some(SetupMsg::OnboardingDaemonUnverified),
        Conn::Unresponsive => Some(SetupMsg::OnboardingDaemonUnresponsive),
        Conn::KeepsCrashing => Some(SetupMsg::OnboardingDaemonKeepsCrashing),
        Conn::Disconnected => Some(SetupMsg::OnboardingDaemonDisconnected),
        Conn::Connecting | Conn::Connected | Conn::TiedToJob => None,
    }
}

/// Derives the 4-row live verification checklist purely from daemon & plan state.
pub fn build_checklist(ctx: &ChecklistContext<'_>) -> [CheckRow; 4] {
    let checking_setup =
        ctx.busy_apply || ctx.busy_plan || matches!(ctx.stage, Stage::Loading | Stage::Applying);
    let samples = active_target_samples(
        ctx.setup_health,
        ctx.plan_targets,
        ctx.health_newer_than_plan,
        ctx.harness_off,
    );
    let daemon_connected = matches!(ctx.conn, Conn::Connected | Conn::TiedToJob);
    let dependent_waiting_detail = if ctx.conn.is_inactive() {
        SetupMsg::OnboardingDaemonRequired
    } else {
        SetupMsg::OnboardingDaemonWaiting
    };

    // (a) Daemon rockyd running & connected
    let daemon = match ctx.conn {
        Conn::Connected => CheckRow {
            id: CheckRowId::Daemon,
            title: SetupMsg::OnboardingCheckDaemon,
            detail: match ctx.daemon_version.filter(|v| !v.trim().is_empty()) {
                Some(version) => SetupMsg::OnboardingDaemonRunning {
                    version: version.to_string(),
                },
                None => SetupMsg::OnboardingDaemonConnected,
            },
            status: CheckStatus::Ok,
            blocking: true,
            retry: None,
        },
        Conn::TiedToJob => CheckRow {
            id: CheckRowId::Daemon,
            title: SetupMsg::OnboardingCheckDaemon,
            detail: SetupMsg::OnboardingDaemonTiedToJob,
            status: CheckStatus::Warning,
            blocking: true,
            retry: None,
        },
        Conn::Connecting => CheckRow {
            id: CheckRowId::Daemon,
            title: SetupMsg::OnboardingCheckDaemon,
            detail: SetupMsg::OnboardingDaemonWaiting,
            status: CheckStatus::Checking,
            blocking: true,
            retry: None,
        },
        other => CheckRow {
            id: CheckRowId::Daemon,
            title: SetupMsg::OnboardingCheckDaemon,
            detail: conn_failure_msg(other).unwrap_or(SetupMsg::OnboardingDaemonDisconnected),
            status: CheckStatus::Failed,
            blocking: true,
            retry: Some(CheckRetryAction::Reconnect),
        },
    };

    // (b) Harness hooks & legacy hook cleanup
    let hook_samples: Vec<TargetSample<'_>> = samples
        .iter()
        .copied()
        .filter(|t| t.kind != "mcp")
        .collect();
    let hooks = if !daemon_connected {
        CheckRow {
            id: CheckRowId::Hooks,
            title: SetupMsg::OnboardingCheckHooks,
            detail: dependent_waiting_detail.clone(),
            status: CheckStatus::Pending,
            blocking: true,
            retry: None,
        }
    } else if checking_setup {
        CheckRow {
            id: CheckRowId::Hooks,
            title: SetupMsg::OnboardingCheckHooks,
            detail: SetupMsg::OnboardingStatusChecking,
            status: CheckStatus::Checking,
            blocking: true,
            retry: None,
        }
    } else {
        let failed = hook_samples
            .iter()
            .filter(|t| is_target_failed(t.state))
            .count();
        let ok = hook_samples
            .iter()
            .filter(|t| is_target_ok(t.state))
            .count();
        let warn = hook_samples.len().saturating_sub(failed + ok);
        let first_attention_harness = hook_samples
            .iter()
            .find(|t| !is_target_ok(t.state) && !t.harness.is_empty() && t.harness != SHELL_HARNESS)
            .map(|t| t.harness.to_string());
        if failed > 0 {
            CheckRow {
                id: CheckRowId::Hooks,
                title: SetupMsg::OnboardingCheckHooks,
                detail: SetupMsg::OnboardingHooksAttention {
                    count: failed + warn,
                },
                status: CheckStatus::Failed,
                blocking: true,
                retry: Some(CheckRetryAction::Apply),
            }
        } else if !ctx.legacy_hooks.is_empty() {
            CheckRow {
                id: CheckRowId::Hooks,
                title: SetupMsg::OnboardingCheckHooks,
                detail: SetupMsg::OnboardingHooksLegacyRemaining {
                    count: ctx.legacy_hooks.len(),
                },
                status: CheckStatus::Warning,
                blocking: true,
                retry: Some(CheckRetryAction::Apply),
            }
        } else if warn > 0 {
            let retry = match first_attention_harness {
                Some(harness) if warn == 1 && ctx.harness_off.contains(&harness) => {
                    CheckRetryAction::HarnessOn(harness)
                }
                _ => CheckRetryAction::Apply,
            };
            CheckRow {
                id: CheckRowId::Hooks,
                title: SetupMsg::OnboardingCheckHooks,
                detail: SetupMsg::OnboardingHooksAttention { count: warn },
                status: CheckStatus::Warning,
                blocking: true,
                retry: Some(retry),
            }
        } else if ok > 0 {
            CheckRow {
                id: CheckRowId::Hooks,
                title: SetupMsg::OnboardingCheckHooks,
                detail: SetupMsg::OnboardingHooksReady { count: ok },
                status: CheckStatus::Ok,
                blocking: true,
                retry: None,
            }
        } else {
            CheckRow {
                id: CheckRowId::Hooks,
                title: SetupMsg::OnboardingCheckHooks,
                detail: SetupMsg::OnboardingHooksNone,
                status: CheckStatus::Warning,
                blocking: true,
                retry: Some(CheckRetryAction::Plan),
            }
        }
    };

    // (c) MCP server + propose_rule status
    let mcp_samples: Vec<TargetSample<'_>> = samples
        .iter()
        .copied()
        .filter(|t| t.kind == "mcp")
        .collect();
    let mcp = if !daemon_connected {
        CheckRow {
            id: CheckRowId::Mcp,
            title: SetupMsg::OnboardingCheckMcp,
            detail: dependent_waiting_detail,
            status: CheckStatus::Pending,
            blocking: true,
            retry: None,
        }
    } else if checking_setup {
        CheckRow {
            id: CheckRowId::Mcp,
            title: SetupMsg::OnboardingCheckMcp,
            detail: SetupMsg::OnboardingStatusChecking,
            status: CheckStatus::Checking,
            blocking: true,
            retry: None,
        }
    } else {
        let failed = mcp_samples
            .iter()
            .filter(|t| is_target_failed(t.state))
            .count();
        let ok = mcp_samples.iter().filter(|t| is_target_ok(t.state)).count();
        let warn = mcp_samples.len().saturating_sub(failed + ok);
        if failed > 0 {
            CheckRow {
                id: CheckRowId::Mcp,
                title: SetupMsg::OnboardingCheckMcp,
                detail: SetupMsg::OnboardingMcpAttention,
                status: CheckStatus::Failed,
                blocking: true,
                retry: Some(CheckRetryAction::Apply),
            }
        } else if mcp_samples.is_empty() || warn > 0 {
            CheckRow {
                id: CheckRowId::Mcp,
                title: SetupMsg::OnboardingCheckMcp,
                detail: SetupMsg::OnboardingMcpAttention,
                status: CheckStatus::Warning,
                blocking: true,
                retry: Some(CheckRetryAction::Apply),
            }
        } else if !ctx.propose_rule_enabled {
            CheckRow {
                id: CheckRowId::Mcp,
                title: SetupMsg::OnboardingCheckMcp,
                detail: SetupMsg::OnboardingMcpProposeOff,
                status: CheckStatus::Warning,
                blocking: true,
                retry: None,
            }
        } else {
            CheckRow {
                id: CheckRowId::Mcp,
                title: SetupMsg::OnboardingCheckMcp,
                detail: SetupMsg::OnboardingMcpReady,
                status: CheckStatus::Ok,
                blocking: true,
                retry: None,
            }
        }
    };

    // (d) First activity / repo detection (always non-blocking)
    let activity = if ctx.has_activity {
        CheckRow {
            id: CheckRowId::Activity,
            title: SetupMsg::OnboardingCheckActivity,
            detail: SetupMsg::OnboardingActivityDetected,
            status: CheckStatus::Ok,
            blocking: false,
            retry: None,
        }
    } else if checking_setup {
        CheckRow {
            id: CheckRowId::Activity,
            title: SetupMsg::OnboardingCheckActivity,
            detail: SetupMsg::OnboardingActivityWaiting,
            status: CheckStatus::Checking,
            blocking: false,
            retry: None,
        }
    } else if !daemon_connected {
        CheckRow {
            id: CheckRowId::Activity,
            title: SetupMsg::OnboardingCheckActivity,
            detail: SetupMsg::OnboardingActivityWaiting,
            status: CheckStatus::Pending,
            blocking: false,
            retry: None,
        }
    } else {
        CheckRow {
            id: CheckRowId::Activity,
            title: SetupMsg::OnboardingCheckActivity,
            detail: SetupMsg::OnboardingActivityWaiting,
            status: CheckStatus::Pending,
            blocking: false,
            retry: Some(CheckRetryAction::RepoList),
        }
    };

    [daemon, hooks, mcp, activity]
}

/// True when any checklist row shows a partial failure or warning (never blocks workspace entry).
pub fn checklist_has_partial_issue(rows: &[CheckRow; 4]) -> bool {
    rows.iter()
        .any(|r| r.blocking && matches!(r.status, CheckStatus::Warning | CheckStatus::Failed))
}

/// One release highlight shown in the What's New delta view.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WhatsNewEntry {
    pub introduced_in: u32,
    pub title: SetupMsg,
    pub description: SetupMsg,
}

const WHATS_NEW_CATALOG: [WhatsNewEntry; 5] = [
    WhatsNewEntry {
        introduced_in: 1,
        title: SetupMsg::OnboardingWhatsNewWorkspaceTitle,
        description: SetupMsg::OnboardingWhatsNewWorkspaceDesc,
    },
    WhatsNewEntry {
        introduced_in: 1,
        title: SetupMsg::OnboardingWhatsNewHarnessesTitle,
        description: SetupMsg::OnboardingWhatsNewHarnessesDesc,
    },
    WhatsNewEntry {
        introduced_in: 1,
        title: SetupMsg::OnboardingWhatsNewCardsTitle,
        description: SetupMsg::OnboardingWhatsNewCardsDesc,
    },
    WhatsNewEntry {
        introduced_in: 1,
        title: SetupMsg::OnboardingWhatsNewSyntaxTitle,
        description: SetupMsg::OnboardingWhatsNewSyntaxDesc,
    },
    WhatsNewEntry {
        introduced_in: 1,
        title: SetupMsg::OnboardingWhatsNewRulesTitle,
        description: SetupMsg::OnboardingWhatsNewRulesDesc,
    },
];

/// Deterministically derives What's New entries from `from_version < entry.introduced_in`.
/// In `Reopen` mode (or if already up to date), shows the latest `CURRENT_ONBOARDING_VERSION` delta.
pub fn whats_new_entries(from_version: u32, mode: OnboardingMode) -> Vec<WhatsNewEntry> {
    if mode != OnboardingMode::Reopen {
        let delta: Vec<WhatsNewEntry> = WHATS_NEW_CATALOG
            .iter()
            .filter(|entry| entry.introduced_in > from_version)
            .cloned()
            .collect();
        if !delta.is_empty() {
            return delta;
        }
    }
    WHATS_NEW_CATALOG
        .iter()
        .filter(|entry| entry.introduced_in == CURRENT_ONBOARDING_VERSION)
        .cloned()
        .collect()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Stage {
    Loading,
    Ready,
    Applying,
    Result,
    Failed(String),
}

/// What the app does after a request outcome reached the model.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Step {
    pub send_plan: bool,
    pub log: Option<String>,
    /// The plan showed setup already approved in `Fresh` pre-consent mode.
    pub close: bool,
}

/// Why no plan is shown. Only a real answer means Node is missing; the other
/// two say the daemon was unreachable, which a later health message can fix.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlanFailure {
    CliMissing,
    TimedOut,
    NotConnected,
}

/// Interactive simulation state for Step 4 (Knowledge & Inbox) of the Guided Tour.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TourApprovalState {
    #[default]
    Idle,
    Confirming,
    ApprovedSample,
}

/// Interactive 5-step Guided Onboarding Tour state (100% local, sample-only).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GuidedTourState {
    /// Zero-based step index `0..=4` (1: Memory, 2: Connections, 3: Activity, 4: Knowledge/Inbox, 5: Atlas/Shortcuts).
    pub step: u8,
    pub direction_forward: bool,
    pub step1_fix_revealed: bool,
    pub step2_hook_preview: bool,
    pub step3_changes_shown: bool,
    pub step3_history_shown: bool,
    pub step4_approval: TourApprovalState,
    pub step5_search_active: bool,
}

impl Default for GuidedTourState {
    fn default() -> Self {
        Self {
            step: 0,
            direction_forward: true,
            step1_fix_revealed: false,
            step2_hook_preview: false,
            step3_changes_shown: false,
            step3_history_shown: false,
            step4_approval: TourApprovalState::Idle,
            step5_search_active: false,
        }
    }
}

impl GuidedTourState {
    pub const TOTAL_STEPS: u8 = 5;

    pub fn advance(&mut self) -> bool {
        if self.step + 1 < Self::TOTAL_STEPS {
            self.step += 1;
            self.direction_forward = true;
            true
        } else {
            false
        }
    }

    pub fn back(&mut self) -> bool {
        if self.step > 0 {
            self.step -= 1;
            self.direction_forward = false;
            true
        } else {
            false
        }
    }

    pub fn reset(&mut self) {
        *self = Self::default();
    }
}

#[derive(Debug)]
pub struct OnboardingModel {
    pub mode: OnboardingMode,
    pub step: OnboardingStep,
    pub tour_tab: TourTab,
    pub tour: GuidedTourState,
    pub whats_new_earlier_open: bool,
    pub rows: Vec<PlanRow>,
    pub plan_targets: Vec<SetupTarget>,
    pub harness_off: Vec<String>,
    pub legacy_hooks: Vec<LegacyHook>,
    pub legacy_snapshot: Vec<LegacyHook>,
    pub propose_rule_enabled: bool,
    pub propose_rule_env_override: Option<bool>,
    pub setup_notes: Vec<String>,
    pub autostart: bool,
    pub stage: Stage,
    pub plan_failure: Option<PlanFailure>,
    pub applied_this_pass: bool,
    pub upgrade_from_version: u32,
    pub return_view: View,
    /// Tracks whether the latest `SetupHealth` arrived after the latest `ConsentPlan`.
    pub health_newer_than_plan: bool,
    consent: ConsentState,
    auto_decided: bool,
    answered: bool,
}

impl Default for OnboardingModel {
    fn default() -> Self {
        Self {
            mode: OnboardingMode::Fresh,
            step: OnboardingStep::Setup,
            tour_tab: TourTab::ActivityCards,
            tour: GuidedTourState::default(),
            whats_new_earlier_open: false,
            rows: Vec::new(),
            plan_targets: Vec::new(),
            harness_off: Vec::new(),
            legacy_hooks: Vec::new(),
            legacy_snapshot: Vec::new(),
            propose_rule_enabled: true,
            propose_rule_env_override: None,
            setup_notes: Vec::new(),
            autostart: true,
            stage: Stage::Loading,
            plan_failure: None,
            applied_this_pass: false,
            upgrade_from_version: 0,
            return_view: View::Agents,
            health_newer_than_plan: false,
            consent: ConsentState::None,
            auto_decided: false,
            answered: false,
        }
    }
}

/// The copy that explains one kind of plan failure.
pub fn plan_failure_msg(why: PlanFailure) -> SetupMsg {
    plan_failure_msg_for_conn(why, Conn::Connecting)
}

/// The copy that explains one kind of plan failure, refined with the live daemon
/// connection state so explicit errors like `Conn::VersionMismatch` are surfaced
/// honestly instead of claiming Rocky is merely waiting to connect.
pub fn plan_failure_msg_for_conn(why: PlanFailure, conn: Conn) -> SetupMsg {
    match why {
        PlanFailure::CliMissing => SetupMsg::CliMissing { path: None },
        PlanFailure::TimedOut => SetupMsg::RequestTimedOut,
        PlanFailure::NotConnected => {
            conn_failure_msg(conn).unwrap_or(SetupMsg::ConsentNotConnected)
        }
    }
}

/// Footer note lines shown below the plan rows on the fresh setup screen.
pub fn consent_notes(lang: UiLang) -> [String; 3] {
    [
        tr(lang, &Msg::Setup(SetupMsg::ConsentJsonNote)),
        tr(lang, &Msg::Setup(SetupMsg::ConsentBackupNote)),
        tr(lang, &Msg::Cards(CardMsg::NoticeConsent)),
    ]
}

/// The failure line for one plan row, if its state is a failure. A missing or
/// stale entry is just work to do, so it has none.
fn failure_of(t: &SetupTarget) -> Option<Msg> {
    if !matches!(
        t.state,
        TargetState::Changed | TargetState::Foreign | TargetState::Refused | TargetState::Error
    ) {
        return None;
    }
    target_line(&TargetHealth {
        harness: t.harness.clone(),
        kind: t.kind.clone(),
        path: t.path.clone(),
        state: t.state,
        last_repair_ms: None,
        fights_10m: 0,
        error: t.detail.clone(),
    })
}

impl OnboardingModel {
    /// Sync live `SetupHealth` fields (`consent_state`, `propose_rule_enabled`,
    /// `propose_rule_env_override`) and decide once at startup whether to
    /// auto-open `Fresh` or `Upgrade` onboarding.
    pub fn on_health(
        &mut self,
        setup: &SetupHealth,
        settings: Option<&Settings>,
        tray_start: bool,
    ) -> Option<OnboardingMode> {
        self.consent = setup.consent_state;
        self.propose_rule_enabled = setup.propose_rule_enabled;
        self.propose_rule_env_override = setup.propose_rule_env_override;
        self.health_newer_than_plan = true;
        if self.auto_decided {
            return None;
        }
        // If consent is Approved and settings haven't arrived yet, wait for Snapshot
        // before deciding whether Upgrade onboarding should open.
        if setup.consent_state == ConsentState::Approved && settings.is_none() {
            return None;
        }
        self.auto_decided = true;
        if self.answered {
            return None;
        }
        if let Some(s) = settings {
            self.upgrade_from_version = s.onboarding_version;
        }
        derive_auto_onboarding_mode(tray_start, setup.consent_state, settings)
    }

    /// Consent state as last reported by the daemon.
    pub fn consent(&self) -> ConsentState {
        self.consent
    }

    /// The owner answered Fresh consent during this run.
    pub fn answered(&self) -> bool {
        self.answered
    }

    /// Start a fresh onboarding pass in the requested mode and starting step.
    pub fn open(
        &mut self,
        mode: OnboardingMode,
        initial_step: OnboardingStep,
        from_version: u32,
        return_view: View,
    ) {
        self.mode = mode;
        self.step = initial_step;
        self.tour_tab = TourTab::ActivityCards;
        self.rows.clear();
        self.plan_targets.clear();
        self.legacy_hooks.clear();
        self.legacy_snapshot.clear();
        self.setup_notes.clear();
        self.plan_failure = None;
        self.stage = Stage::Loading;
        self.applied_this_pass = false;
        self.upgrade_from_version = from_version;
        self.return_view = return_view;
    }

    /// Convenience opener for Fresh mode (step 1).
    pub fn open_fresh(&mut self, return_view: View) {
        self.open(OnboardingMode::Fresh, OnboardingStep::Setup, 0, return_view);
    }

    /// Convenience opener for Upgrade mode (step 1).
    pub fn open_upgrade(&mut self, from_version: u32, return_view: View) {
        self.open(
            OnboardingMode::Upgrade,
            OnboardingStep::Setup,
            from_version,
            return_view,
        );
    }

    /// Convenience opener for Reopen mode on a chosen tab (`Verify`, `Tour`, or `WhatsNew`).
    pub fn open_reopen(&mut self, step: OnboardingStep, from_version: u32, return_view: View) {
        let step = match step {
            OnboardingStep::Setup => OnboardingStep::Verify,
            other => other,
        };
        self.open(OnboardingMode::Reopen, step, from_version, return_view);
    }

    /// Legacy hook rows retaining pre-apply detected entries so cleaned hooks stay visible.
    pub fn legacy_hook_rows(&self) -> Vec<LegacyHookRow> {
        let mut combined = self.legacy_snapshot.clone();
        for hook in &self.legacy_hooks {
            if !combined.contains(hook) {
                combined.push(hook.clone());
            }
        }
        combined
            .into_iter()
            .map(|hook| {
                let still_present = self.legacy_hooks.contains(&hook);
                LegacyHookRow {
                    kind: hook.kind,
                    path: hook.path,
                    cleaned: self.applied_this_pass && !still_present,
                }
            })
            .collect()
    }

    /// Detected non-shell harnesses for Upgrade opt-in/out controls.
    pub fn upgrade_harnesses(&self) -> Vec<UpgradeHarnessRow> {
        let mut names: Vec<String> = self
            .plan_targets
            .iter()
            .map(|t| t.harness.clone())
            .chain(self.harness_off.iter().cloned())
            .filter(|h| !h.is_empty() && h != SHELL_HARNESS)
            .collect();
        names.sort();
        names.dedup();
        names
            .into_iter()
            .map(|harness| {
                let enabled = !self.harness_off.iter().any(|off| off == &harness);
                let installed = self
                    .plan_targets
                    .iter()
                    .filter(|t| t.harness == harness)
                    .any(|t| is_target_ok(t.state));
                UpgradeHarnessRow {
                    harness,
                    enabled,
                    installed,
                }
            })
            .collect()
    }

    /// The plan request could not be started. With another Plan already
    /// pending the stage resolves when that one answers or expires; otherwise
    /// nothing will ever resolve it, so it fails now.
    pub fn plan_not_sent(&mut self, already_pending: bool) {
        if !already_pending {
            self.on_plan_failed(PlanFailure::NotConnected);
        }
    }

    /// Approve or Update could not be sent.
    pub fn apply_not_sent(&mut self) {
        self.plan_failure = Some(PlanFailure::NotConnected);
        self.stage = Stage::Ready;
    }

    /// A health or snapshot arrived while the screen shows an unreachable
    /// failure: clear it and return true so the caller asks for the plan again.
    pub fn retry_plan_on_health(&mut self) -> bool {
        if !matches!(
            self.plan_failure,
            Some(PlanFailure::TimedOut | PlanFailure::NotConnected)
        ) {
            return false;
        }
        self.plan_failure = None;
        if self.stage == Stage::Ready {
            self.stage = Stage::Loading;
        }
        true
    }

    /// Manual retry after a plan request timed out.
    pub fn retry_plan(&mut self) -> bool {
        if self.plan_failure != Some(PlanFailure::TimedOut) {
            return false;
        }
        self.plan_failure = None;
        if self.stage == Stage::Ready {
            self.stage = Stage::Loading;
        }
        true
    }

    pub fn on_plan(
        &mut self,
        targets: &[SetupTarget],
        harness_off: &[String],
        propose_rule_enabled: bool,
        propose_rule_env_override: Option<bool>,
        legacy_hooks: &[LegacyHook],
    ) {
        self.plan_targets = targets.to_vec();
        self.harness_off = harness_off.to_vec();
        self.propose_rule_enabled = propose_rule_enabled;
        self.propose_rule_env_override = propose_rule_env_override;
        self.legacy_hooks = legacy_hooks.to_vec();
        self.health_newer_than_plan = false;
        if !self.applied_this_pass {
            for hook in legacy_hooks {
                if !self.legacy_snapshot.contains(hook) {
                    self.legacy_snapshot.push(hook.clone());
                }
            }
        }
        self.rows = targets
            .iter()
            .map(|t| PlanRow {
                harness: t.harness.clone(),
                kind: t.kind.clone(),
                path: t.path.clone(),
                installed: is_target_ok(t.state),
                failure: failure_of(t),
            })
            .collect();
        self.plan_failure = None;
        self.stage = self.stage_after_plan();
    }

    fn stage_after_plan(&self) -> Stage {
        match self.stage {
            Stage::Applying | Stage::Result => Stage::Result,
            _ => Stage::Ready,
        }
    }

    fn on_plan_failed(&mut self, why: PlanFailure) {
        self.plan_failure = Some(why);
        self.stage = self.stage_after_plan();
    }

    pub fn can_agree(&self) -> bool {
        self.plan_failure.is_none() && matches!(self.stage, Stage::Ready | Stage::Failed(_))
    }

    pub fn can_later(&self) -> bool {
        self.stage != Stage::Applying
    }

    /// True when the `propose_rule` toggle can be flipped by the user.
    pub fn can_toggle_propose_rule(&self) -> bool {
        self.propose_rule_env_override.is_none()
            && self.plan_failure.is_none()
            && self.stage != Stage::Applying
    }

    /// Enter the applying stage for Fresh consent. Autostart is registered first when checked;
    /// a failure comes back to be logged and never blocks approval.
    pub fn begin_agree(&mut self, enable: &mut dyn FnMut() -> io::Result<()>) -> Option<io::Error> {
        let error = if self.autostart { enable().err() } else { None };
        self.stage = Stage::Applying;
        error
    }

    /// Enter the applying stage for Upgrade verification & cleanup.
    pub fn begin_upgrade_apply(&mut self) {
        self.stage = Stage::Applying;
    }

    /// Later was chosen: the screen will not reopen on its own this run.
    pub fn later(&mut self) {
        self.answered = true;
    }

    pub fn on_approve_done(&mut self, ok: bool, error: Option<String>) {
        if ok {
            self.answered = true;
            self.applied_this_pass = true;
            self.step = OnboardingStep::Verify;
        } else {
            self.stage = Stage::Failed(error.unwrap_or_default());
        }
    }

    pub fn on_apply_done(&mut self, ok: bool, error: Option<String>) {
        if ok {
            self.applied_this_pass = true;
        } else if self.stage == Stage::Applying {
            self.stage = Stage::Failed(error.unwrap_or_default());
        }
    }

    /// Returns the error to log when the Later request failed.
    pub fn on_later_done(&mut self, ok: bool, error: Option<String>) -> Option<String> {
        if ok {
            None
        } else {
            Some(error.unwrap_or_default())
        }
    }

    /// Route one request outcome. `expired` is the error shown when the
    /// daemon never answered. Kinds this screen does not own are ignored.
    pub fn route(&mut self, kind: RequestKind, outcome: Outcome, expired: &str) -> Step {
        // A plan that went unanswered is not a missing CLI, so it keeps its own failure.
        if kind == RequestKind::Plan && outcome == Outcome::Expired {
            self.on_plan_failed(PlanFailure::TimedOut);
            return Step::default();
        }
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
            // Only auto-close on Approved in Fresh pre-consent stage (when another process
            // already approved). NEVER auto-close in Upgrade or Reopen modes!
            (
                RequestKind::Plan,
                Outcome::Plan {
                    consent: ConsentState::Approved,
                    targets,
                    harness_off,
                    propose_rule_enabled,
                    propose_rule_env_override,
                    legacy_hooks,
                    ..
                },
            ) if self.mode == OnboardingMode::Fresh
                && self.step == OnboardingStep::Setup
                && matches!(self.stage, Stage::Loading | Stage::Ready) =>
            {
                self.consent = ConsentState::Approved;
                self.on_plan(
                    &targets,
                    &harness_off,
                    propose_rule_enabled,
                    propose_rule_env_override,
                    &legacy_hooks,
                );
                step.close = true;
            }
            (
                RequestKind::Plan,
                Outcome::Plan {
                    consent,
                    targets,
                    harness_off,
                    propose_rule_enabled,
                    propose_rule_env_override,
                    legacy_hooks,
                    ..
                },
            ) => {
                self.consent = consent;
                self.on_plan(
                    &targets,
                    &harness_off,
                    propose_rule_enabled,
                    propose_rule_env_override,
                    &legacy_hooks,
                );
            }
            // After a successful approve/apply the CLI was found, so a failed plan is
            // the daemon being slow or away, not a missing CLI.
            (RequestKind::Plan, Outcome::Done { ok: false, .. })
                if matches!(self.stage, Stage::Applying | Stage::Result)
                    || self.applied_this_pass =>
            {
                self.on_plan_failed(PlanFailure::TimedOut);
            }
            (RequestKind::Plan, Outcome::Done { ok: false, .. }) => {
                self.on_plan_failed(PlanFailure::CliMissing);
            }
            (
                RequestKind::Approve,
                Outcome::Done {
                    ok, error, notes, ..
                },
            ) => {
                self.setup_notes = notes;
                self.on_approve_done(ok, error);
                step.send_plan = ok;
            }
            (
                RequestKind::Apply,
                Outcome::Done {
                    ok, error, notes, ..
                },
            ) => {
                if !notes.is_empty() {
                    self.setup_notes = notes;
                }
                self.on_apply_done(ok, error);
                step.send_plan = ok;
            }
            (RequestKind::Later, Outcome::Done { ok, error, .. }) => {
                step.log = self.on_later_done(ok, error);
            }
            _ => {}
        }
        step
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rocky_proto::pipe::TargetState;

    fn target(harness: &str, kind: &str, state: TargetState) -> SetupTarget {
        SetupTarget {
            harness: harness.into(),
            kind: kind.into(),
            path: format!("C:/h/{harness}-{kind}.json"),
            state,
            detail: None,
        }
    }

    fn health_target(harness: &str, kind: &str, state: TargetState) -> TargetHealth {
        TargetHealth {
            harness: harness.into(),
            kind: kind.into(),
            path: format!("C:/h/{harness}-{kind}.json"),
            state,
            last_repair_ms: None,
            fights_10m: 0,
            error: None,
        }
    }

    fn legacy_claude() -> LegacyHook {
        LegacyHook {
            kind: "claude_code_agent_event".into(),
            path: "C:/Users/me/.claude/settings.json".into(),
        }
    }

    #[test]
    fn target_kinds_read_as_words_in_both_languages() {
        let cases = [
            ("agent-hooks", "Agent hooks", "Hook agen"),
            ("desk-hooks", "Desk hooks", "Hook desk"),
            ("mcp", "MCP server", "Server MCP"),
            ("shell-hook", "Shell hook", "Hook shell"),
            ("hooks", "Hooks", "Hook"),
        ];
        for (kind, en, id) in cases {
            assert_eq!(target_kind_label(UiLang::En, kind), en, "{kind} EN");
            assert_eq!(target_kind_label(UiLang::Id, kind), id, "{kind} ID");
            assert!(!en.contains('_'), "{kind} EN leaked a slug separator");
            assert!(!id.contains('_'), "{kind} ID leaked a slug separator");
        }
        // Unknown kinds are spelled out, never shown as raw slugs.
        assert_eq!(
            target_kind_label(UiLang::En, "some_new_kind"),
            "Some new kind"
        );
        assert_eq!(
            humanize_kind("claude_code_agent_event"),
            "Claude code agent event"
        );
        assert_eq!(humanize_kind(""), "");
        // Legacy fallback carries the humanized kind, not the slug.
        assert_eq!(
            legacy_hook_label("some_new_kind"),
            SetupMsg::OnboardingLegacyGeneric {
                kind: "Some new kind".into(),
            }
        );
        assert_eq!(
            legacy_hook_label("claude_code_agent_event"),
            SetupMsg::OnboardingLegacyClaudeEvent
        );
    }

    fn ok_enable() -> io::Result<()> {
        Ok(())
    }

    fn plan_outcome(
        consent: ConsentState,
        targets: Vec<SetupTarget>,
        legacy_hooks: Vec<LegacyHook>,
    ) -> Outcome {
        Outcome::Plan {
            consent,
            targets,
            harness_off: Vec::new(),
            shell_hook: true,
            propose_rule_enabled: true,
            propose_rule_env_override: None,
            legacy_hooks,
        }
    }

    #[test]
    fn deterministic_mode_derivation_covers_fresh_upgrade_and_skip_cases() {
        let old = Settings {
            onboarding_version: 0,
            onboarding_dismissed_version: 0,
            ..Settings::default()
        };
        let dismissed = Settings {
            onboarding_version: 0,
            onboarding_dismissed_version: CURRENT_ONBOARDING_VERSION,
            ..Settings::default()
        };
        let done = Settings {
            onboarding_version: CURRENT_ONBOARDING_VERSION,
            onboarding_dismissed_version: 0,
            ..Settings::default()
        };

        for c in [
            ConsentState::None,
            ConsentState::Removed,
            ConsentState::Invalid,
        ] {
            assert_eq!(
                derive_auto_onboarding_mode(false, c, Some(&old)),
                Some(OnboardingMode::Fresh)
            );
            assert_eq!(derive_auto_onboarding_mode(true, c, Some(&old)), None);
        }

        assert_eq!(
            derive_auto_onboarding_mode(false, ConsentState::Approved, Some(&old)),
            Some(OnboardingMode::Upgrade)
        );
        assert_eq!(
            derive_auto_onboarding_mode(true, ConsentState::Approved, Some(&old)),
            None
        );
        assert_eq!(
            derive_auto_onboarding_mode(false, ConsentState::Approved, Some(&dismissed)),
            None
        );
        assert_eq!(
            derive_auto_onboarding_mode(false, ConsentState::Approved, Some(&done)),
            None
        );
        assert_eq!(
            derive_auto_onboarding_mode(false, ConsentState::Later, Some(&old)),
            None
        );
    }

    #[test]
    fn upgrade_banner_shows_only_when_approved_and_dismissed_for_current_version() {
        let old = Settings::default();
        let dismissed = Settings {
            onboarding_version: 0,
            onboarding_dismissed_version: CURRENT_ONBOARDING_VERSION,
            ..Settings::default()
        };
        let completed = Settings {
            onboarding_version: CURRENT_ONBOARDING_VERSION,
            onboarding_dismissed_version: CURRENT_ONBOARDING_VERSION,
            ..Settings::default()
        };
        assert!(!show_upgrade_banner(
            ConsentState::Approved,
            Some(&old),
            false
        ));
        assert!(show_upgrade_banner(
            ConsentState::Approved,
            Some(&dismissed),
            false
        ));
        assert!(!show_upgrade_banner(
            ConsentState::Approved,
            Some(&dismissed),
            true
        ));
        assert!(!show_upgrade_banner(
            ConsentState::Approved,
            Some(&completed),
            false
        ));
        assert!(!show_upgrade_banner(
            ConsentState::Later,
            Some(&dismissed),
            false
        ));
    }

    #[test]
    fn on_health_waits_for_settings_when_approved_and_decides_once() {
        let mut m = OnboardingModel::default();
        let approved = SetupHealth {
            consent_state: ConsentState::Approved,
            propose_rule_enabled: true,
            ..SetupHealth::default()
        };
        // Health without settings yet does not burn auto_decided.
        assert_eq!(m.on_health(&approved, None, false), None);
        // Snapshot with old onboarding_version opens Upgrade once.
        let old = Settings::default();
        assert_eq!(
            m.on_health(&approved, Some(&old), false),
            Some(OnboardingMode::Upgrade)
        );
        assert_eq!(m.on_health(&approved, Some(&old), false), None);
    }

    #[test]
    fn approved_plan_never_auto_closes_in_upgrade_or_reopen_modes() {
        let approved = plan_outcome(
            ConsentState::Approved,
            vec![target("claude-code", "hooks", TargetState::Ok)],
            vec![legacy_claude()],
        );

        // Fresh pre-consent DOES close when already approved externally.
        let mut fresh = OnboardingModel::default();
        fresh.open_fresh(View::Agents);
        let step = fresh.route(RequestKind::Plan, approved.clone(), "late");
        assert!(step.close);

        // Upgrade mode NEVER auto-closes on Approved plan.
        let mut upgrade = OnboardingModel::default();
        upgrade.open_upgrade(0, View::Agents);
        let step = upgrade.route(RequestKind::Plan, approved.clone(), "late");
        assert!(!step.close);
        assert_eq!(upgrade.stage, Stage::Ready);
        assert_eq!(upgrade.legacy_hook_rows().len(), 1);
        assert!(!upgrade.legacy_hook_rows()[0].cleaned);

        // Reopen mode NEVER auto-closes on Approved plan.
        let mut reopen = OnboardingModel::default();
        reopen.open_reopen(OnboardingStep::Verify, 1, View::Settings);
        let step = reopen.route(RequestKind::Plan, approved, "late");
        assert!(!step.close);
        assert_eq!(reopen.stage, Stage::Ready);
    }

    #[test]
    fn legacy_hooks_snapshot_turns_cleaned_after_apply_instead_of_disappearing() {
        let mut m = OnboardingModel::default();
        m.open_upgrade(0, View::Agents);
        m.route(
            RequestKind::Plan,
            plan_outcome(
                ConsentState::Approved,
                vec![target("claude-code", "hooks", TargetState::Stale)],
                vec![legacy_claude()],
            ),
            "late",
        );
        assert_eq!(m.legacy_hook_rows().len(), 1);
        assert!(!m.legacy_hook_rows()[0].cleaned);

        m.begin_upgrade_apply();
        let step = m.route(
            RequestKind::Apply,
            Outcome::Done {
                ok: true,
                error: None,
                cleanup_errors: 0,
                notes: Vec::new(),
            },
            "late",
        );
        assert!(step.send_plan);

        // Refreshed plan returns empty legacy_hooks -> snapshot row stays visible as cleaned.
        m.route(
            RequestKind::Plan,
            plan_outcome(
                ConsentState::Approved,
                vec![target("claude-code", "hooks", TargetState::Ok)],
                Vec::new(),
            ),
            "late",
        );
        assert_eq!(m.stage, Stage::Result);
        let rows = m.legacy_hook_rows();
        assert_eq!(rows.len(), 1);
        assert!(rows[0].cleaned);
        assert_eq!(rows[0].kind, "claude_code_agent_event");
    }

    #[test]
    fn fresh_approve_transitions_inline_to_verify_step() {
        let mut m = OnboardingModel::default();
        m.open_fresh(View::Agents);
        m.on_plan(
            &[target("claude-code", "hooks", TargetState::Missing)],
            &[],
            true,
            None,
            &[],
        );
        assert_eq!(m.step, OnboardingStep::Setup);
        assert!(m.begin_agree(&mut ok_enable).is_none());
        assert_eq!(m.stage, Stage::Applying);
        let step = m.route(
            RequestKind::Approve,
            Outcome::Done {
                ok: true,
                error: None,
                cleanup_errors: 0,
                notes: Vec::new(),
            },
            "late",
        );
        assert!(step.send_plan);
        assert_eq!(m.step, OnboardingStep::Verify);
        m.on_plan(
            &[target("claude-code", "hooks", TargetState::Ok)],
            &[],
            true,
            None,
            &[],
        );
        assert_eq!(m.stage, Stage::Result);
        assert!(m.answered());
    }

    #[test]
    fn checklist_derives_all_four_rows_and_partial_failure_is_non_blocking() {
        let setup_health = SetupHealth {
            consent_state: ConsentState::Approved,
            cli_found: true,
            targets: vec![
                health_target("claude-code", "hooks", TargetState::Ok),
                health_target("claude-code", "mcp", TargetState::Error),
            ],
            propose_rule_enabled: true,
            ..SetupHealth::default()
        };
        let rows = build_checklist(&ChecklistContext {
            conn: Conn::Connected,
            daemon_version: Some("0.7.5"),
            setup_health: &setup_health,
            plan_targets: &[],
            health_newer_than_plan: true,
            harness_off: &[],
            legacy_hooks: &[],
            propose_rule_enabled: true,
            has_activity: false,
            busy_plan: false,
            busy_apply: false,
            stage: &Stage::Result,
        });
        assert_eq!(rows[0].id, CheckRowId::Daemon);
        assert_eq!(rows[0].status, CheckStatus::Ok);
        assert_eq!(rows[1].id, CheckRowId::Hooks);
        assert_eq!(rows[1].status, CheckStatus::Ok);
        assert_eq!(rows[2].id, CheckRowId::Mcp);
        assert_eq!(rows[2].status, CheckStatus::Failed);
        assert_eq!(rows[2].retry, Some(CheckRetryAction::Apply));
        assert_eq!(rows[3].id, CheckRowId::Activity);
        assert!(!rows[3].blocking);
        assert_eq!(rows[3].status, CheckStatus::Pending);
        assert!(checklist_has_partial_issue(&rows));
    }

    #[test]
    fn checklist_prefers_fresher_plan_inspection_over_stale_cached_health_and_merges_newer_health()
    {
        // Stale cached SetupHealth reports MCP Error and omits a newly detected Codex hook.
        let stale_health = SetupHealth {
            consent_state: ConsentState::Approved,
            cli_found: true,
            targets: vec![
                health_target("claude-code", "hooks", TargetState::Ok),
                health_target("claude-code", "mcp", TargetState::Error),
            ],
            propose_rule_enabled: true,
            ..SetupHealth::default()
        };
        // Fresh ConsentPlan after manual repair shows MCP Ok and adds Codex hook.
        let fresh_plan = vec![
            target("claude-code", "hooks", TargetState::Ok),
            target("codex", "hooks", TargetState::Ok),
            target("claude-code", "mcp", TargetState::Ok),
        ];
        let rows = build_checklist(&ChecklistContext {
            conn: Conn::Connected,
            daemon_version: Some("0.7.5"),
            setup_health: &stale_health,
            plan_targets: &fresh_plan,
            health_newer_than_plan: false,
            harness_off: &[],
            legacy_hooks: &[],
            propose_rule_enabled: true,
            has_activity: false,
            busy_plan: false,
            busy_apply: false,
            stage: &Stage::Ready,
        });
        assert_eq!(rows[1].status, CheckStatus::Ok);
        assert_eq!(rows[1].detail, SetupMsg::OnboardingHooksReady { count: 2 });
        assert_eq!(rows[2].status, CheckStatus::Ok);
        assert_eq!(rows[2].retry, None);

        // When a newer SetupHealth arrives after Plan, its target states overlay matching entries
        // while preserving extra targets from the Plan.
        let newer_health = SetupHealth {
            consent_state: ConsentState::Approved,
            cli_found: true,
            targets: vec![health_target("claude-code", "mcp", TargetState::Refused)],
            propose_rule_enabled: true,
            ..SetupHealth::default()
        };
        let merged = build_checklist(&ChecklistContext {
            conn: Conn::Connected,
            daemon_version: Some("0.7.5"),
            setup_health: &newer_health,
            plan_targets: &fresh_plan,
            health_newer_than_plan: true,
            harness_off: &[],
            legacy_hooks: &[],
            propose_rule_enabled: true,
            has_activity: false,
            busy_plan: false,
            busy_apply: false,
            stage: &Stage::Ready,
        });
        assert_eq!(merged[1].status, CheckStatus::Ok);
        assert_eq!(
            merged[1].detail,
            SetupMsg::OnboardingHooksReady { count: 2 }
        );
        assert_eq!(merged[2].status, CheckStatus::Failed);
    }

    #[test]
    fn checklist_flags_legacy_hooks_and_propose_rule_off_as_warnings() {
        let setup_health = SetupHealth {
            consent_state: ConsentState::Approved,
            cli_found: true,
            targets: vec![
                health_target("claude-code", "hooks", TargetState::Ok),
                health_target("claude-code", "mcp", TargetState::Ok),
            ],
            propose_rule_enabled: false,
            ..SetupHealth::default()
        };
        let legacy = vec![legacy_claude()];
        let rows = build_checklist(&ChecklistContext {
            conn: Conn::Connected,
            daemon_version: Some("0.7.5"),
            setup_health: &setup_health,
            plan_targets: &[],
            health_newer_than_plan: true,
            harness_off: &[],
            legacy_hooks: &legacy,
            propose_rule_enabled: false,
            has_activity: true,
            busy_plan: false,
            busy_apply: false,
            stage: &Stage::Result,
        });
        assert_eq!(rows[1].status, CheckStatus::Warning);
        assert_eq!(
            rows[1].detail,
            SetupMsg::OnboardingHooksLegacyRemaining { count: 1 }
        );
        assert_eq!(rows[2].status, CheckStatus::Warning);
        assert_eq!(rows[2].detail, SetupMsg::OnboardingMcpProposeOff);
        assert_eq!(rows[3].status, CheckStatus::Ok);
    }

    #[test]
    fn propose_rule_toggle_respects_env_override_lock() {
        let mut m = OnboardingModel::default();
        m.open_fresh(View::Agents);
        m.on_plan(&[], &[], false, Some(false), &[]);
        assert!(!m.can_toggle_propose_rule());
        m.on_plan(&[], &[], true, Some(true), &[]);
        assert!(!m.can_toggle_propose_rule());
        m.on_plan(&[], &[], true, None, &[]);
        assert!(m.can_toggle_propose_rule());
    }

    #[test]
    fn whats_new_derives_delta_from_previous_version_and_reopen_shows_latest() {
        let from_zero = whats_new_entries(0, OnboardingMode::Upgrade);
        assert_eq!(from_zero.len(), 5);
        let reopen = whats_new_entries(CURRENT_ONBOARDING_VERSION, OnboardingMode::Reopen);
        assert_eq!(reopen.len(), 5);
    }

    #[test]
    fn autostart_banner_is_hidden_on_onboarding_and_once_answered() {
        assert!(autostart_banner_hidden(View::Onboarding, false));
        assert!(autostart_banner_hidden(View::Agents, true));
        assert!(!autostart_banner_hidden(View::Agents, false));
        assert!(!autostart_banner_hidden(View::Settings, false));
    }

    #[test]
    fn install_row_shows_until_approved() {
        assert!(show_install_row(ConsentState::Later));
        assert!(show_install_row(ConsentState::None));
        assert!(show_install_row(ConsentState::Removed));
        assert!(!show_install_row(ConsentState::Approved));
    }

    #[test]
    fn consent_notes_cover_both_languages() {
        for lang in [UiLang::En, UiLang::Id] {
            let lines = consent_notes(lang);
            assert_eq!(lines.len(), 3);
            assert!(lines.iter().all(|l| !l.trim().is_empty()));
        }
    }

    #[test]
    fn checklist_and_plan_failure_surface_honest_bilingual_copy_for_version_mismatch_and_errors() {
        let empty_health = SetupHealth::default();
        let make_rows = |conn: Conn, daemon_version: Option<&str>| {
            build_checklist(&ChecklistContext {
                conn,
                daemon_version,
                setup_health: &empty_health,
                plan_targets: &[],
                health_newer_than_plan: true,
                harness_off: &[],
                legacy_hooks: &[],
                propose_rule_enabled: true,
                has_activity: false,
                busy_plan: false,
                busy_apply: false,
                stage: &Stage::Ready,
            })
        };

        // VersionMismatch: Daemon row fails with explicit protocol mismatch copy (EN & ID),
        // never misleadingly claiming "Waiting for rockyd connection".
        let mismatch = make_rows(Conn::VersionMismatch, None);
        assert_eq!(mismatch[0].id, CheckRowId::Daemon);
        assert_eq!(mismatch[0].status, CheckStatus::Failed);
        assert_eq!(mismatch[0].retry, Some(CheckRetryAction::Reconnect));
        assert_eq!(
            mismatch[0].detail,
            SetupMsg::OnboardingDaemonVersionMismatch {
                expected: PROTOCOL_VERSION,
            }
        );
        assert_eq!(mismatch[1].status, CheckStatus::Pending);
        assert_eq!(mismatch[1].detail, SetupMsg::OnboardingDaemonRequired);
        assert_eq!(mismatch[2].status, CheckStatus::Pending);
        assert_eq!(mismatch[2].detail, SetupMsg::OnboardingDaemonRequired);

        let expected_tag = format!("v{PROTOCOL_VERSION}");
        for lang in [UiLang::En, UiLang::Id] {
            let waiting = tr(lang, &Msg::Setup(SetupMsg::OnboardingDaemonWaiting));
            let detail = tr(lang, &Msg::Setup(mismatch[0].detail.clone()));
            let banner = tr(
                lang,
                &Msg::Setup(plan_failure_msg_for_conn(
                    PlanFailure::NotConnected,
                    Conn::VersionMismatch,
                )),
            );
            assert_ne!(detail, waiting);
            assert_eq!(detail, banner);
            assert!(detail.contains(&expected_tag), "missing version: {detail}");
            assert!(detail.contains("rockyd"), "missing rockyd hint: {detail}");
            let hooks_detail = tr(lang, &Msg::Setup(mismatch[1].detail.clone()));
            assert_ne!(hooks_detail, waiting);
        }
        let en_detail = tr(UiLang::En, &Msg::Setup(mismatch[0].detail.clone()));
        let id_detail = tr(UiLang::Id, &Msg::Setup(mismatch[0].detail.clone()));
        assert_ne!(en_detail, id_detail);
        assert!(en_detail.contains("Retry"));
        assert!(id_detail.contains("Coba lagi"));

        // Every other inactive failure state also produces honest failure copy and Reconnect retry.
        for (conn, expected_msg) in [
            (Conn::ServerUnverified, SetupMsg::OnboardingDaemonUnverified),
            (Conn::Unresponsive, SetupMsg::OnboardingDaemonUnresponsive),
            (Conn::KeepsCrashing, SetupMsg::OnboardingDaemonKeepsCrashing),
            (Conn::Disconnected, SetupMsg::OnboardingDaemonDisconnected),
        ] {
            let rows = make_rows(conn, None);
            assert_eq!(rows[0].status, CheckStatus::Failed, "{conn:?}");
            assert_eq!(rows[0].detail, expected_msg, "{conn:?}");
            assert_eq!(rows[0].retry, Some(CheckRetryAction::Reconnect), "{conn:?}");
            assert_eq!(
                plan_failure_msg_for_conn(PlanFailure::NotConnected, conn),
                expected_msg,
                "{conn:?}"
            );
        }

        // Connecting preserves the waiting state and generic not-connected banner.
        let connecting = make_rows(Conn::Connecting, None);
        assert_eq!(connecting[0].status, CheckStatus::Checking);
        assert_eq!(connecting[0].detail, SetupMsg::OnboardingDaemonWaiting);
        assert_eq!(connecting[0].retry, None);
        assert_eq!(connecting[1].detail, SetupMsg::OnboardingDaemonWaiting);
        assert_eq!(
            plan_failure_msg_for_conn(PlanFailure::NotConnected, Conn::Connecting),
            SetupMsg::ConsentNotConnected
        );

        // Connected preserves version reporting and Ready status.
        let connected = make_rows(Conn::Connected, Some("0.7.5"));
        assert_eq!(connected[0].status, CheckStatus::Ok);
        assert_eq!(
            connected[0].detail,
            SetupMsg::OnboardingDaemonRunning {
                version: "0.7.5".into(),
            }
        );
        assert_eq!(connected[0].retry, None);

        // TiedToJob reports Warning without losing connection state.
        let tied = make_rows(Conn::TiedToJob, None);
        assert_eq!(tied[0].status, CheckStatus::Warning);
        assert_eq!(tied[0].detail, SetupMsg::OnboardingDaemonTiedToJob);
    }
}
