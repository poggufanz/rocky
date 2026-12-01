//! Desk wiring for live syntax notes: admission, the frame ack, and Close.

use std::collections::BTreeSet;

use gpui::{Context, Window};
use rocky_proto::pipe::{AgentKey, ServerMsg};

use super::{DeskView, now_ms, window_visible};
use crate::cards_model::ActivityGroups;
use crate::settings_view::View;
use crate::syntax_note_model::live_keys;
use crate::ui::title_bar::Tab;

/// Whether the workspace draws the Activity list, the only place a note panel can appear.
pub(crate) fn activity_is_drawn(view: View, tab: Tab) -> bool {
    matches!(view, View::Agents | View::CardDetail | View::BlockDiff) && tab == Tab::Agents
}

impl DeskView {
    /// Routes the messages the note channel reads: notes to admit, cards that finish a turn.
    pub(super) fn on_syntax_msg(&mut self, msg: &ServerMsg, window_visible: bool, now: u64) {
        match msg {
            ServerMsg::Card { item } => self.syntax_notes.mark_card_known(&item.card_id, now),
            ServerMsg::Cards { items, .. } => {
                for card in items {
                    self.syntax_notes.mark_card_known(&card.card_id, now);
                }
            }
            ServerMsg::SyntaxNote { note } => {
                let live = self.live_activity_keys(now);
                self.syntax_notes
                    .on_note(note.clone(), &live, window_visible, now);
            }
            _ => {}
        }
    }

    /// Confirms a painted panel frame, then drops a note whose row, turn, or window is gone.
    pub(super) fn settle_syntax_notes(&mut self, window_visible: bool, now: u64) -> bool {
        if !self.syntax_notes.is_showing() {
            return false;
        }
        let live = self.live_activity_keys(now);
        if let Some(msg) = self.syntax_notes.confirm_frame(&live, window_visible) {
            self.send_card_msg(msg);
        }
        self.syntax_notes.prune(&live, window_visible, now)
    }

    /// Closes the shown note: one ack for the frame it already showed, then the closed ack.
    pub(super) fn close_syntax_note(&mut self, window: &Window, cx: &mut Context<Self>) {
        let now = now_ms();
        let visible = window_visible(window);
        let live = self.live_activity_keys(now);
        if let Some(msg) = self.syntax_notes.confirm_frame(&live, visible) {
            self.send_card_msg(msg);
        }
        if let Some(msg) = self.syntax_notes.close(now) {
            self.send_card_msg(msg);
            cx.notify();
        }
    }

    /// Keys of the live activity rows the workspace draws right now.
    ///
    /// Empty off the Activity page: a note can only reach the frame inside a live row, so
    /// nothing is admitted while another tab, screen, or filter hides that row.
    fn live_activity_keys(&self, now: u64) -> BTreeSet<AgentKey> {
        if !activity_is_drawn(self.ctl.view, self.active_tab()) {
            return BTreeSet::new();
        }
        let scope = self.workspace_state.project.clone();
        let rows = self.cards.activity(
            self.ctl.ui_lang,
            (scope.as_ref(), self.workspace_state.session.as_deref()),
            self.ctl.model.agents(),
            &self.linger,
            now,
        );
        live_keys(&ActivityGroups::new(rows), self.activity_filter)
    }
}

#[cfg(test)]
mod tests {
    use super::activity_is_drawn;
    use crate::settings_view::View;
    use crate::ui::title_bar::Tab;

    #[test]
    fn notes_are_admitted_only_while_the_activity_list_is_drawn() {
        for view in [View::Agents, View::CardDetail, View::BlockDiff] {
            assert!(activity_is_drawn(view, Tab::Agents), "{view:?}");
            assert!(!activity_is_drawn(view, Tab::Flow), "{view:?}");
            assert!(!activity_is_drawn(view, Tab::Settings), "{view:?}");
        }
        for view in [View::Settings, View::Consent, View::Removed] {
            for tab in [Tab::Agents, Tab::Flow, Tab::Settings] {
                assert!(!activity_is_drawn(view, tab), "{view:?} {tab:?}");
            }
        }
    }
}
