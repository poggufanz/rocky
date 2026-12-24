//! Pure state machine and protocol v11 controller for the Knowledge Explorer (`Tab::Knowledge`).
//!
//! Manages category (`Rules`, `Invariants`, `Attempts`, `Memory`), repository scope,
//! status filters, 250 ms debounced search, cursor pagination, on-demand detail fetch,
//! governance actions, and automatic refresh on `ServerMsg::KnowledgeUpdated`.

use rocky_proto::knowledge::{
    KNOWLEDGE_LIMIT_DEFAULT, KnowledgeAction, KnowledgeDetail, KnowledgeItem, KnowledgeKind,
    KnowledgeStatusFilter,
};
use rocky_proto::pipe::{ClientMsg, ServerMsg};

use crate::search_input::{Debounce, SearchInput};

/// Trailing debounce delay for Knowledge Explorer search queries.
pub const KNOWLEDGE_SEARCH_DEBOUNCE_MS: u64 = 250;

/// Timeout before an unanswered Knowledge request surfaces a recoverable error.
pub const KNOWLEDGE_REQUEST_TIMEOUT_MS: u64 = 15_000;

/// Ordered list of Knowledge Explorer categories shown in the left sidebar.
pub const KNOWLEDGE_KINDS: [KnowledgeKind; 4] = [
    KnowledgeKind::Rules,
    KnowledgeKind::Invariants,
    KnowledgeKind::Attempts,
    KnowledgeKind::Memory,
];

/// Returns the status filters that apply to `kind`.
///
/// Hides filters that have no matching semantics for `Invariants`, `Attempts`, or `Memory`.
pub const fn visible_status_filters(kind: KnowledgeKind) -> &'static [KnowledgeStatusFilter] {
    match kind {
        KnowledgeKind::Rules => &[
            KnowledgeStatusFilter::All,
            KnowledgeStatusFilter::Active,
            KnowledgeStatusFilter::NeedsReview,
            KnowledgeStatusFilter::Stale,
            KnowledgeStatusFilter::Retired,
        ],
        KnowledgeKind::Invariants => &[
            KnowledgeStatusFilter::All,
            KnowledgeStatusFilter::Active,
            KnowledgeStatusFilter::Stale,
        ],
        KnowledgeKind::Attempts | KnowledgeKind::Memory => &[
            KnowledgeStatusFilter::All,
            KnowledgeStatusFilter::Active,
            KnowledgeStatusFilter::NeedsReview,
        ],
    }
}

/// UI actions emitted by the Knowledge Explorer sidebar, subbar, list, and inspector.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KnowledgeUiAction {
    SelectKind(KnowledgeKind),
    SelectRepo(Option<String>),
    SelectStatus(KnowledgeStatusFilter),
    FocusSearch,
    ClearSearch,
    Refresh,
    LoadMore,
    SelectItem(String),
    Act {
        item_id: String,
        action: KnowledgeAction,
        repo_key: Option<String>,
    },
    CloseInspector,
    Reconnect,
    DismissError,
    /// Expands or collapses the attempt timeline (always collapsed by default
    /// for every attempt count, per owner decision 2026-12-09).
    ToggleAttempts,
    /// Expands or collapses the Raw / Signature drawer (collapsed by default).
    ToggleRawSignature,
}

/// Recoverable error surfaced in the Knowledge Explorer list or inspector.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KnowledgeError {
    Failed(String),
    TimedOut,
    NotConnected,
}

/// Loading/ready/error state for the Right Inspector detail view.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum KnowledgeDetailState {
    #[default]
    Empty,
    Loading(String),
    Ready(Box<KnowledgeDetail>),
    Error {
        item_id: String,
        error: KnowledgeError,
    },
}

/// Side effects requested by [`KnowledgeModel::on_server_msg`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct KnowledgeMsgEffect {
    pub changed: bool,
    pub need_query: bool,
    pub need_detail_refresh: bool,
}

#[derive(Debug, Clone)]
struct PendingQuery {
    id: u64,
    append: bool,
    started_ms: u64,
}

#[derive(Debug, Clone)]
struct PendingDetail {
    id: u64,
    item_id: String,
    started_ms: u64,
}

#[derive(Debug, Clone)]
struct PendingAction {
    id: u64,
    item_id: String,
    action: KnowledgeAction,
    started_ms: u64,
}

