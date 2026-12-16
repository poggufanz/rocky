//! Pure view-model and protocol v10 state controller for the two-lane desktop Inbox.
//!
//! Keeps Lane 1 (`risky_changes`, cap 3) and Lane 2 (`rule_triage`, cap 2) isolated,
//! tracks in-flight `InboxQuery` / `InboxAct` / `InboxBatchAct` requests with timeout and
//! retry recovery, and decides dock visibility, collapse state, and responsive layout.

use std::collections::{BTreeMap, BTreeSet};

use rocky_proto::inbox::{
    INBOX_BATCH_MAX, InboxAction, InboxLane, InboxSummary, RiskyChangeItem, RiskyChangeLane,
    RuleTriageItem, RuleTriageLane,
};
use rocky_proto::pipe::{ClientMsg, ServerMsg};

use crate::ui::subbar::ACTIVITY_CONTROLS_MIN_W;

/// ISA-18.2 time-limited snooze preset: 4 hours.
pub const SNOOZE_4H_MS: u64 = 14_400_000;

/// ISA-18.2 time-limited snooze preset: 24 hours.
pub const SNOOZE_24H_MS: u64 = 86_400_000;

/// Minimum Activity canvas width for placing Lane 1 and Lane 2 side-by-side.
pub const INBOX_TWO_COL_MIN_W: f32 = ACTIVITY_CONTROLS_MIN_W;

/// Timeout before an unanswered inbox query or action surfaces a recovery error.
pub const INBOX_REQUEST_TIMEOUT_MS: u64 = 25_000;

/// Responsive layout mode for the two-lane Cockpit Dock.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InboxDockLayout {
    TwoColumn,
    Stacked,
}

/// Chooses side-by-side 2-column layout at `>= 760px` canvas width and vertical stacking below.
pub fn inbox_dock_layout(canvas_width: f32) -> InboxDockLayout {
    if canvas_width.is_finite() && canvas_width >= INBOX_TWO_COL_MIN_W {
        InboxDockLayout::TwoColumn
    } else {
        InboxDockLayout::Stacked
    }
}

/// Which Inbox item is currently opened in the Right Inspector.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InboxSelectedItem {
    RiskyChange { item_id: String, card_id: String },
    RuleTriage { item_id: String },
}

/// Pending inline confirmation for retiring one or multiple Lane 2 rules (at most one active).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InboxRetireConfirm {
    Single {
        item_id: String,
        repo_key: Option<String>,
    },
    Batch,
}

/// UI actions emitted by the Inbox Cockpit Dock and Right Inspector.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InboxUiAction {
    ToggleCollapsed,
    ToggleIncludeSnoozed,
    Refresh,
    ExitFocusMode,
    SelectRisky {
        item_id: String,
        card_id: String,
    },
    SelectTriage {
        item_id: String,
    },
    ActSingle {
        item_id: String,
        lane: InboxLane,
        action: InboxAction,
        snooze_ms: Option<u64>,
        repo_key: Option<String>,
    },
    RetireSingleAsk {
        item_id: String,
        repo_key: Option<String>,
    },
    RetireSingleConfirm {
        item_id: String,
    },
    ToggleBatchSelect(String),
    SelectAllTriage,
    ClearBatchSelection,
    BatchAct {
        action: InboxAction,
    },
    RetireBatchAsk,
    RetireBatchConfirm,
    RetireCancel,
    RetryLast,
    DismissError,
}

/// Recoverable inbox request error surfaced in the dock and inspector.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InboxError {
    Failed { message: String, notes: Vec<String> },
    QueryTimedOut,
    ActionTimedOut,
    NotConnected,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum RetryAction {
    Query,
    Single {
        item_id: String,
        lane: InboxLane,
        action: InboxAction,
        snooze_ms: Option<u64>,
        repo_key: Option<String>,
    },
    Batch {
        item_ids: Vec<String>,
        action: InboxAction,
        repo_key: Option<String>,
    },
}

#[derive(Debug, Clone)]
struct PendingQuery {
    id: u64,
    started_ms: u64,
}

#[derive(Debug, Clone)]
struct PendingAction {
    started_ms: u64,
    item_ids: Vec<String>,
    is_batch: bool,
    retry: RetryAction,
}

/// Side effects requested by [`InboxModel::on_server_msg`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct InboxMsgEffect {
    pub changed: bool,
    pub need_query: bool,
    pub triage_selection_lost: bool,
}

/// Client-side state for the Protocol v10 two-lane Inbox attention router.
#[derive(Debug, Default)]
pub struct InboxModel {
    summary: InboxSummary,
    snapshot_revision: Option<u64>,
    risky_changes: RiskyChangeLane,
    rule_triage: RuleTriageLane,
    repo_key: Option<String>,
    collapsed: bool,
    focus_mode: bool,
    include_snoozed: bool,
    pending_query: Option<PendingQuery>,
    pending_actions: BTreeMap<u64, PendingAction>,
    batch_selected: BTreeSet<String>,
    selected: Option<InboxSelectedItem>,
    pending_retire: Option<InboxRetireConfirm>,
    error: Option<InboxError>,
    last_failed: Option<RetryAction>,
    revision: u64,
}

impl InboxModel {
    pub fn new() -> Self {
        Self::default()
    }

    fn bump(&mut self) {
        self.revision = self.revision.wrapping_add(1);
    }

    pub fn revision(&self) -> u64 {
        self.revision
    }

    pub fn summary(&self) -> &InboxSummary {
        &self.summary
    }

    /// Global active attention count used by the rail badge and sidebar shortcut.
    pub fn global_attention_count(&self) -> u32 {
        self.summary
            .risky_count
            .saturating_add(self.summary.triage_count)
    }

    pub fn snapshot_revision(&self) -> Option<u64> {
        self.snapshot_revision
    }

