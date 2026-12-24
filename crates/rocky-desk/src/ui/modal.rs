//! A layer over the current page for change cards and connection settings: a dimmed backdrop
//! that closes on click, and a panel that closes on Escape or its button.
//! The page underneath stays in place, so closing returns to the same scroll.

use gpui::prelude::*;
use gpui::{
    AnyElement, Context, Div, FocusHandle, FontWeight, SharedString, Stateful, Window, div, px,
    relative, rgb, rgba,
};

use crate::i18n::{CardMsg, UiLang, card_text};
use crate::ui::motion;
use crate::ui::settings_kit::one_line;
use crate::ui::theme::{HairlineExt, ThemePalette};

/// A 35% black overlay separates the page from the modal.
const SCRIM: u32 = 0x00000059;

/// Called to close the modal.
pub type OnClose<T> = fn(&mut T, &mut Window, &mut Context<T>);

pub fn modal_title(theme: &ThemePalette, text: String) -> Div {
    one_line(
        text,
        div()
            .text_size(px(15.0))
            .font_weight(FontWeight::MEDIUM)
            .text_color(rgb(theme.text_primary)),
    )
}

/// Wraps the header and body in a modal. Changing `key` replays the entrance.
#[expect(
    clippy::too_many_arguments,
    reason = "shared modal layout and focus inputs"
)]
pub fn card_modal<T: 'static>(
    theme: &ThemePalette,
    lang: UiLang,
    key: &str,
    leading: AnyElement,
    body: impl IntoElement,
    focus: &FocusHandle,
    top_inset: f32,
    cx: &mut Context<T>,
    on_close: OnClose<T>,
) -> Stateful<Div> {
    let backdrop = div()
        .id(SharedString::from("modal-backdrop"))
        .absolute()
        .top_0()
        .left_0()
        .size_full()
        .bg(rgba(SCRIM))
        .on_click(cx.listener(move |this, _, window, cx| on_close(this, window, cx)));

    let close = div()
        .id(SharedString::from("modal-close"))
        .tab_index(0)
        .flex_none()
        .px(px(10.0))
        .py(px(4.0))
        .rounded(px(6.0))
        .border_hairline()
        .border_color(gpui::transparent_black())
        .text_size(px(12.5))
        .font_weight(FontWeight::MEDIUM)
        .text_color(rgb(theme.text_secondary))
        .cursor_pointer()
        .hover(|s| {
            s.bg(rgb(theme.bg_surface_hover))
                .text_color(rgb(theme.text_primary))
        })
        .focus(|s| theme.focus_style(s))
        .on_click(cx.listener(move |this, _, window, cx| on_close(this, window, cx)))
        .child(card_text(lang, &CardMsg::CloseCard));

    let panel = div()
        .id(SharedString::from("modal-panel"))
        .track_focus(focus)
        .occlude()
        .relative()
        .flex()
        .flex_col()
        .w_full()
        .max_w(px(760.0))
        .max_h(relative(1.0))
        .bg(rgb(theme.bg_elevated))
        .border_hairline()
        .border_color(rgb(theme.border_strong))
        .rounded(px(10.0))
        // Elevation marks the one layer above the page; nothing else casts it.
        .shadow(vec![theme.float_shadow()])
        .overflow_hidden()
        .child(
            div()
                .flex()
                .flex_none()
                .items_center()
                .justify_between()
                .gap_2()
                .px(px(10.0))
                .py(px(8.0))
                .border_b_hairline()
                .border_color(theme.border_subtle)
                .child(div().flex().flex_1().min_w_0().child(leading))
                .child(close),
        )
        .child(
            div()
                .id(SharedString::from("modal-body"))
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .p_3()
                .child(body),
        );

    div()
        .id(SharedString::from("modal-layer"))
        // Starts under the custom title bar when present (0 when OS owns the title bar)
        // so caption buttons and drag area stay live while a modal is open.
        .absolute()
        .top(px(top_inset))
        .left_0()
        .right_0()
        .bottom_0()
        .occlude()
        .flex()
        .justify_center()
        .items_center()
        .p(px(16.0))
        .child(motion::modal_scrim(
            backdrop,
            SharedString::from(format!("modal-scrim:{key}")),
        ))
        .child(motion::modal_enter(
            panel,
            SharedString::from(format!("modal-enter:{key}")),
        ))
}
