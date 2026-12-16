//! Copy for the setup guard and capture health lines, in English and Indonesian.
//!
//! `setup_en` and `setup_id` match exhaustively, so adding a variant fails the
//! build until both languages carry copy.

use rocky_proto::translate::TranslateFailure;

use super::{error_suffix, plural};

/// One setup or capture message, rendered through [`setup_en`] or [`setup_id`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SetupMsg {
    /// A newer Rocky was installed; the running command line must run once.
    NewVersion,
    /// The command line is gone (`Some` names the path) or was never learned.
    CliMissing {
        path: Option<String>,
    },
    Repairing {
        path: String,
    },
    /// `error` is data from the daemon or Node and is shown as received. It may be empty.
    RepairFailed {
        path: String,
        error: String,
    },
    Changed {
        path: String,
    },
    Foreign {
        harness: String,
        path: String,
    },
    /// `error` is data from the daemon or Node and is shown as received. It may be empty.
    Refused {
        path: String,
        error: String,
    },
    Fighting {
        path: String,
        n: u32,
    },
    /// `error` is data from the daemon and is shown as received. It may be empty.
    Failed {
        root: String,
        error: String,
    },
    /// File watching failed, so the daemon checks the repo on a timer instead.
    Polling {
        root: String,
    },
    /// Repo lines cut from the strip.
    CaptureMore {
        n: usize,
    },
    /// A repo is waiting for the owner's capture decision.
    RepoConsent {
        name: String,
    },
    /// Rocky was installed into a harness after the first approval.
    HarnessInstalled {
        harness: String,
    },
    ConsentHeading,
    ConsentLocalOnly,
    ConsentSubtitle,
    ConsentScopeHeading,
    ConsentExampleTag,
    ConsentExampleStepEdit,
    ConsentExampleStepFail,
    ConsentExampleStepFix,
    ConsentExampleStepPass,
    ConsentExampleRecordedLabel,
    ConsentExampleRecordedDetail,
    ConsentExampleAgentQuote,
    ConsentJsonNote,
    ConsentBackupNote,
    /// A plan row Rocky already wrote.
    ConsentInstalled,
    ConsentAutostart,
    ConsentAgree,
    ConsentLater,
    ConsentDone,
    ConsentLoading,
    ConsentApplying,
    /// Setup did not finish. `error` is data from the daemon or Node and may be empty.
    ConsentFailed {
        error: String,
    },
    /// The daemon never answered a setup request.
    RequestTimedOut,
    /// The desk has no connection to the daemon, so no plan can be read.
    ConsentNotConnected,
    /// Settings row that opens the consent screen.
    ConsentInstall,
    /// A Settings request could not be sent because the daemon is unreachable.
    NotConnected,
    Connections,
    ReviewConnections,
    NoticeCount {
        n: usize,
    },
    ConnectionSummary {
        agents: usize,
        notices: usize,
    },
    SettingsAgentTools,
    HarnessOk,
    /// `time` is a local `HH:MM`.
    HarnessRestored {
        time: String,
    },
    HarnessForeign,
    /// `error` is data from the daemon or Node and may be empty.
    HarnessFailed {
        error: String,
    },
    HarnessOff,
    HarnessNotInstalled,
    /// A switch or button waits for the daemon's answer.
    SwitchWorking,
    SettingsShell,
    ReinstallAll,
    SettingsRepos,
    RepoAllowed,
    RepoDeclined,
    RepoNotAsked,
    RepoAllow,
    RepoRevoke,
    /// Banner question for a repo waiting for an answer; `name` is never translated.
    RepoBannerAsk {
        name: String,
    },
    /// Banner button that keeps the repo unrecorded.
    RepoBannerNo,
    CaptureOk,
    CaptureStarting,
    CapturePartial,
    CaptureElsewhere,
    /// Short chip forms of the capture failure and polling lines.
    CaptureFailed,
    CapturePolling,
    SettingsGeneral,
    SettingsRecords,
    SettingsNotifications,
    SettingsLanguage,
    SettingsLanguageNote,
    SettingsSyntaxNotesInDiff,
    SettingsSyntaxNotesLive,
    SettingsSyntaxPacks,
    SettingsSyntaxPackNone,
    SettingsAutostartNote,
    SettingsHistoryNote,
    SettingsToolTextNote,
    SettingsCardsNote,
    SettingsSubagentNote,
    SettingsNotifyNeedsYou,
    SettingsNotifyFailed,
    SettingsNotifyDone,
    SettingsToolsNote,
    SettingsReinstallNote,
    SettingsReposNote,
    SettingsRemoveNote,
    SettingsRemoveButton,
    SettingsMorePaths {
        n: usize,
    },
    DeleteHistory,
    /// `name` is a repo name and never translated.
    DeleteHistoryAsk {
        name: String,
    },
    DeleteConfirm,
    DeleteCancel,
    WorktreeMissing,
    RemoveRocky,
    RemoveAsk,
    RemoveConfirm,
    RemoveCancel,
    RemoveRetry,
    RemoveWorking,
    /// `error` is data from the daemon or Node and may be empty.
    RemoveFailed {
        error: String,
    },
    RemovedHeading,
    /// `path` is the Rocky home folder and never translated.
    RemovedKeptData {
        path: String,
    },
    RemovedCardCleanupFailed,
    RemovedUninstall,
    RemovedClose,
    TranslateQuotesToggle,
    TranslateOff,
    TranslateNeedsDownload,
    TranslateDownloading {
        percent: Option<u8>,
    },
    TranslateReady,
    TranslateFailed {
        failure: TranslateFailure,
    },
    TranslateDownload,
    TranslateRetry,
    TranslateRemove,
    TranslateRemoveAsk,
    TranslateCancel,
    TranslateConsentAsk,
    TranslateBusy,
    TranslateDisabledError,
    TranslateEngineError,
    TranslateRemoveError,
    TranslateUnknownError,
    TranslateRequestFailed {
        reason: String,
    },
    OnboardingInstallVerify,
    OnboardingLater,
    OnboardingQuickTour,
    OnboardingGoToWorkspace,
    OnboardingStartUsing,
    OnboardingUpgradeHeading,
    OnboardingUpgradeSubtitle,
    OnboardingUpdateVerify,
    OnboardingSeeWhatsNew,
    OnboardingContinueWorkspace,
    OnboardingOpenQuickTour,
    OnboardingReopenHeading,
    OnboardingReopenSubtitle,
    OnboardingTabVerify,
    OnboardingTabTour,
    OnboardingTabWhatsNew,
    OnboardingChecklistHeading,
    OnboardingCheckDaemon,
    OnboardingCheckHooks,
    OnboardingCheckMcp,
    OnboardingCheckActivity,
    OnboardingCheckOptional,
    OnboardingStatusPending,
    OnboardingStatusChecking,
    OnboardingStatusOk,
    OnboardingStatusWarning,
    OnboardingStatusFailed,
    OnboardingDaemonRunning {
        version: String,
    },
    OnboardingDaemonConnected,
    OnboardingDaemonWaiting,
    OnboardingDaemonRequired,
    OnboardingDaemonVersionMismatch {
        expected: u32,
    },
    OnboardingDaemonUnverified,
    OnboardingDaemonUnresponsive,
    OnboardingDaemonKeepsCrashing,
    OnboardingDaemonDisconnected,
    OnboardingDaemonTiedToJob,
    OnboardingHooksReady {
        count: usize,
    },
    OnboardingHooksNone,
    OnboardingHooksLegacyRemaining {
        count: usize,
    },
    OnboardingHooksAttention {
        count: usize,
    },
    OnboardingMcpReady,
    OnboardingMcpProposeOff,
    OnboardingMcpAttention,
    OnboardingActivityDetected,
    OnboardingActivityWaiting,
    OnboardingLegacyHeading,
    OnboardingLegacyClaudeEvent,
    OnboardingLegacyGeneric {
        kind: String,
    },
    OnboardingLegacyPending,
    OnboardingLegacyCleaned,
    OnboardingHarnessesHeading,
    OnboardingProposeRuleLabel,
    OnboardingProposeRuleNote,
    OnboardingProposeRuleLockedOn,
    OnboardingProposeRuleLockedOff,
    OnboardingTourHeading,
    OnboardingTourSubtitle,
    OnboardingTourTabActivity,
    OnboardingTourTabActivityDesc,
    OnboardingTourTabTimeline,
    OnboardingTourTabTimelineDesc,
    OnboardingTourTabSyntax,
    OnboardingTourTabSyntaxDesc,
    OnboardingTourTabAttention,
    OnboardingTourTabAttentionDesc,
    OnboardingTargetKind {
        kind: String,
    },
    OnboardingTourPreviewTurns {
        count: usize,
    },
    OnboardingTourPreviewRuleProposal,
    OnboardingTourPreviewTestAnchored,
    OnboardingWhatsNewHeading,
    OnboardingWhatsNewSubtitle,
    OnboardingWhatsNewWorkspaceTitle,
    OnboardingWhatsNewWorkspaceDesc,
    OnboardingWhatsNewHarnessesTitle,
    OnboardingWhatsNewHarnessesDesc,
    OnboardingWhatsNewCardsTitle,
    OnboardingWhatsNewCardsDesc,
    OnboardingWhatsNewSyntaxTitle,
    OnboardingWhatsNewSyntaxDesc,
    OnboardingWhatsNewRulesTitle,
    OnboardingWhatsNewRulesDesc,
    OnboardingPartialFailureNote,
    HelpButton,
    HelpSetupCheckTour,
    HelpWhatsNew,
    HelpKeyboardShortcuts,
    HelpShortcutSearch,
    HelpShortcutNavigate,
    HelpShortcutDiff,
    HelpShortcutTheme,
    HelpShortcutEscape,
    HelpShortcutFocus,
    SettingsSetupGuide,
    SettingsSetupGuideNote,
    SettingsSetupGuideOpen,
    UpgradeBannerMessage,
    UpgradeBannerAction,
    UpgradeBannerDismiss,
}