    pub fn risky_lane(&self) -> &RiskyChangeLane {
        &self.risky_changes
    }

    pub fn triage_lane(&self) -> &RuleTriageLane {
        &self.rule_triage
    }

    pub fn repo_key(&self) -> Option<&str> {
        self.repo_key.as_deref()
    }

    pub fn collapsed(&self) -> bool {
        self.collapsed
    }

    pub fn focus_mode(&self) -> bool {
        self.focus_mode
    }

    pub fn include_snoozed(&self) -> bool {
        self.include_snoozed
    }

    pub fn is_loading(&self) -> bool {
        self.pending_query.is_some()
    }

    pub fn is_item_busy(&self, item_id: &str) -> bool {
        self.pending_actions
            .values()
            .any(|act| act.item_ids.iter().any(|id| id == item_id))
    }

    pub fn is_batch_busy(&self) -> bool {
        self.pending_actions.values().any(|act| act.is_batch)
    }

    pub fn error(&self) -> Option<&InboxError> {
        self.error.as_ref()
    }

    pub fn can_retry(&self) -> bool {
        self.last_failed.is_some()
    }

    pub fn batch_selected(&self) -> &BTreeSet<String> {
        &self.batch_selected
    }

    pub fn is_batch_selected(&self, item_id: &str) -> bool {
        self.batch_selected.contains(item_id)
    }

    pub fn selected(&self) -> Option<&InboxSelectedItem> {
        self.selected.as_ref()
    }

    pub fn pending_retire(&self) -> Option<&InboxRetireConfirm> {
        self.pending_retire.as_ref()
    }

    pub fn is_single_retire_pending(&self, item_id: &str) -> bool {
        matches!(
            self.pending_retire,
            Some(InboxRetireConfirm::Single { item_id: ref id, .. }) if id == item_id
        )
    }

    pub fn is_batch_retire_pending(&self) -> bool {
        self.pending_retire == Some(InboxRetireConfirm::Batch)
    }

    pub fn ask_retire_single(&mut self, item_id: String, repo_key: Option<String>) {
        self.pending_retire = Some(InboxRetireConfirm::Single { item_id, repo_key });
        self.bump();
    }

    pub fn ask_retire_batch(&mut self) {
        if self.batch_eligible_ids(InboxAction::Retire).is_empty() {
            return;
        }
        self.pending_retire = Some(InboxRetireConfirm::Batch);
        self.bump();
    }

    pub fn cancel_retire(&mut self) -> bool {
        if self.pending_retire.take().is_some() {
            self.bump();
            true
        } else {
            false
        }
    }

    /// Second step for retiring one rule. Dispatches only if `item_id` was asked first.
    pub fn confirm_retire_single(
        &mut self,
        id: u64,
        item_id: &str,
        now_ms: u64,
    ) -> Option<ClientMsg> {
        let repo_key = match self.pending_retire.as_ref() {
            Some(InboxRetireConfirm::Single {
                item_id: pending_id,
                repo_key,
            }) if pending_id == item_id => repo_key.clone(),
            _ => return None,
        };
        self.pending_retire = None;
        self.start_single_act(
            id,
            item_id.to_string(),
            InboxLane::RuleTriage,
            InboxAction::Retire,
            None,
            repo_key,
            now_ms,
        )
    }

    /// Second step for batch-retiring selected rules. Dispatches only if batch retire was asked first.
    pub fn confirm_retire_batch(&mut self, id: u64, now_ms: u64) -> Option<ClientMsg> {
        if self.pending_retire != Some(InboxRetireConfirm::Batch) {
            return None;
        }
        self.pending_retire = None;
        self.start_batch_act(id, InboxAction::Retire, now_ms)
    }

    pub fn selected_risky_item(&self) -> Option<&RiskyChangeItem> {
        let InboxSelectedItem::RiskyChange { item_id, .. } = self.selected.as_ref()? else {
            return None;
        };
        self.risky_changes
            .items
            .iter()
            .find(|item| item.id == *item_id)
    }

    pub fn selected_triage_item(&self) -> Option<&RuleTriageItem> {
        let InboxSelectedItem::RuleTriage { item_id } = self.selected.as_ref()? else {
            return None;
        };
        self.rule_triage
            .items
            .iter()
            .find(|item| item.id == *item_id)
    }

    /// Total snoozed items across both lanes from the most recent snapshot.
    pub fn total_snoozed_count(&self) -> u32 {
        self.risky_changes
            .snoozed_count
            .saturating_add(self.rule_triage.snoozed_count)
    }

    /// Counts `(risky, triage)` shown in the dock header and 1-line collapsed summary.
    pub fn dock_counts(&self) -> (u32, u32) {
        if self.repo_key.is_none() && !self.include_snoozed {
            let risky = if self.snapshot_revision.is_some() {
                (self.risky_changes.items.len() as u32)
                    .saturating_add(self.risky_changes.overflow_count)
                    .max(self.summary.risky_count)
            } else {
                self.summary.risky_count
            };
            let triage = if self.snapshot_revision.is_some() {
                (self.rule_triage.items.len() as u32)
                    .saturating_add(self.rule_triage.overflow_count)
                    .max(self.summary.triage_count)
            } else {
                self.summary.triage_count
            };
            (risky, triage)
        } else {
            let risky = (self.risky_changes.items.len() as u32)
                .saturating_add(self.risky_changes.overflow_count);
            let triage = (self.rule_triage.items.len() as u32)
                .saturating_add(self.rule_triage.overflow_count);
            (risky, triage)
        }
    }

