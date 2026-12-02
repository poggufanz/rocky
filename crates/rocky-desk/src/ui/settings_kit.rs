//! Building blocks of the Settings page: a section title, a group card
//! with divided rows, a switch, a status chip, and three button weights.

use gpui::prelude::*;
use gpui::{
    AnyElement, App, ClickEvent, Div, FontWeight, SharedString, Stateful, Window, div, px, rgb,
};

use crate::setup_settings::Tone;
use crate::ui::theme::ThemePalette;
use crate::ui::tooltip::mono_font;

/// Narrowest a row's text gets before its controls wrap below it.
const TEXT_MIN_W: f32 = 260.0;

/// A section title with an optional one-line note after it.
pub fn section(theme: &ThemePalette, title: String, note: Option<String>) -> Div {
    let mut head = div()
        .flex()
        .flex_wrap()
        .items_baseline()
        .gap_x(px(8.0))
        .mt(px(14.0))
        .px(px(2.0))
        .child(
            div()
                .text_size(px(13.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(rgb(theme.text_primary))
                .child(title),
        );
    if let Some(note) = note {
        head = head.child(
            div()
                .text_size(px(12.0))
                .text_color(rgb(theme.text_secondary))
                .child(note),
        );
    }
    head
}

/// A card whose rows are split by thin dividers.
pub fn group(theme: &ThemePalette, rows: Vec<AnyElement>) -> Div {
    group_with_border(theme, rows, theme.border_subtle)
}

/// The card that holds Remove: same shape, red border.
pub fn danger_group(theme: &ThemePalette, rows: Vec<AnyElement>) -> Div {
    group_with_border(theme, rows, theme.border_danger)
}

fn group_with_border(theme: &ThemePalette, rows: Vec<AnyElement>, border: u32) -> Div {
    let mut card = div()
        .flex()
        .flex_col()
        .rounded(px(8.0))
        .overflow_hidden()
        .bg(rgb(theme.bg_surface))
        .border_1()
        .border_color(rgb(border));
    for (i, row) in rows.into_iter().enumerate() {
        let mut cell = div();
        if i > 0 {
            cell = cell.border_t_1().border_color(rgb(theme.border_subtle));
        }
        card = card.child(cell.child(row));
    }
    card
}

/// One row: label and optional note on the left, `trailing` on the right.
pub fn row(
    theme: &ThemePalette,
    label: impl IntoElement,
    note: Option<String>,
    trailing: Option<AnyElement>,
) -> Div {
    // The text keeps at least TEXT_MIN_W; below that the trailing controls
    // wrap under it instead of squeezing a path down to a few letters.
    let mut text = div()
        .flex()
        .flex_col()
        .flex_1()
        .min_w(px(TEXT_MIN_W))
        .gap(px(2.0))
        .child(
            div()
                .w_full()
                .text_size(px(13.0))
                .text_color(rgb(theme.text_primary))
                .child(label),
        );
    if let Some(note) = note {
        text = text.child(note_line(theme, note));
    }
    let mut out = div()
        .flex()
        .flex_wrap()
        .items_center()
        .gap(px(12.0))
        .px(px(14.0))
        .py(px(10.0))
        .child(text);
    if let Some(trailing) = trailing {
        out = out.child(
            div()
                .flex()
                .flex_none()
                .items_center()
                .gap(px(6.0))
                .child(trailing),
        );
    }
    out
}

/// Secondary text under a row label.
pub fn note_line(theme: &ThemePalette, text: String) -> Div {
    div()
        .text_size(px(12.0))
        .text_color(rgb(theme.text_secondary))
        .child(text)
}

/// Give truncated text a flex row so gpui measures it at its natural width before shrinking it.
pub fn one_line(text: Div) -> Div {
    div().flex().w_full().min_w_0().child(text)
}

/// A path or other machine text under a row label, cut to one line.
pub fn mono_line(theme: &ThemePalette, text: String) -> Div {
    one_line(
        div()
            .min_w_0()
            .truncate()
            .font_family(mono_font())
            .text_size(px(11.5))
            .text_color(rgb(theme.text_secondary))
            .child(text),
    )
}

/// Failure text under a row label.
pub fn error_text(theme: &ThemePalette, text: String) -> Div {
    div()
        .text_size(px(12.0))
        .text_color(rgb(theme.status_failed.fg))
        .child(text)
}

/// A switch drawn from `on`; the row around it takes the click.
pub fn switch(theme: &ThemePalette, on: bool, enabled: bool) -> Div {
    let knob = div()
        .size(px(14.0))
        .rounded_full()
        .bg(rgb(theme.bg_surface));
    let mut track = div()
        .flex()
        .flex_none()
        .items_center()
        .w(px(30.0))
        .h(px(18.0))
        .px(px(2.0))
        .rounded_full()
        .bg(rgb(if on { theme.accent } else { theme.text_muted }))
        .child(knob);
    if on {
        track = track.justify_end();
    }
    if !enabled {
        track = track.opacity(0.5);
    }
    track
}

/// A whole row that flips a switch when clicked.
pub fn toggle_row(
    theme: &ThemePalette,
    id: SharedString,
    label: String,
    note: Option<String>,
    on: bool,
    enabled: bool,
    handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    let mut out = row(
        theme,
        label,
        note,
        Some(switch(theme, on, enabled).into_any_element()),
    )
    .id(id)
    .border_1()
    .border_color(gpui::transparent_black())
    .focus(|s| {
        s.border_color(rgb(theme.accent))
            .bg(rgb(theme.bg_surface_hover))
    });
    if enabled {
        out = out
            .tab_index(0)
            .cursor_pointer()
            .hover(|s| s.bg(rgb(theme.bg_surface_hover)))
            .on_click(handler);
    }
    out
}

/// A small status label whose color says how much it needs attention.
pub fn chip(theme: &ThemePalette, text: String, tone: Tone) -> Div {
    let (bg, fg) = match tone {
        Tone::Ok => (theme.status_done.bg, theme.status_done.fg),
        Tone::Warn => (theme.status_attention.bg, theme.status_attention.fg),
        Tone::Bad => (theme.status_failed.bg, theme.status_failed.fg),
        Tone::Neutral => (theme.bg_surface_hover, theme.text_secondary),
    };
    div()
        .flex_none()
        .px(px(7.0))
        .rounded_full()
        .bg(rgb(bg))
        .text_color(rgb(fg))
        .text_size(px(11.5))
        .whitespace_nowrap()
        .child(text)
}

/// How loud a button is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Weight {
    /// Outlined: the normal action of a row.
    Normal,
    /// Text only, for a secondary action next to a normal one.
    Quiet,
    /// Text only in red, for an action that deletes.
    QuietDanger,
    /// Outlined in red, for Remove.
    Danger,
}

pub fn button(
    theme: &ThemePalette,
    id: SharedString,
    label: String,
    weight: Weight,
    enabled: bool,
    handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    let (fg, border) = match weight {
        Weight::Normal => (theme.text_primary, Some(theme.border_control)),
        Weight::Quiet => (theme.text_secondary, None),
        Weight::QuietDanger => (theme.status_failed.fg, None),
        Weight::Danger => (theme.status_failed.fg, Some(theme.border_danger)),
    };
    let mut b = div()
        .id(id)
        .flex_none()
        .px(px(10.0))
        .py(px(3.0))
        .rounded(px(6.0))
        .border_1()
        .border_color(gpui::transparent_black())
        .text_size(px(12.5))
        .whitespace_nowrap()
        .text_color(rgb(fg))
        .focus(|s| {
            s.border_color(rgb(theme.accent))
                .shadow(vec![theme.focus_ring()])
        })
        .child(label);
    if let Some(border) = border {
        b = b.bg(rgb(theme.bg_surface)).border_color(rgb(border));
    }
    if enabled {
        b = b
            .tab_index(0)
            .cursor_pointer()
            .hover(|s| s.bg(rgb(theme.bg_surface_hover)))
            .on_click(handler);
    } else {
        b = b.opacity(0.5);
    }
    b
}

/// One option of a segmented control; the control is a row of these.
pub fn segment(
    theme: &ThemePalette,
    id: SharedString,
    label: String,
    selected: bool,
    enabled: bool,
    handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    let mut s = div()
        .id(id)
        .px(px(10.0))
        .py(px(2.0))
        .rounded(px(5.0))
        .border_1()
        .text_size(px(12.5))
        .whitespace_nowrap()
        .focus(|s| {
            s.border_color(rgb(theme.accent))
                .shadow(vec![theme.focus_ring()])
        })
        .child(label);
    s = if selected {
        s.bg(rgb(theme.bg_selected))
            .border_color(rgb(theme.border_control))
            .text_color(rgb(theme.text_primary))
    } else {
        s.border_color(gpui::transparent_black())
            .text_color(rgb(theme.text_secondary))
    };
    if enabled {
        s = s.tab_index(0);
        if !selected {
            s = s
                .cursor_pointer()
                .hover(|s| {
                    s.bg(rgb(theme.bg_surface))
                        .text_color(rgb(theme.text_primary))
                })
                .on_click(handler);
        }
    } else {
        s = s.opacity(0.5);
    }
    s
}

/// The tray of a segmented control.
pub fn segments(theme: &ThemePalette, children: Vec<AnyElement>) -> Div {
    div()
        .flex()
        .flex_none()
        .p(px(2.0))
        .rounded(px(7.0))
        .bg(rgb(theme.bg_surface_hover))
        .children(children)
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{Display, Styled, relative};

    #[test]
    fn one_line_gives_truncated_text_a_row_parent() {
        let mut el = one_line(div().truncate().child("x"));
        let s = el.style();
        assert_eq!(s.display, Some(Display::Flex));
        assert_eq!(s.size.width, Some(relative(1.0).into()));
        assert_eq!(s.min_size.width, Some(px(0.0).into()));
    }
}
