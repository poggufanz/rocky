//! Window caption controls and the brand controls shared with the sidebar.

use std::sync::{Arc, OnceLock};

use gpui::prelude::*;
use gpui::{
    App, ClickEvent, Div, FontWeight, Image, ImageFormat, SharedString, Stateful, Window,
    WindowControlArea, div, img, px, rgb,
};

use crate::cards_model::TooltipLine;
use crate::i18n::{Msg, UiLang, tr, workspace_text};
use crate::ui::settings_kit as kit;
use crate::ui::theme::{ThemeMode, ThemePalette};
use crate::ui::tooltip::tooltip_view;

/// Bar height; also the caption button height, as in the system bar.
pub const TITLE_BAR_H: f32 = 34.0;

const CAPTION_W: f32 = 46.0;
/// Windows' own close-hover red; white glyph on it is 5.7:1.
const CLOSE_HOVER_BG: u32 = 0xC42B1C;

/// The pages the tabs switch between.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Tab {
    #[default]
    Agents,
    Flow,
    Settings,
}

impl Tab {
    pub const ALL: [Tab; 3] = [Tab::Agents, Tab::Flow, Tab::Settings];

    pub(crate) fn label(self, lang: UiLang) -> String {
        match self {
            Tab::Agents => workspace_text(lang, "Activity", "Aktivitas").into(),
            Tab::Flow => tr(lang, &Msg::ViewFlow),
            Tab::Settings => tr(lang, &Msg::ViewSettings),
        }
    }
}

/// Whether the desk draws the caption itself (drag area and window buttons).
pub const fn custom_caption() -> bool {
    cfg!(windows)
}

/// The mark from the app icon, decoded once.
fn mark() -> Arc<Image> {
    static MARK: OnceLock<Arc<Image>> = OnceLock::new();
    MARK.get_or_init(|| {
        Arc::new(Image::from_bytes(
            ImageFormat::Png,
            include_bytes!("../../assets/rocky-mark.png").to_vec(),
        ))
    })
    .clone()
}

pub fn title_bar(theme: &ThemePalette, show_brand: bool, window: &Window) -> Div {
    let caption = custom_caption();
    let mut bar = div()
        .flex()
        .flex_none()
        .items_center()
        .w_full()
        .h(px(TITLE_BAR_H))
        .bg(rgb(theme.bg_sidebar))
        .border_b_1()
        .border_color(rgb(theme.border_subtle));

    if show_brand {
        bar = bar.child(drag(
            brand(theme).id("title-brand").h_full().px_3(),
            caption,
        ));
    }
    bar = bar.child(drag(div().id("title-drag").flex_1().h_full(), caption));
    if caption {
        bar = bar.child(caption_buttons(theme, window));
    }
    bar
}

pub(crate) fn brand(theme: &ThemePalette) -> Div {
    div()
        .flex()
        .flex_none()
        .items_center()
        .gap(px(7.0))
        .child(img(mark()).size(px(16.0)).flex_none())
        .child(
            div()
                .text_size(px(13.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(rgb(theme.text_primary))
                .child("rocky"),
        )
}

pub(crate) fn theme_toggle(
    lang: UiLang,
    mode: ThemeMode,
    on_theme_toggle: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    let theme = mode.palette();
    let (glyph, label) = match mode {
        ThemeMode::Dark => ("\u{2600}\u{fe0e}", Msg::UseLightTheme),
        ThemeMode::Light => ("\u{263e}", Msg::UseDarkTheme),
    };
    let label = TooltipLine::text(tr(lang, &label));
    kit::button(
        theme,
        SharedString::from("theme-toggle"),
        glyph.to_string(),
        kit::Weight::Quiet,
        true,
        on_theme_toggle,
    )
    .tab_index(0)
    .w(px(28.0))
    .mx_1()
    .px_0()
    .text_center()
    .tooltip(move |window, cx| tooltip_view(theme, vec![label.clone()], window, cx))
}

/// Marks a bar segment as the window's drag handle. Only segments without
/// controls get it: Windows treats the whole hit area as caption, so a tab
/// inside it would never receive the click.
fn drag(el: Stateful<Div>, caption: bool) -> Stateful<Div> {
    if caption {
        el.window_control_area(WindowControlArea::Drag)
    } else {
        el
    }
}

/// Minimize, maximize or restore, and close. Windows handles the clicks as
/// its own caption buttons, so close still goes through the desk's close
/// handler (hide to tray) and snap layouts still show on maximize hover.
fn caption_buttons(theme: &ThemePalette, window: &Window) -> Div {
    // Segoe MDL2 Assets ships with Windows 10 and 11; these are its caption glyphs.
    let max_glyph = if window.is_maximized() {
        "\u{E923}"
    } else {
        "\u{E922}"
    };
    div()
        .flex()
        .flex_none()
        .h_full()
        .child(caption_button(
            theme,
            "caption-min",
            "\u{E921}",
            WindowControlArea::Min,
            false,
        ))
        .child(caption_button(
            theme,
            "caption-max",
            max_glyph,
            WindowControlArea::Max,
            false,
        ))
        .child(caption_button(
            theme,
            "caption-close",
            "\u{E8BB}",
            WindowControlArea::Close,
            true,
        ))
}

fn caption_button(
    theme: &ThemePalette,
    id: &'static str,
    glyph: &'static str,
    area: WindowControlArea,
    close: bool,
) -> Stateful<Div> {
    let button = div()
        .id(SharedString::from(id))
        .flex()
        .items_center()
        .justify_center()
        .w(px(CAPTION_W))
        .h_full()
        .font_family("Segoe MDL2 Assets")
        .text_size(px(10.0))
        .text_color(rgb(theme.text_primary))
        .window_control_area(area)
        .child(glyph);
    if close {
        button.hover(|s| s.bg(rgb(CLOSE_HOVER_BG)).text_color(gpui::white()))
    } else {
        button.hover(|s| s.bg(rgb(theme.bg_surface_hover)))
    }
}