    /// True when the Cockpit Dock should render at the top of the Activity canvas.
    ///
    /// Auto-hides completely when 0 items need attention unless Inbox focus mode or
    /// `include_snoozed` is active (or a recoverable error needs acknowledgment).
    pub fn dock_visible(&self) -> bool {
        if self.focus_mode || self.include_snoozed {
            return true;
        }
        if self.error.is_some() {
            return true;
        }
        let has_loaded = !self.risky_changes.items.is_empty() || !self.rule_triage.items.is_empty();
        if self.repo_key.is_some() {
            has_loaded
        } else {
            self.global_attention_count() > 0 || has_loaded
        }
    }

    /// True when both lanes currently have zero visible items.
    pub fn lanes_empty(&self) -> bool {
        self.risky_changes.items.is_empty() && self.rule_triage.items.is_empty()
    }

    /// Selected Lane 2 item IDs eligible for `action`, capped at [`INBOX_BATCH_MAX`].
    pub fn batch_eligible_ids(&self, action: InboxAction) -> Vec<String> {
        if !self.rule_triage.batchable
            || !matches!(
                action,
                InboxAction::Accept | InboxAction::Retire | InboxAction::NotUseful
            )
        {
            return Vec::new();
        }
        self.rule_triage
            .items
            .iter()
            .filter(|item| {
                self.batch_selected.contains(&item.id) && item.available_actions.contains(&action)
            })
            .take(INBOX_BATCH_MAX)
            .map(|item| item.id.clone())
            .collect()
    }

    pub fn toggle_collapsed(&mut self) {
        self.collapsed = !self.collapsed;
        self.pending_retire = None;
        self.bump();
    }

    pub fn set_collapsed(&mut self, collapsed: bool) {
        if self.collapsed != collapsed {
            self.collapsed = collapsed;
            if collapsed {
                self.pending_retire = None;
            }
            self.bump();
        }
    }

    /// Enters Inbox focus mode from the sidebar shortcut and requests a fresh snapshot.
    pub fn enter_focus_mode(&mut self) -> bool {
        let was_focus = self.focus_mode;
        let repo_changed = self.repo_key.is_some();
        self.focus_mode = true;
        self.collapsed = false;
        self.repo_key = None;
        self.batch_selected.clear();
        self.pending_retire = None;
        self.bump();
        !was_focus || repo_changed || self.snapshot_revision.is_none()
    }

    /// Updates the active repository scope (exiting Inbox focus mode).
    /// Returns `true` when the caller should issue a fresh `ClientMsg::InboxQuery`.
    pub fn set_repo_scope(&mut self, repo_key: Option<String>) -> bool {
        let normalized = repo_key.filter(|key| !key.trim().is_empty());
        let exited_focus = self.focus_mode;
        let repo_changed = self.repo_key != normalized;
        let snoozed_changed = exited_focus && self.include_snoozed;
        self.focus_mode = false;
        if exited_focus {
            self.include_snoozed = false;
        }
        self.repo_key = normalized;
        if repo_changed || snoozed_changed {
            self.batch_selected.clear();
            self.pending_retire = None;
            // Clear stale items from the previous repo filter before the new snapshot arrives.
            if repo_changed {
                self.risky_changes.items.clear();
                self.risky_changes.overflow_count = 0;
                self.risky_changes.snoozed_count = 0;
                self.rule_triage.items.clear();
                self.rule_triage.overflow_count = 0;
                self.rule_triage.snoozed_count = 0;
            }
        }
        if exited_focus || repo_changed || snoozed_changed {
            self.bump();
        }
        repo_changed || snoozed_changed || exited_focus
    }

    /// Toggles `include_snoozed` and returns `true` when a fresh `InboxQuery` is needed.
    pub fn set_include_snoozed(&mut self, include: bool) -> bool {
        if self.include_snoozed == include {
            return false;
        }
        self.include_snoozed = include;
        self.batch_selected.clear();
        self.pending_retire = None;
        self.bump();
        true
    }

    pub fn select_risky(&mut self, item_id: String, card_id: String) {
        self.selected = Some(InboxSelectedItem::RiskyChange { item_id, card_id });
        self.pending_retire = None;
        self.bump();
    }

    pub fn select_triage(&mut self, item_id: String) {
        self.selected = Some(InboxSelectedItem::RuleTriage { item_id });
        self.pending_retire = None;
        self.bump();
    }

    pub fn clear_selection(&mut self) -> bool {
        let had_selection = self.selected.take().is_some();
        let had_confirm = self.pending_retire.take().is_some();
        if had_selection || had_confirm {
            self.bump();
            had_selection
        } else {
            false
        }
    }

    pub fn toggle_batch_select(&mut self, item_id: &str) {
        if !self.rule_triage.batchable {
            return;
        }
        if !self.rule_triage.items.iter().any(|item| item.id == item_id) {
            return;
        }
        if !self.batch_selected.remove(item_id) && self.batch_selected.len() < INBOX_BATCH_MAX {
            self.batch_selected.insert(item_id.to_string());
        }
        self.pending_retire = None;
        self.bump();
    }

    pub fn select_all_triage(&mut self) {
        if !self.rule_triage.batchable {
            return;
        }
        self.batch_selected = self
            .rule_triage
            .items
            .iter()
            .take(INBOX_BATCH_MAX)
            .map(|item| item.id.clone())
            .collect();
        self.pending_retire = None;
        self.bump();
    }

    pub fn clear_batch_selection(&mut self) {
        if !self.batch_selected.is_empty() || self.pending_retire.is_some() {
            self.batch_selected.clear();
            self.pending_retire = None;
            self.bump();
        }
    }

    pub fn dismiss_error(&mut self) {
        if self.error.is_some() || self.last_failed.is_some() {
            self.error = None;
            self.last_failed = None;
            self.bump();
        }
    }

    pub fn set_not_connected(&mut self) {
        self.error = Some(InboxError::NotConnected);
        self.last_failed = Some(RetryAction::Query);
        self.bump();
    }

