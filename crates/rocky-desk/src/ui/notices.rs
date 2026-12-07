//! Setup diagnostics in Settings.

use gpui::prelude::*;
use gpui::{Div, div};

use crate::i18n::{Msg, SetupMsg, UiLang, tr};
use crate::ui::settings_kit as kit;
use crate::ui::theme::ThemePalette;
use crate::ui::url_label::{InlineTextStyle, inline_url_or_path_text_with_known};

pub(crate) fn notice_known_path(warning: &Msg) -> Option<&str> {
    match warning {
        Msg::Setup(SetupMsg::CliMissing { path }) => path.as_deref(),
        Msg::Setup(SetupMsg::Repairing { path })
        | Msg::Setup(SetupMsg::RepairFailed { path, .. })
        | Msg::Setup(SetupMsg::Changed { path })
        | Msg::Setup(SetupMsg::Foreign { path, .. })
        | Msg::Setup(SetupMsg::Refused { path, .. })
        | Msg::Setup(SetupMsg::Fighting { path, .. }) => Some(path.as_str()),
        Msg::Setup(SetupMsg::Failed { root, .. }) | Msg::Setup(SetupMsg::Polling { root }) => {
            Some(root.as_str())
        }
        _ => None,
    }
}

/// Renders the diagnostic messages with their paths in Settings.
pub fn setup_diagnostics(
    theme: &'static ThemePalette,
    lang: UiLang,
    warnings: &[Msg],
    _home: Option<&str>,
) -> Div {
    let style = InlineTextStyle::body(13.0, theme.text_primary);
    let rows = warnings
        .iter()
        .enumerate()
        .map(|(idx, warning)| {
            let text = tr(lang, warning);
            let label = inline_url_or_path_text_with_known(
                &format!("settings-notice:{idx}"),
                theme,
                lang,
                &text,
                notice_known_path(warning),
                style,
            );
            kit::row(theme, label, None, None).into_any_element()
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