#[cfg(test)]
pub(super) fn setup_samples() -> Vec<SetupMsg> {
    vec![
        SetupMsg::NewVersion,
        SetupMsg::CliMissing {
            path: Some("C:/rocky/dist/index.js".into()),
        },
        SetupMsg::CliMissing { path: None },
        SetupMsg::Repairing {
            path: "C:/Users/me/.claude/settings.json".into(),
        },
        SetupMsg::RepairFailed {
            path: "C:/Users/me/.claude/settings.json".into(),
            error: "still missing after setup ran".into(),
        },
        SetupMsg::RepairFailed {
            path: "C:/Users/me/.claude/settings.json".into(),
            error: String::new(),
        },
        SetupMsg::Changed {
            path: "C:/Users/me/.claude/settings.json".into(),
        },
        SetupMsg::Foreign {
            harness: "gemini-cli".into(),
            path: "C:/Users/me/.gemini/settings.json".into(),
        },
        SetupMsg::Refused {
            path: "C:/Users/me/.claude/settings.json".into(),
            error: "path is outside the home folder".into(),
        },
        SetupMsg::Refused {
            path: "C:/Users/me/.claude/settings.json".into(),
            error: String::new(),
        },
        SetupMsg::Fighting {
            path: "C:/Users/me/.claude/settings.json".into(),
            n: 6,
        },
        SetupMsg::Failed {
            root: "C:/work/app".into(),
            error: "Node could not start.".into(),
        },
        SetupMsg::Failed {
            root: "C:/work/app".into(),
            error: String::new(),
        },
        SetupMsg::Polling {
            root: "C:/work/app".into(),
        },
        SetupMsg::CaptureMore { n: 2 },
        SetupMsg::CaptureMore { n: 1 },
        SetupMsg::RepoConsent { name: "app".into() },
        SetupMsg::HarnessInstalled {
            harness: "claude-code".into(),
        },
        SetupMsg::ConsentHeading,
        SetupMsg::ConsentLocalOnly,
        SetupMsg::ConsentSubtitle,
        SetupMsg::ConsentScopeHeading,
        SetupMsg::ConsentExampleTag,
        SetupMsg::ConsentExampleStepEdit,
        SetupMsg::ConsentExampleStepFail,
        SetupMsg::ConsentExampleStepFix,
        SetupMsg::ConsentExampleStepPass,
        SetupMsg::ConsentExampleRecordedLabel,
        SetupMsg::ConsentExampleRecordedDetail,
        SetupMsg::ConsentExampleAgentQuote,
        SetupMsg::ConsentJsonNote,
        SetupMsg::ConsentBackupNote,
        SetupMsg::ConsentInstalled,
        SetupMsg::ConsentAutostart,
        SetupMsg::ConsentAgree,
        SetupMsg::ConsentLater,
        SetupMsg::ConsentDone,
        SetupMsg::ConsentLoading,
        SetupMsg::ConsentApplying,
        SetupMsg::ConsentFailed {
            error: "Node could not start.".into(),
        },
        SetupMsg::ConsentFailed {
            error: String::new(),
        },
        SetupMsg::RequestTimedOut,
        SetupMsg::ConsentNotConnected,
        SetupMsg::ConsentInstall,
        SetupMsg::NotConnected,
        SetupMsg::Connections,
        SetupMsg::ReviewConnections,
        SetupMsg::NoticeCount { n: 1 },
        SetupMsg::NoticeCount { n: 3 },
        SetupMsg::ConnectionSummary {
            agents: 2,
            notices: 3,
        },
        SetupMsg::SettingsAgentTools,
        SetupMsg::HarnessOk,
        SetupMsg::HarnessRestored {
            time: "09:41".into(),
        },
        SetupMsg::HarnessForeign,
        SetupMsg::HarnessFailed {
            error: "path is outside the home folder".into(),
        },
        SetupMsg::HarnessFailed {
            error: String::new(),
        },
        SetupMsg::HarnessOff,
        SetupMsg::HarnessNotInstalled,
        SetupMsg::SwitchWorking,
        SetupMsg::SettingsShell,
        SetupMsg::ReinstallAll,
        SetupMsg::SettingsRepos,
        SetupMsg::RepoAllowed,
        SetupMsg::RepoDeclined,
        SetupMsg::RepoNotAsked,
        SetupMsg::RepoAllow,
        SetupMsg::RepoRevoke,
        SetupMsg::RepoBannerAsk {
            name: "demo".to_string(),
        },
        SetupMsg::RepoBannerNo,
        SetupMsg::CaptureOk,
        SetupMsg::CaptureStarting,
        SetupMsg::CapturePartial,
        SetupMsg::CaptureElsewhere,
        SetupMsg::CaptureFailed,
        SetupMsg::CapturePolling,
        SetupMsg::SettingsGeneral,
        SetupMsg::SettingsRecords,
        SetupMsg::SettingsNotifications,
        SetupMsg::SettingsLanguage,
        SetupMsg::SettingsLanguageNote,
        SetupMsg::SettingsSyntaxNotesInDiff,
        SetupMsg::SettingsSyntaxNotesLive,
        SetupMsg::SettingsSyntaxPacks,
        SetupMsg::SettingsSyntaxPackNone,
        SetupMsg::SettingsAutostartNote,
        SetupMsg::SettingsHistoryNote,
        SetupMsg::SettingsToolTextNote,
        SetupMsg::SettingsCardsNote,
        SetupMsg::SettingsSubagentNote,
        SetupMsg::SettingsNotifyNeedsYou,
        SetupMsg::SettingsNotifyFailed,
        SetupMsg::SettingsNotifyDone,
        SetupMsg::SettingsToolsNote,
        SetupMsg::SettingsReinstallNote,
        SetupMsg::SettingsReposNote,
        SetupMsg::SettingsRemoveNote,
        SetupMsg::SettingsRemoveButton,
        SetupMsg::SettingsMorePaths { n: 4 },
        SetupMsg::DeleteHistory,
        SetupMsg::DeleteHistoryAsk { name: "app".into() },
        SetupMsg::DeleteConfirm,
        SetupMsg::DeleteCancel,
        SetupMsg::WorktreeMissing,
        SetupMsg::RemoveRocky,
        SetupMsg::RemoveAsk,
        SetupMsg::RemoveConfirm,
        SetupMsg::RemoveCancel,
        SetupMsg::RemoveRetry,
        SetupMsg::RemoveWorking,
        SetupMsg::RemoveFailed {
            error: "Node could not start.".into(),
        },
        SetupMsg::RemoveFailed {
            error: String::new(),
        },
        SetupMsg::RemovedHeading,
        SetupMsg::RemovedKeptData {
            path: "C:/Users/me/.rocky".into(),
        },
        SetupMsg::RemovedCardCleanupFailed,
        SetupMsg::RemovedUninstall,
        SetupMsg::RemovedClose,
        SetupMsg::TranslateQuotesToggle,
        SetupMsg::TranslateOff,
        SetupMsg::TranslateNeedsDownload,
        SetupMsg::TranslateDownloading { percent: Some(40) },
        SetupMsg::TranslateDownloading { percent: None },
        SetupMsg::TranslateReady,
        SetupMsg::TranslateFailed {
            failure: TranslateFailure::Download,
        },
        SetupMsg::TranslateFailed {
            failure: TranslateFailure::Checksum,
        },
        SetupMsg::TranslateFailed {
            failure: TranslateFailure::Write,
        },
        SetupMsg::TranslateFailed {
            failure: TranslateFailure::Engine,
        },
        SetupMsg::TranslateDownload,
        SetupMsg::TranslateRetry,
        SetupMsg::TranslateRemove,
        SetupMsg::TranslateRemoveAsk,
        SetupMsg::TranslateCancel,
        SetupMsg::TranslateConsentAsk,
        SetupMsg::TranslateBusy,
        SetupMsg::TranslateDisabledError,
        SetupMsg::TranslateEngineError,
        SetupMsg::TranslateRemoveError,
        SetupMsg::TranslateUnknownError,
        SetupMsg::TranslateRequestFailed {
            reason: "disk full".into(),
        },
        SetupMsg::OnboardingInstallVerify,
        SetupMsg::OnboardingLater,
        SetupMsg::OnboardingQuickTour,
        SetupMsg::OnboardingGoToWorkspace,
        SetupMsg::OnboardingStartUsing,
        SetupMsg::OnboardingUpgradeHeading,
        SetupMsg::OnboardingUpgradeSubtitle,
        SetupMsg::OnboardingUpdateVerify,
        SetupMsg::OnboardingSeeWhatsNew,
        SetupMsg::OnboardingContinueWorkspace,
        SetupMsg::OnboardingOpenQuickTour,
        SetupMsg::OnboardingReopenHeading,
        SetupMsg::OnboardingReopenSubtitle,
        SetupMsg::OnboardingTabVerify,
        SetupMsg::OnboardingTabTour,
        SetupMsg::OnboardingTabWhatsNew,
        SetupMsg::OnboardingChecklistHeading,
        SetupMsg::OnboardingCheckDaemon,
        SetupMsg::OnboardingCheckHooks,
        SetupMsg::OnboardingCheckMcp,
        SetupMsg::OnboardingCheckActivity,
        SetupMsg::OnboardingCheckOptional,
        SetupMsg::OnboardingStatusPending,
        SetupMsg::OnboardingStatusChecking,
        SetupMsg::OnboardingStatusOk,
        SetupMsg::OnboardingStatusWarning,
        SetupMsg::OnboardingStatusFailed,
        SetupMsg::OnboardingDaemonRunning {
            version: "0.7.5".into(),
        },
        SetupMsg::OnboardingDaemonConnected,
        SetupMsg::OnboardingDaemonWaiting,
        SetupMsg::OnboardingDaemonRequired,
        SetupMsg::OnboardingDaemonVersionMismatch { expected: 10 },
        SetupMsg::OnboardingDaemonUnverified,
        SetupMsg::OnboardingDaemonUnresponsive,
        SetupMsg::OnboardingDaemonKeepsCrashing,
        SetupMsg::OnboardingDaemonDisconnected,
        SetupMsg::OnboardingDaemonTiedToJob,
        SetupMsg::OnboardingHooksReady { count: 2 },
        SetupMsg::OnboardingHooksNone,
        SetupMsg::OnboardingHooksLegacyRemaining { count: 1 },
        SetupMsg::OnboardingHooksAttention { count: 1 },
        SetupMsg::OnboardingMcpReady,
        SetupMsg::OnboardingMcpProposeOff,
        SetupMsg::OnboardingMcpAttention,
        SetupMsg::OnboardingActivityDetected,
        SetupMsg::OnboardingActivityWaiting,
        SetupMsg::OnboardingLegacyHeading,
        SetupMsg::OnboardingLegacyClaudeEvent,
        SetupMsg::OnboardingLegacyGeneric {
            kind: "legacy_hook".into(),
        },
        SetupMsg::OnboardingLegacyPending,
        SetupMsg::OnboardingLegacyCleaned,
        SetupMsg::OnboardingHarnessesHeading,
        SetupMsg::OnboardingProposeRuleLabel,
        SetupMsg::OnboardingProposeRuleNote,
        SetupMsg::OnboardingProposeRuleLockedOn,
        SetupMsg::OnboardingProposeRuleLockedOff,
        SetupMsg::OnboardingTourHeading,
        SetupMsg::OnboardingTourSubtitle,
        SetupMsg::OnboardingTourTabActivity,
        SetupMsg::OnboardingTourTabActivityDesc,
        SetupMsg::OnboardingTourTabTimeline,
        SetupMsg::OnboardingTourTabTimelineDesc,
        SetupMsg::OnboardingTourTabSyntax,
        SetupMsg::OnboardingTourTabSyntaxDesc,
        SetupMsg::OnboardingTourTabAttention,
        SetupMsg::OnboardingTourTabAttentionDesc,
        SetupMsg::OnboardingTargetKind { kind: "mcp".into() },
        SetupMsg::OnboardingTargetKind {
            kind: "agent-hooks".into(),
        },
        SetupMsg::OnboardingTargetKind {
            kind: "desk-hooks".into(),
        },
        SetupMsg::OnboardingTargetKind {
            kind: "shell-hook".into(),
        },
        SetupMsg::OnboardingTourPreviewTurns { count: 4 },
        SetupMsg::OnboardingTourPreviewRuleProposal,
        SetupMsg::OnboardingTourPreviewTestAnchored,
        SetupMsg::OnboardingWhatsNewHeading,
        SetupMsg::OnboardingWhatsNewSubtitle,
        SetupMsg::OnboardingWhatsNewWorkspaceTitle,
        SetupMsg::OnboardingWhatsNewWorkspaceDesc,
        SetupMsg::OnboardingWhatsNewHarnessesTitle,
        SetupMsg::OnboardingWhatsNewHarnessesDesc,
        SetupMsg::OnboardingWhatsNewCardsTitle,
        SetupMsg::OnboardingWhatsNewCardsDesc,
        SetupMsg::OnboardingWhatsNewSyntaxTitle,
        SetupMsg::OnboardingWhatsNewSyntaxDesc,
        SetupMsg::OnboardingWhatsNewRulesTitle,
        SetupMsg::OnboardingWhatsNewRulesDesc,
        SetupMsg::OnboardingPartialFailureNote,
        SetupMsg::HelpButton,
        SetupMsg::HelpSetupCheckTour,
        SetupMsg::HelpWhatsNew,
        SetupMsg::HelpKeyboardShortcuts,
        SetupMsg::HelpShortcutSearch,
        SetupMsg::HelpShortcutNavigate,
        SetupMsg::HelpShortcutDiff,
        SetupMsg::HelpShortcutTheme,
        SetupMsg::HelpShortcutEscape,
        SetupMsg::HelpShortcutFocus,
        SetupMsg::SettingsSetupGuide,
        SetupMsg::SettingsSetupGuideNote,
        SetupMsg::SettingsSetupGuideOpen,
        SetupMsg::UpgradeBannerMessage,
        SetupMsg::UpgradeBannerAction,
        SetupMsg::UpgradeBannerDismiss,
    ]
}