    /// Builds a `ClientMsg::InboxQuery` for the current repo scope and `include_snoozed` flag.
    pub fn build_query(&mut self, id: u64, now_ms: u64) -> ClientMsg {
        self.pending_query = Some(PendingQuery {
            id,
            started_ms: now_ms,
        });
        if matches!(
            self.error,
            Some(InboxError::QueryTimedOut | InboxError::NotConnected)
        ) {
            self.error = None;
        }
        self.bump();
        ClientMsg::InboxQuery {
            id,
            repo_key: self.repo_key.clone(),
            include_snoozed: self.include_snoozed,
        }
    }

    /// Starts a single-item `ClientMsg::InboxAct` unless that item already has an action in flight.
    #[allow(clippy::too_many_arguments)]
    pub fn start_single_act(
        &mut self,
        id: u64,
        item_id: String,
        lane: InboxLane,
        action: InboxAction,
        snooze_ms: Option<u64>,
        repo_key: Option<String>,
        now_ms: u64,
    ) -> Option<ClientMsg> {
        if self.is_item_busy(&item_id) {
            return None;
        }
        let effective_repo = repo_key.or_else(|| self.repo_key.clone());
        self.error = None;
        self.last_failed = None;
        self.pending_actions.insert(
            id,
            PendingAction {
                started_ms: now_ms,
                item_ids: vec![item_id.clone()],
                is_batch: false,
                retry: RetryAction::Single {
                    item_id: item_id.clone(),
                    lane,
                    action,
                    snooze_ms,
                    repo_key: effective_repo.clone(),
                },
            },
        );
        self.bump();
        Some(ClientMsg::InboxAct {
            id,
            item_id,
            lane,
            action,
            snooze_ms,
            reason: None,
            repo_key: effective_repo,
        })
    }

    /// Starts a Lane 2 `ClientMsg::InboxBatchAct` for currently selected eligible items.
    pub fn start_batch_act(
        &mut self,
        id: u64,
        action: InboxAction,
        now_ms: u64,
    ) -> Option<ClientMsg> {
        if self.is_batch_busy() {
            return None;
        }
        let item_ids = self.batch_eligible_ids(action);
        if item_ids.is_empty() {
            return None;
        }
        let shared_repo = {
            let mut repos = self
                .rule_triage
                .items
                .iter()
                .filter(|item| item_ids.contains(&item.id))
                .map(|item| item.repo_key.as_str());
            let first = repos.next();
            first
                .filter(|first| !first.is_empty() && repos.all(|repo| repo == *first))
                .map(str::to_owned)
        };
        let effective_repo = shared_repo.or_else(|| self.repo_key.clone());
        self.start_batch_act_with_ids(id, item_ids, action, effective_repo, now_ms)
    }

    fn start_batch_act_with_ids(
        &mut self,
        id: u64,
        item_ids: Vec<String>,
        action: InboxAction,
        repo_key: Option<String>,
        now_ms: u64,
    ) -> Option<ClientMsg> {
        if item_ids.is_empty() || self.is_batch_busy() {
            return None;
        }
        self.error = None;
        self.last_failed = None;
        self.pending_actions.insert(
            id,
            PendingAction {
                started_ms: now_ms,
                item_ids: item_ids.clone(),
                is_batch: true,
                retry: RetryAction::Batch {
                    item_ids: item_ids.clone(),
                    action,
                    repo_key: repo_key.clone(),
                },
            },
        );
        self.bump();
        Some(ClientMsg::InboxBatchAct {
            id,
            item_ids,
            action,
            reason: None,
            repo_key,
        })
    }

    /// Re-issues the last failed query or action for recovery.
    pub fn retry_last(&mut self, id: u64, now_ms: u64) -> Option<ClientMsg> {
        let retry = self.last_failed.clone()?;
        match retry {
            RetryAction::Query => Some(self.build_query(id, now_ms)),
            RetryAction::Single {
                item_id,
                lane,
                action,
                snooze_ms,
                repo_key,
            } => self.start_single_act(id, item_id, lane, action, snooze_ms, repo_key, now_ms),
            RetryAction::Batch {
                item_ids,
                action,
                repo_key,
            } => self.start_batch_act_with_ids(id, item_ids, action, repo_key, now_ms),
        }
    }