/// Client-side state for the Knowledge Explorer (`Tab::Knowledge`).
#[derive(Debug)]
pub struct KnowledgeModel {
    kind: KnowledgeKind,
    repo_key: Option<String>,
    status: KnowledgeStatusFilter,
    search: SearchInput,
    search_debounce: Debounce,
    applied_search: String,
    items: Vec<KnowledgeItem>,
    total_estimate: u32,
    next_cursor: Option<String>,
    revision: u64,
    initialized: bool,
    list_error: Option<KnowledgeError>,
    selected_id: Option<String>,
    detail: KnowledgeDetailState,
    action_error: Option<KnowledgeError>,
    pending_query: Option<PendingQuery>,
    pending_detail: Option<PendingDetail>,
    pending_action: Option<PendingAction>,
    ui_revision: u64,
    /// Attempt timeline disclosure for the open detail (default collapsed).
    attempts_expanded: bool,
    /// Raw / Signature disclosure for the open detail (default collapsed).
    raw_expanded: bool,
}

impl Default for KnowledgeModel {
    fn default() -> Self {
        Self {
            kind: KnowledgeKind::Rules,
            repo_key: None,
            status: KnowledgeStatusFilter::All,
            search: SearchInput::default(),
            search_debounce: Debounce::with_delay_ms(KNOWLEDGE_SEARCH_DEBOUNCE_MS),
            applied_search: String::new(),
            items: Vec::new(),
            total_estimate: 0,
            next_cursor: None,
            revision: 0,
            initialized: false,
            list_error: None,
            selected_id: None,
            detail: KnowledgeDetailState::Empty,
            action_error: None,
            pending_query: None,
            pending_detail: None,
            pending_action: None,
            ui_revision: 0,
            attempts_expanded: false,
            raw_expanded: false,
        }
    }
}

impl KnowledgeModel {
    pub fn kind(&self) -> KnowledgeKind {
        self.kind
    }

    pub fn repo_key(&self) -> Option<&str> {
        self.repo_key.as_deref()
    }

    pub fn status(&self) -> KnowledgeStatusFilter {
        self.status
    }

    pub fn search(&self) -> &SearchInput {
        &self.search
    }

    pub fn items(&self) -> &[KnowledgeItem] {
        &self.items
    }

    pub fn total_estimate(&self) -> u32 {
        self.total_estimate
    }

    pub fn next_cursor(&self) -> Option<&str> {
        self.next_cursor.as_deref()
    }

    pub fn has_more(&self) -> bool {
        self.next_cursor.is_some()
    }

    pub fn revision(&self) -> u64 {
        self.revision
    }

    pub fn ui_revision(&self) -> u64 {
        self.ui_revision
    }

    pub fn is_loading(&self) -> bool {
        self.pending_query.as_ref().is_some_and(|p| !p.append)
    }

    pub fn is_loading_more(&self) -> bool {
        self.pending_query.as_ref().is_some_and(|p| p.append)
    }

    pub fn list_error(&self) -> Option<&KnowledgeError> {
        self.list_error.as_ref()
    }

    pub fn selected_id(&self) -> Option<&str> {
        self.selected_id.as_deref()
    }

    pub fn selected_item(&self) -> Option<&KnowledgeItem> {
        let id = self.selected_id.as_deref()?;
        self.items.iter().find(|item| item.id == id)
    }

    pub fn detail(&self) -> &KnowledgeDetailState {
        &self.detail
    }

    pub fn action_error(&self) -> Option<&KnowledgeError> {
        self.action_error.as_ref()
    }

    pub fn is_acting(&self, item_id: &str) -> bool {
        self.pending_action
            .as_ref()
            .is_some_and(|p| p.item_id == item_id)
    }

    pub fn acting_action(&self, item_id: &str) -> Option<KnowledgeAction> {
        self.pending_action
            .as_ref()
            .filter(|p| p.item_id == item_id)
            .map(|p| p.action)
    }

    pub fn needs_initial_fetch(&self) -> bool {
        !self.initialized && self.pending_query.is_none()
    }

    fn bump(&mut self) {
        self.ui_revision = self.ui_revision.wrapping_add(1);
    }

