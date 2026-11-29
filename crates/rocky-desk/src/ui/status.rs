//! Status dot, pill, chip, and color helpers shared by the atlas and settings.

use gpui::prelude::*;
use gpui::{Div, FontWeight, div, px, rgb};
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

pub(crate) fn status_pill(theme: &ThemePalette, lang: UiLang, status: Status) -> Div {
    let StatusColors { bg, fg } = status_colors(theme, status);
    div()
        .py(px(2.0))
        .px(px(7.0))
        .rounded(px(99.0))
        .whitespace_nowrap()
        .flex_shrink_0()
        .bg(rgb(bg))
        .text_color(rgb(fg))
        .text_size(px(10.5))
        .font_weight(FontWeight::SEMIBOLD)
        .child(tr(lang, &Msg::Status(status)))
}

pub(crate) fn failures_chip(theme: &ThemePalette, text: String) -> Div {
    div()
        .text_size(px(10.5))
        .font_weight(FontWeight::SEMIBOLD)
        .py(px(2.0))
        .px(px(6.0))
        .rounded(px(4.0))
        .whitespace_nowrap()
        .flex_shrink_0()
        .bg(rgb(theme.status_failed.bg))
        .text_color(rgb(theme.status_failed.fg))
        .child(text)
}

fn status_colors(theme: &ThemePalette, status: Status) -> StatusColors {
    match status {
        Status::NeedsYou => theme.status_attention,
        Status::Working => theme.status_running,
        Status::Done => theme.status_done,
        Status::Failed => theme.status_failed,
        Status::Idle | Status::Ended => StatusColors {
            bg: theme.bg_surface_hover,
            fg: theme.text_secondary,
        },
    }
}

pub(crate) fn status_dot_color(theme: &ThemePalette, status: Status) -> u32 {
    status_colors(theme, status).fg
}

pub(crate) fn timer_color(theme: &ThemePalette, status: Status) -> u32 {
    match status {
        Status::NeedsYou => theme.status_attention.fg,
        Status::Working => theme.status_running.fg,
        Status::Done | Status::Failed | Status::Idle | Status::Ended => theme.text_secondary,
    }
}
