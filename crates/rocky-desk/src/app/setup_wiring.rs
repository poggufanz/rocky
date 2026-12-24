//! Wires the Settings setup sections to the desk: starts their requests,
//! routes their answers, and runs Remove Rocky through to the final screen.
//! Decisions live in `setup_settings`; drawing lives in `ui/setup_settings.rs`.

use gpui::{ClipboardItem, Context, Div, Window};
use rocky_proto::pipe::{ClientMsg, CmdName};

use super::{DeskView, now_ms};
use crate::autostart;
use crate::i18n::{Msg, SetupMsg, tr};
use crate::repo_banner::{BannerPlace, banner_places};
use crate::requests::{Outcome as RequestOutcome, RequestKind};
use crate::settings_view::View;
use crate::setup_settings::{CloseAction, Control, SetupSettings, UNINSTALL_COMMAND, close_action};
use crate::ui::repo_banner::repo_banner;
use crate::ui::setup_settings::{SettingsAction, setup_sections};
use crate::view::RepoGroup;

/// How long the final screen waits for the daemon's quit broadcast before the
/// desk exits on its own.
pub(super) const REMOVED_QUIT_GRACE_MS: u64 = 2_000;

impl DeskView {
    /// Settings opened: read the plan and the repo list, each unless one is
    /// already on its way.
    pub(super) fn refresh_setup(&mut self) {
        self.start_request(RequestKind::Plan);
        self.start_request(RequestKind::RepoList);
    }

    pub(super) fn not_connected_text(&self) -> String {
        tr(self.ctl.ui_lang, &Msg::Setup(SetupMsg::NotConnected))
    }

    /// Start one control's request. When nothing could be sent and nothing is
    /// in flight, the control shows why instead of waiting forever.
    fn start_control(&mut self, control: Control, kind: RequestKind) {
        self.setup.clear_error(&control);
        if self.start_request(kind) || control.busy(&self.requests) {
            return;
        }
        let text = self.not_connected_text();
        self.setup.show_error(control, text);
    }

    pub(super) fn handle_setup_action(&mut self, action: SettingsAction, cx: &mut Context<Self>) {
        match action {
            SettingsAction::Harness { harness, on } => {
                let kind = SetupSettings::harness_request(&harness, on);
                self.start_control(Control::Harness(harness), kind);
            }
            SettingsAction::Shell { on } => {
                self.start_control(Control::Shell, SetupSettings::shell_request(on));
            }
            SettingsAction::ProposeRule { enabled } => {
                if self
                    .ctl
                    .model
                    .health()
                    .setup
                    .propose_rule_env_override
                    .is_none()
                {
                    self.start_control(Control::ProposeRule, RequestKind::ProposeRule(enabled));
                }
            }
            SettingsAction::OpenSetupGuide => {
                self.open_onboarding_reopen(crate::onboarding_view::OnboardingStep::Verify, cx);
                return;
            }
            SettingsAction::OpenTour => {
                self.open_onboarding_reopen(crate::onboarding_view::OnboardingStep::Tour, cx);
                return;
            }
            SettingsAction::Reconnect => {
                self.reconnect(cx);
                return;
            }
            SettingsAction::Reinstall => self.start_control(Control::Reinstall, RequestKind::Apply),
            SettingsAction::RepoAllow(root) => {
                self.start_control(Control::Repo(root.clone()), RequestKind::RepoAllow(root));
            }
            SettingsAction::RepoRevoke(root) => {
                self.start_control(Control::Repo(root.clone()), RequestKind::RepoDecline(root));
            }
            SettingsAction::ToggleWorktrees(root) => {
                self.setup.toggle_worktrees(&root);
            }
            SettingsAction::ToggleRepoCategory(category) => {
                self.setup.toggle_repo_category(category);
            }
            SettingsAction::HarnessDisconnectAsk(harness) => self.setup.ask_disconnect(&harness),
            SettingsAction::HarnessDisconnectCancel => self.setup.cancel_disconnect(),
            SettingsAction::HarnessDisconnectConfirm(harness) => {
                if self.setup.confirm_disconnect(&harness) {
                    if harness == crate::setup_settings::SHELL_HARNESS {
                        self.start_control(Control::Shell, RequestKind::ShellOff);
                    } else {
                        self.start_control(
                            Control::Harness(harness.clone()),
                            RequestKind::HarnessOff(harness),
                        );
                    }
                }
            }
            SettingsAction::PurgeAsk(root) => self.setup.ask_purge(&root),
            SettingsAction::PurgeCancel => self.setup.cancel_purge(),
            SettingsAction::PurgeConfirm(root) => {
                if self.setup.confirm_purge(&root) {
                    self.start_control(Control::Purge(root.clone()), RequestKind::RepoPurge(root));
                }
            }
            SettingsAction::RemoveAsk => self.setup.ask_remove(),
            SettingsAction::RemoveCancel => self.setup.cancel_remove(),
            SettingsAction::RemoveConfirm => self.remove_rocky(),
        }
        cx.notify();
    }