    /// Switches category, resetting status filter if it is not valid for `next`.
    /// Returns `true` when the category changed and a fresh query should be sent.
    pub fn select_kind(&mut self, next: KnowledgeKind) -> bool {
        if self.kind == next {
            return false;
        }
        self.kind = next;
        if !visible_status_filters(next).contains(&self.status) {
            self.status = KnowledgeStatusFilter::All;
        }
        self.clear_selection();
        self.items.clear();
        self.total_estimate = 0;
        self.next_cursor = None;
        self.list_error = None;
        self.bump();
        true
    }

    /// Updates repository scope. Returns `true` when changed.
    pub fn select_repo(&mut self, repo_key: Option<String>) -> bool {
        let normalized = repo_key.filter(|k| !k.trim().is_empty());
        if self.repo_key == normalized {
            return false;
        }
        self.repo_key = normalized;
        self.clear_selection();
        self.items.clear();
        self.total_estimate = 0;
        self.next_cursor = None;
        self.list_error = None;
        self.bump();
        true
    }

    /// Updates status filter. Returns `true` when changed.
    pub fn select_status(&mut self, status: KnowledgeStatusFilter) -> bool {
        if self.status == status || !visible_status_filters(self.kind).contains(&status) {
            return false;
        }
        self.status = status;
        self.clear_selection();
        self.items.clear();
        self.total_estimate = 0;
        self.next_cursor = None;
        self.list_error = None;
        self.bump();
        true
    }

    /// Updates the search text and arms the 250 ms debounce timer.
    pub fn set_search(&mut self, next: SearchInput, now_ms: u64) -> bool {
        if self.search == next {
            return false;
        }
        self.search = next;
        self.search_debounce.edited(now_ms);
        self.bump();
        true
    }

    /// Immediately clears the search text and cancels any pending debounce.
    /// Returns `true` if a new query should be issued.
    pub fn clear_search(&mut self) -> bool {
        let had_text = !self.search.text.is_empty();
        let had_applied = !self.applied_search.is_empty();
        self.search = SearchInput::default();
        self.search_debounce.clear();
        if had_text || had_applied {
            self.bump();
        }
        had_applied
    }

    /// Returns `true` once the 250 ms search debounce fires and the query differs from last applied.
    pub fn poll_search_debounce(&mut self, now_ms: u64) -> bool {
        self.search_debounce.take(now_ms) && self.search.text != self.applied_search
    }

    /// Clears inspector selection and detail state.
    pub fn clear_selection(&mut self) {
        self.selected_id = None;
        self.detail = KnowledgeDetailState::Empty;
        self.pending_detail = None;
        self.action_error = None;
        self.attempts_expanded = false;
        self.raw_expanded = false;
        self.bump();
    }

    /// Whether the attempt timeline disclosure is open for the current detail.
    pub fn attempts_expanded(&self) -> bool {
        self.attempts_expanded
    }

    /// Flips the attempt timeline disclosure.
    pub fn toggle_attempts(&mut self) {
        self.attempts_expanded = !self.attempts_expanded;
        self.bump();
    }

    /// Whether the Raw / Signature disclosure is open for the current detail.
    pub fn raw_expanded(&self) -> bool {
        self.raw_expanded
    }

    /// Flips the Raw / Signature disclosure.
    pub fn toggle_raw_signature(&mut self) {
        self.raw_expanded = !self.raw_expanded;
        self.bump();
    }

    pub fn dismiss_error(&mut self) {
        self.list_error = None;
        self.action_error = None;
        self.bump();
    }

    pub fn set_not_connected(&mut self) {
        self.list_error = Some(KnowledgeError::NotConnected);
        self.bump();
    }

    pub fn set_action_not_connected(&mut self) {
        self.action_error = Some(KnowledgeError::NotConnected);
        self.bump();
    }

    /// Builds a first-page `ClientMsg::KnowledgeQuery` for the current filters.
    pub fn build_query(&mut self, id: u64, now_ms: u64) -> ClientMsg {
        let search = self.search.text.trim().to_string();
        self.applied_search = self.search.text.clone();
        self.list_error = None;
        self.pending_query = Some(PendingQuery {
            id,
            append: false,
            started_ms: now_ms,
        });
        self.bump();
        ClientMsg::KnowledgeQuery {
            id,
            repo_key: self.repo_key.clone(),
            kind: self.kind,
            status: self.status,
            search: (!search.is_empty()).then_some(search),
            cursor: None,
            limit: KNOWLEDGE_LIMIT_DEFAULT,
        }
    }