    /// Applies one `ServerMsg` from `rockyd` and reports whether UI changed or a query is due.
    pub fn on_server_msg(&mut self, msg: &ServerMsg, _now_ms: u64) -> InboxMsgEffect {
        match msg {
            ServerMsg::Snapshot { inbox, .. } => {
                self.summary = inbox.clone();
                self.pending_query = None;
                self.pending_actions.clear();
                self.pending_retire = None;
                self.error = None;
                self.last_failed = None;
                self.bump();
                InboxMsgEffect {
                    changed: true,
                    need_query: true,
                    triage_selection_lost: false,
                }
            }
            ServerMsg::InboxUpdated { summary } => {
                let changed = self.summary != *summary;
                self.summary = summary.clone();
                if changed {
                    self.bump();
                }
                let need_query = changed
                    || self
                        .snapshot_revision
                        .is_none_or(|rev| rev != summary.revision);
                InboxMsgEffect {
                    changed,
                    need_query,
                    triage_selection_lost: false,
                }
            }
            ServerMsg::InboxSnapshot {
                id,
                revision,
                risky_changes,
                rule_triage,
            } => {
                if let Some(pending) = self.pending_query.as_ref()
                    && pending.id != *id
                {
                    // A newer query is already in flight; discard this stale reply.
                    return InboxMsgEffect::default();
                }
                self.pending_query = None;
                self.snapshot_revision = Some(*revision);
                self.risky_changes = risky_changes.clone();
                self.rule_triage = rule_triage.clone();
                if matches!(self.error, Some(InboxError::QueryTimedOut)) {
                    self.error = None;
                    self.last_failed = None;
                }
                self.batch_selected.retain(|selected_id| {
                    self.rule_triage
                        .items
                        .iter()
                        .any(|item| item.id == *selected_id)
                });
                match self.pending_retire.as_ref() {
                    Some(InboxRetireConfirm::Single { item_id, .. })
                        if !self
                            .rule_triage
                            .items
                            .iter()
                            .any(|item| item.id == *item_id) =>
                    {
                        self.pending_retire = None;
                    }
                    Some(InboxRetireConfirm::Batch)
                        if self.batch_eligible_ids(InboxAction::Retire).is_empty() =>
                    {
                        self.pending_retire = None;
                    }
                    _ => {}
                }
                let mut triage_selection_lost = false;
                if let Some(selected) = self.selected.clone() {
                    match selected {
                        InboxSelectedItem::RiskyChange { item_id, .. } => {
                            if !self
                                .risky_changes
                                .items
                                .iter()
                                .any(|item| item.id == item_id)
                            {
                                self.selected = None;
                            }
                        }
                        InboxSelectedItem::RuleTriage { item_id } => {
                            if !self.rule_triage.items.iter().any(|item| item.id == item_id) {
                                self.selected = None;
                                triage_selection_lost = true;
                            }
                        }
                    }
                }
                self.bump();
                InboxMsgEffect {
                    changed: true,
                    need_query: false,
                    triage_selection_lost,
                }
            }
            ServerMsg::Ack {
                id,
                ok,
                error,
                notes,
                ..
            } => {
                let Some(pending) = self.pending_actions.remove(id) else {
                    return InboxMsgEffect::default();
                };
                if *ok {
                    self.error = None;
                    self.last_failed = None;
                    if pending.is_batch {
                        self.batch_selected.clear();
                    }
                    self.bump();
                    InboxMsgEffect {
                        changed: true,
                        need_query: true,
                        triage_selection_lost: false,
                    }
                } else {
                    let message = error
                        .clone()
                        .filter(|s| !s.trim().is_empty())
                        .unwrap_or_else(|| "Request rejected.".to_string());
                    let partial_success = pending.is_batch && notes.len() < pending.item_ids.len();
                    self.error = Some(InboxError::Failed {
                        message,
                        notes: notes.clone(),
                    });
                    self.last_failed = Some(pending.retry);
                    self.bump();
                    InboxMsgEffect {
                        changed: true,
                        need_query: partial_success,
                        triage_selection_lost: false,
                    }
                }
            }
            _ => InboxMsgEffect::default(),
        }
    }

    /// Expires stale in-flight inbox queries or actions so controls never hang.
    pub fn expire(&mut self, now_ms: u64) -> bool {
        let mut changed = false;
        if let Some(pending) = self.pending_query.as_ref()
            && now_ms.saturating_sub(pending.started_ms) > INBOX_REQUEST_TIMEOUT_MS
        {
            self.pending_query = None;
            self.error = Some(InboxError::QueryTimedOut);
            self.last_failed = Some(RetryAction::Query);
            changed = true;
        }
        let expired_ids: Vec<u64> = self
            .pending_actions
            .iter()
            .filter(|(_, act)| now_ms.saturating_sub(act.started_ms) > INBOX_REQUEST_TIMEOUT_MS)
            .map(|(id, _)| *id)
            .collect();
        for id in expired_ids {
            if let Some(act) = self.pending_actions.remove(&id) {
                self.error = Some(InboxError::ActionTimedOut);
                self.last_failed = Some(act.retry);
                changed = true;
            }
        }
        if changed {
            self.bump();
        }
        changed
    }

    /// Clears in-flight requests and pending confirmations when the daemon pipe drops.
    pub fn on_disconnect(&mut self) -> bool {
        if self.pending_query.is_none()
            && self.pending_actions.is_empty()
            && self.pending_retire.is_none()
        {
            return false;
        }
        self.pending_query = None;
        self.pending_actions.clear();
        self.pending_retire = None;
        self.bump();
        true
    }
}

#[cfg(test)]
mod tests {
    use rocky_proto::inbox::{RiskySeverity, RuleTriageKind};
    use rocky_proto::pipe::{Health, Status};
    use rocky_proto::settings::Settings;

    use super::*;

    fn sample_risky(id: &str, card_id: &str, snoozed: Option<u64>) -> RiskyChangeItem {
        RiskyChangeItem {
            id: id.into(),
            repo_key: "/repo-a".into(),
            repo_name: "repo-a".into(),
            session_id: "s1".into(),
            card_id: card_id.into(),
            title: "Refactor auth handler".into(),
            reason_code: "error_handling_removed".into(),
            reason_summary: "Removed error handling in src/auth.ts.".into(),
            severity: RiskySeverity::High,
            affected_paths: vec!["src/auth.ts".into()],
            created_ms: 1_000,
            snoozed_until_ms: snoozed,
            available_actions: vec![
                InboxAction::Acknowledge,
                InboxAction::Snooze,
                InboxAction::NotUseful,
            ],
        }
    }

    fn sample_triage(id: &str, rule_id: &str, kind: RuleTriageKind) -> RuleTriageItem {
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
        RuleTriageItem {
            id: id.into(),
            rule_id: rule_id.into(),
            repo_key: "/repo-a".into(),
            repo_name: "repo-a".into(),
            kind,
            tier: "test-anchored".into(),
            anchor_status: "fresh".into(),
            statement: "Never swallow auth errors without logging.".into(),
            files: vec!["src/auth.ts".into()],
            created_ms: 2_000,
            snoozed_until_ms: None,
            available_actions,
        }
    }

