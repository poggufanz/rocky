//! Top shell bar with the brand mark, theme toggle, and window caption controls.

use std::sync::{Arc, OnceLock};

use gpui::prelude::*;
use gpui::{
    App, ClickEvent, Div, FontWeight, Image, ImageFormat, RenderOnce, SharedString, Stateful,
    Window, WindowControlArea, div, img, px, rgb, svg,
};

use crate::cards_model::TooltipLine;
use crate::i18n::{Msg, UiLang, tr};
use crate::ui::settings_kit as kit;
use crate::ui::theme::{ThemeMode, ThemePalette, enter_frame_chrome};
use crate::ui::tooltip::{TooltipPlacement, rocky_tooltip};
pub use crate::workspace_model::Tab;

/// Bar height; also the caption button height.
pub const TITLE_BAR_H: f32 = 44.0;

const BRAND_SLOT_W: f32 = 40.0;
const BRAND_MARK_SIZE: f32 = 26.0;
const CAPTION_W: f32 = 46.0;
/// Windows' own close-hover red; white glyph on it is 5.7:1.
const CLOSE_HOVER_BG: u32 = 0xC42B1C;

impl Tab {
    pub(crate) fn label(self, lang: UiLang) -> String {
        match self {
            Tab::Agents => tr(lang, &Msg::ViewAgents),
            Tab::Flow => tr(lang, &Msg::ViewFlow),
            Tab::Settings => tr(lang, &Msg::ViewSettings),
        }
    }
}

/// Whether the desk draws the caption itself (drag area and window buttons).
pub const fn custom_caption() -> bool {
    cfg!(windows)
}

/// Whether the outer top bar should be rendered above the current view.
///
/// Platforms with a custom caption (Windows) always keep the bar for its drag
/// handle and window buttons. Platforms with a native OS title bar (Linux and
/// macOS) omit the top bar when the view suppresses the bar brand (Onboarding)
/// so no empty dark strip sits underneath the native OS title bar.
pub const fn show_title_bar(show_brand: bool, has_custom_caption: bool) -> bool {
    has_custom_caption || show_brand
}

/// The mark from the app icon, decoded once.
pub(crate) fn mark() -> Arc<Image> {
    static MARK: OnceLock<Arc<Image>> = OnceLock::new();
    MARK.get_or_init(|| {
        Arc::new(Image::from_bytes(
            ImageFormat::Png,
            include_bytes!("../../assets/rocky-mark.png").to_vec(),
        ))
    })
    .clone()
}

pub fn title_bar(
    theme: &ThemePalette,
    lang: UiLang,
    theme_mode: ThemeMode,
    show_brand: bool,
    keyboard_nav: bool,
    window: &Window,
    on_toggle: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Div {
    let caption = custom_caption();
    let mut bar = div()
        .flex()
        .flex_none()
        .items_center()
        .w_full()
        .h(px(TITLE_BAR_H))
        .bg(rgb(theme.bg_shell));
    if show_brand {
        bar = bar.child(drag(
            brand(theme).id("title-brand").h_full().pl(px(7.0)).pr_3(),
            caption,
        ));
    }
    bar = bar
        .child(drag(div().id("title-drag").flex_1().h_full(), caption))
        .child(div().flex_none().mr(px(8.0)).child(theme_toggle(
            lang,
            theme_mode,
            keyboard_nav,
            on_toggle,
        )));
    if caption {
        bar = bar.child(caption_buttons(theme, window));
    }
    bar
}

pub(crate) const BRAND_WORDMARK: &str = "Rocky";

fn brand(theme: &ThemePalette) -> Div {
    div()
        .flex()
        .flex_none()
        .items_center()
        .gap(px(4.0))
        .child(
            div()
                .flex()
                .flex_none()
                .items_center()
                .justify_center()
                .w(px(BRAND_SLOT_W))
                .h_full()
                .child(img(mark()).size(px(BRAND_MARK_SIZE)).flex_none()),
        )
        .child(
            div()
                .text_size(px(13.5))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(rgb(theme.text_primary))
                .child(BRAND_WORDMARK),
        )
}

fn theme_toggle_icon(mode: ThemeMode) -> &'static str {
    match mode {
        ThemeMode::Dark => "icons/sun.svg",
        ThemeMode::Light => "icons/moon.svg",
    }
}

fn theme_toggle_id(mode: ThemeMode) -> SharedString {
    SharedString::from(match mode {
        ThemeMode::Dark => "theme-toggle-dark",
        ThemeMode::Light => "theme-toggle-light",
    })
}

pub(crate) fn theme_toggle(
    lang: UiLang,
    mode: ThemeMode,
    keyboard_nav: bool,
    on_theme_toggle: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    ThemeToggle {
        lang,
        mode,
        keyboard_nav,
        on_theme_toggle,
    }
}

#[derive(gpui::IntoElement)]
struct ThemeToggle<F: Fn(&ClickEvent, &mut Window, &mut App) + 'static> {
    lang: UiLang,
    mode: ThemeMode,
    keyboard_nav: bool,
    on_theme_toggle: F,
}

impl<F: Fn(&ClickEvent, &mut Window, &mut App) + 'static> RenderOnce for ThemeToggle<F> {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let _chrome = enter_frame_chrome(self.keyboard_nav, window);
        let theme = self.mode.palette();
        let label = match self.mode {
            ThemeMode::Dark => Msg::UseLightTheme,
            ThemeMode::Light => Msg::UseDarkTheme,
        };
        let label = TooltipLine::text(format!("{} (t)", tr(self.lang, &label)));
        // Keep keyboard focus when the mode-specific id resets the tooltip state.
        let focus = window.use_state(cx, |_, cx| cx.focus_handle().tab_index(0).tab_stop(true));
        let button = kit::button(
            theme,
            theme_toggle_id(self.mode),
            String::new(),
            kit::Weight::Quiet,
            true,
            self.on_theme_toggle,
        )
        .tab_index(0)
        .track_focus(focus.read(cx))
        .size(px(28.0))
        .px_0()
        .flex()
        .items_center()
        .justify_center()
        .child(
            svg()
                .path(theme_toggle_icon(self.mode))
                .size(px(14.0))
                .text_color(rgb(theme.text_secondary)),
        );
        rocky_tooltip(
            "titlebar-theme-toggle:tooltip",
            TooltipPlacement::Bottom,
            theme,
            vec![label],
            button,
        )
    }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn theme_toggle_icon_is_an_svg_per_mode() {
        assert_eq!(theme_toggle_icon(ThemeMode::Dark), "icons/sun.svg");
        assert_eq!(theme_toggle_icon(ThemeMode::Light), "icons/moon.svg");
    }

    #[test]
    fn theme_toggle_id_differs_per_mode() {
        assert_ne!(
            theme_toggle_id(ThemeMode::Dark),
            theme_toggle_id(ThemeMode::Light)
        );
    }

    #[test]
    fn title_bar_visibility_skips_empty_strip_on_native_titlebar_onboarding() {
        // Native OS title bar (Linux / macOS): omit bar on Onboarding (`show_brand = false`)
        // to avoid a double-titlebar gap, keep it on Workspace / Removed (`show_brand = true`).
        assert!(!show_title_bar(false, false));
        assert!(show_title_bar(true, false));
        // Custom caption (Windows): always keep bar for drag strip and window buttons.
        assert!(show_title_bar(false, true));
        assert!(show_title_bar(true, true));
    }
}
