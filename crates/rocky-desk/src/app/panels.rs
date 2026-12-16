//! Autostart banner and settings panel for the desk window.

use gpui::prelude::*;
use gpui::{AnyElement, Context, Div, SharedString, Window, div, px, rgb};
use rocky_proto::settings::Lang;
use rocky_proto::translate::TranslatePair;

use super::DeskView;
use crate::i18n::{Msg, SetupMsg, UiLang, tr, workspace_text};
use crate::onboarding_view::{autostart_banner_hidden, show_install_row};
use crate::requests::RequestKind;
use crate::settings_view::{SettingId, View, show_autostart_banner, syntax_packs_note};
use crate::translate_model::{
    StatusLine, TranslateAction, TranslateError, quote_lang, status_line,
};
use crate::ui::desk_settings::{ai_and_watch_sections, syntax_packs_section};
use crate::ui::harness_modal::{HarnessModal, HarnessPanel, harness_modal, harness_modal_leading};
use crate::ui::modal::card_modal;
use crate::ui::onboarding::install_row;
use crate::ui::settings_kit as kit;
use crate::ui::theme::{HairlineExt, ThemePalette};

impl DeskView {
    pub(super) fn is_harness_modal_open(&self) -> bool {
        !matches!(self.ctl.view, View::Onboarding | View::Removed)
            && self.harness_modal != HarnessModal::Closed
    }

    pub(super) fn show_harness_modal(
        &mut self,
        modal: HarnessModal,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if matches!(self.ctl.view, View::Onboarding | View::Removed) {
            return;
        }
        if modal == HarnessModal::Closed {
            self.root_focus.focus(window);
        } else {
            if self.harness_modal == HarnessModal::Closed {
                self.start_request(RequestKind::Plan);
            }
            self.modal_focus.focus(window);
        }
        if self.harness_modal != modal {
            self.setup.cancel_connection_remove();
        }
        self.harness_modal = modal;
        cx.notify();
    }

