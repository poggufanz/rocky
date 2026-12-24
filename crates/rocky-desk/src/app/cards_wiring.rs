//! Desk wiring for change card navigation, search input keystrokes, and debounce.

use gpui::{Context, KeyDownEvent, Window};
use rocky_proto::pipe::ClientMsg;

use super::{DeskView, now_ms};
use crate::cards_model::InspectorPlacement;
use crate::cards_nav::{self, SearchKeyAction};
use crate::now_model::LiveSelection;
use crate::search_input::Key;
use crate::settings_view::View;
use crate::ui::cards_view::CardAction;
use crate::ui::title_bar::Tab;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum FocusSearchEffect {
    CloseOverlay,
    FocusInput,
}

impl DeskView {
    pub(super) fn handle_focus_search(
        &mut self,
        width: f32,
        mut effect: impl FnMut(&mut Self, FocusSearchEffect),
    ) {
        if self
            .workspace_state
            .inspector_placement(width, self.ctl.view)
            == Some(InspectorPlacement::Overlay)
        {
            effect(self, FocusSearchEffect::CloseOverlay);
        }
        if self.activity_controls_in_feed(width) {
            self.activity_scroll.set_offset(Default::default());
            if let Some(sub) = self.subviews.as_ref() {
                sub.scroll_activity_to_top();
            }
        }
        effect(self, FocusSearchEffect::FocusInput);
    }

    pub(super) fn send_card_msg(&self, msg: ClientMsg) {
        if let Some(outbox) = self.ctl.outbox.as_ref() {
            let _ = outbox.send(msg);
        }
    }

    pub(super) fn cards_refresh_msgs(&mut self) -> Vec<ClientMsg> {
        let target = self.translate_target();
        self.last_target = target;
        let mut cmd_id = self.ctl.cmd_id;
        let mut msgs = cards_nav::on_reconnect(
            &mut self.cards.history,
            self.card_detail.as_mut(),
            self.block_diff.as_mut(),
            target,
            || {
                cmd_id += 1;
                cmd_id
            },
        );
        if let Some(search) = self.cards.search.as_mut() {
            cmd_id += 1;
            msgs.push(
                search
                    .set_target(target, cmd_id)
                    .unwrap_or_else(|| search.request_first_page(cmd_id)),
            );
        }
        self.ctl.cmd_id = cmd_id;
        msgs
    }

