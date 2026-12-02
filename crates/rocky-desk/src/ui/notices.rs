//! Compact setup status and its diagnostics in Settings.

use gpui::prelude::*;
use gpui::{App, ClickEvent, Div, SharedString, Stateful, Window, div, rgb};

use crate::cards_model::TooltipLine;
use crate::i18n::{Msg, SetupMsg, UiLang, tr};
use crate::setup_settings::home_short_text;
use crate::ui::settings_kit as kit;
use crate::ui::theme::ThemePalette;
use crate::ui::tooltip::tooltip_view;

/// Renders the count-only control that opens Settings.
pub fn setup_status_chip(
    theme: &'static ThemePalette,
    lang: UiLang,
    summary: String,
    notices: usize,
    conn_error: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    let label = TooltipLine::text(tr(lang, &Msg::Setup(SetupMsg::Connections)));
    let mut chip = kit::button(
        theme,
        SharedString::from("setup-status"),
        summary,
        kit::Weight::Normal,
        true,
        on_click,
    )
    .tooltip(move |window, cx| tooltip_view(theme, vec![label.clone()], window, cx));
    if conn_error {
        chip = chip
            .bg(rgb(theme.status_failed.bg))
            .border_color(rgb(theme.border_danger))
            .text_color(rgb(theme.status_failed.fg));
    } else if notices > 0 {
        chip = chip
            .bg(rgb(theme.status_attention.bg))
            .border_color(rgb(theme.status_attention.fg))
            .text_color(rgb(theme.status_attention.fg));
    } else {
        chip = chip.text_color(rgb(theme.text_secondary));
    }
    chip
}

/// Renders the diagnostic messages with their paths in Settings.
pub fn setup_diagnostics(
    theme: &ThemePalette,
    lang: UiLang,
    warnings: &[Msg],
    home: Option<&str>,
) -> Div {
    let rows = warnings
        .iter()
        .map(|warning| {
            let text = home_short_text(&tr(lang, warning), home);
            kit::row(theme, text, None, None).into_any_element()
        })
        .collect();
    let title = tr(
        lang,
        &Msg::Setup(SetupMsg::NoticeCount { n: warnings.len() }),
    );
    div()
        .flex()
        .flex_col()
        .gap_2()
        .child(kit::section(theme, title, None))
        .child(kit::group(theme, rows))
}
