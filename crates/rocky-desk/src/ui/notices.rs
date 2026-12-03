//! Setup diagnostics in Settings.

use gpui::prelude::*;
use gpui::{Div, div};

use crate::i18n::{Msg, SetupMsg, UiLang, tr};
use crate::setup_settings::home_short_text;
use crate::ui::settings_kit as kit;
use crate::ui::theme::ThemePalette;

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
