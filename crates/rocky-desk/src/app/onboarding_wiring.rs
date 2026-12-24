//! Request dispatch and onboarding / upgrade verification wiring for the desk.

use gpui::Context;
use rocky_proto::settings::CURRENT_ONBOARDING_VERSION;

use super::DeskView;
use crate::autostart;
use crate::i18n::{Msg, SetupMsg, tr};
use crate::onboarding_view::{
    CheckRetryAction, CheckRow, ChecklistContext, OnboardingMode, OnboardingStep, build_checklist,
};
use crate::requests::{Outcome as RequestOutcome, RequestKind};
use crate::settings_view::{
    View, set_autostart_asked, set_onboarding_dismissed_version, set_onboarding_version,
};
use crate::setup_settings::SetupSettings;
use crate::ui::onboarding::OnboardingAction;

impl DeskView {
    /// Start a request and send it. Nothing is sent while disconnected or
    /// while an equal request is already in flight.
    pub(super) fn start_request(&mut self, kind: RequestKind) -> bool {
        self.ctl.start_request(&mut self.requests, kind)
    }

    /// Route one request outcome to the screen that owns its kind.
    pub(super) fn on_outcome(&mut self, kind: RequestKind, outcome: RequestOutcome) {
        let expired = tr(self.ctl.ui_lang, &Msg::Setup(SetupMsg::RequestTimedOut));
        if matches!(
            kind,
            RequestKind::TranslateInstall(_) | RequestKind::TranslateRemove
        ) {
            self.translate.on_result(&outcome, &expired);
            return;
        }
        self.route_setup(kind.clone(), outcome.clone(), &expired);
        let step = self.onboarding.route(kind, outcome, &expired);
        if step.send_plan {
            self.request_plan();
        }
        if step.close && self.ctl.view == View::Onboarding {
            self.ctl.view = View::Agents;
        }
        if let Some(error) = step.log {
            self.log.once("onboarding-later", &error);
        }
    }

    /// Ask for the plan. When it cannot be sent the screen must not keep
    /// waiting for an answer that will never come.
    pub(super) fn request_plan(&mut self) {
        if !self.start_request(RequestKind::Plan) {
            let pending = self.requests.pending(&RequestKind::Plan);
            self.onboarding.plan_not_sent(pending);
        }
    }

    /// Manual retry after the setup plan request timed out.
    pub(super) fn retry_onboarding_plan(&mut self, cx: &mut Context<Self>) {
        if self.onboarding.retry_plan() {
            self.request_plan();
            cx.notify();
        }
    }

    /// Show onboarding in `Fresh` mode (first-use setup & consent).
    pub(super) fn open_onboarding_fresh(&mut self, cx: &mut Context<Self>) {
        let return_view = self.safe_return_view();
        self.help_popover_open = false;
        self.help_shortcuts_open = false;
        self.help_closing_click = false;
        self.onboarding.open_fresh(return_view);
        self.onboarding_scroll.set_offset(Default::default());
        self.ctl.view = View::Onboarding;
        self.request_plan();
        self.start_request(RequestKind::RepoList);
        cx.notify();
    }

    /// Show onboarding in `Upgrade` mode (upgrade verification & cleanup).
    pub(super) fn open_onboarding_upgrade(&mut self, cx: &mut Context<Self>) {
        let from_version = self
            .ctl
            .model
            .settings()
            .map_or(0, |s| s.onboarding_version);
        let return_view = self.safe_return_view();
        self.help_popover_open = false;
        self.help_shortcuts_open = false;
        self.help_closing_click = false;
        self.onboarding.open_upgrade(from_version, return_view);
        self.onboarding_scroll.set_offset(Default::default());
        self.ctl.view = View::Onboarding;
        self.request_plan();
        self.start_request(RequestKind::RepoList);
        cx.notify();
    }

    /// Show onboarding in non-destructive `Reopen` mode on the requested tab.
    pub(super) fn open_onboarding_reopen(&mut self, step: OnboardingStep, cx: &mut Context<Self>) {
        let from_version = self
            .ctl
            .model
            .settings()
            .map_or(0, |s| s.onboarding_version);
        let return_view = self.safe_return_view();
        self.help_popover_open = false;
        self.help_shortcuts_open = false;
        self.help_closing_click = false;
        self.onboarding.open_reopen(step, from_version, return_view);
        self.onboarding_scroll.set_offset(Default::default());
        self.ctl.view = View::Onboarding;
        self.request_plan();
        self.start_request(RequestKind::RepoList);
        cx.notify();
    }

    fn safe_return_view(&self) -> View {
        match self.ctl.view {
            View::Settings => View::Settings,
            _ => View::Agents,
        }
    }