    pub(super) fn on_card_action(
        &mut self,
        action: CardAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match action {
            CardAction::FocusSearch => {
                let width = f32::from(window.viewport_size().width);
                self.handle_focus_search(width, |this, effect| match effect {
                    FocusSearchEffect::CloseOverlay => this.close_modal(window, cx),
                    FocusSearchEffect::FocusInput => this.search_focus.focus(window),
                });
                cx.notify();
            }
            CardAction::OpenDetail(card_id) => {
                self.clear_live_detail();
                self.attention.clear_selection();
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
            CardAction::OpenLive(project, key) => {
                let now = now_ms();
                self.attention.clear_selection();
                let mut live = LiveSelection::new(project, key.clone());
                live.track_grace(&self.linger, &self.ctl.model, now, None);
                self.ctl.set_inspected_timeline(Some(key), now);
                self.card_detail = None;
                self.block_diff = None;
                self.live_detail = Some(live);
                self.ctl.view = View::CardDetail;
                self.workspace_state.set_inspector_open(true);
                self.detail_revision = self.detail_revision.wrapping_add(1);
                self.focus_card(window);
                cx.notify();
            }
            CardAction::LoadMore => {
                let id = self.next_id();
                if let Some(msg) = self.cards.request_more(self.active_tab() == Tab::Flow, id) {
                    self.send_card_msg(msg);
                    cx.notify();
                }
            }
            CardAction::BackFromDetail => {
                self.workspace_state.set_inspector_open(false);
                self.root_focus.focus(window);
                cx.notify();
            }
            CardAction::OpenDiff(seq) => {
                let id = self.next_id();
                if let Some(msg) = cards_nav::open_diff(
                    &mut self.ctl.view,
                    self.card_detail.as_ref(),
                    &mut self.block_diff,
                    seq,
                    id,
                ) {
                    if let Some(diff) = self.block_diff.as_mut() {
                        diff.set_syntax_notes_enabled(
                            self.ctl
                                .model
                                .settings()
                                .is_none_or(|s| s.syntax_notes_in_diff),
                        );
                    }
                    self.send_card_msg(msg);
                    self.modal_focus.focus(window);
                    cx.notify();
                }
            }
            CardAction::BackFromDiff => {
                cards_nav::back_from_diff(&mut self.ctl.view, &mut self.block_diff);
                self.focus_card(window);
                cx.notify();
            }
            CardAction::DiffPage(page) => {
                let id = self.next_id();
                if let Some(diff) = self.block_diff.as_mut()
                    && let Some(msg) = diff.go(page, id)
                {
                    self.send_card_msg(msg);
                    cx.notify();
                }
            }
            CardAction::ToggleSyntaxNote(row, note) => {
                if let Some(diff) = self.block_diff.as_mut() {
                    diff.toggle_syntax_note(row, note);
                    cx.notify();
                }
            }
            CardAction::ToggleSyntaxConcept { note_id, concept } => {
                if self.syntax_notes.toggle_concept(&note_id, concept) {
                    self.syntax_revision = self.syntax_revision.wrapping_add(1);
                    cx.notify();
                }
            }
            CardAction::RevealSyntaxAnswer { note_id } => {
                self.syntax_revision = self.syntax_revision.wrapping_add(1);
                self.reveal_syntax_answer(&note_id, window, cx);
            }
            CardAction::CloseSyntaxNote(note_id) => {
                self.syntax_revision = self.syntax_revision.wrapping_add(1);
                self.close_syntax_note(&note_id, window, cx);
            }
            CardAction::ToggleOriginal(quote_key) => {
                if let Some(detail) = self.card_detail.as_mut() {
                    detail.toggle_original(&quote_key);
                    self.detail_revision = self.detail_revision.wrapping_add(1);
                    cx.notify();
                }
            }
            CardAction::TogglePrompt => {
                if let Some(detail) = self.card_detail.as_mut() {
                    detail.toggle_prompt();
                    self.detail_revision = self.detail_revision.wrapping_add(1);
                    cx.notify();
                }
            }
            CardAction::TogglePromptWrappers => {
                if let Some(detail) = self.card_detail.as_mut() {
                    detail.toggle_wrappers();
                    self.detail_revision = self.detail_revision.wrapping_add(1);
                    cx.notify();
                }
            }
            CardAction::ToggleLivePrompt => {
                if let Some(live) = self.live_detail.as_mut() {
                    live.toggle_prompt();
                    self.detail_revision = self.detail_revision.wrapping_add(1);
                    cx.notify();
                }
            }
            CardAction::ToggleLiveWrappers => {
                if let Some(live) = self.live_detail.as_mut() {
                    live.toggle_wrappers();
                    self.detail_revision = self.detail_revision.wrapping_add(1);
                    cx.notify();
                }
            }
        }
    }

    pub(super) fn focus_card(&self, window: &mut Window) {
        let width = {
            #[cfg(test)]
            {
                self.viewport_override
                    .map(|(w, _)| w)
                    .unwrap_or_else(|| f32::from(window.viewport_size().width))
            }
            #[cfg(not(test))]
            {
                f32::from(window.viewport_size().width)
            }
        };
        if InspectorPlacement::for_window(width, false) == InspectorPlacement::Overlay {
            self.modal_focus.focus(window);
        } else if self.modal_focus.is_focused(window) {
            self.root_focus.focus(window);
        }
    }

    pub(super) fn on_search_key(&mut self, ev: &KeyDownEvent, cx: &mut Context<Self>) {
        let m = ev.keystroke.modifiers;
        let other_mod = m.alt
            || (!cfg!(target_os = "macos") && m.platform)
            || (cfg!(target_os = "macos") && m.control);
        let next = match cards_nav::map_search_key(
            &self.search,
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
                let pasted = self.search.apply(Key::Paste(&text));
                if pasted == self.search {
                    return;
                }
                pasted
            }
            SearchKeyAction::Ignored => return,
        };
        self.search = next;
        self.search_debounce.edited(now_ms());
        cx.notify();
    }

    pub(super) fn poll_search_debounce(&mut self, cx: &mut Context<Self>) {
        if self.search_debounce.take(now_ms())
            && self.search.text != self.cards.activity_list().query()
        {
            let id = self.next_id();
            let target = self.translate_target();
            if let Some(msg) = self.cards.search(self.search.text.clone(), target, id) {
                self.send_card_msg(msg);
            }
            cx.notify();
        }
    }
}
