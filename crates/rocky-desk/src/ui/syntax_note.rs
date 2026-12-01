//! The live syntax-note panel drawn inside one activity row.
//!
//! The panel draws the note a daemon probe emitted for the row's running turn. It never takes
//! focus, never opens a window, and never scrolls. Its frame callback reports where the panel
//! was actually painted, so the model only acks a note the window really showed.

use gpui::prelude::*;
use gpui::{
    AnyElement, Bounds, Context, Div, FontWeight, MouseButton, Pixels, SharedString, Stateful, div,
    point, px, rgb,
};
use rocky_proto::syntax::SyntaxNote;

use crate::cards_nav::CardAction;
use crate::i18n::{CardMsg, UiLang, card_text};
use crate::syntax_note_model::FrameSlot;
use crate::ui::cards_view::OnCardAction;
use crate::ui::theme::ThemePalette;
use crate::ui::tooltip::mono_font;

/// Whether the panel's painted bounds reach the region the window actually shows.
///
/// The mask is the nearest clip (the Activity scroller, or the window viewport when nothing
/// clips) in window coordinates, the same space as the prepainted child bounds.
pub(crate) fn panel_on_screen(panel: Bounds<Pixels>, mask: Bounds<Pixels>) -> bool {
    !panel.intersect(&mask).is_empty()
}

/// One note on its live row: the probe label, the file, the code line, and Close.
pub(crate) fn live_syntax_note<T: 'static>(
    theme: &'static ThemePalette,
    lang: UiLang,
    note: &SyntaxNote,
    frames: FrameSlot,
    cx: &mut Context<T>,
    on_action: OnCardAction<T>,
) -> AnyElement {
    let note_id = note.note_id.clone();
    let seen_id = note_id.clone();
    let seen_key = note.key.clone();
    let revision = frames.revision();
    let panel = div()
        .id(SharedString::from(format!("syntax-note:{note_id}")))
        .flex()
        .flex_col()
        .gap_1()
        .p_2()
        .rounded(px(8.0))
        .border_1()
        .border_color(rgb(theme.border_subtle))
        .bg(rgb(theme.bg_elevated))
        .child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_size(px(12.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(theme.text_secondary))
                        .child(card_text(lang, &CardMsg::SyntaxNoteLive)),
                )
                .child(close_button(theme, lang, note_id, cx, on_action)),
        )
        .child(
            div().flex().w_full().min_w_0().child(
                div()
                    .min_w_0()
                    .truncate()
                    .font_family(mono_font())
                    .text_size(px(11.5))
                    .text_color(rgb(theme.text_primary))
                    .child(note.file_rel.clone()),
            ),
        )
        .child(
            div()
                .min_w_0()
                .truncate()
                .font_family(mono_font())
                .text_size(px(12.5))
                .text_color(rgb(theme.text_secondary))
                .child(note.line.clone()),
        );

    div()
        .on_children_prepainted(move |children, window, _cx| {
            let Some(panel) = children.first().copied() else {
                return;
            };
            let viewport = Bounds::new(point(px(0.), px(0.)), window.viewport_size());
            let mask = window.content_mask().bounds.intersect(&viewport);
            if !panel_on_screen(panel, mask) {
                return;
            }
            // Prepaint alone proves nothing: this callback runs after the frame is presented.
            // The revision revokes the evidence if the note is dropped or replaced first, and
            // the slot keeps the first presented frame.
            let slot = frames.clone();
            let note_id = seen_id.clone();
            let key = seen_key.clone();
            window.on_next_frame(move |window, _cx| {
                if !crate::app::window_visible(window) {
                    return;
                }
                slot.record(revision, &note_id, &key, crate::clock::now_ms());
            });
        })
        .child(panel)
        .into_any_element()
}

fn close_button<T: 'static>(
    theme: &ThemePalette,
    lang: UiLang,
    note_id: String,
    cx: &mut Context<T>,
    on_action: OnCardAction<T>,
) -> Stateful<Div> {
    let clicked_id = note_id.clone();
    div()
        .id(SharedString::from(format!("syntax-note-close:{note_id}")))
        .flex_none()
        .px_2()
        .py_1()
        .rounded(px(6.0))
        .border_1()
        .border_color(rgb(theme.border_subtle))
        .bg(rgb(theme.bg_surface))
        .text_size(px(12.0))
        .whitespace_nowrap()
        .text_color(rgb(theme.text_primary))
        .cursor_pointer()
        .hover(|style| style.bg(rgb(theme.bg_surface_hover)))
        // MouseDown must not focus the row or arm its drag-open; only then is the click clean.
        .on_mouse_down(MouseButton::Left, |_, window, cx| {
            window.prevent_default();
            cx.stop_propagation();
        })
        .on_click(cx.listener(move |this, _, window, cx| {
            // The row behind this button opens the live activity.
            cx.stop_propagation();
            on_action(
                this,
                CardAction::CloseSyntaxNote(clicked_id.clone()),
                window,
                cx,
            );
        }))
        .child(card_text(lang, &CardMsg::CloseCard))
}

#[cfg(test)]
mod tests {
    use gpui::{Bounds, point, px, size};

    use super::panel_on_screen;

    fn bounds(x: f32, y: f32, w: f32, h: f32) -> Bounds<gpui::Pixels> {
        Bounds::new(point(px(x), px(y)), size(px(w), px(h)))
    }

    #[test]
    fn panel_only_counts_where_the_window_shows_it() {
        let panel = bounds(20.0, 120.0, 300.0, 54.0);

        assert!(panel_on_screen(panel, bounds(0.0, 0.0, 800.0, 600.0)));
        // Scrolled out above the Activity viewport.
        assert!(!panel_on_screen(panel, bounds(0.0, 174.0, 800.0, 400.0)));
        // Scrolled out below it.
        assert!(!panel_on_screen(panel, bounds(0.0, 0.0, 800.0, 120.0)));
        // A one-pixel overlap is already a shown frame; a shared edge is not.
        assert!(panel_on_screen(panel, bounds(0.0, 173.0, 800.0, 400.0)));
        assert!(!panel_on_screen(panel, bounds(0.0, 174.0, 320.0, 400.0)));
        // The closest clip wins: the scroller can be narrower than the viewport.
        assert!(!panel_on_screen(panel, bounds(0.0, 0.0, 20.0, 600.0)));
    }
}
