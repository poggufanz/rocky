//! Top shell bar with the brand mark, theme toggle, and window caption controls.

use std::sync::{Arc, OnceLock};

use gpui::prelude::*;
use gpui::{
    App, ClickEvent, CursorStyle, Decorations, Div, FontWeight, Image, ImageFormat, MouseButton,
    Pixels, Point, RenderOnce, ResizeEdge, SharedString, Size, Stateful, Svg, Tiling, Window,
    WindowControlArea, WindowControls, div, img, px, rgb, svg,
};

use crate::cards_model::TooltipLine;
use crate::i18n::{Msg, UiLang, tr};
use crate::ui::settings_kit as kit;
use crate::ui::theme::{ThemeMode, ThemePalette, enter_frame_chrome};
use crate::ui::tooltip::{TooltipPlacement, rocky_tooltip};
pub use crate::workspace_model::Tab;

/// Bar height; also the caption button height.
pub const TITLE_BAR_H: f32 = 44.0;
/// Transparent shadow and edge-resize margin around floating Linux CSD windows.
pub const CLIENT_SHADOW_SIZE: f32 = 10.0;
/// Corner radius for floating Linux CSD windows.
pub const CLIENT_CORNER_RADIUS: f32 = 10.0;

const BRAND_SLOT_W: f32 = 40.0;
const BRAND_MARK_SIZE: f32 = 26.0;
const CAPTION_W: f32 = 46.0;
const CAPTION_ICON_SIZE: f32 = 13.0;
/// Windows' own close-hover red; white glyph on it is 5.7:1.
const CLOSE_HOVER_BG: u32 = 0xC42B1C;
const CLOSE_HOVER_FG: u32 = 0xFFFFFF;

/// How window chrome (drag strip and caption buttons) is handled for the current window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CaptionMode {
    /// Native OS server-side title bar (macOS, or Linux when WM/compositor enforces SSD).
    Native,
    /// Windows custom caption using `WindowControlArea` hit-testing and SVG caption buttons.
    Windows,
    /// Linux client-side decorations (`Decorations::Client`) with interactive drag,
    /// double-click zoom, right-click window menu, and SVG caption buttons.
    LinuxClient,
}

impl CaptionMode {
    /// Whether the desk draws the window drag area and caption buttons itself.
    pub const fn has_custom_caption(self) -> bool {
        !matches!(self, Self::Native)
    }
}

/// Resolves the active caption mode from the target platform and GPUI's runtime
/// [`Decorations`] state.
pub const fn resolve_caption_mode(
    is_windows: bool,
    is_linux: bool,
    decorations: Decorations,
) -> CaptionMode {
    if is_windows {
        CaptionMode::Windows
    } else if is_linux && matches!(decorations, Decorations::Client { .. }) {
        CaptionMode::LinuxClient
    } else {
        CaptionMode::Native
    }
}

/// Active caption mode for the current build target and live window.
pub fn caption_mode(window: &Window) -> CaptionMode {
    resolve_caption_mode(
        cfg!(windows),
        cfg!(target_os = "linux"),
        window.window_decorations(),
    )
}

/// Computes which window edge or corner the pointer occupies in the outer Linux
/// client-side shadow margin, ignoring tiled edges.
pub fn client_resize_edge(
    pos: Point<Pixels>,
    inset: Pixels,
    size: Size<Pixels>,
    tiling: Tiling,
) -> Option<ResizeEdge> {
    let near_top = !tiling.top && pos.y < inset;
    let near_bottom = !tiling.bottom && pos.y > size.height - inset;
    let near_left = !tiling.left && pos.x < inset;
    let near_right = !tiling.right && pos.x > size.width - inset;
    match (near_top, near_bottom, near_left, near_right) {
        (true, _, true, _) => Some(ResizeEdge::TopLeft),
        (true, _, _, true) => Some(ResizeEdge::TopRight),
        (true, _, false, false) => Some(ResizeEdge::Top),
        (_, true, true, _) => Some(ResizeEdge::BottomLeft),
        (_, true, _, true) => Some(ResizeEdge::BottomRight),
        (_, true, false, false) => Some(ResizeEdge::Bottom),
        (false, false, true, _) => Some(ResizeEdge::Left),
        (false, false, _, true) => Some(ResizeEdge::Right),
        _ => None,
    }
}

