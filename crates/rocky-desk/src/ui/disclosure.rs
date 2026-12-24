//! Shared expand/collapse toggle row for progressive-disclosure sections
//! (Attempt History timeline, Raw/Signature drawer, full prompt, and the
//! system/wrapper context drawer), so every disclosure looks and behaves
//! the same: a chevron, a label, optional muted meta, keyboard focus ring,
//! and a full (never single-side) hairline border on hover/focus.

use gpui::prelude::*;
use gpui::{ClickEvent, Div, FontWeight, SharedString, Stateful, Window, div, px, rgb};

use crate::ui::theme::{HairlineExt, ThemePalette};

/// One disclosure toggle row. `expanded` selects the chevron glyph; the
/// caller owns the expanded state and flips it in `on_toggle`.
pub(crate) fn disclosure_toggle(
    theme: &'static ThemePalette,
    id: impl Into<SharedString>,
    expanded: bool,
    label: String,
    meta: Option<String>,
    on_toggle: impl Fn(&ClickEvent, &mut Window, &mut gpui::App) + 'static,
) -> Stateful<Div> {
    let chevron = if expanded { "\u{25be}" } else { "\u{25b8}" };
    let mut row = div()
        .id(id.into())
        .tab_index(0)
        .flex()
        .items_center()
        .gap(px(6.0))
        .min_h(px(24.0))
        .px(px(6.0))
        .py(px(2.0))
        .rounded(px(6.0))
        .border_hairline()
        .border_color(gpui::transparent_black())
        .cursor_pointer()
        .hover(|s| {
            s.bg(rgb(theme.bg_surface_hover))
                .border_color(theme.border_control_rest)
        })
        .focus(|s| theme.focus_style(s))
        .text_size(px(12.0))
        .text_color(rgb(theme.text_primary))
        .font_weight(FontWeight::MEDIUM)
        .child(
            div()
                .flex_none()
                .w(px(12.0))
                .text_color(rgb(theme.text_secondary))
                .child(chevron),
        )
        .child(div().min_w_0().child(label));
    if let Some(meta) = meta {
        row = row.child(
            div()
                .flex_none()
                .text_size(px(11.5))
                .font_weight(FontWeight::NORMAL)
                .text_color(rgb(theme.text_secondary))
                .child(meta),
        );
    }
    row.on_click(on_toggle)
}