    fn close_harness_modal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.show_harness_modal(HarnessModal::Closed, window, cx);
    }

    pub(super) fn connections_panel(&self, summary: String, cx: &mut Context<Self>) -> Div {
        let theme = self.theme_mode.palette();
        let lang = self.ctl.ui_lang;
        kit::group(
            theme,
            vec![
                kit::row(
                    theme,
                    tr(lang, &Msg::Setup(SetupMsg::Connections)),
                    Some(summary),
                    Some(
                        kit::button(
                            theme,
                            SharedString::from("settings-manage-harnesses"),
                            workspace_text(lang, "Manage", "Kelola").to_string(),
                            kit::Weight::Normal,
                            true,
                            cx.listener(|this, _, window, cx| {
                                this.show_harness_modal(HarnessModal::Picker, window, cx);
                            }),
                        )
                        .tab_index(0)
                        .into_any_element(),
                    ),
                )
                .into_any_element(),
            ],
        )
    }

    pub(super) fn harness_dialog(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = self.theme_mode.palette();
        let lang = self.ctl.ui_lang;
        let rows = self.setup.connection_rows(&self.ctl.model.health().setup);
        let detail = match &self.harness_modal {
            HarnessModal::Detail(id) => rows.iter().find(|row| &row.harness == id),
            _ => None,
        };
        if detail.is_none() && matches!(self.harness_modal, HarnessModal::Detail(_)) {
            // A removed row can take the focused detail control with it.
            self.setup.cancel_connection_remove();
            self.harness_modal = HarnessModal::Picker;
            self.modal_focus.focus(window);
        }
        let notices = crate::setup_settings::unassigned_connection_notices(
            &rows,
            &self.ctl.model.warnings(&crate::clock::local_hhmm),
        );
        let leading = harness_modal_leading(
            theme,
            lang,
            &self.harness_modal,
            cx,
            Self::show_harness_modal,
        );
        let body = harness_modal(
            theme,
            HarnessPanel {
                lang,
                detail,
                model: &self.setup,
                requests: &self.requests,
                rows: &rows,
                notices: &notices,
                home: self.home_dir.as_deref(),
                editable: self.ctl.model.editable(),
            },
            cx,
            Self::show_harness_modal,
            Self::handle_setup_action,
        );
        let key = match &self.harness_modal {
            HarnessModal::Detail(id) => format!("connections:{id}"),
            _ => "connections".to_string(),
        };
        card_modal(
            theme,
            lang,
            &key,
            leading,
            body,
            &self.modal_focus,
            cx,
            Self::close_harness_modal,
        )
        .into_any_element()
    }

    /// The one-time sign-in question, shown while it is unanswered.
    pub(super) fn banner(&mut self, cx: &mut Context<Self>) -> Option<Div> {
        // The onboarding screen carries the sign-in question itself.
        if autostart_banner_hidden(self.ctl.view, self.onboarding.answered())
            || !show_autostart_banner(self.ctl.tray_start, self.ctl.model.settings())
        {
            return None;
        }
        let lang = self.ctl.ui_lang;
        let theme = self.theme_mode.palette();
        let mut banner = div()
            .flex()
            .flex_col()
            .gap_2()
            .p_2()
            .rounded_sm()
            .bg(rgb(theme.status_running.bg));
        banner = banner.child(div().text_sm().child(tr(lang, &Msg::AutostartQuestion)));
        let mut buttons = div().flex().gap_2();
        for (label, yes) in [(Msg::Yes, true), (Msg::No, false)] {
            let id = if yes { "autostart-yes" } else { "autostart-no" };
            buttons = buttons.child(
                div()
                    .id(SharedString::from(id))
                    .tab_index(0)
                    .min_w(px(24.0))
                    .min_h(px(24.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .px_3()
                    .py(px(2.0))
                    .rounded_sm()
                    .border_hairline()
                    .border_color(theme.border_control_rest)
                    .bg(rgb(theme.bg_surface))
                    .text_sm()
                    .cursor_pointer()
                    .hover(|s| {
                        s.bg(rgb(theme.bg_surface_hover))
                            .border_color(theme.border_control_hover)
                    })
                    .focus(|s| theme.focus_style(s))
                    .child(tr(lang, &label))
                    .on_click(cx.listener(move |this, _, _, cx| this.answer_autostart(yes, cx))),
            );
        }
        banner = banner.child(buttons);
        if self.ctl.autostart_failed {
            banner = banner.child(
                div()
                    .text_xs()
                    .text_color(rgb(theme.status_failed.fg))
                    .child(tr(lang, &Msg::AutostartFailed)),
            );
        }
        Some(banner)
    }

    /// Toggles reflect the last broadcast settings; sign-in state is read
    /// locally. Nothing here changes until the daemon confirms a `set`.
    pub(super) fn settings_panel(&mut self, cx: &mut Context<Self>) -> Div {
        let lang = self.ctl.ui_lang;
        let theme = self.theme_mode.palette();
        let setup = |m: SetupMsg| tr(lang, &Msg::Setup(m));
        let editable = self.ctl.model.editable();
        let settings = self.ctl.model.settings().cloned();
        let mut panel = div().flex().flex_col().gap_2();
        if !editable {
            panel = panel.child(kit::note_line(theme, tr(lang, &Msg::SettingsReadOnly)));
        }
        let Some(settings) = settings else {
            return panel;
        };

        let mut langs: Vec<AnyElement> = Vec::new();
        for (value, label) in [
            (Lang::Auto, Msg::LangAuto),
            (Lang::En, Msg::LangEn),
            (Lang::Id, Msg::LangId),
        ] {
            langs.push(
                kit::segment(
                    theme,
                    SharedString::from(format!("lang:{value:?}")),
                    tr(lang, &label),
                    settings.lang == value,
                    editable,
                    cx.listener(move |this, _, _, _| this.choose_lang(value)),
                )
                .into_any_element(),
            );
        }
        let switch = |this_setting: SettingId, note: Option<String>, cx: &mut Context<Self>| {
            kit::toggle_row(
                theme,
                SharedString::from(format!("setting:{}", this_setting.wire_name())),
                tr(lang, &this_setting.label()),
                note,
                this_setting.get(&settings),
                editable,
                cx.listener(move |this, _, _, _| this.toggle_setting(this_setting)),
            )
            .into_any_element()
        };
        let mut general: Vec<AnyElement> = vec![
            kit::row(
                theme,
                setup(SetupMsg::SettingsLanguage),
                Some(setup(SetupMsg::SettingsLanguageNote)),
                Some(kit::segments(theme, langs).into_any_element()),
            )
            .into_any_element(),
            self.translate_settings_row(lang, editable, settings.translate_quotes, cx),
            switch(SettingId::SyntaxNotesInDiff, None, cx),
            switch(SettingId::SyntaxNotesLive, None, cx),
            kit::toggle_row(
                theme,
                SharedString::from("setting:autostart"),
                tr(lang, &Msg::Autostart),
                Some(setup(SetupMsg::SettingsAutostartNote)),
                self.ctl.autostart_on.unwrap_or(false),
                editable,
                cx.listener(|this, _, _, cx| this.toggle_autostart(cx)),
            )
            .into_any_element(),
        ];
        if self.ctl.autostart_failed {
            general.push(
                div()
                    .px_3()
                    .pb_2()
                    .child(kit::error_text(theme, tr(lang, &Msg::AutostartFailed)))
                    .into_any_element(),
            );
        }
        if show_install_row(self.onboarding.consent()) {
            general.push(
                kit::row(
                    theme,
                    setup(SetupMsg::SettingsAgentTools),
                    None,
                    Some(
                        install_row(
                            theme,
                            lang,
                            cx.listener(|this, _, _, cx| this.open_onboarding_fresh(cx)),
                        )
                        .into_any_element(),
                    ),
                )
                .into_any_element(),
            );
        }
        panel = panel
            .child(kit::section(theme, setup(SetupMsg::SettingsGeneral), None))
            .child(kit::group(theme, general))
            .child(syntax_packs_section(
                theme,
                lang,
                &self.desk_config,
                syntax_packs_note(&self.syntax_glossary, lang),
                editable,
                cx,
                Self::on_desk_config_action,
            ))
            .child(ai_and_watch_sections(
                theme,
                lang,
                &self.desk_config,
                &self.settings_field_focus,
                editable,
                cx,
                Self::on_desk_config_action,
                Self::on_desk_config_key,
            ));

        let tool_text_note = if !settings.tool_text && settings.history {
            tr(lang, &Msg::ToolTextHistoryNote)
        } else {
            setup(SetupMsg::SettingsToolTextNote)
        };
        let records = vec![
            switch(
                SettingId::History,
                Some(setup(SetupMsg::SettingsHistoryNote)),
                cx,
            ),
            switch(SettingId::ToolText, Some(tool_text_note), cx),
            switch(
                SettingId::Cards,
                Some(setup(SetupMsg::SettingsCardsNote)),
                cx,
            ),
            switch(
                SettingId::SubagentTree,
                Some(setup(SetupMsg::SettingsSubagentNote)),
                cx,
            ),
        ];
        panel = panel
            .child(kit::section(theme, setup(SetupMsg::SettingsRecords), None))
            .child(kit::group(theme, records));

        let mut notify: Vec<AnyElement> = Vec::new();
        for (setting, label) in [
            (SettingId::NotifyNeedsYou, SetupMsg::SettingsNotifyNeedsYou),
            (SettingId::NotifyFailed, SetupMsg::SettingsNotifyFailed),
            (SettingId::NotifyDone, SetupMsg::SettingsNotifyDone),
        ] {
            notify.push(
                kit::toggle_row(
                    theme,
                    SharedString::from(format!("setting:{}", setting.wire_name())),
                    setup(label),
                    None,
                    setting.get(&settings),
                    editable,
                    cx.listener(move |this, _, _, _| this.toggle_setting(setting)),
                )
                .into_any_element(),
            );
        }
        panel = panel
            .child(kit::section(
                theme,
                setup(SetupMsg::SettingsNotifications),
                None,
            ))
            .child(kit::group(theme, notify));

        if let Some(err) = self.ctl.model.set_error() {
            panel = panel.child(kit::error_text(
                theme,
                tr(
                    lang,
                    &Msg::SetFailed {
                        reason: err.to_string(),
                    },
                ),
            ));
        }
        panel
    }

    fn translate_settings_row(
        &mut self,
        lang: UiLang,
        editable: bool,
        enabled: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = self.theme_mode.palette();
        let status = self.ctl.model.translate_status();
        let sl = status_line(enabled, status, lang);
        let can_remove = !status.ready.is_empty() || status.failed.is_some();
        let toggle = kit::toggle_row(
            theme,
            SharedString::from("setting:translate_quotes"),
            setup_text(lang, SetupMsg::TranslateQuotesToggle),
            Some(setup_text(lang, status_msg(sl))),
            enabled,
            editable,
            cx.listener(|this, _, _, cx| {
                this.translate_act(TranslateAction::Toggle);
                cx.notify();
            }),
        );

        let pair = TranslatePair::to(quote_lang(lang));
        let install_busy = self.requests.pending(&RequestKind::TranslateInstall(pair));
        let remove_busy = self.requests.pending(&RequestKind::TranslateRemove);
        let asked = self.translate.asking();
        let asking_remove = self.translate.asking_remove();

        let mut buttons: Vec<AnyElement> = Vec::new();
        let install = match sl {
            _ if asked.is_some() => None,
            StatusLine::NeedsDownload => Some((
                "translate:download",
                SetupMsg::TranslateDownload,
                TranslateAction::Download,
            )),
            StatusLine::Failed(_) => Some((
                "translate:retry",
                SetupMsg::TranslateRetry,
                TranslateAction::Retry,
            )),
            _ => None,
        };
        if let Some((id, label, action)) = install {
            buttons.push(translate_button(
                theme,
                lang,
                id,
                busy_label(install_busy, label),
                (kit::Weight::Normal, editable && !install_busy),
                action,
                cx,
            ));
        }
        if can_remove && !asking_remove {
            buttons.push(translate_button(
                theme,
                lang,
                "translate:remove",
                busy_label(remove_busy, SetupMsg::TranslateRemove),
                (kit::Weight::QuietDanger, editable && !remove_busy),
                TranslateAction::Remove,
                cx,
            ));
        }

        let mut extras: Vec<AnyElement> = Vec::new();
        if !buttons.is_empty() {
            extras.push(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(6.0))
                    .children(buttons)
                    .into_any_element(),
            );
        }
        if let Some(asked) = asked {
            let confirm_busy = self.requests.pending(&RequestKind::TranslateInstall(asked));
            extras.push(translate_ask(theme, lang, editable, confirm_busy, cx));
        }
        if asking_remove {
            extras.push(translate_remove_ask(theme, lang, editable, remove_busy, cx));
        }
        if let Some(err) = self.translate.error() {
            extras
                .push(kit::error_text(theme, setup_text(lang, error_msg(err))).into_any_element());
        }

        let mut block = div().flex().flex_col().child(toggle);
        if !extras.is_empty() {
            block = block.child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.0))
                    .px(px(14.0))
                    .pb(px(10.0))
                    .children(extras),
            );
        }
        block.into_any_element()
    }
}