/// English copy.
pub fn setup_en(m: &SetupMsg) -> String {
    match m {
        SetupMsg::NewVersion => "New version installed. Run rocky once to use it.".to_string(),
        SetupMsg::CliMissing { path: Some(path) } => {
            format!("{path} is gone. Run rocky once so Rocky can repair its entries.")
        }
        SetupMsg::CliMissing { path: None } => {
            "Rocky does not know where its command line is. Run rocky once.".to_string()
        }
        SetupMsg::Repairing { path } => format!("Restoring Rocky entries in {path}."),
        SetupMsg::RepairFailed { path, error } => {
            format!(
                "Cannot restore Rocky entries in {path}{}.",
                error_suffix(error)
            )
        }
        SetupMsg::Changed { path } => {
            format!("{path} changed while Rocky was writing it. Trying again.")
        }
        SetupMsg::Foreign { harness, path } => format!(
            "{path} has a Rocky server Rocky did not write, so Rocky leaves {harness} alone."
        ),
        SetupMsg::Refused { path, error } => {
            format!("Rocky will not write {path}{}.", error_suffix(error))
        }
        SetupMsg::Fighting { path, n } => {
            format!("{path} keeps losing Rocky entries ({n} times in 10 minutes).")
        }
        SetupMsg::Failed { root, error } => {
            format!("Capture for {root} failed{}.", error_suffix(error))
        }
        SetupMsg::Polling { root } => {
            format!("Capture for {root} checks every 60 seconds; watching files failed.")
        }
        SetupMsg::CaptureMore { n } => {
            format!("And {n} more {}.", plural(*n as u64, "repo", "repos"))
        }
        SetupMsg::RepoConsent { name } => {
            format!("Rocky can record file history for {name}. Open Rocky to answer.")
        }
        SetupMsg::HarnessInstalled { harness } => format!("Rocky is installed in {harness}."),
        SetupMsg::ConsentHeading => "Observe what your agents actually change.".to_string(),
        SetupMsg::ConsentLocalOnly => "Local only".to_string(),
        SetupMsg::ConsentSubtitle => {
            "Rocky records agent hook events on this device.".to_string()
        }
        SetupMsg::ConsentScopeHeading => "Local observation scope".to_string(),
        SetupMsg::ConsentExampleTag => "Example".to_string(),
        SetupMsg::ConsentExampleStepEdit => "Edit src/pad.js".to_string(),
        SetupMsg::ConsentExampleStepFail => "Test \u{00b7} exit 1".to_string(),
        SetupMsg::ConsentExampleStepFix => "Fix src/pad.js +1 \u{2212}1".to_string(),
        SetupMsg::ConsentExampleStepPass => "Test \u{00b7} pass".to_string(),
        SetupMsg::ConsentExampleRecordedLabel => "Recorded".to_string(),
        SetupMsg::ConsentExampleRecordedDetail => {
            "src/pad.js +1 \u{2212}1 \u{00b7} 1 retry before pass".to_string()
        }
        SetupMsg::ConsentExampleAgentQuote => {
            "Fixed the off-by-one padding bug and verified the tests.".to_string()
        }
        SetupMsg::ConsentJsonNote => {
            "JSON files are saved again with 2-space indentation.".to_string()
        }
        SetupMsg::ConsentBackupNote => {
            "One copy of the previous version is kept beside each file for recovery.".to_string()
        }
        SetupMsg::ConsentInstalled => "already installed".to_string(),
        SetupMsg::ConsentAutostart => "Start Rocky at sign-in".to_string(),
        SetupMsg::ConsentAgree => "Enable local hooks".to_string(),
        SetupMsg::ConsentLater => "Skip for now".to_string(),
        SetupMsg::ConsentDone => "Done".to_string(),
        SetupMsg::ConsentLoading => "Reading the setup plan.".to_string(),
        SetupMsg::ConsentApplying => "Setting up.".to_string(),
        SetupMsg::ConsentFailed { error } => {
            format!("Setup did not finish{}. Try again.", error_suffix(error))
        }
        SetupMsg::RequestTimedOut => "Rocky did not answer in time.".to_string(),
        SetupMsg::ConsentNotConnected => {
            "Rocky is not connected yet. The plan loads when it is.".to_string()
        }
        SetupMsg::ConsentInstall => "Install".to_string(),
        SetupMsg::NotConnected => "Rocky is not connected yet.".to_string(),
        SetupMsg::Connections => "Connections".to_string(),
        SetupMsg::ReviewConnections => "Review connections".to_string(),
        SetupMsg::NoticeCount { n } => format!("{n} {}", plural(*n as u64, "notice", "notices")),
        SetupMsg::ConnectionSummary { agents, notices } => format!(
            "{agents} {} connected · {notices} {}",
            plural(*agents as u64, "agent", "agents"),
            plural(*notices as u64, "notice", "notices"),
        ),
        SetupMsg::SettingsAgentTools => "Agent tools".to_string(),
        SetupMsg::HarnessOk => "connected".to_string(),
        SetupMsg::HarnessRestored { time } => format!("restored at {time}"),
        SetupMsg::HarnessForeign => "other Rocky entry".to_string(),
        SetupMsg::HarnessFailed { error } => format!("failed{}", error_suffix(error)),
        SetupMsg::HarnessOff => "off".to_string(),
        SetupMsg::HarnessNotInstalled => "not installed".to_string(),
        SetupMsg::SwitchWorking => "working".to_string(),
        SetupMsg::SettingsShell => "Shell hook (Bash and PowerShell)".to_string(),
        SetupMsg::ReinstallAll => "Reinstall all".to_string(),
        SetupMsg::SettingsRepos => "Repos".to_string(),
        SetupMsg::RepoAllowed => "recording allowed".to_string(),
        SetupMsg::RepoDeclined => "not recorded".to_string(),
        SetupMsg::RepoNotAsked => "not asked yet".to_string(),
        SetupMsg::RepoAllow => "Allow".to_string(),
        SetupMsg::RepoRevoke => "Stop recording".to_string(),
        SetupMsg::RepoBannerAsk { name } => {
            format!("Allow Rocky to record file history for {name}?")
        }
        SetupMsg::RepoBannerNo => "No".to_string(),
        SetupMsg::CaptureOk => "capturing".to_string(),
        SetupMsg::CaptureStarting => "capture starting".to_string(),
        SetupMsg::CapturePartial => "capture is partial".to_string(),
        SetupMsg::CaptureElsewhere => "another process captures this repo".to_string(),
        SetupMsg::CaptureFailed => "capture failed".to_string(),
        SetupMsg::CapturePolling => "checks every 60 seconds".to_string(),
        SetupMsg::SettingsGeneral => "General".to_string(),
        SetupMsg::SettingsRecords => "What Rocky records".to_string(),
        SetupMsg::SettingsNotifications => "Notifications".to_string(),
        SetupMsg::SettingsLanguage => "Language".to_string(),
        SetupMsg::SettingsLanguageNote => "Auto follows your system language.".to_string(),
        SetupMsg::SettingsSyntaxNotesInDiff => "Syntax explanations in diff".to_string(),
        SetupMsg::SettingsSyntaxNotesLive => "Syntax notes while agents edit".to_string(),
        SetupMsg::SettingsSyntaxPacks => "Syntax dictionaries".to_string(),
        SetupMsg::SettingsSyntaxPackNone => {
            "Install a syntax dictionary: rocky pack add rust".to_string()
        }
        SetupMsg::SettingsAutostartNote => {
            "Starts in the tray, without opening a window.".to_string()
        }
        SetupMsg::SettingsHistoryNote => {
            "Agent events from the last 24 hours stay on disk, so timelines survive a restart."
                .to_string()
        }
        SetupMsg::SettingsToolTextNote => {
            "Commands and paths agents ran, and one error line from failed commands, with secrets redacted."
                .to_string()
        }
        SetupMsg::SettingsCardsNote => {
            "One card per agent turn with the files it changed.".to_string()
        }
        SetupMsg::SettingsSubagentNote => {
            "Subagents get their own rows under the main agent.".to_string()
        }
        SetupMsg::SettingsNotifyNeedsYou => "When an agent needs you".to_string(),
        SetupMsg::SettingsNotifyFailed => "When an agent fails".to_string(),
        SetupMsg::SettingsNotifyDone => "When an agent finishes".to_string(),
        SetupMsg::SettingsToolsNote => {
            "Rocky adds its hooks and MCP server to each tool's config.".to_string()
        }
        SetupMsg::SettingsReinstallNote => {
            "Writes Rocky's entries back into every tool above.".to_string()
        }
        SetupMsg::SettingsReposNote => "File history Rocky records for each repo.".to_string(),
        SetupMsg::SettingsRemoveNote => {
            "Takes Rocky out of your agent tools and shell, then stops it. Memory, journal and file history stay on disk."
                .to_string()
        }
        SetupMsg::SettingsRemoveButton => "Remove\u{2026}".to_string(),
        SetupMsg::SettingsMorePaths { n } => format!("+{n} more"),
        SetupMsg::DeleteHistory => "Delete history".to_string(),
        SetupMsg::DeleteHistoryAsk { name } => {
            format!("Delete the recorded history for {name} and stop recording it? This cannot be undone.")
        }
        SetupMsg::DeleteConfirm => "Delete".to_string(),
        SetupMsg::DeleteCancel => "Cancel".to_string(),
        SetupMsg::WorktreeMissing => "folder is gone".to_string(),
        SetupMsg::RemoveRocky => "Remove Rocky".to_string(),
        SetupMsg::RemoveAsk => {
            "Remove Rocky from your agent tools and shell, and stop it? Your memory, journal and file history stay on disk."
                .to_string()
        }
        SetupMsg::RemoveConfirm => "Remove".to_string(),
        SetupMsg::RemoveCancel => "Cancel".to_string(),
        SetupMsg::RemoveRetry => "Retry".to_string(),
        SetupMsg::RemoveWorking => "Removing Rocky.".to_string(),
        SetupMsg::RemoveFailed { error } => {
            format!("Rocky was not removed{}. Try again.", error_suffix(error))
        }
        SetupMsg::RemovedHeading => "Rocky is removed from your tools.".to_string(),
        SetupMsg::RemovedKeptData { path } => format!("Your data stays in {path}."),
        SetupMsg::RemovedCardCleanupFailed => {
            "Some change card files could not be deleted.".to_string()
        }
        SetupMsg::RemovedUninstall => "To remove the command line, run:".to_string(),
        SetupMsg::RemovedClose => "Close".to_string(),
        SetupMsg::TranslateQuotesToggle => {
            "Translate agent words to the display language".to_string()
        }
        SetupMsg::TranslateOff => "Off".to_string(),
        SetupMsg::TranslateNeedsDownload => "Needs download (\u{2248}20 MB)".to_string(),
        SetupMsg::TranslateDownloading { percent: Some(pct) } => {
            format!("Downloading\u{2026} {pct}%")
        }
        SetupMsg::TranslateDownloading { percent: None } => "Downloading\u{2026}".to_string(),
        SetupMsg::TranslateReady => "Ready".to_string(),
        SetupMsg::TranslateFailed { failure } => {
            let reason = match failure {
                TranslateFailure::Download => "download",
                TranslateFailure::Checksum => "checksum",
                TranslateFailure::Write => "write",
                TranslateFailure::Engine => "engine",
            };
            format!("Failed: {reason}")
        }
        SetupMsg::TranslateDownload => "Download".to_string(),
        SetupMsg::TranslateRetry => "Retry".to_string(),
        SetupMsg::TranslateRemove => "Remove downloaded files".to_string(),
        SetupMsg::TranslateRemoveAsk => {
            "Remove the downloaded translation files (\u{2248}20 MB)?".to_string()
        }
        SetupMsg::TranslateCancel => "Cancel".to_string(),
        SetupMsg::TranslateConsentAsk => {
            "Download about 20 MB from registry.npmjs.org and storage.googleapis.com? Your text never leaves this machine."
                .to_string()
        }
        SetupMsg::TranslateBusy => {
            "Busy finishing a translation. Try again in a moment.".to_string()
        }
        SetupMsg::TranslateDisabledError => {
            "Translation is off. Turn it on and try again.".to_string()
        }
        SetupMsg::TranslateEngineError => {
            "Could not start the Rocky CLI that runs translation. Check that Rocky is installed."
                .to_string()
        }
        SetupMsg::TranslateRemoveError => {
            "Could not delete the downloaded files. Close anything using them and try again."
                .to_string()
        }
        SetupMsg::TranslateUnknownError => "Request failed.".to_string(),
        SetupMsg::TranslateRequestFailed { reason } => format!("Request failed: {reason}"),
        SetupMsg::OnboardingInstallVerify => "Install & Verify".to_string(),
        SetupMsg::OnboardingLater => "Later".to_string(),
        SetupMsg::OnboardingQuickTour => "Quick Tour (30s)".to_string(),
        SetupMsg::OnboardingGoToWorkspace => "Go to Workspace".to_string(),
        SetupMsg::OnboardingStartUsing => "Start Using Rocky".to_string(),
        SetupMsg::OnboardingUpgradeHeading => "Rocky updated — checking your setup".to_string(),
        SetupMsg::OnboardingUpgradeSubtitle => {
            "Review legacy hook cleanup, new agent tools, and MCP readiness before continuing."
                .to_string()
        }
        SetupMsg::OnboardingUpdateVerify => "Update & Verify".to_string(),
        SetupMsg::OnboardingSeeWhatsNew => "What's New".to_string(),
        SetupMsg::OnboardingContinueWorkspace => "Continue to Workspace".to_string(),
        SetupMsg::OnboardingOpenQuickTour => "Open Quick Tour".to_string(),
        SetupMsg::OnboardingReopenHeading => "Setup check & guide".to_string(),
        SetupMsg::OnboardingReopenSubtitle => {
            "Inspect live setup status, revisit the quick tour, or review recent updates."
                .to_string()
        }
        SetupMsg::OnboardingTabVerify => "Setup Check".to_string(),
        SetupMsg::OnboardingTabTour => "Quick Tour".to_string(),
        SetupMsg::OnboardingTabWhatsNew => "What's New".to_string(),
        SetupMsg::OnboardingChecklistHeading => "Live verification".to_string(),
        SetupMsg::OnboardingCheckDaemon => "Daemon (rockyd)".to_string(),
        SetupMsg::OnboardingCheckHooks => "Harness hooks & legacy cleanup".to_string(),
        SetupMsg::OnboardingCheckMcp => "MCP server & propose_rule".to_string(),
        SetupMsg::OnboardingCheckActivity => "First activity or repo".to_string(),
        SetupMsg::OnboardingCheckOptional => "Optional".to_string(),
        SetupMsg::OnboardingStatusPending => "Pending".to_string(),
        SetupMsg::OnboardingStatusChecking => "Checking\u{2026}".to_string(),
        SetupMsg::OnboardingStatusOk => "Ready".to_string(),
        SetupMsg::OnboardingStatusWarning => "Needs attention".to_string(),
        SetupMsg::OnboardingStatusFailed => "Failed".to_string(),
        SetupMsg::OnboardingDaemonRunning { version } => {
            format!("Connected to rockyd {version}")
        }
        SetupMsg::OnboardingDaemonConnected => "Connected to rockyd".to_string(),
        SetupMsg::OnboardingDaemonWaiting => "Waiting for rockyd connection".to_string(),
        SetupMsg::OnboardingDaemonRequired => "Requires an active rockyd connection".to_string(),
        SetupMsg::OnboardingDaemonVersionMismatch { expected } => format!(
            "Daemon protocol mismatch (Rocky Desk expects v{expected}). Restart or update rockyd, then click Retry."
        ),
        SetupMsg::OnboardingDaemonUnverified => {
            "Daemon connection could not be verified as this user. Restart rockyd, then click Retry."
                .to_string()
        }
        SetupMsg::OnboardingDaemonUnresponsive => {
            "rockyd accepted the connection but did not answer in time. Click Retry.".to_string()
        }
        SetupMsg::OnboardingDaemonKeepsCrashing => {
            "rockyd stopped repeatedly. Restart rockyd or check logs, then click Retry.".to_string()
        }
        SetupMsg::OnboardingDaemonDisconnected => {
            "Not connected to rockyd. Click Retry to start or reconnect.".to_string()
        }
        SetupMsg::OnboardingDaemonTiedToJob => {
            "Connected to rockyd (tied to launcher job).".to_string()
        }
        SetupMsg::OnboardingHooksReady { count } => format!(
            "{count} hook {} verified; no legacy hooks left",
            plural(*count as u64, "target", "targets")
        ),
        SetupMsg::OnboardingHooksNone => "No harness hook targets detected yet".to_string(),
        SetupMsg::OnboardingHooksLegacyRemaining { count } => format!(
            "{count} legacy {} pending cleanup",
            plural(*count as u64, "hook", "hooks")
        ),
        SetupMsg::OnboardingHooksAttention { count } => format!(
            "{count} hook {} need attention",
            plural(*count as u64, "target", "targets")
        ),
        SetupMsg::OnboardingMcpReady => "MCP connected and propose_rule enabled".to_string(),
        SetupMsg::OnboardingMcpProposeOff => "MCP ready; propose_rule is off".to_string(),
        SetupMsg::OnboardingMcpAttention => "MCP setup needs attention".to_string(),
        SetupMsg::OnboardingActivityDetected => "Workspace activity or repo detected".to_string(),
        SetupMsg::OnboardingActivityWaiting => {
            "Will populate as soon as an agent runs in a repo".to_string()
        }
        SetupMsg::OnboardingLegacyHeading => "Legacy hooks to clean".to_string(),
        SetupMsg::OnboardingLegacyClaudeEvent => {
            "Legacy Claude Code hook (agent-event)".to_string()
        }
        SetupMsg::OnboardingLegacyGeneric { kind } => format!("Legacy hook ({kind})"),
        SetupMsg::OnboardingLegacyPending => "Will clean".to_string(),
        SetupMsg::OnboardingLegacyCleaned => "Cleaned".to_string(),
        SetupMsg::OnboardingHarnessesHeading => "Detected agent tools".to_string(),
        SetupMsg::OnboardingProposeRuleLabel => "Rule proposals (propose_rule)".to_string(),
        SetupMsg::OnboardingProposeRuleNote => {
            "Allow agents to propose candidate project rules via MCP for your review.".to_string()
        }
        SetupMsg::OnboardingProposeRuleLockedOn => {
            "Locked on by environment variable (ROCKY_PROPOSE_RULE).".to_string()
        }
        SetupMsg::OnboardingProposeRuleLockedOff => {
            "Locked off by environment variable (ROCKY_PROPOSE_RULE or ROCKY_MCP_WRITE)."
                .to_string()
        }
        SetupMsg::OnboardingTourHeading => "Quick tour of Rocky".to_string(),
        SetupMsg::OnboardingTourSubtitle => {
            "Explore any view in any order before entering your workspace.".to_string()
        }
        SetupMsg::OnboardingTourTabActivity => "Activity & Change Cards".to_string(),
        SetupMsg::OnboardingTourTabActivityDesc => {
            "Track every live agent turn and inspect structured file diffs in one feed.".to_string()
        }
        SetupMsg::OnboardingTourTabTimeline => "Timeline & Turn Steps".to_string(),
        SetupMsg::OnboardingTourTabTimelineDesc => {
            "Follow session cadence across Timeline and Turn steps views to spot retries quickly."
                .to_string()
        }
        SetupMsg::OnboardingTourTabSyntax => "Live Syntax Notes".to_string(),
        SetupMsg::OnboardingTourTabSyntaxDesc => {
            "See inline syntax explanations and recall prompts right as agents edit your code."
                .to_string()
        }
        SetupMsg::OnboardingTourTabAttention => "Attention & Rules".to_string(),
        SetupMsg::OnboardingTourTabAttentionDesc => {
            "Catch risky edits early and review MCP rule proposals before adopting them."
                .to_string()
        }
        SetupMsg::OnboardingTargetKind { kind } => match kind.as_str() {
            "mcp" => "MCP server".to_string(),
            "agent-hooks" => "Agent hooks".to_string(),
            "desk-hooks" => "Desk hooks".to_string(),
            "shell-hook" => "Shell hook".to_string(),
            other => title_case_kind(other, "Integration"),
        },
        SetupMsg::OnboardingTourPreviewTurns { count } => {
            format!("{count} {}", plural(*count as u64, "turn", "turns"))
        }
        SetupMsg::OnboardingTourPreviewRuleProposal => "Rule proposal".to_string(),
        SetupMsg::OnboardingTourPreviewTestAnchored => "Test-anchored".to_string(),
        SetupMsg::OnboardingWhatsNewHeading => "What's new in Rocky".to_string(),
        SetupMsg::OnboardingWhatsNewSubtitle => {
            "Key improvements since your previous Rocky version.".to_string()
        }
        SetupMsg::OnboardingWhatsNewWorkspaceTitle => "3-column workspace".to_string(),
        SetupMsg::OnboardingWhatsNewWorkspaceDesc => {
            "Far-left rail, project sidebar, live canvas, and slide-in inspector keep context visible."
                .to_string()
        }
        SetupMsg::OnboardingWhatsNewHarnessesTitle => "Multi-harness support".to_string(),
        SetupMsg::OnboardingWhatsNewHarnessesDesc => {
            "Connect Claude Code, Codex, Gemini CLI, Copilot CLI, Cursor, and more from Connections."
                .to_string()
        }
        SetupMsg::OnboardingWhatsNewCardsTitle => "Change Cards & Inspector".to_string(),
        SetupMsg::OnboardingWhatsNewCardsDesc => {
            "Structured per-turn summaries, paged diffs, and offline quote translation."
                .to_string()
        }
        SetupMsg::OnboardingWhatsNewSyntaxTitle => "Live Syntax Notes".to_string(),
        SetupMsg::OnboardingWhatsNewSyntaxDesc => {
            "Non-intrusive syntax explanations and recall cues while agents edit unfamiliar code."
                .to_string()
        }
        SetupMsg::OnboardingWhatsNewRulesTitle => "Rule governance".to_string(),
        SetupMsg::OnboardingWhatsNewRulesDesc => {
            "Agents can propose test-anchored project rules via propose_rule for your explicit review."
                .to_string()
        }
        SetupMsg::OnboardingPartialFailureNote => {
            "You can still enter the workspace now and fix remaining items later in Connections."
                .to_string()
        }
        SetupMsg::HelpButton => "Help".to_string(),
        SetupMsg::HelpSetupCheckTour => "Setup Check & Tour".to_string(),
        SetupMsg::HelpWhatsNew => "What's New".to_string(),
        SetupMsg::HelpKeyboardShortcuts => "Keyboard Shortcuts".to_string(),
        SetupMsg::HelpShortcutSearch => "Focus search in Activity".to_string(),
        SetupMsg::HelpShortcutNavigate => "Move across Activity rows".to_string(),
        SetupMsg::HelpShortcutDiff => "Open diff in Inspector".to_string(),
        SetupMsg::HelpShortcutTheme => "Toggle light / dark theme".to_string(),
        SetupMsg::HelpShortcutEscape => "Close popover, modal, or Inspector".to_string(),
        SetupMsg::HelpShortcutFocus => "Move keyboard focus".to_string(),
        SetupMsg::SettingsSetupGuide => "Setup Check & Guide".to_string(),
        SetupMsg::SettingsSetupGuideNote => {
            "Verify daemon, hooks, MCP, or revisit the quick tour.".to_string()
        }
        SetupMsg::SettingsSetupGuideOpen => "Open".to_string(),
        SetupMsg::UpgradeBannerMessage => {
            "Rocky was updated. Verify your setup and review what's new.".to_string()
        }
        SetupMsg::UpgradeBannerAction => "Verify & Tour".to_string(),
        SetupMsg::UpgradeBannerDismiss => "Dismiss".to_string(),
    }
}