    /// Builds a next-page `ClientMsg::KnowledgeQuery` when `next_cursor` is available.
    pub fn build_load_more(&mut self, id: u64, now_ms: u64) -> Option<ClientMsg> {
        if self.pending_query.is_some() {
            return None;
        }
        let cursor = self.next_cursor.clone()?;
        let search = self.applied_search.trim().to_string();
        self.list_error = None;
        self.pending_query = Some(PendingQuery {
            id,
            append: true,
            started_ms: now_ms,
        });
        self.bump();
        Some(ClientMsg::KnowledgeQuery {
            id,
            repo_key: self.repo_key.clone(),
            kind: self.kind,
            status: self.status,
            search: (!search.is_empty()).then_some(search),
            cursor: Some(cursor),
            limit: KNOWLEDGE_LIMIT_DEFAULT,
        })
    }

    /// Selects an item and builds a `ClientMsg::KnowledgeDetail` request.
    pub fn select_item(&mut self, item_id: String, id: u64, now_ms: u64) -> ClientMsg {
        let (kind, repo_key) = self
            .items
            .iter()
            .find(|item| item.id == item_id)
            .map(|item| {
                (
                    item.kind,
                    (!item.repo_key.is_empty()).then(|| item.repo_key.clone()),
                )
            })
            .unwrap_or_else(|| (self.kind, self.repo_key.clone()));
        self.selected_id = Some(item_id.clone());
        self.detail = KnowledgeDetailState::Loading(item_id.clone());
        self.action_error = None;
        self.attempts_expanded = false;
        self.raw_expanded = false;
        self.pending_detail = Some(PendingDetail {
            id,
            item_id: item_id.clone(),
            started_ms: now_ms,
        });
        self.bump();
        ClientMsg::KnowledgeDetail {
            id,
            kind,
            item_id,
            repo_key,
        }
    }

    /// Refreshes the currently selected item's detail, if one is open.
    pub fn build_detail_refresh(&mut self, id: u64, now_ms: u64) -> Option<ClientMsg> {
        let item_id = self.selected_id.clone()?;
        Some(self.select_item(item_id, id, now_ms))
    }

    /// Builds a `ClientMsg::KnowledgeAct` for a governance action from the inspector.
    pub fn build_act(
        &mut self,
        id: u64,
        item_id: String,
        action: KnowledgeAction,
        repo_key: Option<String>,
        now_ms: u64,
    ) -> Option<ClientMsg> {
        if self.pending_action.is_some() {
            return None;
        }
        self.action_error = None;
        self.pending_action = Some(PendingAction {
            id,
            item_id: item_id.clone(),
            action,
            started_ms: now_ms,
        });
        self.bump();
        Some(ClientMsg::KnowledgeAct {
            id,
            item_id,
            action,
            reason: None,
            repo_key: repo_key.filter(|k| !k.trim().is_empty()),
        })
    }

