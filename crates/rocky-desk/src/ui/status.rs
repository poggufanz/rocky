//! Status dots, pills, and chips shared by the atlas and settings.
//!
//! `Done` never uses the bright green dot: it is double-encoded as a muted
//! soft-neutral checkmark (`✓`, `text_secondary`, >= 4.5:1 on every surface
//! in both themes) so a finished row can never be mistaken for `Live`.
//! `Failed` likewise uses a `✕` glyph instead of a plain dot.

use gpui::prelude::*;
use gpui::{AnyElement, Div, FontWeight, div, px, rgb};
use rocky_proto::pipe::Status;

use crate::i18n::{Msg, UiLang, tr};
use crate::ui::theme::{StatusColors, ThemePalette};

pub(crate) fn dot_el(color: u32) -> Div {
    div()
        .w(px(8.0))
        .h(px(8.0))
        .rounded_full()
        .flex_shrink_0()
        .bg(rgb(color))
}

/// Row-end status marker: colored dot for live/attention/idle, a muted
/// neutral `✓` for `Done`, and a `✕` for `Failed`.
pub(crate) fn status_marker(theme: &ThemePalette, status: Status) -> AnyElement {
    marker_div(theme, status).into_any_element()
}

fn marker_div(theme: &ThemePalette, status: Status) -> Div {
    match status {
        Status::Done => div()
            .w(px(8.0))
            .h(px(8.0))
            .flex()
            .items_center()
            .justify_center()
            .flex_shrink_0()
            .text_size(px(10.0))
            .line_height(gpui::relative(1.0))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(rgb(theme.text_secondary))
            .child("\u{2713}"),
        Status::Failed => div()
            .w(px(8.0))
            .h(px(8.0))
            .flex()
            .items_center()
            .justify_center()
            .flex_shrink_0()
            .text_size(px(9.0))
            .line_height(gpui::relative(1.0))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(rgb(theme.status_failed.fg))
            .child("\u{2715}"),
        other => dot_el(theme.status_colors(other).dot),
    }
}

pub(crate) fn status_pill(theme: &ThemePalette, lang: UiLang, status: Status) -> Div {
    if status == Status::Done {
        // Soft-neutral Done pill with a checkmark: never the bright green
        // "live" treatment (text_secondary on bg_surface_hover is AA in both
        // themes, asserted by theme contrast tests).
        return div()
            .flex()
            .items_center()
            .gap(px(4.0))
            .py(px(2.0))
            .px(px(7.0))
            .rounded(px(99.0))
            .whitespace_nowrap()
            .flex_shrink_0()
            .bg(rgb(theme.bg_surface_hover))
            .text_color(rgb(theme.text_secondary))
            .text_size(px(10.5))
            .font_weight(FontWeight::MEDIUM)
            .child(
                div()
                    .text_size(px(10.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("\u{2713}"),
            )
            .child(tr(lang, &Msg::Status(status)));
    }
    let StatusColors { bg, fg, .. } = theme.status_colors(status);
    div()
        .py(px(2.0))
        .px(px(7.0))
        .rounded(px(99.0))
        .whitespace_nowrap()
        .flex_shrink_0()
        .bg(rgb(bg))
        .text_color(rgb(fg))
        .text_size(px(10.5))
        .font_weight(FontWeight::MEDIUM)
        .child(tr(lang, &Msg::Status(status)))
}

pub(crate) fn failures_chip(theme: &ThemePalette, text: String) -> Div {
    div()
        .text_size(px(10.5))
        .font_weight(FontWeight::MEDIUM)
        .py(px(2.0))
        .px(px(6.0))
        .rounded(px(4.0))
        .whitespace_nowrap()
        .flex_shrink_0()
        .bg(rgb(theme.status_failed.bg))
        .text_color(rgb(theme.status_failed.fg))
        .child(text)
}

#[cfg(test)]
mod tests {
    use gpui::Styled;

    use super::*;
    use crate::ui::theme::ThemeMode;

    #[test]
    fn done_marker_is_a_muted_checkmark_not_the_bright_green_dot() {
        for mode in [ThemeMode::Dark, ThemeMode::Light] {
            let theme = mode.palette();
            let mut marker = marker_div(theme, Status::Done);
            let style = marker.style();
            // Soft-neutral checkmark: secondary text color, no filled dot.
            assert_eq!(
                style.text.as_ref().and_then(|t| t.color),
                Some(gpui::Hsla::from(rgb(theme.text_secondary)))
            );
            assert_ne!(
                rgb(theme.text_secondary),
                rgb(theme.status_done.dot),
                "{mode:?} Done marker must not reuse the bright green dot color"
            );
            // Working still uses the semantic running dot.
            let mut live = marker_div(theme, Status::Working);
            assert_eq!(
                live.style().background,
                Some(gpui::Fill::from(rgb(theme.status_running.dot)))
            );
        }
    }

    #[test]
    fn done_pill_is_soft_neutral_without_the_green_live_treatment() {
        for mode in [ThemeMode::Dark, ThemeMode::Light] {
            let theme = mode.palette();
            let mut pill = status_pill(theme, UiLang::En, Status::Done);
            let style = pill.style();
            assert_eq!(
                style.background,
                Some(gpui::Fill::from(rgb(theme.bg_surface_hover)))
            );
            assert_eq!(
                style.text.as_ref().and_then(|t| t.color),
                Some(gpui::Hsla::from(rgb(theme.text_secondary)))
            );
        }
    }
}