/// Resize cursor corresponding to a Linux client-side [`ResizeEdge`].
pub const fn client_resize_cursor(edge: ResizeEdge) -> CursorStyle {
    match edge {
        ResizeEdge::Top | ResizeEdge::Bottom => CursorStyle::ResizeUpDown,
        ResizeEdge::Left | ResizeEdge::Right => CursorStyle::ResizeLeftRight,
        ResizeEdge::TopLeft | ResizeEdge::BottomRight => CursorStyle::ResizeUpLeftDownRight,
        ResizeEdge::TopRight | ResizeEdge::BottomLeft => CursorStyle::ResizeUpRightDownLeft,
    }
}

/// Effective inner content dimensions after subtracting active Linux CSD shadow padding.
pub fn client_content_size(
    viewport: (f32, f32),
    caption: CaptionMode,
    decorations: Decorations,
) -> (f32, f32) {
    if caption != CaptionMode::LinuxClient {
        return viewport;
    }
    let Decorations::Client { tiling } = decorations else {
        return viewport;
    };
    let pad_x = if tiling.left { 0.0 } else { CLIENT_SHADOW_SIZE }
        + if tiling.right {
            0.0
        } else {
            CLIENT_SHADOW_SIZE
        };
    let pad_y = if tiling.top { 0.0 } else { CLIENT_SHADOW_SIZE }
        + if tiling.bottom {
            0.0
        } else {
            CLIENT_SHADOW_SIZE
        };
    ((viewport.0 - pad_x).max(0.0), (viewport.1 - pad_y).max(0.0))
}

impl Tab {
    pub(crate) fn label(self, lang: UiLang) -> String {
        match self {
            Tab::Agents => tr(lang, &Msg::ViewAgents),
            Tab::Flow => tr(lang, &Msg::ViewFlow),
            Tab::Knowledge => tr(lang, &Msg::ViewKnowledge),
            Tab::Settings => tr(lang, &Msg::ViewSettings),
        }
    }
}