    /// Handles one incoming `ServerMsg` and returns side effects for the caller.
    pub fn on_server_msg(&mut self, msg: &ServerMsg, is_active_tab: bool) -> KnowledgeMsgEffect {
        let mut effect = KnowledgeMsgEffect::default();
        match msg {
            ServerMsg::Snapshot {
                knowledge_revision, ..
            } => {
                let rev_changed = *knowledge_revision != self.revision;
                self.revision = *knowledge_revision;
                if is_active_tab && (!self.initialized || rev_changed) {
                    effect.need_query = true;
                }
                if rev_changed {
                    effect.changed = true;
                    self.bump();
                }
            }
            ServerMsg::KnowledgeList {
                id,
                kind,
                items,
                total_estimate,
                next_cursor,
                revision,
            } => {
                let Some(pending) = self.pending_query.as_ref() else {
                    return effect;
                };
                if pending.id != *id || *kind != self.kind {
                    return effect;
                }
                let append = pending.append;
                self.pending_query = None;
                self.initialized = true;
                self.revision = *revision;
                self.total_estimate = *total_estimate;
                self.next_cursor = next_cursor.clone();
                self.list_error = None;
                if append {
                    for item in items {
                        if !self.items.iter().any(|existing| existing.id == item.id) {
                            self.items.push(item.clone());
                        }
                    }
                } else {
                    self.items = items.clone();
                }
                effect.changed = true;
                self.bump();
            }
            ServerMsg::KnowledgeDetail { id, detail } => {
                let Some(pending) = self.pending_detail.as_ref() else {
                    return effect;
                };
                if pending.id != *id {
                    return effect;
                }
                self.pending_detail = None;
                if self.selected_id.as_deref() == Some(detail.id.as_str()) {
                    self.detail = KnowledgeDetailState::Ready(Box::new(detail.clone()));
                    effect.changed = true;
                    self.bump();
                }
            }
            ServerMsg::KnowledgeUpdated { revision } => {
                self.revision = *revision;
                if is_active_tab || self.initialized {
                    effect.need_query = true;
                    if self.selected_id.is_some() {
                        effect.need_detail_refresh = true;
                    }
                }
                effect.changed = true;
                self.bump();
            }
            ServerMsg::Ack { id, ok, error, .. } => {
                if self.pending_query.as_ref().is_some_and(|p| p.id == *id) {
                    self.pending_query = None;
                    if !*ok {
                        self.list_error = Some(KnowledgeError::Failed(
                            error
                                .clone()
                                .unwrap_or_else(|| "Request failed".to_string()),
                        ));
                    }
                    effect.changed = true;
                    self.bump();
                } else if let Some(pending) = self
                    .pending_detail
                    .as_ref()
                    .filter(|p| p.id == *id)
                    .cloned()
                {
                    self.pending_detail = None;
                    if !*ok && self.selected_id.as_deref() == Some(pending.item_id.as_str()) {
                        self.detail = KnowledgeDetailState::Error {
                            item_id: pending.item_id,
                            error: KnowledgeError::Failed(
                                error
                                    .clone()
                                    .unwrap_or_else(|| "Failed to load details".to_string()),
                            ),
                        };
                    }
                    effect.changed = true;
                    self.bump();
                } else if self.pending_action.as_ref().is_some_and(|p| p.id == *id) {
                    self.pending_action = None;
                    if *ok {
                        self.action_error = None;
                        effect.need_query = true;
                        if self.selected_id.is_some() {
                            effect.need_detail_refresh = true;
                        }
                    } else {
                        self.action_error = Some(KnowledgeError::Failed(
                            error.clone().unwrap_or_else(|| "Action failed".to_string()),
                        ));
                    }
                    effect.changed = true;
                    self.bump();
                }
            }
            _ => {}
        }
        effect
    }

    /// Expires any in-flight requests older than [`KNOWLEDGE_REQUEST_TIMEOUT_MS`].
    pub fn expire(&mut self, now_ms: u64) -> bool {
        let mut changed = false;
        if self
            .pending_query
            .as_ref()
            .is_some_and(|p| now_ms.saturating_sub(p.started_ms) > KNOWLEDGE_REQUEST_TIMEOUT_MS)
        {
            self.pending_query = None;
            self.list_error = Some(KnowledgeError::TimedOut);
            changed = true;
        }
        if let Some(pending) = self
            .pending_detail
            .as_ref()
            .filter(|p| now_ms.saturating_sub(p.started_ms) > KNOWLEDGE_REQUEST_TIMEOUT_MS)
        {
            let item_id = pending.item_id.clone();
            self.pending_detail = None;
            if self.selected_id.as_deref() == Some(item_id.as_str()) {
                self.detail = KnowledgeDetailState::Error {
                    item_id,
                    error: KnowledgeError::TimedOut,
                };
            }
            changed = true;
        }
        if self
            .pending_action
            .as_ref()
            .is_some_and(|p| now_ms.saturating_sub(p.started_ms) > KNOWLEDGE_REQUEST_TIMEOUT_MS)
        {
            self.pending_action = None;
            self.action_error = Some(KnowledgeError::TimedOut);
            changed = true;
        }
        if changed {
            self.bump();
        }
        changed
    }

    /// Clears in-flight requests when the daemon pipe disconnects.
    pub fn on_disconnect(&mut self) {
        self.pending_query = None;
        self.pending_detail = None;
        self.pending_action = None;
        self.bump();
    }

    /// Steps selection up (`delta = -1`) or down (`delta = 1`) for `j`/`k` navigation.
    pub fn step_selection(&self, delta: isize) -> Option<String> {
        if self.items.is_empty() {
            return None;
        }
        let current = self
            .selected_id
            .as_deref()
            .and_then(|id| self.items.iter().position(|item| item.id == id));
        let next = match current {
            None => 0,
            Some(idx) if delta > 0 => (idx + 1).min(self.items.len() - 1),
            Some(idx) => idx.saturating_sub(1),
        };
        let next_id = &self.items[next].id;
        if Some(next_id.as_str()) == self.selected_id.as_deref() {
            return None;
        }
        Some(next_id.clone())
    }
}

