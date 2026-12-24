//! Connection picker and harness-specific settings inside the modal.

use gpui::prelude::*;
use gpui::{AnyElement, Context, Div, FontWeight, SharedString, Window, div, px, rgb};

use crate::cards_model::TooltipLine;
use crate::i18n::{Msg, SetupMsg, UiLang, tr, workspace_text};
use crate::requests::{RequestKind, Requests};
use crate::setup_settings::{
    Control, HarnessConnection, HarnessRow, SHELL_HARNESS, SetupSettings, Tone, harness_name,
    home_short, home_short_text,
};
use crate::ui::harness::{HarnessKind, harness_icon_with_theme};
use crate::ui::modal::modal_title;
use crate::ui::notices::notice_known_path;
use crate::ui::settings_kit as kit;
use crate::ui::setup_settings::{
    OnAction, SettingsAction, action_button, error_line, weighted_button,
};
use crate::ui::sidebar::control;
use crate::ui::theme::{HairlineExt, ThemePalette};
use crate::ui::tooltip::{TooltipPlacement, rocky_tooltip};
use crate::ui::url_label::{
    InlineTextStyle, format_local_notice_path, inline_url_or_path_text,
    inline_url_or_path_text_with_known, url_chip,
};
use crate::view::Conn;

#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) enum HarnessModal {
    #[default]
    Closed,
    Picker,
    Detail(String),
}

pub(crate) type OnHarnessModal<T> = fn(&mut T, HarnessModal, &mut Window, &mut Context<T>);

pub(crate) fn harness_modal_leading<T: 'static>(
    theme: &ThemePalette,
    lang: UiLang,
    selected: &HarnessModal,
    cx: &mut Context<T>,
    navigate: OnHarnessModal<T>,
) -> AnyElement {
    let title = tr(lang, &Msg::Setup(SetupMsg::Connections));
    if let HarnessModal::Detail(_) = selected {
        control(theme, "harness-modal-back", false)
            .child(format!("‹ {title}"))
            .on_click(cx.listener(move |this, _, window, cx| {
                navigate(this, HarnessModal::Picker, window, cx);
            }))
            .into_any_element()
    } else {
        modal_title(theme, title).into_any_element()
    }
}

pub(crate) struct HarnessPanel<'a> {
    pub lang: UiLang,
    pub conn: Conn,
    pub detail: Option<&'a HarnessRow>,
    pub model: &'a SetupSettings,
    pub requests: &'a Requests,
    pub rows: &'a [HarnessRow],
    pub notices: &'a [Msg],
    pub home: Option<&'a str>,
    pub editable: bool,
}