/// Whether the outer top bar should be rendered above the current view.
///
/// Platforms with a custom caption (Windows, or Linux when `Decorations::Client`
/// is active) render the single custom top bar with drag strip and window buttons.
/// Platforms with a native OS server-side title bar (macOS, or Linux `Decorations::Server`)
/// omit the outer top bar completely so the OS owns the single title, drag strip, and
/// window controls without a duplicate "Rocky" bar underneath.
pub const fn show_title_bar(_show_brand: bool, has_custom_caption: bool) -> bool {
    has_custom_caption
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

/// Render inputs for [`title_bar`].
pub struct TitleBarProps {
    pub lang: UiLang,
    pub theme_mode: ThemeMode,
    pub show_brand: bool,
    pub keyboard_nav: bool,
    pub caption_mode: CaptionMode,
    pub tiling: Tiling,
    pub window_controls: WindowControls,
}

pub fn title_bar(
    theme: &ThemePalette,
    props: TitleBarProps,
    window: &Window,
    on_toggle: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    on_close: impl Fn(&mut Window, &mut App) + 'static,
) -> Div {
    let caption = props.caption_mode;
    let controls = props.window_controls;
    let mut bar = div()
        .flex()
        .flex_none()
        .items_center()
        .w_full()
        .h(px(TITLE_BAR_H))
        .bg(rgb(theme.bg_shell));
    if caption == CaptionMode::LinuxClient {
        if !(props.tiling.top || props.tiling.left) {
            bar = bar.rounded_tl(px(CLIENT_CORNER_RADIUS));
        }
        if !(props.tiling.top || props.tiling.right) {
            bar = bar.rounded_tr(px(CLIENT_CORNER_RADIUS));
        }
    }
    let compact = f32::from(window.viewport_size().width) < 300.0;
    if props.show_brand {
        let mut brand_el = brand(theme, !compact).id("title-brand").h_full();
        brand_el = if compact {
            brand_el.pl(px(4.0)).pr(px(4.0))
        } else {
            brand_el.pl(px(7.0)).pr_3()
        };
        bar = bar.child(drag(brand_el, caption, controls));
    }
    bar = bar
        .child(drag(
            div().id("title-drag").flex_1().min_w_0().h_full(),
            caption,
            controls,
        ))
        .child(
            div()
                .flex_none()
                .mr(px(if compact { 2.0 } else { 8.0 }))
                .child(theme_toggle(
                    props.lang,
                    props.theme_mode,
                    props.keyboard_nav,
                    on_toggle,
                )),
        );
    match caption {
        CaptionMode::Native => {}
        CaptionMode::Windows => {
            bar = bar.child(windows_caption_buttons(theme, window));
        }
        CaptionMode::LinuxClient => {
            bar = bar.child(linux_caption_buttons(
                theme,
                window,
                controls,
                props.tiling,
                on_close,
            ));
        }
    }
    bar
}

pub(crate) const BRAND_WORDMARK: &str = "Rocky";

fn brand(theme: &ThemePalette, show_wordmark: bool) -> Div {
    let mut row = div().flex().flex_none().items_center().gap(px(4.0)).child(
        div()
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .w(px(BRAND_SLOT_W))
            .h_full()
            .child(img(mark()).size(px(BRAND_MARK_SIZE)).flex_none()),
    );
    if show_wordmark {
        row = row.child(
            div()
                .text_size(px(13.5))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(rgb(theme.text_primary))
                .child(BRAND_WORDMARK),
        );
    }
    row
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
/// controls get it: Windows treats the whole hit area as caption, so a control
/// inside it would never receive the click. On Linux CSD, mouse-down starts the
/// compositor move (or zooms on double-click / opens the window menu on right-click).
fn drag(el: Stateful<Div>, caption: CaptionMode, controls: WindowControls) -> Stateful<Div> {
    match caption {
        CaptionMode::Native => el,
        CaptionMode::Windows => el.window_control_area(WindowControlArea::Drag),
        CaptionMode::LinuxClient => el
            .on_mouse_down(MouseButton::Left, move |ev, window, _| {
                if ev.click_count == 2 && controls.maximize {
                    window.zoom_window();
                } else if ev.click_count == 1 {
                    window.start_window_move();
                }
            })
            .on_mouse_down(MouseButton::Right, move |ev, window, _| {
                if controls.window_menu {
                    window.show_window_menu(ev.position);
                }
            }),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct CaptionButtonColors {
    icon_rest: u32,
    icon_hover: u32,
    bg_hover: u32,
}

const fn caption_button_colors(theme: &ThemePalette, close: bool) -> CaptionButtonColors {
    if close {
        CaptionButtonColors {
            icon_rest: theme.text_secondary,
            icon_hover: CLOSE_HOVER_FG,
            bg_hover: CLOSE_HOVER_BG,
        }
    } else {
        CaptionButtonColors {
            icon_rest: theme.text_secondary,
            icon_hover: theme.text_primary,
            bg_hover: theme.bg_surface_hover,
        }
    }
}

fn caption_max_icon(maximized: bool) -> &'static str {
    if maximized {
        "icons/window-restore.svg"
    } else {
        "icons/window-maximize.svg"
    }
}

/// Builds a caption button SVG icon with an explicit `text_color` on the `Svg`
/// element itself. GPUI's `Svg::paint` reads `style.text.color` directly rather
/// than inheriting from a parent `div`, so omitting it skips painting entirely.
fn caption_icon(
    theme: &ThemePalette,
    group_id: &'static str,
    icon_path: &'static str,
    close: bool,
) -> Svg {
    let colors = caption_button_colors(theme, close);
    svg()
        .path(icon_path)
        .size(px(CAPTION_ICON_SIZE))
        .flex_shrink_0()
        .text_color(rgb(colors.icon_rest))
        .group_hover(group_id, move |s| s.text_color(rgb(colors.icon_hover)))
}

/// Minimize, maximize or restore, and close. Windows handles the clicks as
/// its own caption buttons, so close still goes through the desk's close
/// handler (hide to tray) and snap layouts still show on maximize hover.
fn windows_caption_buttons(theme: &ThemePalette, window: &Window) -> Div {
    div()
        .flex()
        .flex_none()
        .h_full()
        .child(windows_caption_button(
            theme,
            "caption-min",
            "icons/window-minimize.svg",
            WindowControlArea::Min,
            false,
        ))
        .child(windows_caption_button(
            theme,
            "caption-max",
            caption_max_icon(window.is_maximized()),
            WindowControlArea::Max,
            false,
        ))
        .child(windows_caption_button(
            theme,
            "caption-close",
            "icons/window-close.svg",
            WindowControlArea::Close,
            true,
        ))
}

fn windows_caption_button(
    theme: &ThemePalette,
    id: &'static str,
    icon_path: &'static str,
    area: WindowControlArea,
    close: bool,
) -> Stateful<Div> {
    let colors = caption_button_colors(theme, close);
    div()
        .id(SharedString::from(id))
        .group(id)
        .flex()
        .items_center()
        .justify_center()
        .w(px(CAPTION_W))
        .h_full()
        .window_control_area(area)
        .hover(move |s| s.bg(rgb(colors.bg_hover)))
        .child(caption_icon(theme, id, icon_path, close))
}

/// Linux client-side caption buttons backed by crisp SVG icons and GPUI window
/// actions. Respects compositor-advertised `WindowControls` capabilities and
/// routes Close through Rocky's close handler (hide to tray / quit on Removed).
fn linux_caption_buttons(
    theme: &ThemePalette,
    window: &Window,
    controls: WindowControls,
    tiling: Tiling,
    on_close: impl Fn(&mut Window, &mut App) + 'static,
) -> Div {
    let mut row = div().flex().flex_none().h_full();
    if controls.minimize {
        row = row.child(linux_caption_button(
            theme,
            "caption-min",
            "icons/window-minimize.svg",
            false,
            false,
            |window, _| window.minimize_window(),
        ));
    }
    if controls.maximize {
        row = row.child(linux_caption_button(
            theme,
            "caption-max",
            caption_max_icon(window.is_maximized()),
            false,
            false,
            |window, _| window.zoom_window(),
        ));
    }
    let round_tr = !(tiling.top || tiling.right);
    row.child(linux_caption_button(
        theme,
        "caption-close",
        "icons/window-close.svg",
        true,
        round_tr,
        on_close,
    ))
}

fn linux_caption_button(
    theme: &ThemePalette,
    id: &'static str,
    icon_path: &'static str,
    close: bool,
    round_top_right: bool,
    on_press: impl Fn(&mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    let colors = caption_button_colors(theme, close);
    let mut button = div()
        .id(SharedString::from(id))
        .group(id)
        .flex()
        .items_center()
        .justify_center()
        .w(px(CAPTION_W))
        .h_full()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(move |_, window, cx| on_press(window, cx))
        .hover(move |s| s.bg(rgb(colors.bg_hover)))
        .child(caption_icon(theme, id, icon_path, close));
    if round_top_right {
        button = button.rounded_tr(px(CLIENT_CORNER_RADIUS));
    }
    button
}

#[cfg(test)]
mod tests {
    use gpui::{point, size};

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
    fn caption_max_icon_switches_between_maximize_and_restore() {
        assert_eq!(caption_max_icon(false), "icons/window-maximize.svg");
        assert_eq!(caption_max_icon(true), "icons/window-restore.svg");
    }

    #[test]
    fn caption_icon_sets_explicit_text_color_for_light_and_dark() {
        for mode in [ThemeMode::Light, ThemeMode::Dark] {
            let theme = mode.palette();
            for (id, path, close) in [
                ("caption-min", "icons/window-minimize.svg", false),
                ("caption-max", "icons/window-maximize.svg", false),
                ("caption-max", "icons/window-restore.svg", false),
                ("caption-close", "icons/window-close.svg", true),
            ] {
                let colors = caption_button_colors(theme, close);
                let mut icon = caption_icon(theme, id, path, close);
                assert_eq!(
                    icon.style().text.as_ref().and_then(|t| t.color),
                    Some(rgb(colors.icon_rest).into()),
                    "{mode:?} {path} must set explicit text_color on Svg so GPUI paints it"
                );
            }

            let _win_btn = windows_caption_button(
                theme,
                "caption-close",
                "icons/window-close.svg",
                WindowControlArea::Close,
                true,
            );
            let _linux_btn = linux_caption_button(
                theme,
                "caption-close",
                "icons/window-close.svg",
                true,
                true,
                |_, _| {},
            );
        }
    }

    #[test]
    fn caption_button_colors_meet_contrast_in_light_and_dark_themes() {
        for mode in [ThemeMode::Light, ThemeMode::Dark] {
            let theme = mode.palette();
            let regular = caption_button_colors(theme, false);
            crate::ui::theme::assert_contrast(regular.icon_rest, theme.bg_shell, 4.5);
            crate::ui::theme::assert_contrast(regular.icon_hover, regular.bg_hover, 4.5);

            let close = caption_button_colors(theme, true);
            crate::ui::theme::assert_contrast(close.icon_rest, theme.bg_shell, 4.5);
            crate::ui::theme::assert_contrast(close.icon_hover, close.bg_hover, 4.5);
        }
    }

    #[test]
    fn caption_mode_resolves_per_platform_and_runtime_decorations() {
        let client = Decorations::Client {
            tiling: Tiling::default(),
        };
        // Windows always uses its Win32 custom caption regardless of Decorations.
        assert_eq!(
            resolve_caption_mode(true, false, Decorations::Server),
            CaptionMode::Windows
        );
        assert_eq!(
            resolve_caption_mode(true, false, client),
            CaptionMode::Windows
        );
        // Linux uses LinuxClient when Decorations::Client is active, and falls back
        // to Native when the compositor/WM grants Decorations::Server.
        assert_eq!(
            resolve_caption_mode(false, true, client),
            CaptionMode::LinuxClient
        );
        assert_eq!(
            resolve_caption_mode(false, true, Decorations::Server),
            CaptionMode::Native
        );
        // macOS always keeps its native titlebar.
        assert_eq!(
            resolve_caption_mode(false, false, Decorations::Server),
            CaptionMode::Native
        );
        assert_eq!(
            resolve_caption_mode(false, false, client),
            CaptionMode::Native
        );
    }

    #[test]
    fn title_bar_visibility_omits_duplicate_bar_when_os_owns_native_titlebar() {
        // Native OS title bar (macOS, or Linux Decorations::Server): omit outer bar on all views
        // so the OS owns the single title, drag area, and window controls.
        assert!(!show_title_bar(false, false));
        assert!(!show_title_bar(true, false));
        // Custom caption (Windows, or Linux Decorations::Client): always keep bar for drag
        // strip and window buttons.
        assert!(show_title_bar(false, true));
        assert!(show_title_bar(true, true));
    }

    #[test]
    fn client_resize_edge_detects_corners_and_edges_and_skips_tiled_sides() {
        let inset = px(CLIENT_SHADOW_SIZE);
        let bounds = size(px(800.0), px(600.0));
        let floating = Tiling::default();

        assert_eq!(
            client_resize_edge(point(px(2.0), px(2.0)), inset, bounds, floating),
            Some(ResizeEdge::TopLeft)
        );
        assert_eq!(
            client_resize_edge(point(px(798.0), px(2.0)), inset, bounds, floating),
            Some(ResizeEdge::TopRight)
        );
        assert_eq!(
            client_resize_edge(point(px(400.0), px(3.0)), inset, bounds, floating),
            Some(ResizeEdge::Top)
        );
        assert_eq!(
            client_resize_edge(point(px(2.0), px(598.0)), inset, bounds, floating),
            Some(ResizeEdge::BottomLeft)
        );
        assert_eq!(
            client_resize_edge(point(px(798.0), px(598.0)), inset, bounds, floating),
            Some(ResizeEdge::BottomRight)
        );
        assert_eq!(
            client_resize_edge(point(px(400.0), px(598.0)), inset, bounds, floating),
            Some(ResizeEdge::Bottom)
        );
        assert_eq!(
            client_resize_edge(point(px(3.0), px(300.0)), inset, bounds, floating),
            Some(ResizeEdge::Left)
        );
        assert_eq!(
            client_resize_edge(point(px(798.0), px(300.0)), inset, bounds, floating),
            Some(ResizeEdge::Right)
        );
        // Interior is not a resize edge.
        assert_eq!(
            client_resize_edge(point(px(400.0), px(300.0)), inset, bounds, floating),
            None
        );
        // Fully tiled/maximized window has no client resize edges.
        assert_eq!(
            client_resize_edge(point(px(2.0), px(2.0)), inset, bounds, Tiling::tiled()),
            None
        );
        // Left-tiled window only resizes on untiled edges.
        let left_tiled = Tiling {
            top: true,
            bottom: true,
            left: true,
            right: false,
        };
        assert_eq!(
            client_resize_edge(point(px(2.0), px(300.0)), inset, bounds, left_tiled),
            None
        );
        assert_eq!(
            client_resize_edge(point(px(798.0), px(300.0)), inset, bounds, left_tiled),
            Some(ResizeEdge::Right)
        );
    }

    #[test]
    fn client_content_size_subtracts_untiled_linux_csd_insets_only() {
        let floating = Decorations::Client {
            tiling: Tiling::default(),
        };
        assert_eq!(
            client_content_size((1120.0, 720.0), CaptionMode::LinuxClient, floating),
            (1100.0, 700.0)
        );
        let tiled = Decorations::Client {
            tiling: Tiling::tiled(),
        };
        assert_eq!(
            client_content_size((1120.0, 720.0), CaptionMode::LinuxClient, tiled),
            (1120.0, 720.0)
        );
        assert_eq!(
            client_content_size((1120.0, 720.0), CaptionMode::Windows, Decorations::Server),
            (1120.0, 720.0)
        );
        assert_eq!(
            client_content_size((1120.0, 720.0), CaptionMode::Native, Decorations::Server),
            (1120.0, 720.0)
        );
    }
}