    /// Live 4-row verification checklist derived from daemon & setup state.
    pub(super) fn onboarding_checklist(&self) -> [CheckRow; 4] {
        let has_activity = !self.ctl.model.agents().is_empty()
            || !self.setup.repos().is_empty()
            || !self.setup.pending().is_empty();
        build_checklist(&ChecklistContext {
            conn: self.ctl.model.conn(),
            daemon_version: self.ctl.model.daemon_version(),
            setup_health: &self.ctl.model.health().setup,
            plan_targets: &self.onboarding.plan_targets,
            health_newer_than_plan: self.onboarding.health_newer_than_plan,
            harness_off: &self.onboarding.harness_off,
            legacy_hooks: &self.onboarding.legacy_hooks,
            propose_rule_enabled: self.onboarding.propose_rule_enabled,
            has_activity,
            busy_plan: self.requests.pending(&RequestKind::Plan),
            busy_apply: self.requests.pending(&RequestKind::Apply)
                || self.requests.pending(&RequestKind::Approve),
            stage: &self.onboarding.stage,
        })
    }

    /// Fresh Step 1: register sign-in start when checked, mark the question asked,
    /// then ask Node to approve. A failed sign-in write never blocks it.
    pub(super) fn agree_onboarding(&mut self, cx: &mut Context<Self>) {
        if !self.onboarding.can_agree() {
            return;
        }
        if self.ctl.outbox.is_none() {
            self.onboarding.apply_not_sent();
            cx.notify();
            return;
        }
        let error = self
            .onboarding
            .begin_agree(&mut || std::env::current_exe().and_then(|exe| autostart::enable(&exe)));
        if let Some(e) = error {
            self.log.once("autostart", &e);
        }
        let id = self.next_id();
        self.send_set(id, set_autostart_asked(id));
        if !self.start_request(RequestKind::Approve) {
            self.onboarding.apply_not_sent();
        }
        cx.notify();
    }

    /// Upgrade Step 1: run idempotent `SetupAction::Apply` to clean legacy hooks
    /// and update targets, then re-fetch plan & health.
    pub(super) fn upgrade_apply_onboarding(&mut self, cx: &mut Context<Self>) {
        if !self.onboarding.can_agree() {
            return;
        }
        if self.ctl.outbox.is_none() {
            self.onboarding.apply_not_sent();
            cx.notify();
            return;
        }
        self.onboarding.begin_upgrade_apply();
        if !self.start_request(RequestKind::Apply) {
            self.onboarding.apply_not_sent();
        }
        cx.notify();
    }

    /// Later:
    /// - In `Fresh` mode: write consent record `Later`, mark `autostart_asked`, close to workspace.
    /// - In `Upgrade` mode: persist `onboarding_dismissed_version = CURRENT_ONBOARDING_VERSION`
    ///   and close to workspace (showing the dismissible Activity upgrade banner).
    pub(super) fn later_onboarding(&mut self, cx: &mut Context<Self>) {
        if !self.onboarding.can_later() {
            return;
        }
        self.onboarding.later();
        match self.onboarding.mode {
            OnboardingMode::Fresh => {
                let id = self.next_id();
                self.send_set(id, set_autostart_asked(id));
                self.start_request(RequestKind::Later);
            }
            OnboardingMode::Upgrade => {
                let id = self.next_id();
                self.send_set(
                    id,
                    set_onboarding_dismissed_version(id, CURRENT_ONBOARDING_VERSION),
                );
                self.upgrade_banner_dismissed = false;
            }
            OnboardingMode::Reopen => {}
        }
        self.ctl.view = View::Agents;
        cx.notify();
    }

    /// Finish Fresh or Upgrade onboarding: persist `onboarding_version = CURRENT_ONBOARDING_VERSION`
    /// and enter the workspace.
    pub(super) fn complete_onboarding_to_workspace(&mut self, cx: &mut Context<Self>) {
        if self.onboarding.mode != OnboardingMode::Reopen {
            let id = self.next_id();
            self.send_set(id, set_onboarding_version(id, CURRENT_ONBOARDING_VERSION));
        }
        self.ctl.view = View::Agents;
        cx.notify();
    }

    /// Non-destructive close for `Reopen` mode: never alters consent or onboarding version.
    pub(super) fn close_reopen_onboarding(&mut self, cx: &mut Context<Self>) {
        if self.ctl.view != View::Onboarding || self.onboarding.mode != OnboardingMode::Reopen {
            return;
        }
        let target = match self.onboarding.return_view {
            View::Settings => View::Settings,
            _ => View::Agents,
        };
        self.ctl.view = target;
        if target == View::Settings {
            self.read_autostart();
            self.refresh_setup();
        }
        cx.notify();
    }