    /// Autostart goes off first, then Node removes everything else. A request
    /// that cannot be sent fails the flow at once, with autostart left off.
    fn remove_rocky(&mut self) {
        let Some(autostart_error) = self.setup.begin_remove(&mut autostart::disable) else {
            return;
        };
        if let Some(e) = autostart_error {
            self.log.once("autostart", &e);
        }
        if !self.start_request(RequestKind::Remove) {
            let text = self.not_connected_text();
            self.setup.remove_not_sent(text);
        }
    }

    /// Route an outcome to the setup sections and act on what they ask for.
    pub(super) fn route_setup(
        &mut self,
        kind: RequestKind,
        outcome: RequestOutcome,
        expired: &str,
    ) {
        let step = self.setup.route(kind, outcome, expired);
        if step.send_plan {
            self.start_request(RequestKind::Plan);
        }
        if step.send_repo_list {
            self.start_request(RequestKind::RepoList);
        }
        if step.refresh_cards && self.ctl.outbox.is_some() {
            for msg in self.cards_refresh_msgs() {
                self.send_card_msg(msg);
            }
        }
        if step.show_removed {
            self.ctl.view = View::Removed;
        }
    }

    /// Copy the uninstall command from the final removed screen.
    pub(super) fn copy_uninstall_command(&mut self, cx: &mut Context<Self>) {
        cx.write_to_clipboard(ClipboardItem::new_string(UNINSTALL_COMMAND.to_string()));
        self.removed_copied_until = Some(now_ms().saturating_add(1_500));
        cx.notify();
    }

    /// The final screen's button, and closing the window on it: ask the daemon
    /// to quit, and exit. When the daemon does not answer in time the pump
    /// exits the desk anyway.
    pub(super) fn finish_removed(&mut self, cx: &mut Context<Self>) {
        let id = self.next_id();
        let sent = self.ctl.outbox.as_ref().is_some_and(|outbox| {
            outbox
                .send(ClientMsg::Cmd {
                    name: CmdName::Quit,
                    id,
                })
                .is_ok()
        });
        if sent {
            self.removed_quit_at
                .get_or_insert(now_ms() + REMOVED_QUIT_GRACE_MS);
            cx.notify();
        } else {
            self.quit(cx);
        }
    }

    /// True once the final screen has waited long enough for the daemon.
    pub(super) fn removed_quit_due(&self) -> bool {
        self.removed_quit_at.is_some_and(|at| now_ms() >= at)
    }

    /// Window close: hide it, or quit when the final screen shows. Returns
    /// true when the desk is quitting.
    pub(super) fn on_close_request(&mut self, cx: &mut Context<Self>) -> bool {
        if close_action(self.ctl.view) == CloseAction::Quit {
            self.finish_removed(cx);
            return true;
        }
        // Closing hides the window. Clear any typed write-only Settings secrets
        // and revoke any pending live syntax note.
        self.clear_settings_secrets();
        if self.syntax_notes.clear(now_ms()) {
            cx.notify();
        }
        false
    }

    /// Executes a window close request from either OS chrome (`on_window_should_close`)
    /// or the Linux client-side title bar's Close button.
    pub(super) fn handle_close_request(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let quitting = self.on_close_request(cx);
        if !quitting {
            self.window_visible = false;
            cx.notify();
            super::window::set_visible(window, false);
        }
    }

    /// The Agents banners, each pending repo once: those above all groups,
    /// then one list per group in `groups` order.
    pub(super) fn repo_banners(
        &mut self,
        groups: &[RepoGroup],
        cx: &mut Context<Self>,
    ) -> (Vec<Div>, Vec<Vec<Div>>) {
        let mut top = Vec::new();
        let mut per_group: Vec<Vec<Div>> = groups.iter().map(|_| Vec::new()).collect();
        for (place, repo) in banner_places(groups, self.setup.pending()) {
            let banner = repo_banner(
                self.theme_mode.palette(),
                self.ctl.ui_lang,
                &self.requests,
                &self.setup,
                &repo,
                cx,
                Self::handle_setup_action,
            );
            match place {
                BannerPlace::Top => top.push(banner),
                BannerPlace::Group(i) => per_group[i].push(banner),
            }
        }
        (top, per_group)
    }

    /// The setup part of the Settings panel.
    pub(super) fn setup_panel(&mut self, cx: &mut Context<Self>) -> Div {
        setup_sections(
            self.theme_mode.palette(),
            &self.setup,
            &self.requests,
            self.ctl.model.health(),
            self.ctl.model.editable(),
            self.home_dir.as_deref(),
            self.ctl.ui_lang,
            Self::handle_setup_action,
            cx,
        )
    }
}