    fn snapshot_msg(summary: InboxSummary) -> ServerMsg {
        ServerMsg::Snapshot {
            agents: Vec::new(),
            aggregate: Status::Idle,
            health: Health::default(),
            settings: Settings::default(),
            repo_pending: Vec::new(),
            translate: Default::default(),
            syntax: Default::default(),
            inbox: summary,
            knowledge_revision: 0,
        }
    }

    #[test]
    fn responsive_dock_threshold_uses_760px_boundary() {
        assert_eq!(inbox_dock_layout(f32::NAN), InboxDockLayout::Stacked);
        assert_eq!(inbox_dock_layout(480.0), InboxDockLayout::Stacked);
        assert_eq!(
            inbox_dock_layout(INBOX_TWO_COL_MIN_W - 1.0),
            InboxDockLayout::Stacked
        );
        assert_eq!(
            inbox_dock_layout(INBOX_TWO_COL_MIN_W),
            InboxDockLayout::TwoColumn
        );
        assert_eq!(inbox_dock_layout(1024.0), InboxDockLayout::TwoColumn);
    }

    #[test]
    fn dock_auto_hides_at_zero_items_unless_focus_mode_or_include_snoozed() {
        let mut model = InboxModel::new();
        assert!(!model.dock_visible());
        assert_eq!(model.global_attention_count(), 0);

        let effect = model.on_server_msg(
            &snapshot_msg(InboxSummary {
                revision: 1,
                risky_count: 0,
                triage_count: 0,
            }),
            1_000,
        );
        assert!(effect.need_query);
        assert!(!model.dock_visible());

        // Entering Inbox focus mode makes the dock visible even with 0 items.
        assert!(model.enter_focus_mode());
        assert!(model.dock_visible());
        assert!(!model.collapsed());

        // Toggling include_snoozed triggers a fresh query.
        assert!(model.set_include_snoozed(true));
        assert!(model.include_snoozed());
        assert!(model.dock_visible());

        // Leaving focus mode resets include_snoozed and auto-hides again at 0 items.
        assert!(model.set_repo_scope(None));
        assert!(!model.focus_mode());
        assert!(!model.include_snoozed());
        assert!(!model.dock_visible());
    }

    #[test]
    fn collapse_and_expand_toggle_preserves_counts_and_focus_mode_expands() {
        let mut model = InboxModel::new();
        model.on_server_msg(
            &ServerMsg::InboxUpdated {
                summary: InboxSummary {
                    revision: 2,
                    risky_count: 2,
                    triage_count: 1,
                },
            },
            1_000,
        );
        assert!(model.dock_visible());
        assert_eq!(model.dock_counts(), (2, 1));
        assert!(!model.collapsed());

        model.toggle_collapsed();
        assert!(model.collapsed());
        assert_eq!(model.dock_counts(), (2, 1));

        model.enter_focus_mode();
        assert!(!model.collapsed());
    }

    #[test]
    fn stale_inbox_snapshot_is_ignored_when_newer_query_is_in_flight() {
        let mut model = InboxModel::new();
        let _q1 = model.build_query(10, 1_000);
        let q2 = model.build_query(11, 1_100);
        assert_eq!(
            q2,
            ClientMsg::InboxQuery {
                id: 11,
                repo_key: None,
                include_snoozed: false,
            }
        );

        // Stale response for id=10 is ignored.
        let stale = model.on_server_msg(
            &ServerMsg::InboxSnapshot {
                id: 10,
                revision: 1,
                risky_changes: RiskyChangeLane {
                    items: vec![sample_risky("risky:c1", "c1", None)],
                    ..Default::default()
                },
                rule_triage: RuleTriageLane::default(),
            },
            1_200,
        );
        assert!(!stale.changed);
        assert!(model.is_loading());
        assert!(model.risky_lane().items.is_empty());

        // Fresh response for id=11 is applied.
        let fresh = model.on_server_msg(
            &ServerMsg::InboxSnapshot {
                id: 11,
                revision: 2,
                risky_changes: RiskyChangeLane {
                    items: vec![sample_risky("risky:c2", "c2", None)],
                    ..Default::default()
                },
                rule_triage: RuleTriageLane::default(),
            },
            1_300,
        );
        assert!(fresh.changed);
        assert!(!model.is_loading());
        assert_eq!(model.risky_lane().items.len(), 1);
        assert_eq!(model.risky_lane().items[0].id, "risky:c2");
    }

