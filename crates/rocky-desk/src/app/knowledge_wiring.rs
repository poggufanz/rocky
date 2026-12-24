//! Desk wiring for `Tab::Knowledge` (Rules & Memory Explorer):
//! queries, cursor pagination, on-demand detail fetch, governance actions,
//! 250 ms search debounce, and keyboard navigation (`Escape`, `j`/`k`, `/`).

use gpui::{Context, KeyDownEvent, Window};
use rocky_proto::pipe::ClientMsg;

use super::{DeskView, now_ms};
use crate::cards_nav::{self, SearchKeyAction};
use crate::knowledge_model::KnowledgeUiAction;
use crate::search_input::Key;
use crate::ui::title_bar::Tab;

impl DeskView {
    /// Sends a fresh first-page `KnowledgeQuery` if connected.
    pub(super) fn request_knowledge_query(&mut self) {
        if self.ctl.outbox.is_none() {
            self.knowledge.set_not_connected();
            return;
        }
        let id = self.next_id();
        let msg = self.knowledge.build_query(id, now_ms());
        self.send_knowledge_msg(msg);
    }

    /// Sends a `KnowledgeDetail` refresh for the currently selected item, if any.
    pub(super) fn request_knowledge_detail_refresh(&mut self) {
        if self.ctl.outbox.is_none() {
            return;
        }
        let id = self.next_id();
        if let Some(msg) = self.knowledge.build_detail_refresh(id, now_ms()) {
            self.send_knowledge_msg(msg);
        }
    }

    fn send_knowledge_msg(&self, msg: ClientMsg) {
        if let Some(outbox) = self.ctl.outbox.as_ref() {
            let _ = outbox.send(msg);
        }
    }

    /// Dispatches one UI intent from the Knowledge Explorer sidebar, subbar, list, or inspector.
    pub(super) fn on_knowledge_action(
        &mut self,
        action: KnowledgeUiAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match action {
            KnowledgeUiAction::SelectKind(kind) => {
                if self.knowledge.select_kind(kind) {
                    self.workspace_state.set_inspector_open(false);
                    self.request_knowledge_query();
                    self.detail_revision = self.detail_revision.wrapping_add(1);
                    cx.notify();
                }
            }
            KnowledgeUiAction::SelectRepo(repo_key) => {
                if self.knowledge.select_repo(repo_key) {
                    self.workspace_state.set_inspector_open(false);
                    self.request_knowledge_query();
                    self.detail_revision = self.detail_revision.wrapping_add(1);
                    cx.notify();
                }
            }
            KnowledgeUiAction::SelectStatus(status) => {
                if self.knowledge.select_status(status) {
                    self.workspace_state.set_inspector_open(false);
                    self.request_knowledge_query();
                    self.detail_revision = self.detail_revision.wrapping_add(1);
                    cx.notify();
                }
            }
            KnowledgeUiAction::FocusSearch => {
                self.knowledge_search_focus.focus(window);
                cx.notify();
            }
            KnowledgeUiAction::ClearSearch => {
                if self.knowledge.clear_search() {
                    self.request_knowledge_query();
                }
                cx.notify();
            }
            KnowledgeUiAction::Refresh => {
                self.request_knowledge_query();
                cx.notify();
            }
            KnowledgeUiAction::Reconnect => {
                self.knowledge.dismiss_error();
                self.reconnect(cx);
            }
            KnowledgeUiAction::LoadMore => {
                if self.ctl.outbox.is_none() {
                    self.knowledge.set_not_connected();
                    cx.notify();
                    return;
                }
                let id = self.next_id();
                if let Some(msg) = self.knowledge.build_load_more(id, now_ms()) {
                    self.send_knowledge_msg(msg);
                    cx.notify();
                }
            }
            KnowledgeUiAction::SelectItem(item_id) => {
                if self.ctl.outbox.is_none() {
                    self.knowledge.set_not_connected();
                    cx.notify();
                    return;
                }
                let id = self.next_id();
                let msg = self.knowledge.select_item(item_id, id, now_ms());
                self.send_knowledge_msg(msg);
                self.workspace_state.set_inspector_open(true);
                self.detail_revision = self.detail_revision.wrapping_add(1);
                self.focus_card(window);
                cx.notify();
            }
            KnowledgeUiAction::Act {
                item_id,
                action,
                repo_key,
            } => {
                if self.ctl.outbox.is_none() {
                    self.knowledge.set_action_not_connected();
                    cx.notify();
                    return;
                }
                let id = self.next_id();
                if let Some(msg) = self
                    .knowledge
                    .build_act(id, item_id, action, repo_key, now_ms())
                {
                    self.send_knowledge_msg(msg);
                    self.detail_revision = self.detail_revision.wrapping_add(1);
                    cx.notify();
                }
            }
            KnowledgeUiAction::CloseInspector => {
                self.workspace_state.set_inspector_open(false);
                self.root_focus.focus(window);
                self.detail_revision = self.detail_revision.wrapping_add(1);
                cx.notify();
            }
            KnowledgeUiAction::DismissError => {
                self.knowledge.dismiss_error();
                self.detail_revision = self.detail_revision.wrapping_add(1);
                cx.notify();
            }
            KnowledgeUiAction::ToggleAttempts => {
                self.knowledge.toggle_attempts();
                self.detail_revision = self.detail_revision.wrapping_add(1);
                cx.notify();
            }
            KnowledgeUiAction::ToggleRawSignature => {
                self.knowledge.toggle_raw_signature();
                self.detail_revision = self.detail_revision.wrapping_add(1);
                cx.notify();
            }
        }
    }

