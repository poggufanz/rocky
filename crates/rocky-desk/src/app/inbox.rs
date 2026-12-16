//! Foreground inbox pump handling daemon messages and timeouts.

use std::sync::mpsc;

use gpui::Context;
use rocky_proto::pipe::ServerMsg;

use super::{DeskView, WindowSurface, now_ms};
use crate::card_detail_model::{DiffModel, DiffState};
use crate::cards_nav;
use crate::i18n::{KnowledgeMsg, knowledge_text, resolve_lang};
use crate::settings_view::View;
use crate::ui::title_bar::Tab;

impl DeskView {
    pub(super) fn on_inbox(
        &mut self,
        cx: &mut Context<Self>,
        window_active: bool,
        surface: WindowSurface,
    ) {
        self.drain_notice_errors();
        let now = now_ms();
        let mut changed = self.ctl.on_worker();
        // A presented frame since the last tick is the only evidence a note was on screen.
        let settled = self.settle_syntax_notes(surface, now);
        changed |= settled;
        let mut detail_dirty = false;
        let mut syntax_dirty = settled;
        let mut requests = Vec::new();
        let mut snapshot_seen = false;
        let mut inbox_query_needed = false;
        let mut knowledge_query_needed = false;
        let mut knowledge_detail_refresh = false;
        let mut outcomes = Vec::new();
        let mut open_onboarding: Option<crate::onboarding_view::OnboardingMode> = None;
        let mut health_seen = false;
        let mut pending_lang = None;
        let mut live_handoff = None;
        let mut quit = false;
        if let Some(inbox) = self.ctl.inbox.take() {
            let mut alive = true;
            loop {
                match inbox.try_recv() {
                    Ok(Some(msg)) => {
                        let show = matches!(msg, ServerMsg::Show);
                        if matches!(msg, ServerMsg::Quit) {
                            // The daemon is closing on request: mark the stop
                            // before the closing connection is handled, so the
                            // disconnect that follows never respawns it.
                            self.ctl.state.on_quit();
                            quit = true;
                        }
                        let settings_msg =
                            matches!(msg, ServerMsg::Snapshot { .. } | ServerMsg::Settings { .. });
                        if let ServerMsg::Snapshot { settings, .. }
                        | ServerMsg::Settings { settings } = &msg
                        {
                            pending_lang = Some(settings.lang);
                            if matches!(msg, ServerMsg::Settings { .. })
                                && let Some(diff) = self.block_diff.as_mut()
                                && diff.set_syntax_notes_enabled(settings.syntax_notes_in_diff)
                                && matches!(
                                    diff.state(),
                                    DiffState::Loading | DiffState::Page { .. }
                                )
                            {
                                // Note bytes can change page boundaries.
                                let (mut refreshed, request) = DiffModel::open(
                                    diff.card_id().to_owned(),
                                    diff.seq(),
                                    self.ctl.next_id(),
                                );
                                refreshed.set_syntax_notes_enabled(settings.syntax_notes_in_diff);
                                *diff = refreshed;
                                self.send_card_msg(request);
                                detail_dirty = true;
                            }
                        }
                        if let ServerMsg::Ack { id, ok, .. } = &msg
                            && self.ctl.state.on_ack(*id, *ok)
                        {
                            // Ack state changed (stop acked or id cleared).
                        }
                        let for_notify = msg.clone();
                        self.setup.on_server_msg(&for_notify);
                        syntax_dirty |= self.on_glossary_msg(&for_notify);
                        let inbox_effect = self.attention.on_server_msg(&for_notify, now);
                        inbox_query_needed |= inbox_effect.need_query;
                        let knowledge_effect = self
                            .knowledge
                            .on_server_msg(&for_notify, self.active_tab() == Tab::Knowledge);
                        knowledge_query_needed |= knowledge_effect.need_query;
                        knowledge_detail_refresh |= knowledge_effect.need_detail_refresh;
                        let _ = self.desk_config.on_server_msg(&for_notify);
                        if inbox_effect.triage_selection_lost
                            && self.card_detail.is_none()
                            && self.live_detail.is_none()
                            && self.ctl.view == View::CardDetail
                        {
                            self.ctl.view = View::Agents;
                            self.workspace_state.set_inspector_open(false);
                            detail_dirty = true;
                        }
                        if let ServerMsg::Snapshot { translate, .. }
                        | ServerMsg::Translate { status: translate } = &for_notify
                        {
                            self.translate.on_status(translate);
                        }
                        if matches!(&for_notify, ServerMsg::Snapshot { .. }) {
                            snapshot_seen = true;
                        }
                        let card_lang = pending_lang
                            .map(|setting| resolve_lang(setting, self.ctl.detected))
                            .unwrap_or(self.ctl.ui_lang);
                        let previous_view = self.ctl.view;
                        let card_outcome = cards_nav::route_card_msg_outcome(
                            &for_notify,
                            &mut self.ctl.view,
                            self.cards.listing_for(&for_notify),
                            &mut self.card_detail,
                            &mut self.block_diff,
                            card_lang,
                        );
                        detail_dirty |= card_outcome.detail_changed;
                        self.workspace_state
                            .close_inspector_if_selection_lost(previous_view, self.ctl.view);
                        self.linger.observe_inbox(
                            &msg,
                            self.ctl.model.agents(),
                            now,
                            self.ctl.cmd_id,
                        );
                        if let Some(live) = self.live_detail.as_mut() {
                            detail_dirty |=
                                live.track_grace(&self.linger, &self.ctl.model, now, Some(&msg));
                        }
                        let legacy_requests = self.ctl.model.apply(msg);
                        if self.ctl.view == View::CardDetail {
                            cards_nav::remember_live_handoff(
                                &mut live_handoff,
                                self.live_detail.as_ref(),
                                &self.cards,
                            );
                        }
                        for key in self.ctl.collect_timeline_requests(
                            &for_notify,
                            legacy_requests,
                            now_ms(),
                        ) {
                            if !requests.contains(&key) {
                                requests.push(key);
                            }
                        }
                        syntax_dirty |= self.on_syntax_msg(&for_notify, surface, now);
                        if settings_msg {
                            self.register_notices();
                        }
                        self.notify(&for_notify, window_active);
                        self.notify_once(&for_notify, window_active);
                        outcomes.extend(self.requests.on_message(&for_notify));
                        if let ServerMsg::Snapshot { health, .. } | ServerMsg::Health { health } =
                            &for_notify
                        {
                            health_seen = true;
                            if let Some(mode) = self.onboarding.on_health(
                                &health.setup,
                                self.ctl.model.settings(),
                                self.ctl.tray_start,
                            ) {
                                open_onboarding = Some(mode);
                            }
                        }
                        if show {
                            self.show_requested = true;
                        }
                        changed = true;
                    }
                    Ok(None) | Err(mpsc::TryRecvError::Disconnected) => {
                        // Transition exactly once: the taken inbox stays
                        // dropped so the next tick has nothing to re-handle.
                        alive = false;
                        break;
                    }
                    Err(mpsc::TryRecvError::Empty) => break,
                }
            }
            if alive {
                self.ctl.inbox = Some(inbox);
            } else {
                self.ctl.outbox = None;
                self.ctl.timeline_fetch.reset();
                // A restarted pipe must not bring a previous connection's note back.
                syntax_dirty |= self.syntax_notes.clear(now_ms());
                self.attention.on_disconnect();
                self.knowledge.on_disconnect();
                self.desk_config.on_disconnect();
                self.setup.cancel_connection_remove();
                let action = self.ctl.state.on_disconnect(now_ms());
                self.ctl.act(action);
                changed = true;
            }
        }
        if quit || self.removed_quit_due() {
            // Nothing left to render or relay: close the tray and end the
            // process. The daemon is already exiting on the same command.
            self.quit(cx);
            return;
        }
        outcomes.extend(self.requests.expire(now_ms()));
        if !outcomes.is_empty() {
            changed = true;
        }
        changed |= self.attention.expire(now);
        changed |= self.knowledge.expire(now);
        let timeout_label = knowledge_text(self.ctl.ui_lang, &KnowledgeMsg::TimedOut);
        changed |= self.desk_config.expire(now, &timeout_label);
        for (kind, outcome) in outcomes {
            self.on_outcome(kind, outcome);
        }
        if let Some(mode) = open_onboarding {
            match mode {
                crate::onboarding_view::OnboardingMode::Fresh => self.open_onboarding_fresh(cx),
                crate::onboarding_view::OnboardingMode::Upgrade => self.open_onboarding_upgrade(cx),
                crate::onboarding_view::OnboardingMode::Reopen => {
                    self.open_onboarding_reopen(crate::onboarding_view::OnboardingStep::Verify, cx)
                }
            }
        } else if health_seen
            && self.ctl.view == View::Onboarding
            && self.onboarding.retry_plan_on_health()
        {
            // Back from an unreachable daemon: ask for the plan again.
            self.request_plan();
            changed = true;
        }
        // Settle against the screen this tick ends on: a consent screen can replace Activity
        // above, and a note admitted earlier must not outlive the view that showed it.
        let settled = self.settle_syntax_notes(surface, now);
        changed |= settled;
        syntax_dirty |= settled;
        if let Some(lang) = pending_lang {
            self.sync_lang(lang, cx);
        }
        for key in requests {
            self.ctl.request_timeline(key);
        }
        if snapshot_seen {
            detail_dirty |= self.card_detail.is_some() || self.block_diff.is_some();
            for msg in self.cards_refresh_msgs() {
                self.send_card_msg(msg);
            }
            if self.active_tab() == Tab::Settings {
                self.refresh_desk_config();
            }
        }
        if inbox_query_needed {
            self.request_inbox_query();
            changed = true;
        }
        if knowledge_query_needed {
            self.request_knowledge_query();
            changed = true;
        }
        if knowledge_detail_refresh {
            self.request_knowledge_detail_refresh();
            changed = true;
        }
        if self.sync_translate_target() {
            changed = true;
        }
        if let Some(detail) = self.card_detail.as_mut()
            && let Some(msg) = detail.refresh_revision(|| self.ctl.next_id())
        {
            self.send_card_msg(msg);
            detail_dirty = true;
            changed = true;
        }
        if self.ctl.view == View::CardDetail && self.live_detail.is_some() {
            cards_nav::remember_live_handoff(
                &mut live_handoff,
                self.live_detail.as_ref(),
                &self.cards,
            );
            let target = self.translate_target();
            if let Some(msg) = cards_nav::promote_live_detail(
                &mut self.live_detail,
                &mut self.card_detail,
                live_handoff,
                target,
                || self.ctl.next_id(),
            ) {
                self.ctl.set_inspected_timeline(None, now);
                self.send_card_msg(msg);
                detail_dirty = true;
                changed = true;
            }
        }
        changed |= self.linger.expire(now);
        if self.live_detail.as_ref().is_some_and(|live| {
            self.ctl.view != View::CardDetail || !live.is_visible(&self.ctl.model, now)
        }) {
            self.clear_live_detail();
            let previous_view = self.ctl.view;
            if previous_view == View::CardDetail {
                self.ctl.view = View::Agents;
            }
            self.workspace_state
                .close_inspector_if_selection_lost(previous_view, self.ctl.view);
            detail_dirty = true;
            changed = true;
        }
        let minute = now / 60_000;
        if minute != self.last_clock_minute {
            self.last_clock_minute = minute;
            if !self.ctl.model.agents().is_empty() || !self.cards.history.items().is_empty() {
                self.display_now_ms = now;
                changed = true;
            }
        }
        if self.atlas_copied_until.is_some_and(|until| now >= until) {
            self.atlas_copied_until = None;
            changed = true;
        }
        if self.removed_copied_until.is_some_and(|until| now >= until) {
            self.removed_copied_until = None;
            changed = true;
        }
        if detail_dirty {
            self.detail_revision = self.detail_revision.wrapping_add(1);
        }
        if syntax_dirty {
            self.syntax_revision = self.syntax_revision.wrapping_add(1);
        }
        if changed {
            cx.notify();
        }
    }

    /// Dispatches any active agent timeline fetches whose debounce window has elapsed.
    pub(super) fn poll_timelines(&mut self) {
        self.ctl.poll_timelines(now_ms());
    }
}