    #[test]
    fn single_and_batch_actions_track_busy_errors_retry_and_resync() {
        let mut model = InboxModel::new();
        let _ = model.build_query(1, 1_000);
        model.on_server_msg(
            &ServerMsg::InboxSnapshot {
                id: 1,
                revision: 3,
                risky_changes: RiskyChangeLane {
                    items: vec![sample_risky("risky:c1", "c1", None)],
                    ..Default::default()
                },
                rule_triage: RuleTriageLane {
                    items: vec![
                        sample_triage("triage:r1", "r1", RuleTriageKind::Proposal),
                        sample_triage("triage:r2", "r2", RuleTriageKind::Stale),
                    ],
                    overflow_count: 1,
                    snoozed_count: 0,
                    batchable: true,
                    ..Default::default()
                },
            },
            1_100,
        );

        // Single Snooze 4h on risky item.
        let act = model
            .start_single_act(
                2,
                "risky:c1".into(),
                InboxLane::RiskyChange,
                InboxAction::Snooze,
                Some(SNOOZE_4H_MS),
                Some("/repo-a".into()),
                1_200,
            )
            .expect("single act message");
        assert_eq!(
            act,
            ClientMsg::InboxAct {
                id: 2,
                item_id: "risky:c1".into(),
                lane: InboxLane::RiskyChange,
                action: InboxAction::Snooze,
                snooze_ms: Some(SNOOZE_4H_MS),
                reason: None,
                repo_key: Some("/repo-a".into()),
            }
        );
        assert!(model.is_item_busy("risky:c1"));
        // Duplicate click while busy is suppressed.
        assert!(
            model
                .start_single_act(
                    3,
                    "risky:c1".into(),
                    InboxLane::RiskyChange,
                    InboxAction::Acknowledge,
                    None,
                    None,
                    1_250,
                )
                .is_none()
        );

        // Failed Ack surfaces error and enables Retry.
        let fail = model.on_server_msg(
            &ServerMsg::Ack {
                id: 2,
                ok: false,
                error: Some("disk full".into()),
                cleanup_errors: 0,
                notes: Vec::new(),
            },
            1_300,
        );
        assert!(fail.changed);
        assert!(!fail.need_query);
        assert!(!model.is_item_busy("risky:c1"));
        assert!(model.can_retry());
        assert_eq!(
            model.error(),
            Some(&InboxError::Failed {
                message: "disk full".into(),
                notes: Vec::new(),
            })
        );

        // Retry re-emits the same Snooze 4h request.
        let retry = model.retry_last(4, 1_400).expect("retry message");
        assert_eq!(
            retry,
            ClientMsg::InboxAct {
                id: 4,
                item_id: "risky:c1".into(),
                lane: InboxLane::RiskyChange,
                action: InboxAction::Snooze,
                snooze_ms: Some(SNOOZE_4H_MS),
                reason: None,
                repo_key: Some("/repo-a".into()),
            }
        );
        let ok = model.on_server_msg(
            &ServerMsg::Ack {
                id: 4,
                ok: true,
                error: None,
                cleanup_errors: 0,
                notes: Vec::new(),
            },
            1_500,
        );
        assert!(ok.changed);
        assert!(ok.need_query);
        assert!(model.error().is_none());

        // Batch selection filters Accept to Proposal items only, while Retire covers both.
        model.select_all_triage();
        assert_eq!(model.batch_selected().len(), 2);
        assert_eq!(
            model.batch_eligible_ids(InboxAction::Accept),
            vec!["triage:r1".to_string()]
        );
        assert_eq!(
            model.batch_eligible_ids(InboxAction::Retire),
            vec!["triage:r1".to_string(), "triage:r2".to_string()]
        );

        let batch = model
            .start_batch_act(5, InboxAction::Retire, 1_600)
            .expect("batch act message");
        assert_eq!(
            batch,
            ClientMsg::InboxBatchAct {
                id: 5,
                item_ids: vec!["triage:r1".into(), "triage:r2".into()],
                action: InboxAction::Retire,
                reason: None,
                repo_key: Some("/repo-a".into()),
            }
        );
        assert!(model.is_batch_busy());

        let batch_ok = model.on_server_msg(
            &ServerMsg::Ack {
                id: 5,
                ok: true,
                error: None,
                cleanup_errors: 0,
                notes: Vec::new(),
            },
            1_700,
        );
        assert!(batch_ok.need_query);
        assert!(model.batch_selected().is_empty());
    }

    #[test]
    fn timeout_expires_pending_query_and_action_for_recovery() {
        let mut model = InboxModel::new();
        let _ = model.build_query(1, 1_000);
        assert!(!model.expire(1_000 + INBOX_REQUEST_TIMEOUT_MS));
        assert!(model.expire(1_001 + INBOX_REQUEST_TIMEOUT_MS));
        assert!(!model.is_loading());
        assert_eq!(model.error(), Some(&InboxError::QueryTimedOut));
        assert!(model.can_retry());
    }

    #[test]
    fn repo_scope_change_snooze_24h_and_triage_selection_loss_sync_cleanly() {
        let mut model = InboxModel::new();
        assert!(model.set_repo_scope(Some("/repo-a".into())));
        assert_eq!(model.repo_key(), Some("/repo-a"));
        assert!(!model.set_repo_scope(Some("/repo-a".into())));
        assert_eq!(
            model.build_query(10, 1_000),
            ClientMsg::InboxQuery {
                id: 10,
                repo_key: Some("/repo-a".into()),
                include_snoozed: false,
            }
        );

        model.on_server_msg(
            &ServerMsg::InboxSnapshot {
                id: 10,
                revision: 4,
                risky_changes: RiskyChangeLane::default(),
                rule_triage: RuleTriageLane {
                    items: vec![sample_triage("triage:r1", "r1", RuleTriageKind::Proposal)],
                    ..Default::default()
                },
            },
            1_050,
        );
        assert!(model.dock_visible());

        model.select_triage("triage:r1".into());
        assert!(model.selected_triage_item().is_some());

        let act = model
            .start_single_act(
                11,
                "triage:r1".into(),
                InboxLane::RuleTriage,
                InboxAction::Snooze,
                Some(SNOOZE_24H_MS),
                Some("/repo-a".into()),
                1_100,
            )
            .expect("24h snooze");
        assert_eq!(
            act,
            ClientMsg::InboxAct {
                id: 11,
                item_id: "triage:r1".into(),
                lane: InboxLane::RuleTriage,
                action: InboxAction::Snooze,
                snooze_ms: Some(SNOOZE_24H_MS),
                reason: None,
                repo_key: Some("/repo-a".into()),
            }
        );

        let ack = model.on_server_msg(
            &ServerMsg::Ack {
                id: 11,
                ok: true,
                error: None,
                cleanup_errors: 0,
                notes: Vec::new(),
            },
            1_150,
        );
        assert!(ack.need_query);

        // Next snapshot drops the snoozed rule and reports triage selection loss.
        let _ = model.build_query(12, 1_200);
        let refreshed = model.on_server_msg(
            &ServerMsg::InboxSnapshot {
                id: 12,
                revision: 5,
                risky_changes: RiskyChangeLane::default(),
                rule_triage: RuleTriageLane {
                    items: Vec::new(),
                    snoozed_count: 1,
                    ..Default::default()
                },
            },
            1_250,
        );
        assert!(refreshed.triage_selection_lost);
        assert!(model.selected().is_none());
        assert_eq!(model.total_snoozed_count(), 1);
        // Outside focus mode with 0 active items for this repo, dock auto-hides.
        assert!(!model.dock_visible());
    }