    pub(super) fn on_knowledge_search_key(&mut self, ev: &KeyDownEvent, cx: &mut Context<Self>) {
        let m = ev.keystroke.modifiers;
        let other_mod = m.alt
            || (!cfg!(target_os = "macos") && m.platform)
            || (cfg!(target_os = "macos") && m.control);
        let next = match cards_nav::map_search_key(
            self.knowledge.search(),
            &ev.keystroke.key,
            ev.keystroke.key_char.as_deref(),
            m.secondary(),
            other_mod,
        ) {
            SearchKeyAction::Updated(next) => next,
            SearchKeyAction::RequestPaste => {
                let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) else {
                    return;
                };
                let pasted = self.knowledge.search().apply(Key::Paste(&text));
                if &pasted == self.knowledge.search() {
                    return;
                }
                pasted
            }
            SearchKeyAction::Ignored => return,
        };
        if self.knowledge.set_search(next, now_ms()) {
            cx.notify();
        }
    }

    pub(super) fn poll_knowledge_search_debounce(&mut self, cx: &mut Context<Self>) {
        if self.knowledge.poll_search_debounce(now_ms()) {
            self.request_knowledge_query();
            cx.notify();
        }
    }

    /// Handles keyboard navigation on `Tab::Knowledge` (`Escape`, `/`, `j`/`k`/`Up`/`Down`).
    /// Returns `true` when the key was handled.
    pub(super) fn on_knowledge_key(
        &mut self,
        ev: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.active_tab() != Tab::Knowledge || self.is_harness_modal_open() {
            return false;
        }
        let m = ev.keystroke.modifiers;
        if m.control || m.alt || m.platform || m.function {
            return false;
        }
        let key = ev.keystroke.key.as_str();
        let search_focused = self.knowledge_search_focus.is_focused(window);
        match key {
            "escape" if !ev.is_held => {
                if search_focused {
                    self.root_focus.focus(window);
                    cx.notify();
                    return true;
                }
                if self.workspace_state.inspector_open {
                    self.on_knowledge_action(KnowledgeUiAction::CloseInspector, window, cx);
                    return true;
                }
                false
            }
            _ if search_focused => false,
            "/" => {
                self.on_knowledge_action(KnowledgeUiAction::FocusSearch, window, cx);
                true
            }
            "j" | "down" => {
                if let Some(next_id) = self.knowledge.step_selection(1) {
                    self.on_knowledge_action(KnowledgeUiAction::SelectItem(next_id), window, cx);
                    return true;
                }
                false
            }
            "k" | "up" => {
                if let Some(next_id) = self.knowledge.step_selection(-1) {
                    self.on_knowledge_action(KnowledgeUiAction::SelectItem(next_id), window, cx);
                    return true;
                }
                false
            }
            _ => false,
        }
    }
}