#[cfg(test)]
mod tests {
    use rocky_proto::knowledge::{KnowledgeCitation, KnowledgeDetail, KnowledgeItem};

    use super::*;
    use crate::search_input::Key;

    fn sample_item(id: &str, kind: KnowledgeKind, status: &str) -> KnowledgeItem {
        KnowledgeItem {
            id: id.into(),
            kind,
            repo_key: "/repo/a".into(),
            repo_name: "a".into(),
            title: format!("Title {id}"),
            excerpt: format!("Excerpt {id}"),
            status: status.into(),
            tier: Some("T1".into()),
            files: vec!["src/lib.rs".into()],
            created_ms: 1_000,
            updated_ms: None,
            attempt_meta: None,
        }
    }

    fn sample_detail(id: &str, actions: Vec<KnowledgeAction>) -> KnowledgeDetail {
        KnowledgeDetail {
            id: id.into(),
            kind: KnowledgeKind::Rules,
            repo_key: "/repo/a".into(),
            repo_name: "a".into(),
            title: format!("Title {id}"),
            body: "Full rule body".into(),
            status: "needs_review".into(),
            tier: Some("proposal".into()),
            anchor_status: Some("fresh".into()),
            files: vec!["src/lib.rs".into()],
            symbols: vec!["do_work".into()],
            citations: vec![KnowledgeCitation {
                file: "src/lib.rs".into(),
                line: Some(42),
                quote: "fn do_work()".into(),
            }],
            allowed_actions: actions,
            created_ms: 1_000,
            updated_ms: Some(2_000),
            attempt_group: None,
        }
    }

    #[test]
    fn switching_categories_resets_irrelevant_status_filters() {
        let mut model = KnowledgeModel::default();
        assert_eq!(model.kind(), KnowledgeKind::Rules);
        assert!(model.select_status(KnowledgeStatusFilter::Retired));
        assert_eq!(model.status(), KnowledgeStatusFilter::Retired);

        // Invariants hides Retired -> resets to All.
        assert!(model.select_kind(KnowledgeKind::Invariants));
        assert_eq!(model.status(), KnowledgeStatusFilter::All);
        assert!(!model.select_status(KnowledgeStatusFilter::Retired));
        assert!(!model.select_status(KnowledgeStatusFilter::NeedsReview));
        assert!(model.select_status(KnowledgeStatusFilter::Stale));

        // Attempts hides Stale -> resets to All.
        assert!(model.select_kind(KnowledgeKind::Attempts));
        assert_eq!(model.status(), KnowledgeStatusFilter::All);
        assert!(!model.select_status(KnowledgeStatusFilter::Stale));
        assert!(model.select_status(KnowledgeStatusFilter::NeedsReview));
    }

    #[test]
    fn search_debounce_fires_at_250ms() {
        let mut model = KnowledgeModel::default();
        let next = model.search().apply(Key::Char("auth"));
        assert!(model.set_search(next, 1_000));
        assert!(!model.poll_search_debounce(1_200));
        assert!(!model.poll_search_debounce(1_249));
        assert!(model.poll_search_debounce(1_250));
        assert!(!model.poll_search_debounce(1_500));

        let msg = model.build_query(1, 1_250);
        assert!(matches!(
            msg,
            ClientMsg::KnowledgeQuery {
                id: 1,
                kind: KnowledgeKind::Rules,
                search: Some(ref s),
                cursor: None,
                limit: KNOWLEDGE_LIMIT_DEFAULT,
                ..
            } if s == "auth"
        ));
    }

