//! Pipe protocol v11 between rockyd and rocky-desk: one JSON object per line.

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use crate::config::{ConfigPatch, PackAction, PackSummary, PublicDeskConfig};
use crate::inbox::{InboxAction, InboxLane, InboxSummary, RiskyChangeLane, RuleTriageLane};
use crate::knowledge::{
    KnowledgeAction, KnowledgeDetail, KnowledgeItem, KnowledgeKind, KnowledgeStatusFilter,
};
use crate::settings::Settings;
use crate::syntax::{NoteEvent, NoteMode, SyntaxNote};
use crate::translate::{QuoteLang, QuoteTranslation, TranslatePair, TranslateStatus};

pub const PROTOCOL_VERSION: u32 = 11;
pub const LINE_CAP: usize = 64 * 1024;
pub const CLIENT_QUEUE_CAP: usize = 1024;
/// Limit for [`TargetHealth::fights_10m`].
pub const FIGHT_LIMIT: u32 = 5;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Idle,
    Working,
    NeedsYou,
    Done,
    Failed,
    Ended,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct AgentKey {
    pub session_id: String,
    pub agent_id: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Action {
    pub tool_name: String,
    pub target_path: Option<String>,
    pub tool_use_id: Option<String>,
    #[serde(default)]
    pub command: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RepoInfo {
    pub root: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub main_root: Option<String>,
    pub name: String,
    pub branch: Option<String>,
}

/// Live prompt text carried on a main agent's status.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PromptText {
    pub text: String,
    #[serde(default)]
    pub truncated: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AgentStatus {
    pub key: AgentKey,
    pub agent_type: Option<String>,
    pub status: Status,
    pub action: Option<Action>,
    pub summary: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    pub failures: u32,
    pub last_event_ms: u64,
    pub quiet_10m: bool,
    pub repo: RepoInfo,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt: Option<PromptText>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub harness: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GapReason {
    SpoolFull,
    HistoryFull,
    HookDropped,
    BadFile,
    HooksRestored,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Gap {
    pub from_ms: u64,
    pub to_ms: u64,
    pub count: u64,
    pub reason: GapReason,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TimelineKind {
    SessionStart,
    TurnStart,
    Tool,
    NeedsYou,
    SubagentStart,
    SubagentStop,
    TurnDone,
    TurnFailed,
    SessionEnd,
    Gap,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    Pending,
    Ok,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TimelineEntry {
    pub ms: u64,
    pub kind: TimelineKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outcome: Option<Outcome>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dur_ms: Option<u64>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Health {
    pub spool_pending: u64,
    pub spool_dropped: u64,
    pub dropped_events: u64,
    pub bad_files: u64,
    pub late_events: u64,
    pub hook_newer_than_daemon: bool,
    #[serde(default)]
    pub gaps: Vec<Gap>,
    #[serde(default)]
    pub settings_unreadable: bool,
    #[serde(default)]
    pub setup: SetupHealth,
    #[serde(default)]
    pub capture: Vec<CaptureHealth>,
}

/// Where one consented repo's capture stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CaptureState {
    Starting,
    Ok,
    Partial,
    Elsewhere,
    Polling,
    Failed,
}

/// The daemon's last view of one repo's capture worker.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CaptureHealth {
    pub root: String,
    pub state: CaptureState,
    #[serde(default)]
    pub last_reconcile_ms: Option<u64>,
    #[serde(default)]
    pub error: Option<String>,
}

/// Where one setup target stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TargetState {
    Ok,
    Missing,
    Stale,
    Written,
    Changed,
    Foreign,
    Refused,
    NotConsented,
    Error,
}

/// The owner's consent for setup writes. `None` means no answer yet.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConsentState {
    #[default]
    None,
    Approved,
    Later,
    Removed,
    Invalid,
}

/// One config entry that a setup plan covers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SetupTarget {
    pub harness: String,
    pub kind: String,
    pub path: String,
    pub state: TargetState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

/// The daemon's last view of one setup target.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TargetHealth {
    pub harness: String,
    pub kind: String,
    pub path: String,
    pub state: TargetState,
    #[serde(default)]
    pub last_repair_ms: Option<u64>,
    #[serde(default)]
    pub fights_10m: u32,
    #[serde(default)]
    pub error: Option<String>,
}

/// One legacy hook entry still present in a host settings file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LegacyHook {
    pub kind: String,
    pub path: String,
}

/// Setup-guard status carried in [`Health`]. A frame without a `setup` key decodes to the default.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SetupHealth {
    #[serde(default)]
    pub consent_state: ConsentState,
    #[serde(default)]
    pub cli_found: bool,
    #[serde(default)]
    pub cli_missing: Option<String>,
    #[serde(default)]
    pub version_mismatch: bool,
    #[serde(default)]
    pub targets: Vec<TargetHealth>,
    #[serde(default)]
    pub propose_rule_enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub propose_rule_env_override: Option<bool>,
}

/// A repo that is waiting for the owner's capture decision.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingRepo {
    pub key: String,
    pub main: String,
    pub name: String,
}

/// The repo capture decision Node reports for a repo.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RepoDecisionState {
    Allowed,
    Declined,
    Undecided,
}

/// One checkout of a repo that Listening knows about.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorktreeEntry {
    pub root: String,
    pub bytes: u64,
    pub exists: bool,
}

/// One repo with a recorded capture decision.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RepoEntry {
    pub key: String,
    pub main: String,
    pub name: String,
    pub decision: RepoDecisionState,
    pub bytes: u64,
    #[serde(default)]
    pub worktrees: Vec<WorktreeEntry>,
}

fn default_true() -> bool {
    true
}

/// What a `setup` request asks the daemon to do.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "name", rename_all = "snake_case")]
pub enum SetupAction {
    Plan,
    Apply,
    Remove,
    ConsentApprove,
    ConsentLater,
    HarnessOn { harness: String },
    HarnessOff { harness: String },
    ShellOn,
    ShellOff,
    RepoList,
    RepoPurge { root: String },
    ProposeRule { enabled: bool },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CmdName {
    Stop,
    Show,
    Quit,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StatusOp {
    Upsert,
    Remove,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ClientMsg {
    Hello {
        client: String,
        version: String,
    },
    Subscribe,
    Cmd {
        name: CmdName,
        id: u64,
    },
    Set {
        id: u64,
        name: String,
        value: serde_json::Value,
    },
    Timeline {
        id: u64,
        key: AgentKey,
    },
    Setup {
        id: u64,
        action: SetupAction,
    },
    RepoDecision {
        id: u64,
        root: String,
        allow: bool,
    },
    Cards {
        id: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        query: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        before: Option<String>,
        limit: u32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        translate_to: Option<QuoteLang>,
    },
    CardDetail {
        id: u64,
        card_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        translate_to: Option<QuoteLang>,
    },
    BlockDiff {
        id: u64,
        card_id: String,
        seq: u32,
        page: u32,
    },
    TranslateInstall {
        id: u64,
        pair: TranslatePair,
    },
    TranslateRemove {
        id: u64,
    },
    /// The desk rendered or closed one live syntax note.
    SyntaxNoteAck {
        note_id: String,
        event: NoteEvent,
        at_ms: u64,
        live: bool,
        /// Concepts the desk actually drew, when it could explain only part of the note.
        /// Omitted by a desk that reports the whole note.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        concepts: Option<Vec<u8>>,
        /// The mode the desk frame drew. An older desk omits the field and means explain.
        #[serde(default)]
        mode: NoteMode,
    },
    /// Query the two-lane desktop inbox snapshot.
    InboxQuery {
        id: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        repo_key: Option<String>,
        #[serde(default)]
        include_snoozed: bool,
    },
    /// Execute one action on a single inbox item.
    InboxAct {
        id: u64,
        item_id: String,
        lane: InboxLane,
        action: InboxAction,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        snooze_ms: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        repo_key: Option<String>,
    },
    /// Execute a batch triage action on up to 20 Lane 2 rule items.
    InboxBatchAct {
        id: u64,
        item_ids: Vec<String>,
        action: InboxAction,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        repo_key: Option<String>,
    },
    /// Query one paginated page of Knowledge Explorer entries.
    KnowledgeQuery {
        id: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        repo_key: Option<String>,
        kind: KnowledgeKind,
        #[serde(default)]
        status: KnowledgeStatusFilter,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        search: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cursor: Option<String>,
        limit: u32,
    },
    /// Fetch full detail and allowed actions for a single Knowledge Explorer entry.
    KnowledgeDetail {
        id: u64,
        kind: KnowledgeKind,
        item_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        repo_key: Option<String>,
    },
    /// Execute a governance or feedback action on a Knowledge Explorer rule.
    KnowledgeAct {
        id: u64,
        item_id: String,
        action: KnowledgeAction,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        repo_key: Option<String>,
    },
    /// Fetch public Desk configuration without exposing raw API keys.
    ConfigGet {
        id: u64,
    },
    /// Apply a partial config patch (write-only for secrets).
    ConfigSet {
        id: u64,
        patch: ConfigPatch,
    },
    /// List bundled and installed Syntax Packs.
    PackList {
        id: u64,
    },
    /// Install or remove a bundled Syntax Pack.
    PackAct {
        id: u64,
        pack_id: String,
        action: PackAction,
    },
}

/// One localized pair of strings. `en` is always present; `id` carries the
/// Indonesian copy.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct LocalizedText {
    pub en: String,
    pub id: String,
}

/// One syntax dictionary entry as the daemon serves it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GlossaryEntry {
    /// Stable wire id from `rocky_facts::SyntaxConceptId`.
    pub concept: u8,
    /// Source pack label, `"<id>@<version>"` or `"<id>@dev"`.
    pub pack: String,
    pub title: LocalizedText,
    pub summary: LocalizedText,
    pub best_practice: LocalizedText,
    /// Optional question that asks the reader to recall what this syntax does.
    /// Omitted when the pack predates recall questions.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recall: Option<LocalizedText>,
    pub link: String,
}

/// One installed syntax dictionary pack, as Settings lists it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PackInfo {
    pub id: String,
    pub version: String,
    pub pinned: bool,
}

