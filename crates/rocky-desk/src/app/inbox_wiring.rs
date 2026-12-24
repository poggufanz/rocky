//! Desk wiring for Protocol v10 two-lane Inbox queries, actions, and focus mode.

use gpui::{Context, Window};
use rocky_proto::pipe::ClientMsg;

use super::{DeskView, now_ms};
use crate::cards_nav;
use crate::inbox_model::InboxUiAction;
use crate::settings_view::View;
use crate::ui::harness_modal::HarnessModal;
use crate::ui::title_bar::Tab;

impl DeskView {
    /// Sends an `InboxQuery` for the active repo scope and `include_snoozed` flag if connected.
    pub(super) fn request_inbox_query(&mut self) {
        if self.ctl.outbox.is_none() {
            return;
        }
        let id = self.next_id();
        let msg = self.attention.build_query(id, now_ms());
        self.send_card_msg(msg);
    }

    fn request_inbox_query_or_error(&mut self) {
        if self.ctl.outbox.is_none() {
            self.attention.set_not_connected();
            return;
        }
        self.request_inbox_query();
    }

    fn send_inbox_msg_or_error(&mut self, msg: ClientMsg) -> bool {
        if let Some(outbox) = self.ctl.outbox.as_ref() {
            let _ = outbox.send(msg);
            true
        } else {
            self.attention.set_not_connected();
            false
        }
    }