fn setup_text(lang: UiLang, msg: SetupMsg) -> String {
    tr(lang, &Msg::Setup(msg))
}

/// `Working…` while the request is in flight, `idle` otherwise.
fn busy_label(busy: bool, idle: SetupMsg) -> SetupMsg {
    if busy { SetupMsg::SwitchWorking } else { idle }
}

fn status_msg(sl: StatusLine) -> SetupMsg {
    match sl {
        StatusLine::Off => SetupMsg::TranslateOff,
        StatusLine::NeedsDownload => SetupMsg::TranslateNeedsDownload,
        StatusLine::Downloading(percent) => SetupMsg::TranslateDownloading { percent },
        StatusLine::Ready => SetupMsg::TranslateReady,
        StatusLine::Failed(failure) => SetupMsg::TranslateFailed { failure },
    }
}

fn error_msg(err: &TranslateError) -> SetupMsg {
    match err {
        TranslateError::Busy => SetupMsg::TranslateBusy,
        TranslateError::Disabled => SetupMsg::TranslateDisabledError,
        TranslateError::Engine => SetupMsg::TranslateEngineError,
        TranslateError::RemoveFailed => SetupMsg::TranslateRemoveError,
        TranslateError::Unknown => SetupMsg::TranslateUnknownError,
        TranslateError::Other(reason) => SetupMsg::TranslateRequestFailed {
            reason: reason.clone(),
        },
    }
}