/// The installed syntax dictionary: pack metadata plus every served entry.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyntaxGlossary {
    pub packs: Vec<PackInfo>,
    pub entries: Vec<GlossaryEntry>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ServerMsg {
    Hello {
        daemon_version: String,
        pid: u32,
    },
    Error {
        code: String,
    },
    Snapshot {
        agents: Vec<AgentStatus>,
        aggregate: Status,
        health: Health,
        settings: Settings,
        #[serde(default)]
        repo_pending: Vec<PendingRepo>,
        #[serde(default)]
        translate: TranslateStatus,
        #[serde(default)]
        syntax: SyntaxGlossary,
        #[serde(default)]
        inbox: InboxSummary,
        #[serde(default)]
        knowledge_revision: u64,
    },
    Status {
        op: StatusOp,
        agent: AgentStatus,
    },
    Health {
        health: Health,
    },
    Settings {
        settings: Settings,
    },
    Timeline {
        id: u64,
        key: AgentKey,
        entries: Vec<TimelineEntry>,
    },
    Show,
    Quit,
    Ack {
        id: u64,
        ok: bool,
        error: Option<String>,
        #[serde(default)]
        cleanup_errors: u32,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        notes: Vec<String>,
    },
    ConsentPlan {
        id: u64,
        consent: ConsentState,
        targets: Vec<SetupTarget>,
        #[serde(default)]
        harness_off: Vec<String>,
        #[serde(default = "default_true")]
        shell_hook: bool,
        #[serde(default)]
        propose_rule_enabled: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        propose_rule_env_override: Option<bool>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        legacy_hooks: Vec<LegacyHook>,
    },
    RepoList {
        id: u64,
        repos: Vec<RepoEntry>,
    },
    RepoPending {
        repos: Vec<PendingRepo>,
    },
    Cards {
        id: u64,
        items: Vec<crate::cards::Card>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        next: Option<String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        translations: Vec<QuoteTranslation>,
    },
    Card {
        item: crate::cards::Card,
    },
    CardDetail {
        id: u64,
        card: crate::cards::Card,
        snippets: Vec<BlockSnippet>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        translations: Vec<QuoteTranslation>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        pending: Vec<String>,
    },
    QuoteTranslated {
        card_id: String,
        item: QuoteTranslation,
    },
    QuoteSettled {
        card_id: String,
        quote_key: String,
        to: QuoteLang,
    },
    /// Earlier attempts on errors joined to one change card, sent after its `CardDetail`.
    RelatedAttempts {
        card_id: String,
        rev: u32,
        items: Vec<RelatedAttempt>,
    },
    Translate {
        status: TranslateStatus,
    },
    /// The full installed dictionary after a pack install, removal, or reload.
    SyntaxGlossary {
        glossary: SyntaxGlossary,
    },
    BlockDiff {
        id: u64,
        lines: Vec<DiffLine>,
        page: u32,
        pages: u32,
        missing: bool,
    },
    /// A live syntax note for one place in a card's file.
    SyntaxNote {
        note: SyntaxNote,
    },
    /// Reply to `ClientMsg::InboxQuery` with both isolated inbox lanes.
    InboxSnapshot {
        id: u64,
        revision: u64,
        risky_changes: RiskyChangeLane,
        rule_triage: RuleTriageLane,
    },
    /// Lightweight badge count update broadcast whenever inbox state changes.
    InboxUpdated {
        summary: InboxSummary,
    },
    /// Paginated reply to `ClientMsg::KnowledgeQuery`.
    KnowledgeList {
        id: u64,
        kind: KnowledgeKind,
        items: Vec<KnowledgeItem>,
        total_estimate: u32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        next_cursor: Option<String>,
        revision: u64,
    },
    /// Reply to `ClientMsg::KnowledgeDetail`.
    KnowledgeDetail {
        id: u64,
        detail: KnowledgeDetail,
    },
    /// Broadcast whenever Knowledge state changes (e.g., via `KnowledgeAct`).
    KnowledgeUpdated {
        revision: u64,
    },
    /// Public Desk configuration (`id: Some(...)` for `ConfigGet`, `None` for broadcast after `ConfigSet`).
    ConfigState {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        id: Option<u64>,
        config: PublicDeskConfig,
    },
    /// Bundled and installed Syntax Packs (`id: Some(...)` for `PackList`, `None` for broadcast after `PackAct`).
    PackList {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        id: Option<u64>,
        packs: Vec<PackSummary>,
    },
}

/// One earlier attempt row for the desk card detail.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RelatedAttempt {
    /// UTC date of the failed run, `YYYY-MM-DD`.
    pub date: String,
    pub outcome: AttemptOutcome,
    /// Observed repo-relative edits, at most three.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<String>,
    /// Observed files not listed in `files`.
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub more: u32,
}

/// What the next run after an attempt did, as `rocky attempts` names it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AttemptOutcome {
    Passed,
    PossiblePass,
    SameFailure,
    DifferentFailure,
    NoLaterRun,
    Unknown,
}

fn is_zero_u32(n: &u32) -> bool {
    *n == 0
}

/// One line of a block's code snippet in a card detail reply.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "t", rename_all = "snake_case")]
pub enum SnippetLine {
    Context { text: String },
    Added { text: String },
    Removed { text: String },
    Fold { lines: u32 },
    More { lines: u32 },
}

/// Snippet lines attached to one block inside a card detail reply.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BlockSnippet {
    pub seq: u32,
    pub lines: Vec<SnippetLine>,
}

/// Classification of one line inside a paged block diff.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DiffLineKind {
    Context,
    Added,
    Removed,
}

/// One line inside a paged block diff.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiffLine {
    pub kind: DiffLineKind,
    pub text: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub syntax_notes: Vec<DiffSyntaxNote>,
}

/// A glossary ID and half-open UTF-8 byte ranges into this diff row.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiffSyntaxNote {
    pub concept: u8,
    pub span: [u32; 2],
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub symbol: Option<[u32; 2]>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WireError {
    TooLong,
    Version(u32),
    Malformed,
}

/// Serialize one message as a single JSON line with `"v"` first, ending in `\n`.
pub fn encode<T: Serialize>(msg: &T) -> String {
    let body = serde_json::to_string(msg).expect("pipe message serializes to JSON");
    if body == "{}" {
        return format!("{{\"v\":{PROTOCOL_VERSION}}}\n");
    }
    debug_assert!(body.starts_with('{'), "pipe messages are JSON objects");
    format!("{{\"v\":{PROTOCOL_VERSION},{}\n", &body[1..])
}

#[derive(Deserialize)]
struct VersionPeek {
    v: u32,
}

/// Decode one line: length check first, then major version, then body.
pub fn decode<T: DeserializeOwned>(line: &str) -> Result<T, WireError> {
    if line.len() > LINE_CAP {
        return Err(WireError::TooLong);
    }
    decode_unbounded(line)
}