pub(crate) fn harness_modal<T: 'static>(
    theme: &'static ThemePalette,
    data: HarnessPanel<'_>,
    cx: &mut Context<T>,
    navigate: OnHarnessModal<T>,
    action: OnAction<T>,
) -> Div {
    let lang = data.lang;
    let mut body = div().flex().flex_col().gap_3();
    if let Some(row) = data.detail {
        return body.child(harness_detail(theme, &data, row, cx, action));
    }
    for row in data.rows {
        let id = row.harness.clone();
        body = body.child(
            control(theme, format!("harness-picker:{id}"), false)
                .w_full()
                .p_3()
                .rounded(px(8.0))
                .bg(rgb(theme.bg_surface))
                .child(harness_header(theme, lang, row))
                .on_click(cx.listener(move |this, _, window, cx| {
                    navigate(this, HarnessModal::Detail(id.clone()), window, cx);
                })),
        );
    }
    if data.conn.is_inactive() && data.rows.is_empty() {
        body = body.child(
            div()
                .id("harness-disconnected")
                .flex()
                .flex_col()
                .items_start()
                .gap(px(8.0))
                .p(px(14.0))
                .rounded(px(8.0))
                .bg(rgb(theme.bg_surface))
                .border_hairline()
                .border_color(theme.border_subtle)
                .child(
                    div()
                        .text_size(px(13.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(rgb(theme.text_primary))
                        .child(workspace_text(
                            lang,
                            "Can't check your agents yet.",
                            "Daftar agen belum bisa diperiksa.",
                        )),
                )
                .child(kit::note_line(
                    theme,
                    workspace_text(
                        lang,
                        "The local service isn't connected. Reconnect to inspect or change agent integrations.",
                        "Layanan lokal belum terhubung. Hubungkan ulang untuk memeriksa atau mengubah integrasi agen.",
                    )
                    .into(),
                ))
                .child(div().pt(px(2.0)).child(weighted_button(
                    theme,
                    "harness-disconnected-reconnect".into(),
                    workspace_text(lang, "Reconnect", "Hubungkan ulang").into(),
                    (kit::Weight::Primary, true),
                    SettingsAction::Reconnect,
                    cx,
                    action,
                ))),
        );
        return body;
    }
    if !data.notices.is_empty() {
        body = body.child(crate::ui::notices::setup_diagnostics(
            theme,
            lang,
            data.notices,
            data.home,
        ));
    } else if data.rows.is_empty() {
        let pending = data.requests.pending(&RequestKind::Plan);
        let label = if pending {
            workspace_text(lang, "Checking connections…", "Memeriksa koneksi…")
        } else {
            workspace_text(lang, "No agents detected", "Tidak ada agen terdeteksi")
        };
        body = body.child(kit::note_line(theme, label.into()));
    }
    if data.model.shows_agent_tools() {
        let busy = Control::Reinstall.busy(data.requests);
        let label = if busy {
            SetupMsg::SwitchWorking
        } else {
            SetupMsg::ReinstallAll
        };
        body = body.child(kit::row(
            theme,
            tr(lang, &Msg::Setup(SetupMsg::SettingsReinstallNote)),
            None,
            Some(
                action_button(
                    theme,
                    "harness-reinstall-all".into(),
                    tr(lang, &Msg::Setup(label)),
                    data.editable && !busy,
                    SettingsAction::Reinstall,
                    cx,
                    action,
                )
                .into_any_element(),
            ),
        ));
        if let Some(error) = data.model.error(&Control::Reinstall) {
            body = body.child(error_line(theme, lang, error));
        }
    }
    body
}

fn harness_header(theme: &ThemePalette, lang: UiLang, row: &HarnessRow) -> Div {
    let icon = HarnessKind::from_id(Some(&row.harness));
    let name = if row.harness == SHELL_HARNESS {
        tr(lang, &Msg::Setup(SetupMsg::SettingsShell))
    } else {
        harness_name(&row.harness)
    };
    let (copy, tone) = match row.connection() {
        HarnessConnection::Connected => (workspace_text(lang, "Connected", "Terhubung"), Tone::Ok),
        HarnessConnection::Detected => (
            workspace_text(lang, "Detected", "Terdeteksi"),
            Tone::Neutral,
        ),
        HarnessConnection::Off => (workspace_text(lang, "Off", "Mati"), Tone::Neutral),
        HarnessConnection::NeedsAttention => (
            workspace_text(lang, "Needs attention", "Butuh perhatian"),
            Tone::Warn,
        ),
    };
    let summary = match row.connection() {
        HarnessConnection::Off => tr(lang, &Msg::Setup(SetupMsg::HarnessOff)),
        HarnessConnection::NeedsAttention => tr(lang, &Msg::Setup(SetupMsg::ReviewConnections)),
        _ => tr(lang, &row.state),
    };
    div()
        .flex()
        .items_start()
        .gap_2()
        .w_full()
        .min_w_0()
        .child(harness_icon_with_theme(theme, &icon, px(24.0)))
        .child(
            div()
                .flex()
                .flex_col()
                .flex_1()
                .min_w_0()
                .child(div().text_sm().font_weight(FontWeight::MEDIUM).child(name))
                .child(kit::note_line(theme, summary)),
        )
        .child(kit::chip(theme, copy.into(), tone))
}

fn harness_detail<T: 'static>(
    theme: &'static ThemePalette,
    data: &HarnessPanel<'_>,
    row: &HarnessRow,
    cx: &mut Context<T>,
    on_action: OnAction<T>,
) -> Div {
    let lang = data.lang;
    let shell = row.harness == SHELL_HARNESS;
    let id = row.harness.clone();
    let control = if shell {
        Control::Shell
    } else {
        Control::Harness(id.clone())
    };
    let busy = control.busy(data.requests)
        || Control::Reinstall.busy(data.requests)
        || data.requests.pending(&RequestKind::Plan);
    let editable = data.editable && data.model.shows_agent_tools() && !busy;
    let set = |on: bool| {
        // SettingsAction records the switch's previous state.
        if shell {
            SettingsAction::Shell { on: !on }
        } else {
            SettingsAction::Harness {
                harness: id.clone(),
                on: !on,
            }
        }
    };
    let toggle = set(!row.on);
    let disconnect_asked = data.model.disconnect_asked() == Some(id.as_str());
    let was_on = row.on;
    let ask_disconnect = SettingsAction::HarnessDisconnectAsk(id.clone());
    let mut detail = div()
        .flex()
        .flex_col()
        .gap_3()
        .p_3()
        .rounded(px(8.0))
        .bg(rgb(theme.bg_surface))
        .border_hairline()
        .border_color(theme.border_subtle)
        .child(harness_header(theme, lang, row))
        .child(
            kit::toggle_row(
                theme,
                SharedString::from(format!("manage-harness-toggle:{id}")),
                workspace_text(lang, "Rocky connection", "Koneksi Rocky").into(),
                None,
                row.on,
                editable,
                cx.listener(move |this, _, _, cx| {
                    if was_on {
                        on_action(this, ask_disconnect.clone(), cx);
                    } else {
                        on_action(this, toggle.clone(), cx);
                    }
                }),
            )
            .when(editable, |toggle| toggle.tab_index(0)),
        );
    detail = detail.child(kit::section(
        theme,
        workspace_text(lang, "Config path", "Lokasi konfigurasi").into(),
        None,
    ));
    if row.paths.is_empty() {
        detail = detail.child(kit::note_line(
            theme,
            workspace_text(lang, "Unavailable", "Tidak tersedia").into(),
        ));
    }
    for (idx, path) in row.paths.iter().enumerate() {
        if let Some(target) = format_local_notice_path(path) {
            detail = detail.child(div().flex().child(url_chip(
                format!("harness-path:{id}:{idx}"),
                theme,
                lang,
                &target,
                TooltipPlacement::Top,
                11.5,
            )));
        } else {
            let short = home_short(path, data.home);
            let tip = TooltipLine::text(path);
            let line = kit::mono_line(theme, short)
                .id(SharedString::from(format!("harness-path:{id}:{idx}")));
            detail = detail.child(rocky_tooltip(
                format!("harness-path:{id}:{idx}:tooltip"),
                TooltipPlacement::Top,
                theme,
                vec![tip],
                line,
            ));
        }
    }
    if !shell {
        detail = detail.child(kit::note_line(
            theme,
            workspace_text(
                lang,
                "Enabling or installing this connection also re-syncs all enabled agents.",
                "Mengaktifkan atau memasang koneksi ini juga menyinkronkan semua agen aktif.",
            )
            .into(),
        ));
    }

    let label = if busy {
        tr(lang, &Msg::Setup(SetupMsg::SwitchWorking))
    } else if row.on
        && matches!(
            row.connection(),
            HarnessConnection::Connected | HarnessConnection::NeedsAttention
        )
    {
        if shell {
            workspace_text(lang, "Re-sync", "Sinkronkan ulang").into()
        } else {
            workspace_text(
                lang,
                "Re-sync all enabled agents",
                "Sinkronkan semua agen aktif",
            )
            .into()
        }
    } else {
        workspace_text(lang, "Install", "Pasang").into()
    };
    let mut buttons = div().flex().flex_wrap().gap_2().child(action_button(
        theme,
        format!("manage-harness-install:{id}"),
        label,
        editable,
        set(true),
        cx,
        on_action,
    ));
    if row.on {
        buttons = buttons.child(weighted_button(
            theme,
            format!("manage-harness-remove:{id}"),
            workspace_text(lang, "Remove", "Hapus").into(),
            (kit::Weight::QuietDanger, editable),
            SettingsAction::HarnessDisconnectAsk(id.clone()),
            cx,
            on_action,
        ));
    }
    detail = detail.child(buttons);
    if disconnect_asked {
        let name = if shell {
            tr(lang, &Msg::Setup(SetupMsg::SettingsShell))
        } else {
            harness_name(&id)
        };
        detail = detail.child(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap(px(8.0))
                .child(kit::note_line(
                    theme,
                    tr(
                        lang,
                        &Msg::Setup(SetupMsg::HarnessDisconnectAsk { harness: name }),
                    ),
                ))
                .child(weighted_button(
                    theme,
                    format!("manage-harness-disconnect-no:{id}"),
                    tr(lang, &Msg::Setup(SetupMsg::DeleteCancel)),
                    (kit::Weight::Normal, true),
                    SettingsAction::HarnessDisconnectCancel,
                    cx,
                    on_action,
                ))
                .child(weighted_button(
                    theme,
                    format!("manage-harness-disconnect-yes:{id}"),
                    tr(lang, &Msg::Setup(SetupMsg::HarnessDisconnectConfirm)),
                    (kit::Weight::DangerConfirm, editable),
                    SettingsAction::HarnessDisconnectConfirm(id.clone()),
                    cx,
                    on_action,
                )),
        );
    }
    let notes = data.model.harness_notes(&row.harness);
    let fallback_foreign = row
        .foreign_path
        .as_ref()
        .filter(|_| row.diagnostics.is_empty());
    let error = data
        .model
        .error(&control)
        .or_else(|| row.error.as_deref().filter(|_| row.diagnostics.is_empty()));
    if !row.diagnostics.is_empty()
        || !notes.is_empty()
        || error.is_some()
        || fallback_foreign.is_some()
    {
        let mut lines = div().flex().flex_col().gap_1().child(kit::section(
            theme,
            workspace_text(lang, "Diagnostics", "Diagnostik").into(),
            None,
        ));
        let diag_style = InlineTextStyle::body(12.0, theme.text_secondary);
        for (idx, note) in row.diagnostics.iter().enumerate() {
            let rendered = tr(lang, note);
            lines = lines.child(inline_url_or_path_text_with_known(
                &format!("harness-diag:{id}:{idx}"),
                theme,
                lang,
                &rendered,
                notice_known_path(note),
                diag_style,
            ));
        }
        for (idx, note) in notes.iter().enumerate() {
            lines = lines.child(inline_url_or_path_text(
                &format!("harness-note:{id}:{idx}"),
                theme,
                lang,
                note,
                diag_style,
            ));
        }
        if let Some(path) = fallback_foreign {
            let rendered = tr(
                lang,
                &Msg::Setup(SetupMsg::Foreign {
                    harness: harness_name(&row.harness),
                    path: path.clone(),
                }),
            );
            lines = lines.child(inline_url_or_path_text_with_known(
                &format!("harness-foreign:{id}"),
                theme,
                lang,
                &rendered,
                Some(path.as_str()),
                diag_style,
            ));
        }
        if let Some(error) = error {
            lines = lines.child(error_line(theme, lang, &home_short_text(error, data.home)));
        }
        detail = detail.child(lines);
    }
    detail
}