    #[test]
    fn cursor_pagination_appends_and_deduplicates_items() {
        let mut model = KnowledgeModel::default();
        let _ = model.build_query(10, 100);
        let eff = model.on_server_msg(
            &ServerMsg::KnowledgeList {
                id: 10,
                kind: KnowledgeKind::Rules,
                items: vec![
                    sample_item("r1", KnowledgeKind::Rules, "active"),
                    sample_item("r2", KnowledgeKind::Rules, "stale"),
                ],
                total_estimate: 3,
                next_cursor: Some("2".into()),
                revision: 5,
            },
            true,
        );
        assert!(eff.changed);
        assert_eq!(model.items().len(), 2);
        assert_eq!(model.next_cursor(), Some("2"));
        assert_eq!(model.total_estimate(), 3);

        let more = model.build_load_more(11, 200).expect("load more msg");
        assert!(matches!(
            more,
            ClientMsg::KnowledgeQuery {
                id: 11,
                cursor: Some(ref c),
                ..
            } if c == "2"
        ));
        assert!(model.is_loading_more());

        let eff2 = model.on_server_msg(
            &ServerMsg::KnowledgeList {
                id: 11,
                kind: KnowledgeKind::Rules,
                items: vec![
                    sample_item("r2", KnowledgeKind::Rules, "stale"),
                    sample_item("r3", KnowledgeKind::Rules, "active"),
                ],
                total_estimate: 3,
                next_cursor: None,
                revision: 5,
            },
            true,
        );
        assert!(eff2.changed);
        assert_eq!(model.items().len(), 3);
        assert_eq!(model.items()[2].id, "r3");
        assert!(!model.has_more());
    }

    #[test]
    fn detail_and_governance_action_trigger_refresh_and_handle_knowledge_updated() {
        let mut model = KnowledgeModel::default();
        let _ = model.build_query(1, 100);
        model.on_server_msg(
            &ServerMsg::KnowledgeList {
                id: 1,
                kind: KnowledgeKind::Rules,
                items: vec![sample_item("r1", KnowledgeKind::Rules, "needs_review")],
                total_estimate: 1,
                next_cursor: None,
                revision: 1,
            },
            true,
        );

        let detail_req = model.select_item("r1".into(), 2, 150);
        assert!(matches!(
            detail_req,
            ClientMsg::KnowledgeDetail {
                id: 2,
                kind: KnowledgeKind::Rules,
                ref item_id,
                ..
            } if item_id == "r1"
        ));
        assert!(matches!(model.detail(), KnowledgeDetailState::Loading(id) if id == "r1"));

        let detail = sample_detail(
            "r1",
            vec![
                KnowledgeAction::Accept,
                KnowledgeAction::Promote,
                KnowledgeAction::Retire,
                KnowledgeAction::NotUseful,
            ],
        );
        model.on_server_msg(
            &ServerMsg::KnowledgeDetail {
                id: 2,
                detail: detail.clone(),
            },
            true,
        );
        assert_eq!(
            model.detail(),
            &KnowledgeDetailState::Ready(Box::new(detail))
        );

        let act_req = model
            .build_act(
                3,
                "r1".into(),
                KnowledgeAction::Accept,
                Some("/repo/a".into()),
                200,
            )
            .expect("act msg");
        assert!(matches!(
            act_req,
            ClientMsg::KnowledgeAct {
                id: 3,
                action: KnowledgeAction::Accept,
                ..
            }
        ));
        assert!(model.is_acting("r1"));

        let ack_eff = model.on_server_msg(
            &ServerMsg::Ack {
                id: 3,
                ok: true,
                error: None,
                cleanup_errors: 0,
                notes: Vec::new(),
            },
            true,
        );
        assert!(ack_eff.need_query);
        assert!(ack_eff.need_detail_refresh);
        assert!(!model.is_acting("r1"));

        let upd_eff = model.on_server_msg(&ServerMsg::KnowledgeUpdated { revision: 2 }, true);
        assert!(upd_eff.need_query);
        assert!(upd_eff.need_detail_refresh);
        assert_eq!(model.revision(), 2);
    }

    #[test]
    fn step_selection_navigates_rows_with_j_k() {
        let mut model = KnowledgeModel::default();
        let _ = model.build_query(1, 0);
        model.on_server_msg(
            &ServerMsg::KnowledgeList {
                id: 1,
                kind: KnowledgeKind::Rules,
                items: vec![
                    sample_item("r1", KnowledgeKind::Rules, "active"),
                    sample_item("r2", KnowledgeKind::Rules, "active"),
                ],
                total_estimate: 2,
                next_cursor: None,
                revision: 1,
            },
            true,
        );

        assert_eq!(model.step_selection(1), Some("r1".into()));
        let _ = model.select_item("r1".into(), 2, 10);
        assert_eq!(model.step_selection(1), Some("r2".into()));
        assert_eq!(model.step_selection(-1), None);
        let _ = model.select_item("r2".into(), 3, 20);
        assert_eq!(model.step_selection(1), None);
        assert_eq!(model.step_selection(-1), Some("r1".into()));
    }
}