fn translate_button(
    theme: &ThemePalette,
    lang: UiLang,
    id: &'static str,
    label: SetupMsg,
    (weight, enabled): (kit::Weight, bool),
    action: TranslateAction,
    cx: &mut Context<DeskView>,
) -> AnyElement {
    kit::button(
        theme,
        SharedString::from(id),
        setup_text(lang, label),
        weight,
        enabled,
        cx.listener(move |this, _, _, cx| {
            this.translate_act(action);
            cx.notify();
        }),
    )
    .into_any_element()
}

/// The inline remove confirmation with Remove and Cancel.
fn translate_remove_ask(
    theme: &ThemePalette,
    lang: UiLang,
    editable: bool,
    remove_busy: bool,
    cx: &mut Context<DeskView>,
) -> AnyElement {
    div()
        .flex()
        .flex_wrap()
        .items_center()
        .gap(px(8.0))
        .child(kit::note_line(
            theme,
            setup_text(lang, SetupMsg::TranslateRemoveAsk),
        ))
        .child(translate_button(
            theme,
            lang,
            "translate:remove-confirm",
            busy_label(remove_busy, SetupMsg::RemoveConfirm),
            (kit::Weight::Danger, editable && !remove_busy),
            TranslateAction::ConfirmRemove,
            cx,
        ))
        .child(translate_button(
            theme,
            lang,
            "translate:remove-cancel",
            SetupMsg::TranslateCancel,
            (kit::Weight::Quiet, editable && !remove_busy),
            TranslateAction::CancelRemove,
            cx,
        ))
        .into_any_element()
}

/// The inline download question with Download and Cancel.
fn translate_ask(
    theme: &ThemePalette,
    lang: UiLang,
    editable: bool,
    confirm_busy: bool,
    cx: &mut Context<DeskView>,
) -> AnyElement {
    div()
        .flex()
        .flex_wrap()
        .items_center()
        .gap(px(8.0))
        .child(kit::note_line(
            theme,
            setup_text(lang, SetupMsg::TranslateConsentAsk),
        ))
        .child(translate_button(
            theme,
            lang,
            "translate:confirm",
            busy_label(confirm_busy, SetupMsg::TranslateDownload),
            (kit::Weight::Normal, editable && !confirm_busy),
            TranslateAction::Confirm,
            cx,
        ))
        .child(translate_button(
            theme,
            lang,
            "translate:cancel",
            SetupMsg::TranslateCancel,
            (kit::Weight::Quiet, editable),
            TranslateAction::Cancel,
            cx,
        ))
        .into_any_element()
}