    /// Enters Inbox focus mode from the Activity sidebar shortcut ("Needs attention (n)").
    pub(super) fn enter_inbox_focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if matches!(self.ctl.view, View::Onboarding | View::Removed) {
            return;
        }
        let _ = self
            .workspace_state
            .select_tab(Tab::Agents, &mut self.ctl.view);
        self.workspace_state
            .select_scope(None, None, &mut self.ctl.view);
        self.clear_detail();
        self.harness_modal = HarnessModal::Closed;
        self.atlas.legend_open = false;
        self.legend_closing_click = false;
        self.help_popover_open = false;
        self.help_shortcuts_open = false;
        self.help_closing_click = false;
        self.flow_hover = None;
        let _ = self.attention.enter_focus_mode();
        self.request_inbox_query();
        if let Some(sub) = self.subviews.as_ref() {
            sub.scroll_activity_to_top();
        }
        self.root_focus.focus(window);
        cx.notify();
    }

    /// Dispatches one UI intent from the two-lane Cockpit Dock or Right Inspector.
    pub(super) fn on_inbox_action(
        &mut self,
        action: InboxUiAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match action {
            InboxUiAction::ToggleCollapsed => {
                self.attention.toggle_collapsed();
                cx.notify();
            }
            InboxUiAction::ToggleIncludeSnoozed => {
                let next = !self.attention.include_snoozed();
                if self.attention.set_include_snoozed(next) {
                    self.request_inbox_query_or_error();
                }
                cx.notify();
            }
            InboxUiAction::Refresh => {
                self.request_inbox_query_or_error();
                cx.notify();
            }
            InboxUiAction::ExitFocusMode => {
                self.select_scope(None, None, window);
                cx.notify();
            }
            InboxUiAction::SelectRisky { item_id, card_id } => {
                self.clear_live_detail();
                self.attention.select_risky(item_id, card_id.clone());
                let id = self.next_id();
                let target = self.translate_target();
                let msg = cards_nav::open_detail(
                    &mut self.ctl.view,
                    &mut self.card_detail,
                    &mut self.block_diff,
                    card_id,
                    id,
                    target,
                );
                if let Some(msg) = msg {
                    self.send_card_msg(msg);
                }
                self.workspace_state.set_inspector_open(true);
                self.detail_revision = self.detail_revision.wrapping_add(1);
                self.focus_card(window);
                cx.notify();
            }
            InboxUiAction::SelectTriage { item_id } => {
                self.clear_live_detail();
                self.card_detail = None;
                self.block_diff = None;
                self.attention.select_triage(item_id);
                self.ctl.view = View::CardDetail;
                self.workspace_state.set_inspector_open(true);
                self.detail_revision = self.detail_revision.wrapping_add(1);
                self.focus_card(window);
                cx.notify();
            }
            InboxUiAction::ActSingle {
                item_id,
                lane,
                action,
                snooze_ms,
                repo_key,
            } => {
                if self.ctl.outbox.is_none() {
                    self.attention.set_not_connected();
                    cx.notify();
                    return;
                }
                let id = self.next_id();
                if let Some(msg) = self.attention.start_single_act(
                    id,
                    item_id,
                    lane,
                    action,
                    snooze_ms,
                    repo_key,
                    now_ms(),
                ) {
                    let _ = self.send_inbox_msg_or_error(msg);
                    self.detail_revision = self.detail_revision.wrapping_add(1);
                }
                cx.notify();
            }
            InboxUiAction::ToggleBatchSelect(item_id) => {
                self.attention.toggle_batch_select(&item_id);
                cx.notify();
            }
            InboxUiAction::SelectAllTriage => {
                self.attention.select_all_triage();
                cx.notify();
            }
            InboxUiAction::ClearBatchSelection => {
                self.attention.clear_batch_selection();
                cx.notify();
            }
            InboxUiAction::BatchAct { action } => {
                if self.ctl.outbox.is_none() {
                    self.attention.set_not_connected();
                    cx.notify();
                    return;
                }
                let id = self.next_id();
                if let Some(msg) = self.attention.start_batch_act(id, action, now_ms()) {
                    let _ = self.send_inbox_msg_or_error(msg);
                }
                cx.notify();
            }
            InboxUiAction::RetireAskSingle { item_id } => {
                self.attention.ask_retire_single(&item_id);
                cx.notify();
            }
            InboxUiAction::RetireAskBatch => {
                self.attention.ask_retire_batch();
                cx.notify();
            }
            InboxUiAction::RetireCancel => {
                self.attention.cancel_retire_ask();
                cx.notify();
            }
            InboxUiAction::RetireConfirmSingle {
                item_id,
                lane,
                repo_key,
            } => {
                if self.attention.confirm_retire_single(&item_id) {
                    if self.ctl.outbox.is_none() {
                        self.attention.set_not_connected();
                    } else {
                        let id = self.next_id();
                        if let Some(msg) = self.attention.start_single_act(
                            id,
                            item_id,
                            lane,
                            rocky_proto::inbox::InboxAction::Retire,
                            None,
                            repo_key,
                            now_ms(),
                        ) {
                            let _ = self.send_inbox_msg_or_error(msg);
                            self.detail_revision = self.detail_revision.wrapping_add(1);
                        }
                    }
                }
                cx.notify();
            }
            InboxUiAction::RetireConfirmBatch => {
                if self.attention.confirm_retire_batch() {
                    if self.ctl.outbox.is_none() {
                        self.attention.set_not_connected();
                    } else {
                        let id = self.next_id();
                        if let Some(msg) = self.attention.start_batch_act(
                            id,
                            rocky_proto::inbox::InboxAction::Retire,
                            now_ms(),
                        ) {
                            let _ = self.send_inbox_msg_or_error(msg);
                        }
                    }
                }
                cx.notify();
            }
            InboxUiAction::RetryLast => {
                if self.ctl.outbox.is_none() {
                    self.attention.set_not_connected();
                    cx.notify();
                    return;
                }
                let id = self.next_id();
                if let Some(msg) = self.attention.retry_last(id, now_ms()) {
                    let _ = self.send_inbox_msg_or_error(msg);
                    self.detail_revision = self.detail_revision.wrapping_add(1);
                }
                cx.notify();
            }
            InboxUiAction::Reconnect => {
                self.attention.dismiss_error();
                self.reconnect(cx);
            }
            InboxUiAction::DismissError => {
                self.attention.dismiss_error();
                self.detail_revision = self.detail_revision.wrapping_add(1);
                cx.notify();
            }
        }
    }

    pub(super) fn sync_inbox_scope_after_filter(&mut self) {
        if self.attention.focus_mode() && self.active_tab() == Tab::Agents {
            let repo_key = self.workspace_state.project.as_ref().map(|p| p.0.clone());
            if self.attention.set_repo_scope(repo_key) {
                self.request_inbox_query();
            }
        }
    }
}