/// Indonesian copy.
pub fn setup_id(m: &SetupMsg) -> String {
    match m {
        SetupMsg::NewVersion => {
            "Versi baru terpasang. Jalankan rocky sekali untuk memakainya.".to_string()
        }
        SetupMsg::CliMissing { path: Some(path) } => {
            format!(
                "{path} sudah tidak ada. Jalankan rocky sekali supaya Rocky bisa memperbaiki entrinya."
            )
        }
        SetupMsg::CliMissing { path: None } => {
            "Rocky tidak tahu letak command line-nya. Jalankan rocky sekali.".to_string()
        }
        SetupMsg::Repairing { path } => format!("Memasang ulang entri Rocky di {path}."),
        SetupMsg::RepairFailed { path, error } => {
            format!(
                "Tidak bisa memasang ulang entri Rocky di {path}{}.",
                error_suffix(error)
            )
        }
        SetupMsg::Changed { path } => {
            format!("{path} berubah saat Rocky menulisnya. Mencoba lagi.")
        }
        SetupMsg::Foreign { harness, path } => format!(
            "{path} punya server Rocky yang bukan tulisan Rocky, jadi Rocky tidak menyentuh {harness}."
        ),
        SetupMsg::Refused { path, error } => {
            format!("Rocky tidak mau menulis {path}{}.", error_suffix(error))
        }
        SetupMsg::Fighting { path, n } => {
            format!("{path} terus kehilangan entri Rocky ({n} kali dalam 10 menit).")
        }
        SetupMsg::Failed { root, error } => {
            format!("Capture untuk {root} gagal{}.", error_suffix(error))
        }
        SetupMsg::Polling { root } => {
            format!("Capture untuk {root} dicek setiap 60 detik; pemantauan file gagal.")
        }
        SetupMsg::CaptureMore { n } => format!("Dan {n} repo lagi."),
        SetupMsg::RepoConsent { name } => {
            format!("Rocky bisa merekam riwayat file {name}. Buka Rocky untuk menjawab.")
        }
        SetupMsg::HarnessInstalled { harness } => format!("Rocky sudah terpasang di {harness}."),
        SetupMsg::ConsentHeading => "Amati apa yang benar-benar diubah agen Anda.".to_string(),
        SetupMsg::ConsentLocalOnly => "Hanya lokal".to_string(),
        SetupMsg::ConsentSubtitle => {
            "Rocky merekam event hook agen di perangkat ini.".to_string()
        }
        SetupMsg::ConsentScopeHeading => "Cakupan pengamatan lokal".to_string(),
        SetupMsg::ConsentExampleTag => "Contoh".to_string(),
        SetupMsg::ConsentExampleStepEdit => "Edit src/pad.js".to_string(),
        SetupMsg::ConsentExampleStepFail => "Tes \u{00b7} exit 1".to_string(),
        SetupMsg::ConsentExampleStepFix => "Perbaiki src/pad.js +1 \u{2212}1".to_string(),
        SetupMsg::ConsentExampleStepPass => "Tes \u{00b7} lolos".to_string(),
        SetupMsg::ConsentExampleRecordedLabel => "Terekam".to_string(),
        SetupMsg::ConsentExampleRecordedDetail => {
            "src/pad.js +1 \u{2212}1 \u{00b7} 1 kali ulang sebelum lolos".to_string()
        }
        SetupMsg::ConsentExampleAgentQuote => {
            "Memperbaiki bug padding off-by-one dan memverifikasi tes.".to_string()
        }
        SetupMsg::ConsentJsonNote => {
            "File JSON disimpan ulang dengan indentasi 2 spasi.".to_string()
        }
        SetupMsg::ConsentBackupNote => {
            "Satu salinan versi sebelumnya disimpan di samping setiap file untuk pemulihan."
                .to_string()
        }
        SetupMsg::ConsentInstalled => "sudah terpasang".to_string(),
        SetupMsg::ConsentAutostart => "Jalankan Rocky saat masuk".to_string(),
        SetupMsg::ConsentAgree => "Aktifkan hook lokal".to_string(),
        SetupMsg::ConsentLater => "Lewati dulu".to_string(),
        SetupMsg::ConsentDone => "Selesai".to_string(),
        SetupMsg::ConsentLoading => "Membaca rencana setup.".to_string(),
        SetupMsg::ConsentApplying => "Sedang memasang.".to_string(),
        SetupMsg::ConsentFailed { error } => {
            format!("Setup belum selesai{}. Coba lagi.", error_suffix(error))
        }
        SetupMsg::RequestTimedOut => "Rocky tidak menjawab tepat waktu.".to_string(),
        SetupMsg::ConsentNotConnected => {
            "Rocky belum terhubung. Rencana dimuat setelah terhubung.".to_string()
        }
        SetupMsg::ConsentInstall => "Pasang".to_string(),
        SetupMsg::NotConnected => "Rocky belum terhubung.".to_string(),
        SetupMsg::Connections => "Koneksi".to_string(),
        SetupMsg::ReviewConnections => "Lihat koneksi".to_string(),
        SetupMsg::NoticeCount { n } => format!("{n} catatan"),
        SetupMsg::ConnectionSummary { agents, notices } => {
            format!("{agents} agen terhubung · {notices} catatan")
        }
        SetupMsg::SettingsAgentTools => "Alat agen".to_string(),
        SetupMsg::HarnessOk => "terhubung".to_string(),
        SetupMsg::HarnessRestored { time } => format!("dipulihkan pukul {time}"),
        SetupMsg::HarnessForeign => "entri Rocky lain".to_string(),
        SetupMsg::HarnessFailed { error } => format!("gagal{}", error_suffix(error)),
        SetupMsg::HarnessOff => "mati".to_string(),
        SetupMsg::HarnessNotInstalled => "belum terpasang".to_string(),
        SetupMsg::SwitchWorking => "memproses".to_string(),
        SetupMsg::SettingsShell => "Shell hook (Bash dan PowerShell)".to_string(),
        SetupMsg::ReinstallAll => "Pasang ulang semua".to_string(),
        SetupMsg::SettingsRepos => "Repo".to_string(),
        SetupMsg::RepoAllowed => "perekaman diizinkan".to_string(),
        SetupMsg::RepoDeclined => "tidak direkam".to_string(),
        SetupMsg::RepoNotAsked => "belum ditanya".to_string(),
        SetupMsg::RepoAllow => "Izinkan".to_string(),
        SetupMsg::RepoRevoke => "Berhenti merekam".to_string(),
        SetupMsg::RepoBannerAsk { name } => {
            format!("Izinkan Rocky merekam riwayat file {name}?")
        }
        SetupMsg::RepoBannerNo => "Tidak".to_string(),
        SetupMsg::CaptureOk => "merekam".to_string(),
        SetupMsg::CaptureStarting => "capture sedang mulai".to_string(),
        SetupMsg::CapturePartial => "capture sebagian".to_string(),
        SetupMsg::CaptureElsewhere => "proses lain merekam repo ini".to_string(),
        SetupMsg::CaptureFailed => "capture gagal".to_string(),
        SetupMsg::CapturePolling => "dicek tiap 60 detik".to_string(),
        SetupMsg::SettingsGeneral => "Umum".to_string(),
        SetupMsg::SettingsRecords => "Yang direkam Rocky".to_string(),
        SetupMsg::SettingsNotifications => "Notifikasi".to_string(),
        SetupMsg::SettingsLanguage => "Bahasa".to_string(),
        SetupMsg::SettingsLanguageNote => "Otomatis mengikuti bahasa sistem.".to_string(),
        SetupMsg::SettingsSyntaxNotesInDiff => "Penjelasan sintaks pada diff".to_string(),
        SetupMsg::SettingsSyntaxNotesLive => "Catatan sintaks saat agen mengedit".to_string(),
        SetupMsg::SettingsSyntaxPacks => "Kamus sintaks".to_string(),
        SetupMsg::SettingsSyntaxPackNone => {
            "Pasang kamus sintaks: rocky pack add rust".to_string()
        }
        SetupMsg::SettingsAutostartNote => "Mulai di tray, tanpa membuka jendela.".to_string(),
        SetupMsg::SettingsHistoryNote => {
            "Event agen 24 jam terakhir disimpan di disk, jadi linimasa tetap ada setelah restart."
                .to_string()
        }
        SetupMsg::SettingsToolTextNote => {
            "Command dan path yang dijalankan agen, serta satu baris error dari command yang gagal, dengan rahasia disamarkan."
                .to_string()
        }
        SetupMsg::SettingsCardsNote => {
            "Satu kartu per turn agen berisi file yang diubahnya.".to_string()
        }
        SetupMsg::SettingsSubagentNote => {
            "Subagen tampil di baris sendiri di bawah agen utama.".to_string()
        }
        SetupMsg::SettingsNotifyNeedsYou => "Saat agen perlu Anda".to_string(),
        SetupMsg::SettingsNotifyFailed => "Saat agen gagal".to_string(),
        SetupMsg::SettingsNotifyDone => "Saat agen selesai".to_string(),
        SetupMsg::SettingsToolsNote => {
            "Rocky menambahkan hook dan server MCP-nya ke config tiap tool.".to_string()
        }
        SetupMsg::SettingsReinstallNote => {
            "Menulis ulang entri Rocky di semua tool di atas.".to_string()
        }
        SetupMsg::SettingsReposNote => "Riwayat file yang direkam Rocky per repo.".to_string(),
        SetupMsg::SettingsRemoveNote => {
            "Mencabut Rocky dari alat agen dan shell, lalu menghentikannya. Memory, journal, dan riwayat file tetap di disk."
                .to_string()
        }
        SetupMsg::SettingsRemoveButton => "Hapus\u{2026}".to_string(),
        SetupMsg::SettingsMorePaths { n } => format!("+{n} lagi"),
        SetupMsg::DeleteHistory => "Hapus riwayat".to_string(),
        SetupMsg::DeleteHistoryAsk { name } => {
            format!("Hapus riwayat yang terekam untuk {name} dan berhenti merekamnya? Ini tidak bisa dibatalkan.")
        }
        SetupMsg::DeleteConfirm => "Hapus".to_string(),
        SetupMsg::DeleteCancel => "Batal".to_string(),
        SetupMsg::WorktreeMissing => "foldernya sudah hilang".to_string(),
        SetupMsg::RemoveRocky => "Hapus Rocky".to_string(),
        SetupMsg::RemoveAsk => {
            "Hapus Rocky dari alat agen dan shell, lalu hentikan? Memory, journal, dan riwayat file tetap ada di disk."
                .to_string()
        }
        SetupMsg::RemoveConfirm => "Hapus".to_string(),
        SetupMsg::RemoveCancel => "Batal".to_string(),
        SetupMsg::RemoveRetry => "Coba lagi".to_string(),
        SetupMsg::RemoveWorking => "Menghapus Rocky.".to_string(),
        SetupMsg::RemoveFailed { error } => {
            format!("Rocky belum terhapus{}. Coba lagi.", error_suffix(error))
        }
        SetupMsg::RemovedHeading => "Rocky sudah dihapus dari alat Anda.".to_string(),
        SetupMsg::RemovedKeptData { path } => format!("Data Anda tetap ada di {path}."),
        SetupMsg::RemovedCardCleanupFailed => {
            "Sebagian file change card tidak dapat dihapus.".to_string()
        }
        SetupMsg::RemovedUninstall => "Untuk menghapus command line, jalankan:".to_string(),
        SetupMsg::RemovedClose => "Tutup".to_string(),
        SetupMsg::TranslateQuotesToggle => {
            "Terjemahkan kata agen ke bahasa tampilan".to_string()
        }
        SetupMsg::TranslateOff => "Mati".to_string(),
        SetupMsg::TranslateNeedsDownload => "Perlu unduhan (\u{2248}20 MB)".to_string(),
        SetupMsg::TranslateDownloading { percent: Some(pct) } => {
            format!("Mengunduh\u{2026} {pct}%")
        }
        SetupMsg::TranslateDownloading { percent: None } => "Mengunduh\u{2026}".to_string(),
        SetupMsg::TranslateReady => "Siap".to_string(),
        SetupMsg::TranslateFailed { failure } => {
            let reason = match failure {
                TranslateFailure::Download => "unduhan",
                TranslateFailure::Checksum => "checksum",
                TranslateFailure::Write => "tulis",
                TranslateFailure::Engine => "engine",
            };
            format!("Gagal: {reason}")
        }
        SetupMsg::TranslateDownload => "Unduh".to_string(),
        SetupMsg::TranslateRetry => "Coba lagi".to_string(),
        SetupMsg::TranslateRemove => "Hapus file unduhan".to_string(),
        SetupMsg::TranslateRemoveAsk => {
            "Hapus file terjemahan yang diunduh (\u{2248}20 MB)?".to_string()
        }
        SetupMsg::TranslateCancel => "Batal".to_string(),
        SetupMsg::TranslateConsentAsk => {
            "Unduh sekitar 20 MB dari registry.npmjs.org dan storage.googleapis.com? Teksmu tidak pernah keluar dari mesin ini."
                .to_string()
        }
        SetupMsg::TranslateBusy => {
            "Masih menyelesaikan terjemahan. Coba lagi sebentar lagi.".to_string()
        }
        SetupMsg::TranslateDisabledError => {
            "Terjemahan sedang mati. Nyalakan lalu coba lagi.".to_string()
        }
        SetupMsg::TranslateEngineError => {
            "CLI Rocky untuk terjemahan tidak bisa dijalankan. Pastikan Rocky terpasang.".to_string()
        }
        SetupMsg::TranslateRemoveError => {
            "File unduhan tidak bisa dihapus. Tutup program yang memakainya lalu coba lagi."
                .to_string()
        }
        SetupMsg::TranslateUnknownError => "Permintaan gagal.".to_string(),
        SetupMsg::TranslateRequestFailed { reason } => format!("Permintaan gagal: {reason}"),
        SetupMsg::OnboardingInstallVerify => "Pasang & Verifikasi".to_string(),
        SetupMsg::OnboardingLater => "Nanti".to_string(),
        SetupMsg::OnboardingQuickTour => "Lihat Tur Singkat (30 dtk)".to_string(),
        SetupMsg::OnboardingGoToWorkspace => "Langsung ke Workspace".to_string(),
        SetupMsg::OnboardingStartUsing => "Mulai Pakai Rocky".to_string(),
        SetupMsg::OnboardingUpgradeHeading => {
            "Rocky diperbarui — memeriksa setup lama".to_string()
        }
        SetupMsg::OnboardingUpgradeSubtitle => {
            "Tinjau pembersihan hook lama, alat agen baru, dan kesiapan MCP sebelum lanjut."
                .to_string()
        }
        SetupMsg::OnboardingUpdateVerify => "Perbarui & Verifikasi".to_string(),
        SetupMsg::OnboardingSeeWhatsNew => "Apa yang Baru".to_string(),
        SetupMsg::OnboardingContinueWorkspace => "Lanjut ke Workspace".to_string(),
        SetupMsg::OnboardingOpenQuickTour => "Buka Tur Singkat".to_string(),
        SetupMsg::OnboardingReopenHeading => "Cek setup & panduan".to_string(),
        SetupMsg::OnboardingReopenSubtitle => {
            "Periksa status setup langsung, buka ulang tur singkat, atau lihat pembaruan terbaru."
                .to_string()
        }
        SetupMsg::OnboardingTabVerify => "Cek Setup".to_string(),
        SetupMsg::OnboardingTabTour => "Tur Singkat".to_string(),
        SetupMsg::OnboardingTabWhatsNew => "Apa yang Baru".to_string(),
        SetupMsg::OnboardingChecklistHeading => "Verifikasi langsung".to_string(),
        SetupMsg::OnboardingCheckDaemon => "Daemon (rockyd)".to_string(),
        SetupMsg::OnboardingCheckHooks => "Hook harness & pembersihan lama".to_string(),
        SetupMsg::OnboardingCheckMcp => "Server MCP & propose_rule".to_string(),
        SetupMsg::OnboardingCheckActivity => "Aktivitas atau repo pertama".to_string(),
        SetupMsg::OnboardingCheckOptional => "Opsional".to_string(),
        SetupMsg::OnboardingStatusPending => "Menunggu".to_string(),
        SetupMsg::OnboardingStatusChecking => "Memeriksa\u{2026}".to_string(),
        SetupMsg::OnboardingStatusOk => "Siap".to_string(),
        SetupMsg::OnboardingStatusWarning => "Perlu perhatian".to_string(),
        SetupMsg::OnboardingStatusFailed => "Gagal".to_string(),
        SetupMsg::OnboardingDaemonRunning { version } => {
            format!("Terhubung ke rockyd {version}")
        }
        SetupMsg::OnboardingDaemonConnected => "Terhubung ke rockyd".to_string(),
        SetupMsg::OnboardingDaemonWaiting => "Menunggu koneksi rockyd".to_string(),
        SetupMsg::OnboardingDaemonRequired => "Memerlukan koneksi rockyd yang aktif".to_string(),
        SetupMsg::OnboardingDaemonVersionMismatch { expected } => format!(
            "Protokol daemon tidak cocok (Rocky Desk memerlukan v{expected}). Mulai ulang atau perbarui rockyd, lalu klik Coba lagi."
        ),
        SetupMsg::OnboardingDaemonUnverified => {
            "Koneksi daemon tidak dapat diverifikasi sebagai pengguna ini. Mulai ulang rockyd, lalu klik Coba lagi."
                .to_string()
        }
        SetupMsg::OnboardingDaemonUnresponsive => {
            "rockyd menerima koneksi tetapi tidak menjawab tepat waktu. Klik Coba lagi.".to_string()
        }
        SetupMsg::OnboardingDaemonKeepsCrashing => {
            "rockyd berhenti berulang kali. Mulai ulang rockyd atau periksa log, lalu klik Coba lagi."
                .to_string()
        }
        SetupMsg::OnboardingDaemonDisconnected => {
            "Tidak terhubung ke rockyd. Klik Coba lagi untuk memulai atau menyambungkan ulang."
                .to_string()
        }
        SetupMsg::OnboardingDaemonTiedToJob => {
            "Terhubung ke rockyd (terikat ke proses peluncur).".to_string()
        }
        SetupMsg::OnboardingHooksReady { count } => {
            format!("{count} target hook terverifikasi; tidak ada hook lama tersisa")
        }
        SetupMsg::OnboardingHooksNone => "Belum ada target hook harness terdeteksi".to_string(),
        SetupMsg::OnboardingHooksLegacyRemaining { count } => {
            format!("{count} hook lama menunggu dibersihkan")
        }
        SetupMsg::OnboardingHooksAttention { count } => {
            format!("{count} target hook perlu perhatian")
        }
        SetupMsg::OnboardingMcpReady => "MCP terhubung dan propose_rule aktif".to_string(),
        SetupMsg::OnboardingMcpProposeOff => "MCP siap; propose_rule sedang mati".to_string(),
        SetupMsg::OnboardingMcpAttention => "Setup MCP perlu perhatian".to_string(),
        SetupMsg::OnboardingActivityDetected => {
            "Aktivitas workspace atau repo terdeteksi".to_string()
        }
        SetupMsg::OnboardingActivityWaiting => {
            "Akan terisi otomatis saat agen berjalan di repo".to_string()
        }
        SetupMsg::OnboardingLegacyHeading => "Hook lama yang dibersihkan".to_string(),
        SetupMsg::OnboardingLegacyClaudeEvent => {
            "Hook lama Claude Code (agent-event)".to_string()
        }
        SetupMsg::OnboardingLegacyGeneric { kind } => format!("Hook lama ({kind})"),
        SetupMsg::OnboardingLegacyPending => "Akan dibersihkan".to_string(),
        SetupMsg::OnboardingLegacyCleaned => "Dibersihkan".to_string(),
        SetupMsg::OnboardingHarnessesHeading => "Alat agen terdeteksi".to_string(),
        SetupMsg::OnboardingProposeRuleLabel => "Usulan aturan (propose_rule)".to_string(),
        SetupMsg::OnboardingProposeRuleNote => {
            "Izinkan agen mengusulkan kandidat aturan proyek lewat MCP untuk Anda tinjau."
                .to_string()
        }
        SetupMsg::OnboardingProposeRuleLockedOn => {
            "Dikunci aktif oleh variabel lingkungan (ROCKY_PROPOSE_RULE).".to_string()
        }
        SetupMsg::OnboardingProposeRuleLockedOff => {
            "Dikunci mati oleh variabel lingkungan (ROCKY_PROPOSE_RULE atau ROCKY_MCP_WRITE)."
                .to_string()
        }
        SetupMsg::OnboardingTourHeading => "Tur singkat Rocky".to_string(),
        SetupMsg::OnboardingTourSubtitle => {
            "Jelajahi tiap tampilan secara bebas sebelum masuk ke workspace.".to_string()
        }
        SetupMsg::OnboardingTourTabActivity => "Aktivitas & Change Cards".to_string(),
        SetupMsg::OnboardingTourTabActivityDesc => {
            "Pantau setiap giliran agen secara langsung dan periksa diff file dalam satu feed."
                .to_string()
        }
        SetupMsg::OnboardingTourTabTimeline => "Linimasa & Langkah Turn".to_string(),
        SetupMsg::OnboardingTourTabTimelineDesc => {
            "Ikuti ritme sesi lewat tampilan Linimasa dan Langkah turn untuk mendeteksi pengulangan."
                .to_string()
        }
        SetupMsg::OnboardingTourTabSyntax => "Catatan Sintaks Langsung".to_string(),
        SetupMsg::OnboardingTourTabSyntaxDesc => {
            "Lihat penjelasan sintaks dan pertanyaan recall tepat saat agen mengedit kode."
                .to_string()
        }
        SetupMsg::OnboardingTourTabAttention => "Perlu Perhatianmu & Aturan".to_string(),
        SetupMsg::OnboardingTourTabAttentionDesc => {
            "Tangkap perubahan berisiko lebih awal dan tinjau usulan aturan MCP sebelum dipakai."
                .to_string()
        }
        SetupMsg::OnboardingWhatsNewHeading => "Apa yang baru di Rocky".to_string(),
        SetupMsg::OnboardingWhatsNewSubtitle => {
            "Peningkatan utama sejak versi Rocky sebelumnya.".to_string()
        }
        SetupMsg::OnboardingWhatsNewWorkspaceTitle => "Workspace 3 kolom".to_string(),
        SetupMsg::OnboardingWhatsNewWorkspaceDesc => {
            "Rail kiri, sidebar proyek, kanvas utama, dan inspektor menjaga konteks tetap terlihat."
                .to_string()
        }
        SetupMsg::OnboardingWhatsNewHarnessesTitle => "Dukungan multi-harness".to_string(),
        SetupMsg::OnboardingWhatsNewHarnessesDesc => {
            "Hubungkan Claude Code, Codex, Gemini CLI, Copilot CLI, Cursor, dan lainnya dari Koneksi."
                .to_string()
        }
        SetupMsg::OnboardingWhatsNewCardsTitle => "Change Cards & Inspektor".to_string(),
        SetupMsg::OnboardingWhatsNewCardsDesc => {
            "Ringkasan terstruktur per giliran, diff per halaman, dan terjemahan kutipan offline."
                .to_string()
        }
        SetupMsg::OnboardingWhatsNewSyntaxTitle => "Catatan Sintaks Langsung".to_string(),
        SetupMsg::OnboardingWhatsNewSyntaxDesc => {
            "Penjelasan sintaks dan pemicu recall yang tenang saat agen mengedit kode baru."
                .to_string()
        }
        SetupMsg::OnboardingWhatsNewRulesTitle => "Tata kelola aturan".to_string(),
        SetupMsg::OnboardingWhatsNewRulesDesc => {
            "Agen dapat mengusulkan aturan proyek bertumpu tes lewat propose_rule untuk Anda tinjau."
                .to_string()
        }
        SetupMsg::OnboardingPartialFailureNote => {
            "Anda tetap bisa masuk ke workspace sekarang dan memperbaiki sisanya nanti di Koneksi."
                .to_string()
        }
        SetupMsg::HelpButton => "Panduan".to_string(),
        SetupMsg::HelpSetupCheckTour => "Cek Setup & Tur".to_string(),
        SetupMsg::HelpWhatsNew => "Apa yang Baru".to_string(),
        SetupMsg::HelpKeyboardShortcuts => "Pintasan Keyboard".to_string(),
        SetupMsg::HelpShortcutSearch => "Fokus pencarian di Aktivitas".to_string(),
        SetupMsg::HelpShortcutNavigate => "Pindah antar baris Aktivitas".to_string(),
        SetupMsg::HelpShortcutDiff => "Buka diff di Inspektor".to_string(),
        SetupMsg::HelpShortcutTheme => "Ganti tema terang / gelap".to_string(),
        SetupMsg::HelpShortcutEscape => "Tutup popover, modal, atau Inspektor".to_string(),
        SetupMsg::HelpShortcutFocus => "Pindahkan fokus keyboard".to_string(),
        SetupMsg::SettingsSetupGuide => "Cek Setup & Panduan".to_string(),
        SetupMsg::SettingsSetupGuideNote => {
            "Periksa daemon, hook, MCP, atau buka ulang tur singkat.".to_string()
        }
        SetupMsg::SettingsSetupGuideOpen => "Buka".to_string(),
        SetupMsg::UpgradeBannerMessage => {
            "Rocky telah diperbarui. Periksa setup Anda dan lihat apa yang baru.".to_string()
        }
        SetupMsg::UpgradeBannerAction => "Periksa & Tur".to_string(),
        SetupMsg::UpgradeBannerDismiss => "Tutup".to_string(),
        SetupMsg::OnboardingTargetKind { kind } => match kind.as_str() {
            "mcp" => "Server MCP".to_string(),
            "agent-hooks" => "Hook agen".to_string(),
            "desk-hooks" => "Hook desk".to_string(),
            "shell-hook" => "Hook shell".to_string(),
            other => title_case_kind(other, "Integrasi"),
        },
        SetupMsg::OnboardingTourPreviewTurns { count } => format!("{count} giliran"),
        SetupMsg::OnboardingTourPreviewRuleProposal => "Usulan aturan".to_string(),
        SetupMsg::OnboardingTourPreviewTestAnchored => "Bertumpu tes".to_string(),
    }
}

fn title_case_kind(raw: &str, empty_fallback: &str) -> String {
    let words: Vec<String> = raw
        .split(|c: char| c == '-' || c == '_' || c.is_whitespace())
        .filter(|part| !part.is_empty())
        .map(|part| {
            let mut chars = part.chars();
            match chars.next() {
                Some(first) => {
                    let mut out = String::new();
                    for ch in first.to_uppercase() {
                        out.push(ch);
                    }
                    out.push_str(&chars.as_str().to_lowercase());
                    out
                }
                None => String::new(),
            }
        })
        .collect();
    if words.is_empty() {
        empty_fallback.to_string()
    } else {
        words.join(" ")
    }
}