    #[test]
    fn partial_batch_failure_preserves_notes_and_requests_resync_while_disconnect_clears_busy() {
        let mut model = InboxModel::new();
        let _ = model.build_query(1, 1_000);
        model.on_server_msg(
            &ServerMsg::InboxSnapshot {
                id: 1,
                revision: 1,
                risky_changes: RiskyChangeLane::default(),
                rule_triage: RuleTriageLane {
                    items: vec![
                        sample_triage("triage:r1", "r1", RuleTriageKind::Proposal),
                        sample_triage("triage:r2", "r2", RuleTriageKind::Stale),
                    ],
                    batchable: true,
                    ..Default::default()
                },
            },
            1_050,
        );
        model.select_all_triage();
        let _ = model
            .start_batch_act(2, InboxAction::Retire, 1_100)
            .unwrap();

        let partial = model.on_server_msg(
            &ServerMsg::Ack {
                id: 2,
                ok: false,
                error: Some("1 of 2 batch items failed.".into()),
                cleanup_errors: 0,
                notes: vec!["r2: not found".into()],
            },
            1_150,
        );
        assert!(partial.changed);
        assert!(partial.need_query);
        assert_eq!(
            model.error(),
            Some(&InboxError::Failed {
                message: "1 of 2 batch items failed.".into(),
                notes: vec!["r2: not found".into()],
            })
        );

        let _ = model.build_query(3, 1_200);
        assert!(model.is_loading());
        assert!(model.on_disconnect());
        assert!(!model.is_loading());
    }

    #[test]
    fn retire_confirmation_guards_single_and_batch_and_resets_on_state_changes() {
        let mut model = InboxModel::new();
        let _ = model.build_query(1, 1_000);
        model.on_server_msg(
            &ServerMsg::InboxSnapshot {
                id: 1,
                revision: 1,
                risky_changes: RiskyChangeLane::default(),
                rule_triage: RuleTriageLane {
                    items: vec![
                        sample_triage("triage:r1", "r1", RuleTriageKind::Proposal),
                        sample_triage("triage:r2", "r2", RuleTriageKind::Stale),
                    ],
                    batchable: true,
                    ..Default::default()
                },
            },
            1_050,
        );

        // Confirming without asking first does nothing.
        assert!(model.confirm_retire_single(2, "triage:r1", 1_100).is_none());
        assert!(model.confirm_retire_batch(2, 1_100).is_none());
        assert!(!model.cancel_retire());

        // Single retire ask/mismatch/confirm flow.
        model.ask_retire_single("triage:r1".into(), Some("/repo-a".into()));
        assert!(model.is_single_retire_pending("triage:r1"));
        assert!(!model.is_single_retire_pending("triage:r2"));
        assert!(model.confirm_retire_single(3, "triage:r2", 1_150).is_none());
        assert!(model.is_single_retire_pending("triage:r1"));

        // Batch ask replaces pending single retire (mutual exclusion) when items are selected.
        model.select_all_triage();
        assert!(!model.is_single_retire_pending("triage:r1"));
        model.ask_retire_batch();
        assert!(model.is_batch_retire_pending());

        let batch_msg = model
            .confirm_retire_batch(4, 1_200)
            .expect("confirmed batch retire");
        assert_eq!(
            batch_msg,
            ClientMsg::InboxBatchAct {
                id: 4,
                item_ids: vec!["triage:r1".into(), "triage:r2".into()],
                action: InboxAction::Retire,
                reason: None,
                repo_key: Some("/repo-a".into()),
            }
        );
        assert!(!model.is_batch_retire_pending());
        model.on_server_msg(
            &ServerMsg::Ack {
                id: 4,
                ok: true,
                error: None,
                cleanup_errors: 0,
                notes: Vec::new(),
            },
            1_250,
        );

        // Single confirm emits InboxAct::Retire and clears pending state.
        model.ask_retire_single("triage:r2".into(), Some("/repo-a".into()));
        let single_msg = model
            .confirm_retire_single(5, "triage:r2", 1_300)
            .expect("confirmed single retire");
        assert_eq!(
            single_msg,
            ClientMsg::InboxAct {
                id: 5,
                item_id: "triage:r2".into(),
                lane: InboxLane::RuleTriage,
                action: InboxAction::Retire,
                snooze_ms: None,
                reason: None,
                repo_key: Some("/repo-a".into()),
            }
        );
        assert!(!model.is_single_retire_pending("triage:r2"));

        // Cancel, selection change, collapse, scope change, and disconnect clear pending retire.
        model.ask_retire_single("triage:r1".into(), None);
        assert!(model.cancel_retire());
        assert!(!model.cancel_retire());

        model.ask_retire_single("triage:r1".into(), None);
        model.select_triage("triage:r2".into());
        assert!(model.pending_retire().is_none());

        model.ask_retire_single("triage:r1".into(), None);
        model.toggle_collapsed();
        assert!(model.pending_retire().is_none());

        model.ask_retire_single("triage:r1".into(), None);
        assert!(model.set_repo_scope(Some("/repo-b".into())));
        assert!(model.pending_retire().is_none());

        model.ask_retire_single("triage:r1".into(), None);
        assert!(model.on_disconnect());
        assert!(model.pending_retire().is_none());
    }
}