/// Decode one line without the client-line length check, for receivers whose
/// peer lines are not subject to `LINE_CAP` (e.g. the desk reading daemon
/// snapshots).
/// The caller must enforce its own bound.
pub fn decode_unbounded<T: DeserializeOwned>(line: &str) -> Result<T, WireError> {
    let peek = serde_json::from_str::<VersionPeek>(line).map_err(|_| WireError::Malformed)?;
    if peek.v != PROTOCOL_VERSION {
        return Err(WireError::Version(peek.v));
    }
    serde_json::from_str(line).map_err(|_| WireError::Malformed)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use crate::pipe::{
        AgentKey, AgentStatus, AttemptOutcome, CaptureHealth, CaptureState, ClientMsg, CmdName,
        ConsentState, GapReason, GlossaryEntry, Health, LINE_CAP, LegacyHook, LocalizedText,
        Outcome, PackInfo, PendingRepo, RelatedAttempt, RepoDecisionState, RepoEntry, RepoInfo,
        ServerMsg, SetupAction, SetupHealth, SetupTarget, Status, StatusOp, SyntaxGlossary,
        TargetState, TimelineEntry, TimelineKind, WireError, WorktreeEntry, decode, encode,
    };
    use crate::settings::Settings;

    fn key() -> AgentKey {
        AgentKey {
            session_id: "s1".into(),
            agent_id: String::new(),
        }
    }

    fn pending_repo() -> PendingRepo {
        PendingRepo {
            key: "C:/repo".into(),
            main: "C:/repo".into(),
            name: "repo".into(),
        }
    }

    fn setup_target() -> SetupTarget {
        SetupTarget {
            harness: "codex".into(),
            kind: "mcp".into(),
            path: "C:/home/.codex/config.toml".into(),
            state: TargetState::Written,
            detail: None,
        }
    }

    #[test]
    fn encode_uses_v11() {
        let s = encode(&ClientMsg::Subscribe);
        assert_eq!(s, "{\"v\":11,\"type\":\"subscribe\"}\n");
    }
    #[test]
    fn v1_line_is_a_version_error() {
        assert!(matches!(
            decode::<ClientMsg>(r#"{"v":1,"type":"subscribe"}"#),
            Err(WireError::Version(1))
        ));
    }
    #[test]
    fn decode_rejects_other_major_before_body() {
        assert!(matches!(
            decode::<ClientMsg>(r#"{"v":12,"type":"brand_new"}"#),
            Err(WireError::Version(12))
        ));
    }
    #[test]
    fn decode_rejects_long_line() {
        let line = format!(
            r#"{{"v":11,"type":"hello","client":"{}","version":"x"}}"#,
            "a".repeat(LINE_CAP)
        );
        assert!(matches!(
            decode::<ClientMsg>(&line),
            Err(WireError::TooLong)
        ));
    }
    #[test]
    fn show_wire_shape() {
        assert_eq!(encode(&ServerMsg::Show), "{\"v\":11,\"type\":\"show\"}\n");
    }
    #[test]
    fn every_client_msg_roundtrips() {
        let msgs = [
            ClientMsg::Hello {
                client: "desk".into(),
                version: "0.1.0".into(),
            },
            ClientMsg::Subscribe,
            ClientMsg::Set {
                id: 1,
                name: "history".into(),
                value: json!(false),
            },
            ClientMsg::Timeline { id: 2, key: key() },
            ClientMsg::Cmd {
                name: crate::pipe::CmdName::Show,
                id: 4,
            },
            ClientMsg::Cmd {
                name: crate::pipe::CmdName::Quit,
                id: 5,
            },
            ClientMsg::Setup {
                id: 6,
                action: SetupAction::Plan,
            },
            ClientMsg::Setup {
                id: 7,
                action: SetupAction::Apply,
            },
            ClientMsg::Setup {
                id: 8,
                action: SetupAction::Remove,
            },
            ClientMsg::Setup {
                id: 9,
                action: SetupAction::ConsentApprove,
            },
            ClientMsg::Setup {
                id: 10,
                action: SetupAction::ConsentLater,
            },
            ClientMsg::Setup {
                id: 11,
                action: SetupAction::HarnessOn {
                    harness: "codex".into(),
                },
            },
            ClientMsg::Setup {
                id: 12,
                action: SetupAction::HarnessOff {
                    harness: "codex".into(),
                },
            },
            ClientMsg::Setup {
                id: 14,
                action: SetupAction::ProposeRule { enabled: true },
            },
            ClientMsg::Setup {
                id: 15,
                action: SetupAction::ProposeRule { enabled: false },
            },
            ClientMsg::RepoDecision {
                id: 13,
                root: "C:/repo".into(),
                allow: true,
            },
        ];
        for m in msgs {
            assert_eq!(decode::<ClientMsg>(encode(&m).trim_end()).unwrap(), m);
        }
    }
    #[test]
    fn agent_status_harness_roundtrips_and_is_optional() {
        let mut a = AgentStatus {
            key: key(),
            agent_type: None,
            status: Status::Idle,
            action: None,
            summary: None,
            description: None,
            failures: 0,
            last_event_ms: 1,
            quiet_10m: false,
            repo: RepoInfo {
                root: None,
                main_root: None,
                name: "rocky".into(),
                branch: None,
            },
            prompt: None,
            harness: Some("codex".into()),
        };
        let line = encode(&ServerMsg::Status {
            op: StatusOp::Upsert,
            agent: a.clone(),
        });
        assert!(line.contains("\"harness\":\"codex\""));
        let back = decode::<ServerMsg>(line.trim_end()).unwrap();
        assert!(
            matches!(back, ServerMsg::Status { agent, .. } if agent.harness.as_deref() == Some("codex"))
        );

        a.harness = None;
        let line = encode(&ServerMsg::Status {
            op: StatusOp::Upsert,
            agent: a,
        });
        assert!(!line.contains("harness"));
        let back = decode::<ServerMsg>(line.trim_end()).unwrap();
        assert!(matches!(back, ServerMsg::Status { agent, .. } if agent.harness.is_none()));
    }

    #[test]
    fn every_server_msg_roundtrips() {
        let agent = AgentStatus {
            key: key(),
            agent_type: Some("main".into()),
            status: Status::Working,
            action: None,
            summary: None,
            description: None,
            failures: 0,
            last_event_ms: 1,
            quiet_10m: false,
            repo: RepoInfo {
                root: None,
                main_root: None,
                name: "rocky".into(),
                branch: None,
            },
            prompt: None,
            harness: None,
        };
        let health = Health::default();
        let msgs = [
            ServerMsg::Hello {
                daemon_version: "0.0.0".into(),
                pid: 1,
            },
            ServerMsg::Error {
                code: "version".into(),
            },
            ServerMsg::Snapshot {
                agents: vec![agent.clone()],
                aggregate: Status::Working,
                health: health.clone(),
                settings: Settings::default(),
                repo_pending: Vec::new(),
                translate: crate::translate::TranslateStatus::default(),
                syntax: SyntaxGlossary::default(),
                inbox: crate::inbox::InboxSummary::default(),
                knowledge_revision: 0,
            },
            ServerMsg::Snapshot {
                agents: Vec::new(),
                aggregate: Status::Idle,
                health: Health::default(),
                settings: Settings::default(),
                repo_pending: vec![pending_repo()],
                translate: crate::translate::TranslateStatus::default(),
                syntax: SyntaxGlossary::default(),
                inbox: crate::inbox::InboxSummary {
                    revision: 4,
                    risky_count: 2,
                    triage_count: 1,
                },
                knowledge_revision: 2,
            },
            ServerMsg::ConsentPlan {
                id: 14,
                consent: ConsentState::Approved,
                targets: vec![setup_target()],
                harness_off: vec!["codex".into()],
                shell_hook: false,
                propose_rule_enabled: true,
                propose_rule_env_override: Some(false),
                legacy_hooks: vec![LegacyHook {
                    kind: "claude_code_agent_event".into(),
                    path: "C:/home/.claude/settings.json".into(),
                }],
            },
            ServerMsg::RepoPending {
                repos: vec![pending_repo()],
            },
            ServerMsg::Status {
                op: StatusOp::Upsert,
                agent,
            },
            ServerMsg::Health { health },
            ServerMsg::Settings {
                settings: Settings::default(),
            },
            ServerMsg::Timeline {
                id: 3,
                key: key(),
                entries: vec![TimelineEntry {
                    ms: 1,
                    kind: TimelineKind::Tool,
                    tool_name: Some("Bash".into()),
                    text: Some("npm test".into()),
                    outcome: Some(Outcome::Pending),
                    dur_ms: None,
                }],
            },
            ServerMsg::Show,
            ServerMsg::Quit,
            ServerMsg::Ack {
                id: 7,
                ok: true,
                error: None,
                cleanup_errors: 0,
                notes: Vec::new(),
            },
        ];
        for m in msgs {
            assert_eq!(decode::<ServerMsg>(encode(&m).trim_end()).unwrap(), m);
        }
        let legacy: ServerMsg =
            decode(r#"{"v":11,"type":"ack","id":8,"ok":true,"error":null}"#).unwrap();
        assert_eq!(
            legacy,
            ServerMsg::Ack {
                id: 8,
                ok: true,
                error: None,
                cleanup_errors: 0,
                notes: Vec::new(),
            }
        );
        let with_cleanup = ServerMsg::Ack {
            id: 9,
            ok: true,
            error: None,
            cleanup_errors: 2,
            notes: Vec::new(),
        };
        assert_eq!(
            decode::<ServerMsg>(encode(&with_cleanup).trim_end()).unwrap(),
            with_cleanup
        );
    }
    #[test]
    fn quit_messages_round_trip_at_protocol_11() {
        assert_eq!(
            encode(&ClientMsg::Cmd {
                name: CmdName::Quit,
                id: 7,
            }),
            "{\"v\":11,\"type\":\"cmd\",\"name\":\"quit\",\"id\":7}\n"
        );
        assert_eq!(
            decode::<ServerMsg>(r#"{"v":11,"type":"quit"}"#).unwrap(),
            ServerMsg::Quit
        );
    }

    #[test]
    fn prior_protocol_frames_are_rejected() {
        assert!(matches!(
            decode::<ClientMsg>(r#"{"v":2,"type":"subscribe"}"#),
            Err(WireError::Version(2))
        ));
        assert!(matches!(
            decode::<ClientMsg>(r#"{"v":3,"type":"subscribe"}"#),
            Err(WireError::Version(3))
        ));
        assert!(matches!(
            decode::<ClientMsg>(r#"{"v":4,"type":"subscribe"}"#),
            Err(WireError::Version(4))
        ));
        assert!(matches!(
            decode::<ClientMsg>(r#"{"v":6,"type":"subscribe"}"#),
            Err(WireError::Version(6))
        ));
        assert!(matches!(
            decode::<ClientMsg>(r#"{"v":8,"type":"subscribe"}"#),
            Err(WireError::Version(8))
        ));
        assert!(matches!(
            decode::<ClientMsg>(r#"{"v":9,"type":"subscribe"}"#),
            Err(WireError::Version(9))
        ));
    }

    #[test]
    fn protocol_six_syntax_note_is_a_version_error_before_shape() {
        // v7 replaced the note's `text` with `line_no`, `line`, and `notes`. An
        // old daemon's frame must stop at the version check; reaching the body
        // decoder would instead look malformed and drop the desk connection.
        let old = r#"{"v":6,"type":"syntax_note","note":{"note_id":"n1","key":{"session_id":"s1","agent_id":""},"card_id":"c1","file_rel":"src/main.rs","edit_ms":1,"emitted_ms":2,"text":"let x = 1;"}}"#;
        assert!(matches!(
            decode::<ServerMsg>(old),
            Err(WireError::Version(6))
        ));
    }

    #[test]
    fn status_wire_names() {
        assert_eq!(
            serde_json::to_string(&Status::NeedsYou).unwrap(),
            "\"needs_you\""
        );
    }

    #[test]
    fn setup_messages_round_trip_at_protocol_11() {
        let setup = ClientMsg::Setup {
            id: 4,
            action: SetupAction::HarnessOn {
                harness: "codex".into(),
            },
        };
        assert_eq!(
            encode(&setup),
            "{\"v\":11,\"type\":\"setup\",\"id\":4,\"action\":{\"name\":\"harness_on\",\"harness\":\"codex\"}}\n"
        );
        let propose_rule = ClientMsg::Setup {
            id: 6,
            action: SetupAction::ProposeRule { enabled: false },
        };
        assert_eq!(
            encode(&propose_rule),
            "{\"v\":11,\"type\":\"setup\",\"id\":6,\"action\":{\"name\":\"propose_rule\",\"enabled\":false}}\n"
        );
        let client = [
            setup,
            propose_rule,
            ClientMsg::RepoDecision {
                id: 5,
                root: "C:/repo".into(),
                allow: false,
            },
        ];
        for m in client {
            assert_eq!(decode::<ClientMsg>(encode(&m).trim_end()).unwrap(), m);
        }
        let server = [
            ServerMsg::ConsentPlan {
                id: 4,
                consent: ConsentState::Later,
                targets: vec![setup_target()],
                harness_off: Vec::new(),
                shell_hook: true,
                propose_rule_enabled: true,
                propose_rule_env_override: None,
                legacy_hooks: Vec::new(),
            },
            ServerMsg::RepoPending {
                repos: vec![pending_repo()],
            },
            ServerMsg::Snapshot {
                agents: Vec::new(),
                aggregate: Status::Idle,
                health: Health::default(),
                settings: Settings::default(),
                repo_pending: vec![pending_repo()],
                translate: crate::translate::TranslateStatus::default(),
                syntax: SyntaxGlossary::default(),
                inbox: crate::inbox::InboxSummary::default(),
                knowledge_revision: 0,
            },
        ];
        for m in server {
            assert_eq!(decode::<ServerMsg>(encode(&m).trim_end()).unwrap(), m);
        }
    }

    #[test]
    fn syntax_glossary_round_trips_and_snapshot_defaults_it() {
        let glossary = SyntaxGlossary {
            packs: vec![PackInfo {
                id: "rust".into(),
                version: "1.0.0".into(),
                pinned: true,
            }],
            entries: vec![GlossaryEntry {
                concept: 20,
                pack: "rust@1.0.0".into(),
                title: LocalizedText {
                    en: "Try operator".into(),
                    id: "Operator try".into(),
                },
                summary: LocalizedText {
                    en: "The ? operator returns early on failure.".into(),
                    id: "Operator ? keluar lebih awal saat gagal.".into(),
                },
                best_practice: LocalizedText {
                    en: "Use ? when the caller can handle the result.".into(),
                    id: "Pakai ? saat pemanggil dapat menangani hasilnya.".into(),
                },
                recall: None,
                link: "https://doc.rust-lang.org/reference/expressions/operator-expr.html".into(),
            }],
        };
        let msg = ServerMsg::SyntaxGlossary {
            glossary: glossary.clone(),
        };
        assert_eq!(decode::<ServerMsg>(encode(&msg).trim_end()).unwrap(), msg);

        let snapshot = ServerMsg::Snapshot {
            agents: Vec::new(),
            aggregate: Status::Idle,
            health: Health::default(),
            settings: Settings::default(),
            repo_pending: Vec::new(),
            translate: crate::translate::TranslateStatus::default(),
            syntax: glossary,
            inbox: crate::inbox::InboxSummary::default(),
            knowledge_revision: 0,
        };
        assert_eq!(
            decode::<ServerMsg>(encode(&snapshot).trim_end()).unwrap(),
            snapshot
        );

        // Old snapshots without syntax or inbox decode with defaults.
        let old = r#"{"v":11,"type":"snapshot","agents":[],"aggregate":"idle","health":{"spool_pending":0,"spool_dropped":0,"dropped_events":0,"bad_files":0,"late_events":0,"hook_newer_than_daemon":false},"settings":{"v":1}}"#;
        let ServerMsg::Snapshot {
            syntax,
            inbox,
            knowledge_revision,
            ..
        } = decode::<ServerMsg>(old).unwrap()
        else {
            panic!("expected Snapshot");
        };
        assert_eq!(syntax, SyntaxGlossary::default());
        assert_eq!(inbox, crate::inbox::InboxSummary::default());
        assert_eq!(knowledge_revision, 0);
    }

    #[test]
    fn recall_question_round_trips_in_glossary() {
        let entry = GlossaryEntry {
            concept: 35,
            pack: "rust@1.2.0".into(),
            title: LocalizedText {
                en: "Type path".into(),
                id: "Jalur tipe".into(),
            },
            summary: LocalizedText {
                en: "A type path names an item through its modules and types.".into(),
                id: "Jalur tipe menyebut item melalui modul dan tipenya.".into(),
            },
            best_practice: LocalizedText {
                en: "Read the path from left to right.".into(),
                id: "Baca jalur dari kiri ke kanan.".into(),
            },
            recall: Some(LocalizedText {
                en: "What does :: do in this path?".into(),
                id: "Apa fungsi :: di path ini?".into(),
            }),
            link: "https://doc.rust-lang.org/reference/paths.html".into(),
        };
        let glossary = SyntaxGlossary {
            packs: vec![PackInfo {
                id: "rust".into(),
                version: "1.2.0".into(),
                pinned: true,
            }],
            entries: vec![entry],
        };
        let msg = ServerMsg::SyntaxGlossary {
            glossary: glossary.clone(),
        };
        let encoded = encode(&msg);
        assert!(
            encoded.contains(
                r#""recall":{"en":"What does :: do in this path?","id":"Apa fungsi :: di path ini?"}"#
            ),
            "{encoded}"
        );
        assert_eq!(decode::<ServerMsg>(encoded.trim_end()).unwrap(), msg);

        // An entry served without the field decodes to None and never
        // serializes an empty `recall` object back to the desk.
        let old = json!({
            "concept": 35,
            "pack": "rust@1.0.0",
            "title": {"en": "Type path", "id": "Jalur tipe"},
            "summary": {"en": "Summary.", "id": "Ringkasan."},
            "best_practice": {"en": "Practice.", "id": "Praktik."},
            "link": "https://example.com/docs",
        });
        let decoded: GlossaryEntry = serde_json::from_value(old).unwrap();
        assert_eq!(decoded.recall, None);
        let value = serde_json::to_value(&decoded).unwrap();
        assert!(value.get("recall").is_none(), "{value}");
    }

    #[test]
    fn consent_plan_without_new_fields_decodes() {
        let old = r#"{"v":11,"type":"consent_plan","id":1,"consent":"approved","targets":[]}"#;
        let ServerMsg::ConsentPlan {
            harness_off,
            shell_hook,
            propose_rule_enabled,
            propose_rule_env_override,
            legacy_hooks,
            ..
        } = decode::<ServerMsg>(old).unwrap()
        else {
            panic!("expected a consent plan");
        };
        assert!(harness_off.is_empty());
        assert!(shell_hook);
        assert!(!propose_rule_enabled);
        assert_eq!(propose_rule_env_override, None);
        assert!(legacy_hooks.is_empty());

        let wire = encode(&ServerMsg::ConsentPlan {
            id: 2,
            consent: ConsentState::Approved,
            targets: Vec::new(),
            harness_off: Vec::new(),
            shell_hook: true,
            propose_rule_enabled: true,
            propose_rule_env_override: None,
            legacy_hooks: Vec::new(),
        });
        assert!(!wire.contains("propose_rule_env_override"), "{wire}");
        assert!(!wire.contains("legacy_hooks"), "{wire}");
    }

    #[test]
    fn repo_list_round_trip() {
        let msg = ServerMsg::RepoList {
            id: 21,
            repos: vec![RepoEntry {
                key: "k1".into(),
                main: "C:/code/alpha".into(),
                name: "alpha".into(),
                decision: RepoDecisionState::Declined,
                bytes: 4096,
                worktrees: vec![WorktreeEntry {
                    root: "C:/code/alpha-wt".into(),
                    bytes: 512,
                    exists: false,
                }],
            }],
        };
        assert_eq!(decode::<ServerMsg>(encode(&msg).trim_end()).unwrap(), msg);
        let actions = [
            SetupAction::ShellOn,
            SetupAction::ShellOff,
            SetupAction::RepoList,
            SetupAction::RepoPurge {
                root: "C:/code/alpha".into(),
            },
        ];
        for (index, action) in actions.into_iter().enumerate() {
            let m = ClientMsg::Setup {
                id: index as u64,
                action,
            };
            assert_eq!(decode::<ClientMsg>(encode(&m).trim_end()).unwrap(), m);
        }
    }

    #[test]
    fn health_without_setup_decodes_to_default() {
        let bare = r#"{"v":11,"type":"health","health":{"spool_pending":0,"spool_dropped":0,"dropped_events":0,"bad_files":0,"late_events":0,"hook_newer_than_daemon":false}}"#;
        let ServerMsg::Health { health } = decode::<ServerMsg>(bare).unwrap() else {
            panic!("expected a health frame");
        };
        assert_eq!(health.setup, SetupHealth::default());

        let with_target = r#"{"v":11,"type":"health","health":{"spool_pending":0,"spool_dropped":0,"dropped_events":0,"bad_files":0,"late_events":0,"hook_newer_than_daemon":false,"setup":{"targets":[{"harness":"codex","kind":"mcp","path":"p","state":"foreign"}]}}}"#;
        let ServerMsg::Health { health } = decode::<ServerMsg>(with_target).unwrap() else {
            panic!("expected a health frame");
        };
        let target = &health.setup.targets[0];
        assert_eq!(target.state, TargetState::Foreign);
        assert_eq!(target.fights_10m, 0);
        assert_eq!(target.last_repair_ms, None);
        assert!(!health.setup.propose_rule_enabled);
        assert_eq!(health.setup.propose_rule_env_override, None);

        let setup_wire = serde_json::to_string(&health.setup).unwrap();
        assert!(
            !setup_wire.contains("propose_rule_env_override"),
            "{setup_wire}"
        );

        let with_propose = SetupHealth {
            propose_rule_enabled: true,
            propose_rule_env_override: Some(true),
            ..SetupHealth::default()
        };
        let msg = ServerMsg::Health {
            health: Health {
                setup: with_propose,
                ..Health::default()
            },
        };
        let encoded = encode(&msg);
        assert!(
            encoded.contains(r#""propose_rule_enabled":true"#),
            "{encoded}"
        );
        assert!(
            encoded.contains(r#""propose_rule_env_override":true"#),
            "{encoded}"
        );
        assert_eq!(decode::<ServerMsg>(encoded.trim_end()).unwrap(), msg);
    }

    #[test]
    fn health_without_capture_decodes_to_empty() {
        let wire = r#"{"v":11,"type":"health","health":{"spool_pending":0,"spool_dropped":0,"dropped_events":0,"bad_files":0,"late_events":0,"hook_newer_than_daemon":false,"settings_unreadable":false,"setup":{}}}"#;
        let ServerMsg::Health { health } = decode::<ServerMsg>(wire).unwrap() else {
            panic!("expected a health frame");
        };
        assert!(health.capture.is_empty());
    }

    #[test]
    fn capture_state_is_snake_case() {
        let all = [
            (CaptureState::Starting, "starting"),
            (CaptureState::Ok, "ok"),
            (CaptureState::Partial, "partial"),
            (CaptureState::Elsewhere, "elsewhere"),
            (CaptureState::Polling, "polling"),
            (CaptureState::Failed, "failed"),
        ];
        for (state, name) in all {
            let wire = format!("\"{name}\"");
            assert_eq!(serde_json::to_string(&state).unwrap(), wire);
            assert_eq!(serde_json::from_str::<CaptureState>(&wire).unwrap(), state);
        }
    }

    #[test]
    fn capture_health_round_trips_in_a_health_frame() {
        let row = CaptureHealth {
            root: "C:/repo".into(),
            state: CaptureState::Partial,
            last_reconcile_ms: Some(42),
            error: Some("scan".into()),
        };
        let msg = ServerMsg::Health {
            health: Health {
                capture: vec![row],
                ..Health::default()
            },
        };
        assert_eq!(decode::<ServerMsg>(encode(&msg).trim_end()).unwrap(), msg);
    }

    #[test]
    fn hooks_restored_gap_reason_wire_name() {
        assert_eq!(
            serde_json::to_string(&GapReason::HooksRestored).unwrap(),
            "\"hooks_restored\""
        );
    }

    #[test]
    fn repo_info_main_root_omits_when_none_and_defaults_on_old_wire() {
        let without_main = RepoInfo {
            root: Some("C:/r".into()),
            main_root: None,
            name: "r".into(),
            branch: Some("main".into()),
        };
        let encoded = serde_json::to_string(&without_main).unwrap();
        assert!(
            !encoded.contains("main_root"),
            "unexpected field: {encoded}"
        );

        let legacy = r#"{"root":"C:/r","name":"r","branch":"main"}"#;
        let decoded: RepoInfo = serde_json::from_str(legacy).unwrap();
        assert_eq!(decoded, without_main);

        let with_main = RepoInfo {
            root: Some("C:/wt".into()),
            main_root: Some("C:/r".into()),
            name: "wt".into(),
            branch: Some("feat".into()),
        };
        let encoded_with = serde_json::to_string(&with_main).unwrap();
        assert!(encoded_with.contains("\"main_root\":\"C:/r\""));
        assert_eq!(
            serde_json::from_str::<RepoInfo>(&encoded_with).unwrap(),
            with_main
        );
    }

    #[test]
    fn card_protocol_messages_round_trip() {
        use crate::cards::{CARD_VERSION, Card, CardStatus, Coverage, CoverageState, Importance};
        use crate::pipe::{BlockSnippet, DiffLine, DiffLineKind, SnippetLine};

        let sample_card = Card {
            v: CARD_VERSION,
            card_id: "c1".into(),
            rev: 1,
            repo_id: "r1".into(),
            root: String::new(),
            main_root: None,
            branch: Some("main".into()),
            session_id: "s1".into(),
            agent_id: "a1".into(),
            agent_type: "claude".into(),
            parent_card_id: None,
            started_ms: 1_000,
            ended_ms: Some(2_000),
            status: CardStatus::Done,
            prompt: "fix bug".into(),
            prompt_truncated: false,
            importance: Importance::Medium,
            blocks: Vec::new(),
            more_count: 0,
            flow: Vec::new(),
            flow_more: 0,
            outside_count: 0,
            reads: Vec::new(),
            reads_more: 0,
            sequence: None,
            cwd: None,
            coverage: Coverage {
                state: CoverageState::Full,
                reasons: Vec::new(),
            },
        };

        let client_msgs = [
            ClientMsg::Cards {
                id: 10,
                query: Some("auth".into()),
                before: Some("2000:c1".into()),
                limit: 20,
                translate_to: None,
            },
            ClientMsg::Cards {
                id: 11,
                query: None,
                before: None,
                limit: 10,
                translate_to: None,
            },
            ClientMsg::CardDetail {
                id: 12,
                card_id: "c1".into(),
                translate_to: None,
            },
            ClientMsg::BlockDiff {
                id: 13,
                card_id: "c1".into(),
                seq: 1,
                page: 0,
            },
        ];
        for msg in &client_msgs {
            let wire = encode(msg);
            assert!(wire.starts_with("{\"v\":11,"), "bad wire: {wire}");
            let back: ClientMsg = decode(&wire).unwrap();
            assert_eq!(&back, msg);
        }

        let server_msgs = [
            ServerMsg::Cards {
                id: 10,
                items: vec![sample_card.clone()],
                next: Some("2000:c1".into()),
                translations: Vec::new(),
            },
            ServerMsg::Cards {
                id: 11,
                items: Vec::new(),
                next: None,
                translations: Vec::new(),
            },
            ServerMsg::Card {
                item: sample_card.clone(),
            },
            ServerMsg::CardDetail {
                id: 12,
                card: sample_card,
                snippets: vec![BlockSnippet {
                    seq: 1,
                    lines: vec![
                        SnippetLine::Context {
                            text: "fn f() {".into(),
                        },
                        SnippetLine::Removed {
                            text: "  old();".into(),
                        },
                        SnippetLine::Added {
                            text: "  new();".into(),
                        },
                        SnippetLine::Fold { lines: 3 },
                        SnippetLine::More { lines: 5 },
                    ],
                }],
                translations: Vec::new(),
                pending: Vec::new(),
            },
            ServerMsg::BlockDiff {
                id: 13,
                lines: vec![
                    DiffLine {
                        syntax_notes: Vec::new(),
                        kind: DiffLineKind::Context,
                        text: "fn f() {".into(),
                    },
                    DiffLine {
                        syntax_notes: Vec::new(),
                        kind: DiffLineKind::Removed,
                        text: "  old();".into(),
                    },
                    DiffLine {
                        syntax_notes: Vec::new(),
                        kind: DiffLineKind::Added,
                        text: "  new();".into(),
                    },
                ],
                page: 0,
                pages: 1,
                missing: false,
            },
            ServerMsg::BlockDiff {
                id: 14,
                lines: Vec::new(),
                page: 0,
                pages: 0,
                missing: true,
            },
        ];
        for msg in &server_msgs {
            let wire = encode(msg);
            assert!(wire.starts_with("{\"v\":11,"), "bad wire: {wire}");
            let back: ServerMsg = decode(&wire).unwrap();
            assert_eq!(&back, msg);
        }
    }

    #[test]
    fn block_diff_syntax_notes_are_compatible_with_legacy_rows() {
        use super::{DiffLine, DiffLineKind, DiffSyntaxNote};

        #[derive(serde::Deserialize)]
        struct LegacyLine {
            kind: DiffLineKind,
            text: String,
        }

        let legacy = r#"{"kind":"added","text":"matcher?: unknown;"}"#;
        let mut line: DiffLine = serde_json::from_str(legacy).unwrap();
        assert!(line.syntax_notes.is_empty());
        assert_eq!(serde_json::to_string(&line).unwrap(), legacy);
        line.syntax_notes.push(DiffSyntaxNote {
            concept: 0,
            span: [7, 8],
            symbol: Some([0, 7]),
        });
        let wire = serde_json::to_string(&line).unwrap();
        let old_peer: LegacyLine = serde_json::from_str(&wire).unwrap();
        assert_eq!(old_peer.kind, line.kind);
        assert_eq!(old_peer.text, line.text);
        assert_eq!(serde_json::from_str::<DiffLine>(&wire).unwrap(), line);
    }

    #[test]
    fn related_attempts_round_trips_and_omits_empty_files() {
        let msg = ServerMsg::RelatedAttempts {
            card_id: "c1".to_string(),
            rev: 3,
            items: vec![
                RelatedAttempt {
                    date: "2026-11-12".to_string(),
                    outcome: AttemptOutcome::SameFailure,
                    files: vec!["src/auth.ts".to_string()],
                    more: 2,
                },
                RelatedAttempt {
                    date: "2026-11-13".to_string(),
                    outcome: AttemptOutcome::NoLaterRun,
                    files: Vec::new(),
                    more: 0,
                },
            ],
        };
        let line = encode(&msg);
        assert!(line.starts_with("{\"v\":11,\"type\":\"related_attempts\""));
        assert!(!line.contains("\"files\":[]"));
        assert!(!line.contains("\"more\":0"));
        assert_eq!(decode::<ServerMsg>(line.trim_end()).unwrap(), msg);
    }

    #[test]
    fn attempt_outcome_uses_cli_snake_case_names() {
        for (o, s) in [
            (AttemptOutcome::Passed, "passed"),
            (AttemptOutcome::PossiblePass, "possible_pass"),
            (AttemptOutcome::SameFailure, "same_failure"),
            (AttemptOutcome::DifferentFailure, "different_failure"),
            (AttemptOutcome::NoLaterRun, "no_later_run"),
            (AttemptOutcome::Unknown, "unknown"),
        ] {
            assert_eq!(serde_json::to_string(&o).unwrap(), format!("\"{s}\""));
        }
    }

    #[test]
    fn protocol_five_lines_are_a_version_mismatch() {
        assert!(matches!(
            decode::<ServerMsg>(r#"{"v":5,"type":"quit"}"#),
            Err(WireError::Version(5))
        ));
    }

    #[test]
    fn agent_status_prompt_round_trips_and_omits_when_none() {
        use crate::pipe::PromptText;

        let legacy = r#"{"v":11,"type":"status","op":"upsert","agent":{"key":{"session_id":"s1","agent_id":""},"agent_type":null,"status":"working","action":null,"summary":null,"failures":0,"last_event_ms":10,"quiet_10m":false,"repo":{"root":null,"name":"rocky","branch":null}}}"#;
        let ServerMsg::Status { agent: decoded, .. } = decode::<ServerMsg>(legacy).unwrap() else {
            panic!("expected status frame");
        };
        assert_eq!(decoded.prompt, None);

        let encoded_none = encode(&ServerMsg::Status {
            op: StatusOp::Upsert,
            agent: decoded.clone(),
        });
        assert!(
            !encoded_none.contains("\"prompt\""),
            "unexpected prompt key: {encoded_none}"
        );

        for truncated in [false, true] {
            let mut with_prompt = decoded.clone();
            with_prompt.prompt = Some(PromptText {
                text: "fix the cart".into(),
                truncated,
            });
            let msg = ServerMsg::Status {
                op: StatusOp::Upsert,
                agent: with_prompt,
            };
            let wire = encode(&msg);
            assert!(wire.contains("\"prompt\""), "missing prompt: {wire}");
            assert_eq!(decode::<ServerMsg>(wire.trim_end()).unwrap(), msg);
        }
    }

    #[test]
    fn timeline_entry_dur_ms_round_trips_and_omits_when_none() {
        let legacy = r#"{"v":11,"type":"timeline","id":1,"key":{"session_id":"s1","agent_id":""},"entries":[{"ms":100,"kind":"tool","tool_name":"Read","text":"a.rs","outcome":"ok"}]}"#;
        let ServerMsg::Timeline { entries, .. } = decode::<ServerMsg>(legacy).unwrap() else {
            panic!("expected timeline frame");
        };
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].dur_ms, None);

        let encoded_none = encode(&ServerMsg::Timeline {
            id: 1,
            key: key(),
            entries: entries.clone(),
        });
        assert!(
            !encoded_none.contains("\"dur_ms\""),
            "unexpected dur_ms key: {encoded_none}"
        );

        for dur in [0, 1234] {
            let mut entry_with_dur = entries[0].clone();
            entry_with_dur.dur_ms = Some(dur);
            let msg = ServerMsg::Timeline {
                id: 1,
                key: key(),
                entries: vec![entry_with_dur],
            };
            let wire = encode(&msg);
            assert!(wire.contains("\"dur_ms\""), "missing dur_ms: {wire}");
            assert_eq!(decode::<ServerMsg>(wire.trim_end()).unwrap(), msg);
        }
    }

    #[test]
    fn translate_protocol_messages_round_trip_and_compat() {
        use crate::cards::{CARD_VERSION, Card, CardStatus, Coverage, CoverageState, Importance};
        use crate::translate::{
            InstallProgress, QuoteLang, QuoteTranslation, TranslateFailure, TranslatePair,
            TranslateStatus,
        };

        let sample_card = Card {
            v: CARD_VERSION,
            card_id: "c1".into(),
            rev: 1,
            repo_id: "r1".into(),
            root: String::new(),
            main_root: None,
            branch: Some("main".into()),
            session_id: "s1".into(),
            agent_id: "a1".into(),
            agent_type: "claude".into(),
            parent_card_id: None,
            started_ms: 1_000,
            ended_ms: Some(2_000),
            status: CardStatus::Done,
            prompt: "fix bug".into(),
            prompt_truncated: false,
            importance: Importance::Medium,
            blocks: Vec::new(),
            more_count: 0,
            flow: Vec::new(),
            flow_more: 0,
            outside_count: 0,
            reads: Vec::new(),
            reads_more: 0,
            sequence: None,
            cwd: None,
            coverage: Coverage {
                state: CoverageState::Full,
                reasons: Vec::new(),
            },
        };

        // Old ClientMsg::Cards without translate_to parses with None.
        let old_cards_req = r#"{"v":11,"type":"cards","id":5,"limit":20}"#;
        assert_eq!(
            decode::<ClientMsg>(old_cards_req).unwrap(),
            ClientMsg::Cards {
                id: 5,
                query: None,
                before: None,
                limit: 20,
                translate_to: None,
            }
        );

        let encoded_cards_none = encode(&ClientMsg::Cards {
            id: 5,
            query: None,
            before: None,
            limit: 20,
            translate_to: None,
        });
        assert!(
            !encoded_cards_none.contains("translate_to"),
            "unexpected translate_to key: {encoded_cards_none}"
        );

        // Old ClientMsg::CardDetail without translate_to parses with None.
        let old_req = r#"{"v":11,"type":"card_detail","id":1,"card_id":"c1"}"#;
        assert_eq!(
            decode::<ClientMsg>(old_req).unwrap(),
            ClientMsg::CardDetail {
                id: 1,
                card_id: "c1".into(),
                translate_to: None,
            }
        );

        // CardDetail request with translate_to: None omits the key.
        let encoded_none = encode(&ClientMsg::CardDetail {
            id: 1,
            card_id: "c1".into(),
            translate_to: None,
        });
        assert!(
            !encoded_none.contains("translate_to"),
            "unexpected translate_to key: {encoded_none}"
        );

        // Round-trip new and updated ClientMsg variants.
        let client_msgs = [
            ClientMsg::Cards {
                id: 5,
                query: None,
                before: None,
                limit: 20,
                translate_to: Some(QuoteLang::En),
            },
            ClientMsg::CardDetail {
                id: 2,
                card_id: "c1".into(),
                translate_to: Some(QuoteLang::En),
            },
            ClientMsg::TranslateInstall {
                id: 3,
                pair: TranslatePair::IdEn,
            },
            ClientMsg::TranslateRemove { id: 4 },
        ];
        for msg in &client_msgs {
            let wire = encode(msg);
            assert_eq!(&decode::<ClientMsg>(wire.trim_end()).unwrap(), msg);
        }

        // Old ServerMsg::Cards without translations parses with empty Vec.
        let old_cards = r#"{"v":11,"type":"cards","id":10,"items":[]}"#;
        assert_eq!(
            decode::<ServerMsg>(old_cards).unwrap(),
            ServerMsg::Cards {
                id: 10,
                items: Vec::new(),
                next: None,
                translations: Vec::new(),
            }
        );

        let encoded_empty_cards = encode(&ServerMsg::Cards {
            id: 10,
            items: Vec::new(),
            next: None,
            translations: Vec::new(),
        });
        assert!(
            !encoded_empty_cards.contains("\"translations\""),
            "unexpected translations key: {encoded_empty_cards}"
        );

        // Old ServerMsg::CardDetail without translations or pending parses with empty Vecs.
        let card_json = serde_json::to_string(&sample_card).unwrap();
        let old_detail =
            format!(r#"{{"v":11,"type":"card_detail","id":12,"card":{card_json},"snippets":[]}}"#);
        assert_eq!(
            decode::<ServerMsg>(&old_detail).unwrap(),
            ServerMsg::CardDetail {
                id: 12,
                card: sample_card.clone(),
                snippets: Vec::new(),
                translations: Vec::new(),
                pending: Vec::new(),
            }
        );

        let encoded_empty_detail = encode(&ServerMsg::CardDetail {
            id: 12,
            card: sample_card.clone(),
            snippets: Vec::new(),
            translations: Vec::new(),
            pending: Vec::new(),
        });
        assert!(
            !encoded_empty_detail.contains("\"pending\""),
            "unexpected pending key: {encoded_empty_detail}"
        );

        // Old ServerMsg::Snapshot without translate, syntax, or inbox parses with defaults.
        let old_snap = r#"{"v":11,"type":"snapshot","agents":[],"aggregate":"idle","health":{"spool_pending":0,"spool_dropped":0,"dropped_events":0,"bad_files":0,"late_events":0,"hook_newer_than_daemon":false},"settings":{"v":1}}"#;
        let ServerMsg::Snapshot {
            translate,
            syntax,
            inbox,
            knowledge_revision,
            ..
        } = decode::<ServerMsg>(old_snap).unwrap()
        else {
            panic!("expected Snapshot");
        };
        assert_eq!(translate, TranslateStatus::default());
        assert_eq!(syntax, SyntaxGlossary::default());
        assert_eq!(inbox, crate::inbox::InboxSummary::default());
        assert_eq!(knowledge_revision, 0);

        // Round-trip new and updated ServerMsg variants.
        let qt = QuoteTranslation {
            quote_key: "deadbeef".into(),
            from: QuoteLang::Id,
            text: "hello".into(),
        };
        let status = TranslateStatus {
            ready: vec![TranslatePair::IdEn],
            installing: Some(InstallProgress {
                pair: TranslatePair::EnId,
                done_bytes: 100,
                total_bytes: 200,
            }),
            failed: Some(TranslateFailure::Checksum),
        };
        let server_msgs = [
            ServerMsg::Cards {
                id: 10,
                items: vec![sample_card.clone()],
                next: None,
                translations: vec![qt.clone()],
            },
            ServerMsg::CardDetail {
                id: 12,
                card: sample_card,
                snippets: Vec::new(),
                translations: vec![qt.clone()],
                pending: vec!["cafebabe".into()],
            },
            ServerMsg::QuoteTranslated {
                card_id: "c1".into(),
                item: qt,
            },
            ServerMsg::QuoteSettled {
                card_id: "c1".into(),
                quote_key: "cafebabe".into(),
                to: QuoteLang::Id,
            },
            ServerMsg::Translate {
                status: status.clone(),
            },
            ServerMsg::Snapshot {
                agents: Vec::new(),
                aggregate: Status::Idle,
                health: Health::default(),
                settings: Settings::default(),
                repo_pending: Vec::new(),
                translate: status,
                syntax: SyntaxGlossary::default(),
                inbox: crate::inbox::InboxSummary::default(),
                knowledge_revision: 0,
            },
        ];
        for msg in &server_msgs {
            let wire = encode(msg);
            assert_eq!(&decode::<ServerMsg>(wire.trim_end()).unwrap(), msg);
        }

        // QuoteSettled requires `to` (no serde default).
        assert!(matches!(
            decode::<ServerMsg>(
                r#"{"v":11,"type":"quote_settled","card_id":"c1","quote_key":"cafebabe"}"#
            ),
            Err(WireError::Malformed)
        ));
    }

    #[test]
    fn inbox_protocol_v10_messages_round_trip() {
        use crate::inbox::{
            INBOX_RISKY_CAP, INBOX_TRIAGE_CAP, InboxAction, InboxLane, InboxSummary,
            RiskyChangeItem, RiskyChangeLane, RiskySeverity, RuleTriageItem, RuleTriageKind,
            RuleTriageLane,
        };

        let client_msgs = [
            ClientMsg::InboxQuery {
                id: 30,
                repo_key: None,
                include_snoozed: false,
            },
            ClientMsg::InboxQuery {
                id: 31,
                repo_key: Some("c:/work/rocky".into()),
                include_snoozed: true,
            },
            ClientMsg::InboxAct {
                id: 32,
                item_id: "risky:c1".into(),
                lane: InboxLane::RiskyChange,
                action: InboxAction::Snooze,
                snooze_ms: Some(14_400_000),
                reason: None,
                repo_key: Some("c:/work/rocky".into()),
            },
            ClientMsg::InboxBatchAct {
                id: 33,
                item_ids: vec!["triage:r1".into(), "triage:r2".into()],
                action: InboxAction::Retire,
                reason: Some("No longer applies.".into()),
                repo_key: Some("c:/work/rocky".into()),
            },
        ];
        for msg in &client_msgs {
            let wire = encode(msg);
            assert!(wire.starts_with("{\"v\":11,"), "bad wire: {wire}");
            assert_eq!(&decode::<ClientMsg>(wire.trim_end()).unwrap(), msg);
        }

        let minimal_query = r#"{"v":11,"type":"inbox_query","id":40}"#;
        assert_eq!(
            decode::<ClientMsg>(minimal_query).unwrap(),
            ClientMsg::InboxQuery {
                id: 40,
                repo_key: None,
                include_snoozed: false,
            }
        );

        let server_msgs = [
            ServerMsg::InboxSnapshot {
                id: 30,
                revision: 7,
                risky_changes: RiskyChangeLane {
                    cap: INBOX_RISKY_CAP,
                    items: vec![RiskyChangeItem {
                        id: "risky:c1".into(),
                        repo_key: "c:/work/rocky".into(),
                        repo_name: "rocky".into(),
                        session_id: "s1".into(),
                        card_id: "c1".into(),
                        title: "Remove fallback catch".into(),
                        reason_code: "error_handling_removed".into(),
                        reason_summary: "Removed error handling in src/auth.rs.".into(),
                        severity: RiskySeverity::High,
                        affected_paths: vec!["src/auth.rs".into()],
                        created_ms: 1_700_000_000_000,
                        snoozed_until_ms: None,
                        available_actions: vec![
                            InboxAction::Acknowledge,
                            InboxAction::Snooze,
                            InboxAction::NotUseful,
                        ],
                    }],
                    overflow_count: 1,
                    snoozed_count: 2,
                },
                rule_triage: RuleTriageLane {
                    cap: INBOX_TRIAGE_CAP,
                    items: vec![RuleTriageItem {
                        id: "triage:rat-1".into(),
                        rule_id: "rat-1".into(),
                        repo_key: "c:/work/rocky".into(),
                        repo_name: "rocky".into(),
                        kind: RuleTriageKind::Proposal,
                        tier: "test-anchored".into(),
                        anchor_status: "fresh".into(),
                        statement: "Keep cache threshold aligned with cacheMaxEntries.".into(),
                        files: vec!["src/cache.ts".into()],
                        created_ms: 1_700_000_000_500,
                        snoozed_until_ms: Some(1_700_014_400_500),
                        available_actions: vec![
                            InboxAction::Accept,
                            InboxAction::Promote,
                            InboxAction::Retire,
                            InboxAction::Snooze,
                            InboxAction::NotUseful,
                        ],
                    }],
                    overflow_count: 0,
                    snoozed_count: 1,
                    batchable: true,
                },
            },
            ServerMsg::InboxUpdated {
                summary: InboxSummary {
                    revision: 8,
                    risky_count: 4,
                    triage_count: 2,
                },
            },
        ];
        for msg in &server_msgs {
            let wire = encode(msg);
            assert!(wire.starts_with("{\"v\":11,"), "bad wire: {wire}");
            assert_eq!(&decode::<ServerMsg>(wire.trim_end()).unwrap(), msg);
        }
    }

    #[test]
    fn protocol_v11_knowledge_config_pack_round_trips() {
        use crate::config::{ConfigPatch, PackAction, PackSummary, PublicDeskConfig};
        use crate::knowledge::{
            KnowledgeAction, KnowledgeCitation, KnowledgeDetail, KnowledgeItem, KnowledgeKind,
            KnowledgeStatusFilter,
        };

        let client_msgs = [
            ClientMsg::KnowledgeQuery {
                id: 101,
                repo_key: Some("c:/work/rocky".into()),
                kind: KnowledgeKind::Rules,
                status: KnowledgeStatusFilter::NeedsReview,
                search: Some("cache".into()),
                cursor: Some("30".into()),
                limit: 30,
            },
            ClientMsg::KnowledgeDetail {
                id: 102,
                kind: KnowledgeKind::Invariants,
                item_id: "inv-1".into(),
                repo_key: None,
            },
            ClientMsg::KnowledgeAct {
                id: 103,
                item_id: "rat-1".into(),
                action: KnowledgeAction::Promote,
                reason: Some("Verified across modules.".into()),
                repo_key: Some("c:/work/rocky".into()),
            },
            ClientMsg::ConfigGet { id: 104 },
            ClientMsg::ConfigSet {
                id: 105,
                patch: ConfigPatch {
                    ai_enabled: Some(true),
                    ai_model: Some("qwen3:0.6b".into()),
                    ai_exposure: Some("sanitized".into()),
                    decision_engine: Some("jev".into()),
                    jev_provider: Some("openrouter".into()),
                    watch_notify: Some(false),
                    check_registry: Some(true),
                    byok_provider: Some("openai".into()),
                    byok_endpoint: Some("https://api.openai.com/v1".into()),
                    byok_model: Some("gpt-4o-mini".into()),
                    set_byok_key: Some("sk-secret-1".into()),
                    clear_byok_key: false,
                    set_jev_key: None,
                    clear_jev_key: true,
                    set_openrouter_key: Some("or-secret-2".into()),
                    clear_openrouter_key: false,
                },
            },
            ClientMsg::PackList { id: 106 },
            ClientMsg::PackAct {
                id: 107,
                pack_id: "rust".into(),
                action: PackAction::Add,
            },
        ];

        for msg in &client_msgs {
            let wire = encode(msg);
            assert!(wire.starts_with("{\"v\":11,"), "bad wire: {wire}");
            assert_eq!(&decode::<ClientMsg>(wire.trim_end()).unwrap(), msg);
        }

        let public_cfg = PublicDeskConfig {
            ai_enabled: true,
            ai_provider: "ollama".into(),
            ai_model: "qwen3:0.6b".into(),
            ai_exposure: "sanitized".into(),
            decision_engine: "jev".into(),
            jev_provider: Some("openrouter".into()),
            watch_notify: true,
            check_registry: false,
            byok_provider: "openrouter".into(),
            byok_endpoint: String::new(),
            byok_model: "anthropic/claude-sonnet".into(),
            has_byok_key: true,
            has_jev_key: false,
            has_openrouter_key: true,
            jev_key_env_override: false,
            openrouter_key_env_override: true,
        };

        let server_msgs = [
            ServerMsg::KnowledgeList {
                id: 101,
                kind: KnowledgeKind::Rules,
                items: vec![KnowledgeItem {
                    id: "rat-1".into(),
                    kind: KnowledgeKind::Rules,
                    repo_key: "c:/work/rocky".into(),
                    repo_name: "rocky".into(),
                    title: "Keep cache threshold synced".into(),
                    excerpt: "Always keep cache threshold aligned with max entries.".into(),
                    status: "needs_review".into(),
                    tier: Some("proposal".into()),
                    files: vec!["src/cache.ts".into()],
                    created_ms: 1_700_000_000_000,
                    updated_ms: Some(1_700_000_100_000),
                    attempt_meta: None,
                }],
                total_estimate: 12,
                next_cursor: Some("30".into()),
                revision: 5,
            },
            ServerMsg::KnowledgeDetail {
                id: 102,
                detail: KnowledgeDetail {
                    id: "rat-1".into(),
                    kind: KnowledgeKind::Rules,
                    repo_key: "c:/work/rocky".into(),
                    repo_name: "rocky".into(),
                    title: "Keep cache threshold synced".into(),
                    body: "Full statement".into(),
                    status: "active".into(),
                    tier: Some("T1".into()),
                    anchor_status: Some("fresh".into()),
                    files: vec!["src/cache.ts".into()],
                    symbols: vec!["CacheStore".into()],
                    citations: vec![KnowledgeCitation {
                        file: "src/cache.ts".into(),
                        line: Some(42),
                        quote: "const MAX_CACHE = 64;".into(),
                    }],
                    allowed_actions: vec![KnowledgeAction::Promote, KnowledgeAction::Retire],
                    created_ms: 1_700_000_000_000,
                    updated_ms: None,
                    attempt_group: None,
                },
            },
            ServerMsg::KnowledgeUpdated { revision: 6 },
            ServerMsg::ConfigState {
                id: Some(104),
                config: public_cfg.clone(),
            },
            ServerMsg::ConfigState {
                id: None,
                config: public_cfg,
            },
            ServerMsg::PackList {
                id: Some(106),
                packs: vec![PackSummary {
                    id: "rust".into(),
                    name: "Rust".into(),
                    version: "1.2.0".into(),
                    language: "rust".into(),
                    concept_count: 35,
                    installed: true,
                    installed_version: Some("1.2.0".into()),
                }],
            },
            ServerMsg::PackList {
                id: None,
                packs: Vec::new(),
            },
        ];

        for msg in &server_msgs {
            let wire = encode(msg);
            assert!(wire.starts_with("{\"v\":11,"), "bad wire: {wire}");
            assert_eq!(&decode::<ServerMsg>(wire.trim_end()).unwrap(), msg);
        }
    }
}