    /// Dispatch one interactive action from `ui/onboarding.rs`.
    pub(super) fn on_onboarding_action(
        &mut self,
        action: OnboardingAction,
        cx: &mut Context<Self>,
    ) {
        match action {
            OnboardingAction::ToggleAutostart => {
                self.onboarding.autostart = !self.onboarding.autostart;
                cx.notify();
            }
            OnboardingAction::ToggleProposeRule => {
                if self.onboarding.can_toggle_propose_rule() {
                    let next = !self.onboarding.propose_rule_enabled;
                    self.start_request(RequestKind::ProposeRule(next));
                    cx.notify();
                }
            }
            OnboardingAction::ToggleTheme => {
                self.set_theme_pref(crate::theme_pref::explicit(self.theme_mode.toggle()));
                cx.notify();
            }
            OnboardingAction::ToggleHarness { harness, enabled } => {
                let kind = SetupSettings::harness_request(&harness, enabled);
                self.start_request(kind);
                cx.notify();
            }
            OnboardingAction::Agree => self.agree_onboarding(cx),
            OnboardingAction::UpgradeApply => self.upgrade_apply_onboarding(cx),
            OnboardingAction::Later => self.later_onboarding(cx),
            OnboardingAction::RetryPlan => self.retry_onboarding_plan(cx),
            OnboardingAction::RetryCheck(retry) => {
                match retry {
                    CheckRetryAction::Reconnect => self.reconnect(cx),
                    CheckRetryAction::Apply => {
                        self.start_request(RequestKind::Apply);
                    }
                    CheckRetryAction::Plan => self.request_plan(),
                    CheckRetryAction::HarnessOn(harness) => {
                        self.start_request(RequestKind::HarnessOn(harness));
                    }
                    CheckRetryAction::RepoList => {
                        self.start_request(RequestKind::RepoList);
                    }
                }
                cx.notify();
            }
            OnboardingAction::GoStep(step) => {
                if step == OnboardingStep::Tour && self.onboarding.step != OnboardingStep::Tour {
                    self.onboarding.tour.reset();
                }
                self.onboarding.step = step;
                self.onboarding_scroll.set_offset(Default::default());
                cx.notify();
            }
            OnboardingAction::SelectTourTab(tab) => {
                self.onboarding.tour_tab = tab;
                cx.notify();
            }
            OnboardingAction::TourNext => {
                self.onboarding.tour.advance();
                self.onboarding_scroll.set_offset(Default::default());
                cx.notify();
            }
            OnboardingAction::TourBack => {
                self.onboarding.tour.back();
                self.onboarding_scroll.set_offset(Default::default());
                cx.notify();
            }
            OnboardingAction::TourToggleSample => {
                match self.onboarding.tour.step {
                    0 => {
                        self.onboarding.tour.step1_fix_revealed =
                            !self.onboarding.tour.step1_fix_revealed
                    }
                    1 => {
                        self.onboarding.tour.step2_hook_preview =
                            !self.onboarding.tour.step2_hook_preview
                    }
                    2 => {
                        self.onboarding.tour.step3_changes_shown =
                            !self.onboarding.tour.step3_changes_shown
                    }
                    4 => {
                        self.onboarding.tour.step5_search_active =
                            !self.onboarding.tour.step5_search_active
                    }
                    _ => {}
                }
                cx.notify();
            }
            OnboardingAction::TourToggleHistory => {
                self.onboarding.tour.step3_history_shown =
                    !self.onboarding.tour.step3_history_shown;
                cx.notify();
            }
            OnboardingAction::TourTryApproval => {
                self.onboarding.tour.step4_approval =
                    crate::onboarding_view::TourApprovalState::Confirming;
                cx.notify();
            }
            OnboardingAction::TourConfirmSampleApproval => {
                self.onboarding.tour.step4_approval =
                    crate::onboarding_view::TourApprovalState::ApprovedSample;
                cx.notify();
            }
            OnboardingAction::TourCancelSampleApproval => {
                self.onboarding.tour.step4_approval =
                    crate::onboarding_view::TourApprovalState::Idle;
                cx.notify();
            }
            OnboardingAction::ToggleWhatsNewEarlier => {
                self.onboarding.whats_new_earlier_open = !self.onboarding.whats_new_earlier_open;
                cx.notify();
            }
            OnboardingAction::CompleteToWorkspace => {
                if self
                    .whats_new_state
                    .record_onboarding_baseline(env!("CARGO_PKG_VERSION"))
                {
                    let _ = self.whats_new_state.save(&self.whats_new_path);
                }
                self.complete_onboarding_to_workspace(cx);
            }
            OnboardingAction::CloseReopen => {
                if self.onboarding.step == OnboardingStep::WhatsNew
                    && self.whats_new_state.mark_seen(env!("CARGO_PKG_VERSION"))
                {
                    let _ = self.whats_new_state.save(&self.whats_new_path);
                }
                self.close_reopen_onboarding(cx);
            }
        }
    }
}
