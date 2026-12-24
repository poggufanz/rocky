//! Semantic colors, translucent hairlines, and keyboard-focus styling for the desk.

use std::cell::Cell;

use gpui::{Pixels, Rgba, StyleRefinement, Styled, Window, px};
use rocky_proto::pipe::Status;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct FrameChrome {
    pub keyboard_nav: bool,
    pub hairline: Pixels,
}

impl Default for FrameChrome {
    fn default() -> Self {
        Self {
            keyboard_nav: true,
            hairline: px(1.0),
        }
    }
}

thread_local! {
    static FRAME_CHROME: Cell<FrameChrome> = Cell::new(FrameChrome::default());
}

/// RAII scope restoring previous frame chrome settings on drop.
pub(crate) struct FrameChromeGuard(FrameChrome);

impl Drop for FrameChromeGuard {
    fn drop(&mut self) {
        FRAME_CHROME.with(|cell| cell.set(self.0));
    }
}

/// Physical 1 px hairline in logical pixels so fractional DPI (e.g. Windows 150%)
/// rasterizes uniform 1-pixel borders on all four sides.
pub fn hairline(window: &Window) -> Pixels {
    hairline_for_scale(window.scale_factor())
}

/// Pure scale-factor calculation behind [`hairline`].
pub fn hairline_for_scale(scale_factor: f32) -> Pixels {
    if !scale_factor.is_finite() || scale_factor <= 0.0 {
        return px(1.0);
    }
    px((1.0 / scale_factor).max(0.5))
}

pub(crate) fn enter_frame_chrome(keyboard_nav: bool, window: &Window) -> FrameChromeGuard {
    enter_frame_chrome_values(keyboard_nav, hairline(window))
}

pub(crate) fn enter_frame_chrome_values(keyboard_nav: bool, hairline: Pixels) -> FrameChromeGuard {
    let prev = FRAME_CHROME.with(|cell| {
        cell.replace(FrameChrome {
            keyboard_nav,
            hairline,
        })
    });
    FrameChromeGuard(prev)
}

pub(crate) fn current_hairline() -> Pixels {
    FRAME_CHROME.with(|cell| cell.get().hairline)
}

pub(crate) fn keyboard_focus_visible() -> bool {
    FRAME_CHROME.with(|cell| cell.get().keyboard_nav)
}

/// Border-width helpers that snap to 1 physical pixel at the current window scale.
pub(crate) trait HairlineExt: Styled + Sized {
    fn border_hairline(self) -> Self {
        self.border(current_hairline())
    }

    fn border_t_hairline(self) -> Self {
        self.border_t(current_hairline())
    }

    fn border_b_hairline(self) -> Self {
        self.border_b(current_hairline())
    }

    fn border_l_hairline(self) -> Self {
        self.border_l(current_hairline())
    }

    fn border_r_hairline(self) -> Self {
        self.border_r(current_hairline())
    }
}

impl<T: Styled + Sized> HairlineExt for T {}

const fn rgba_const(r: u8, g: u8, b: u8, a: f32) -> Rgba {
    Rgba {
        r: r as f32 / 255.0,
        g: g as f32 / 255.0,
        b: b as f32 / 255.0,
        a,
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ThemeMode {
    #[default]
    Dark,
    Light,
}

impl ThemeMode {
    pub const fn toggle(self) -> Self {
        match self {
            Self::Dark => Self::Light,
            Self::Light => Self::Dark,
        }
    }

    pub fn palette(self) -> &'static ThemePalette {
        static DARK: ThemePalette = ThemePalette::dark();
        static LIGHT: ThemePalette = ThemePalette::light();
        match self {
            Self::Dark => &DARK,
            Self::Light => &LIGHT,
        }
    }
}

#[derive(Clone, Copy)]
pub struct StatusColors {
    pub bg: u32,
    pub fg: u32,
    pub dot: u32,
}

pub struct ThemePalette {
    pub bg_shell: u32,
    pub bg_canvas: u32,
    pub bg_sidebar: u32,
    pub bg_surface: u32,
    pub bg_surface_hover: u32,
    pub bg_surface_active: u32,
    pub bg_selected: u32,
    pub bg_elevated: u32,
    /// Dedicated elevated tooltip surface (no jarring inverted contrast block).
    pub bg_tooltip: u32,
    /// Translucent hairline border for floating tooltips.
    pub border_tooltip: Rgba,
    /// Primary tooltip label text (WCAG AAA on `bg_tooltip`).
    pub text_tooltip_primary: u32,
    /// Secondary and monospace metadata tooltip text (WCAG AA on `bg_tooltip`).
    pub text_tooltip_secondary: u32,
    /// Keycap `<kbd>` pill fill inside tooltips.
    pub bg_tooltip_kbd: u32,
    /// Keycap `<kbd>` pill hairline border inside tooltips.
    pub border_tooltip_kbd: Rgba,
    /// Keycap `<kbd>` pill text (WCAG AA+ on `bg_tooltip_kbd`).
    pub text_tooltip_kbd: u32,
    /// Translucent RGBA surface (`gpui::rgba`). Use only behind short text.
    pub bg_frost: u32,
    /// Translucent hairline divider for containers, cards, and separators.
    pub border_subtle: Rgba,
    /// Translucent resting border for tonal interactive controls.
    pub border_control_rest: Rgba,
    /// Translucent hover border for tonal interactive controls.
    pub border_control_hover: Rgba,
    /// Stronger divider/rail color for floating layers and timeline connectors.
    pub border_strong: u32,
    /// High-contrast non-text border for focused text inputs and outlined controls (WCAG 1.4.11 >= 3:1).
    pub border_control: u32,
    /// Non-text border for danger controls and cards (WCAG 1.4.11 >= 3:1).
    pub border_danger: u32,
    /// Calm high-contrast border color for keyboard-visible focus.
    pub focus_border: Rgba,
    /// Soft outer halo color for keyboard-visible focus rings.
    pub focus_ring_color: Rgba,
    /// Soft tinted fill and border for attention connection banners.
    pub banner_attention_bg: Rgba,
    pub banner_attention_border: Rgba,
    /// Soft tinted fill and border for inactive/error connection banners.
    pub banner_danger_bg: Rgba,
    pub banner_danger_border: Rgba,
    pub text_primary: u32,
    pub text_secondary: u32,
    /// Disabled controls and decorative marks. Use secondary for readable small text.
    pub text_muted: u32,
    pub accent: u32,
    /// Non-text brand mark color (active rail bar, shared-hotspot border, syntax-note book icon).
    pub brand: u32,
    pub cta_bg: u32,
    pub cta_bg_hover: u32,
    pub cta_bg_active: u32,
    pub cta_fg: u32,
    pub danger_confirm_bg: u32,
    pub danger_confirm_bg_hover: u32,
    pub danger_confirm_bg_active: u32,
    pub danger_confirm_fg: u32,
    pub status_running: StatusColors,
    pub status_attention: StatusColors,
    pub status_done: StatusColors,
    pub status_failed: StatusColors,
    pub diff_add_bg: u32,
    pub diff_add_fg: u32,
    pub diff_del_bg: u32,
    pub diff_del_fg: u32,
}

impl ThemePalette {
    pub const fn dark() -> Self {
        Self {
            bg_shell: 0x090A0D,
            bg_canvas: 0x0F1218,
            bg_sidebar: 0x0D0F14,
            bg_surface: 0x141821,
            bg_surface_hover: 0x1A1F2A,
            bg_surface_active: 0x242C3A,
            bg_selected: 0x212836,
            bg_elevated: 0x11141C,
            bg_tooltip: 0x1B212E,
            border_tooltip: rgba_const(255, 255, 255, 0.14),
            text_tooltip_primary: 0xF4F7FB,
            text_tooltip_secondary: 0x9BAAB9,
            bg_tooltip_kbd: 0x262F40,
            border_tooltip_kbd: rgba_const(255, 255, 255, 0.14),
            text_tooltip_kbd: 0xD7E1EC,
            bg_frost: 0x11141CF0,
            border_subtle: rgba_const(255, 255, 255, 0.07),
            border_control_rest: rgba_const(255, 255, 255, 0.12),
            border_control_hover: rgba_const(255, 255, 255, 0.22),
            border_strong: 0x2C3341,
            border_control: 0x606F85,
            border_danger: 0xF55A75,
            focus_border: rgba_const(143, 187, 255, 1.0),
            focus_ring_color: rgba_const(143, 187, 255, 0.35),
            banner_attention_bg: rgba_const(245, 208, 107, 0.09),
            banner_attention_border: rgba_const(245, 208, 107, 0.28),
            banner_danger_bg: rgba_const(245, 90, 117, 0.10),
            banner_danger_border: rgba_const(245, 90, 117, 0.34),
            text_primary: 0xF4F7FB,
            text_secondary: 0x8E9EB2,
            text_muted: 0x647489,
            accent: 0xF4F7FB,
            brand: 0xC55524,
            cta_bg: 0xFF9465,
            cta_bg_hover: 0xFFA67F,
            cta_bg_active: 0xF07D50,
            cta_fg: 0x231307,
            danger_confirm_bg: 0xFA8FA3,
            danger_confirm_bg_hover: 0xFFACB9,
            danger_confirm_bg_active: 0xE67E90,
            danger_confirm_fg: 0x2B0D16,
            status_running: StatusColors {
                bg: 0x1A1F2A,
                fg: 0xFDBA8C,
                dot: 0xF08A42,
            },
            status_attention: StatusColors {
                bg: 0x1A1F2A,
                fg: 0xF5D06B,
                dot: 0xF5D06B,
            },
            status_done: StatusColors {
                bg: 0x1A1F2A,
                fg: 0x6EE7A8,
                dot: 0x2DD475,
            },
            status_failed: StatusColors {
                bg: 0x1A1F2A,
                fg: 0xFDA4B4,
                dot: 0xF55A75,
            },
            diff_add_bg: 0x172F2B,
            diff_add_fg: 0x6EE7A8,
            diff_del_bg: 0x31212C,
            diff_del_fg: 0xFDA4B4,
        }
    }

    pub const fn light() -> Self {
        Self {
            bg_shell: 0xF4F7FB,
            bg_canvas: 0xFFFFFF,
            bg_sidebar: 0xFFFFFF,
            bg_surface: 0xF8FAFD,
            bg_surface_hover: 0xF1F5FA,
            bg_surface_active: 0xE5EBF3,
            bg_selected: 0xEEF3F9,
            bg_elevated: 0xF8FAFD,
            bg_tooltip: 0xFFFFFF,
            border_tooltip: rgba_const(10, 37, 64, 0.13),
            text_tooltip_primary: 0x0A2540,
            text_tooltip_secondary: 0x52657A,
            bg_tooltip_kbd: 0xF1F5F9,
            border_tooltip_kbd: rgba_const(10, 37, 64, 0.13),
            text_tooltip_kbd: 0x33475B,
            bg_frost: 0xF8FAFDF0,
            border_subtle: rgba_const(10, 37, 64, 0.08),
            border_control_rest: rgba_const(10, 37, 64, 0.15),
            border_control_hover: rgba_const(10, 37, 64, 0.28),
            border_strong: 0xCBD5E1,
            border_control: 0x76869A,
            border_danger: 0xC01537,
            focus_border: rgba_const(23, 95, 193, 1.0),
            focus_ring_color: rgba_const(23, 95, 193, 0.32),
            banner_attention_bg: rgba_const(138, 97, 0, 0.07),
            banner_attention_border: rgba_const(138, 97, 0, 0.26),
            banner_danger_bg: rgba_const(192, 21, 55, 0.07),
            banner_danger_border: rgba_const(192, 21, 55, 0.28),
            text_primary: 0x0A2540,
            text_secondary: 0x52657A,
            text_muted: 0x7F8B9B,
            accent: 0x0A2540,
            brand: 0xC55524,
            cta_bg: 0xA5370C,
            cta_bg_hover: 0x922F09,
            cta_bg_active: 0x7F2708,
            cta_fg: 0xFFFFFF,
            danger_confirm_bg: 0xAF1E35,
            danger_confirm_bg_hover: 0x98182E,
            danger_confirm_bg_active: 0x811327,
            danger_confirm_fg: 0xFFFFFF,
            status_running: StatusColors {
                bg: 0xF1F5FA,
                fg: 0xA64B0C,
                dot: 0xD96A1C,
            },
            status_attention: StatusColors {
                bg: 0xF1F5FA,
                fg: 0x8A6100,
                dot: 0x8A6100,
            },
            status_done: StatusColors {
                bg: 0xF1F5FA,
                fg: 0x0E7A35,
                dot: 0x15BE53,
            },
            status_failed: StatusColors {
                bg: 0xF1F5FA,
                fg: 0xC01537,
                dot: 0xDF1B41,
            },
            diff_add_bg: 0xE8F8EE,
            diff_add_fg: 0x0E7A35,
            diff_del_bg: 0xFCEAEE,
            diff_del_fg: 0xC01537,
        }
    }

    fn is_dark(&self) -> bool {
        self.bg_canvas == ThemeMode::Dark.palette().bg_canvas
    }

    pub(crate) fn mode(&self) -> ThemeMode {
        if self.is_dark() {
            ThemeMode::Dark
        } else {
            ThemeMode::Light
        }
    }

    pub fn inverse(&self) -> &'static ThemePalette {
        if self.is_dark() {
            ThemeMode::Light.palette()
        } else {
            ThemeMode::Dark.palette()
        }
    }

    pub fn float_shadow(&self) -> gpui::BoxShadow {
        if self.is_dark() {
            gpui::BoxShadow {
                color: gpui::Rgba {
                    r: 0.0,
                    g: 0.0,
                    b: 0.0,
                    a: 0.28,
                }
                .into(),
                offset: gpui::point(gpui::px(0.0), gpui::px(2.0)),
                blur_radius: gpui::px(10.0),
                spread_radius: gpui::px(0.0),
            }
        } else {
            gpui::BoxShadow {
                color: gpui::Rgba {
                    r: 50.0 / 255.0,
                    g: 50.0 / 255.0,
                    b: 93.0 / 255.0,
                    a: 0.05,
                }
                .into(),
                offset: gpui::point(gpui::px(0.0), gpui::px(2.0)),
                blur_radius: gpui::px(6.0),
                spread_radius: gpui::px(0.0),
            }
        }
    }

    /// Tighter Gaussian shadow for docked/in-flow elevated cards (Evidence Card,
    /// Pulse bar, selected Activity card) to minimize iGPU fragment fill-rate while
    /// reserving the wider [`Self::float_shadow`] for floating overlays and modals.
    pub fn card_shadow(&self) -> gpui::BoxShadow {
        if self.is_dark() {
            gpui::BoxShadow {
                color: gpui::Rgba {
                    r: 0.0,
                    g: 0.0,
                    b: 0.0,
                    a: 0.24,
                }
                .into(),
                offset: gpui::point(gpui::px(0.0), gpui::px(1.5)),
                blur_radius: gpui::px(5.0),
                spread_radius: gpui::px(0.0),
            }
        } else {
            gpui::BoxShadow {
                color: gpui::Rgba {
                    r: 50.0 / 255.0,
                    g: 50.0 / 255.0,
                    b: 93.0 / 255.0,
                    a: 0.045,
                }
                .into(),
                offset: gpui::point(gpui::px(0.0), gpui::px(1.5)),
                blur_radius: gpui::px(4.0),
                spread_radius: gpui::px(0.0),
            }
        }
    }

    /// Multi-layer floating elevation shadow for tooltips with strictly non-zero blur radii.
    pub fn tooltip_shadow(&self) -> Vec<gpui::BoxShadow> {
        tooltip_shadow(self.mode())
    }

    pub(crate) fn status_colors(&self, status: Status) -> StatusColors {
        match status {
            Status::NeedsYou => self.status_attention,
            Status::Working => self.status_running,
            Status::Done => self.status_done,
            Status::Failed => self.status_failed,
            Status::Idle | Status::Ended => StatusColors {
                bg: self.bg_surface_hover,
                fg: self.text_secondary,
                dot: self.text_secondary,
            },
        }
    }

    pub(crate) fn timer_color(&self, status: Status) -> u32 {
        match status {
            Status::NeedsYou | Status::Working => self.status_colors(status).fg,
            Status::Done | Status::Failed | Status::Idle | Status::Ended => self.text_secondary,
        }
    }

    /// Antialiased outer focus ring helper retained for contrast/shadow tests.
    #[cfg(test)]
    pub(crate) fn focus_ring(&self) -> gpui::BoxShadow {
        gpui::BoxShadow {
            color: self.focus_ring_color.into(),
            offset: gpui::point(gpui::px(0.0), gpui::px(0.0)),
            blur_radius: gpui::px(1.5),
            spread_radius: gpui::px(1.0),
        }
    }

    /// Applies keyboard-visible focus border without painting an interior-bleeding
    /// shadow over transparent button or tab surfaces (preserving >= 4.5:1 text contrast).
    pub(crate) fn focus_style(&self, s: StyleRefinement) -> StyleRefinement {
        if !keyboard_focus_visible() {
            return s;
        }
        s.border_2().border_color(self.focus_border)
    }

    /// Applies keyboard-visible focus border while preserving existing shadows.
    pub(crate) fn focus_style_with_shadows(
        &self,
        s: StyleRefinement,
        shadows: Vec<gpui::BoxShadow>,
    ) -> StyleRefinement {
        if !keyboard_focus_visible() {
            return s;
        }
        s.border_2().border_color(self.focus_border).shadow(shadows)
    }

    /// Applies keyboard-visible focus styling for text inputs (keeps >= 3:1 input border
    /// on pointer focus too so the active input boundary stays WCAG 1.4.11 compliant).
    pub(crate) fn input_focus_style(&self, s: StyleRefinement) -> StyleRefinement {
        if keyboard_focus_visible() {
            s.border_2().border_color(self.focus_border)
        } else {
            s.border_color(gpui::rgb(self.border_control))
        }
    }

    /// Opaque fallback for canvas stroke APIs that take a 24-bit RGB hex value.
    pub(crate) fn subtle_line_rgb(&self) -> u32 {
        composite_rgb(self.border_subtle, self.bg_canvas)
    }
}

/// Multi-layer floating elevation shadow for tooltips with strictly non-zero blur radii.
pub fn tooltip_shadow(mode: ThemeMode) -> Vec<gpui::BoxShadow> {
    match mode {
        ThemeMode::Dark => vec![
            gpui::BoxShadow {
                color: rgba_const(0, 0, 0, 0.44).into(),
                offset: gpui::point(gpui::px(0.0), gpui::px(7.0)),
                blur_radius: gpui::px(18.0),
                spread_radius: gpui::px(0.0),
            },
            gpui::BoxShadow {
                color: rgba_const(0, 0, 0, 0.28).into(),
                offset: gpui::point(gpui::px(0.0), gpui::px(2.0)),
                blur_radius: gpui::px(5.0),
                spread_radius: gpui::px(0.0),
            },
        ],
        ThemeMode::Light => vec![
            gpui::BoxShadow {
                color: rgba_const(10, 37, 64, 0.12).into(),
                offset: gpui::point(gpui::px(0.0), gpui::px(7.0)),
                blur_radius: gpui::px(16.0),
                spread_radius: gpui::px(0.0),
            },
            gpui::BoxShadow {
                color: rgba_const(10, 37, 64, 0.07).into(),
                offset: gpui::point(gpui::px(0.0), gpui::px(2.0)),
                blur_radius: gpui::px(4.0),
                spread_radius: gpui::px(0.0),
            },
        ],
    }
}

pub(crate) fn composite_rgb(fg: Rgba, bg: u32) -> u32 {
    let blend = |f: f32, b: u8, a: f32| -> u32 {
        let out = (f * 255.0 * a + f32::from(b) * (1.0 - a))
            .round()
            .clamp(0.0, 255.0);
        out as u32
    };
    let a = fg.a.clamp(0.0, 1.0);
    let r = blend(fg.r, ((bg >> 16) & 0xFF) as u8, a);
    let g = blend(fg.g, ((bg >> 8) & 0xFF) as u8, a);
    let b = blend(fg.b, (bg & 0xFF) as u8, a);
    (r << 16) | (g << 8) | b
}

#[cfg(test)]
pub(super) fn assert_contrast(fg: u32, bg: u32, minimum: f64) {
    fn luminance(color: u32) -> f64 {
        let linear = |shift| {
            let srgb = f64::from((color >> shift) & 0xFF_u32) / 255.0;
            if srgb <= 0.04045 {
                srgb / 12.92
            } else {
                ((srgb + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * linear(16) + 0.7152 * linear(8) + 0.0722 * linear(0)
    }

    let (a, b) = (luminance(fg), luminance(bg));
    let ratio = (a.max(b) + 0.05) / (a.min(b) + 0.05);
    assert!(
        ratio >= minimum,
        "#{fg:06X} on #{bg:06X} gives {ratio:.2}:1, expected at least {minimum}:1"
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_colors_use_the_semantic_pair_for_every_status() {
        for mode in [ThemeMode::Dark, ThemeMode::Light] {
            let theme = mode.palette();
            let neutral = StatusColors {
                bg: theme.bg_surface_hover,
                fg: theme.text_secondary,
                dot: theme.text_secondary,
            };
            for (status, expected) in [
                (Status::Idle, neutral),
                (Status::Working, theme.status_running),
                (Status::NeedsYou, theme.status_attention),
                (Status::Done, theme.status_done),
                (Status::Failed, theme.status_failed),
                (Status::Ended, neutral),
            ] {
                let actual = theme.status_colors(status);
                assert_eq!(
                    (actual.bg, actual.fg, actual.dot),
                    (expected.bg, expected.fg, expected.dot),
                    "{mode:?} {status:?}"
                );
            }
        }
    }

    #[test]
    fn timers_use_active_tones_and_secondary_for_inactive_statuses() {
        for mode in [ThemeMode::Dark, ThemeMode::Light] {
            let theme = mode.palette();
            for (status, expected) in [
                (Status::Idle, theme.text_secondary),
                (Status::Working, theme.status_running.fg),
                (Status::NeedsYou, theme.status_attention.fg),
                (Status::Done, theme.text_secondary),
                (Status::Failed, theme.text_secondary),
                (Status::Ended, theme.text_secondary),
            ] {
                assert_eq!(theme.timer_color(status), expected, "{mode:?} {status:?}");
            }
        }
    }

    #[test]
    fn content_text_has_aa_contrast_in_both_palettes() {
        for theme in [ThemePalette::dark(), ThemePalette::light()] {
            for bg in [
                theme.bg_shell,
                theme.bg_canvas,
                theme.bg_sidebar,
                theme.bg_surface,
                theme.bg_surface_hover,
                theme.bg_selected,
                theme.bg_elevated,
            ] {
                for fg in [
                    theme.text_primary,
                    theme.text_secondary,
                    theme.accent,
                    theme.status_running.fg,
                    theme.status_attention.fg,
                    theme.status_done.fg,
                    theme.status_failed.fg,
                ] {
                    assert_contrast(fg, bg, 4.5);
                }
                assert_contrast(theme.text_muted, bg, 3.0);
            }
        }
    }

    #[test]
    fn status_pills_and_diff_text_have_aa_contrast() {
        for theme in [ThemePalette::dark(), ThemePalette::light()] {
            for status in [
                theme.status_running,
                theme.status_attention,
                theme.status_done,
                theme.status_failed,
            ] {
                assert_contrast(status.fg, status.bg, 4.5);
            }
            assert_contrast(theme.diff_add_fg, theme.diff_add_bg, 4.5);
            assert_contrast(theme.diff_del_fg, theme.diff_del_bg, 4.5);
        }
    }

    #[test]
    fn control_and_danger_borders_have_non_text_contrast() {
        for theme in [ThemePalette::dark(), ThemePalette::light()] {
            for bg in [theme.bg_surface, theme.bg_canvas] {
                assert_contrast(theme.border_control, bg, 3.0);
                assert_contrast(theme.border_danger, bg, 3.0);
            }
        }
    }

    #[test]
    fn inverse_swaps_the_palettes() {
        assert!(std::ptr::eq(
            ThemeMode::Dark.palette().inverse(),
            ThemeMode::Light.palette()
        ));
        assert!(std::ptr::eq(
            ThemeMode::Light.palette().inverse(),
            ThemeMode::Dark.palette()
        ));
        assert_eq!(ThemePalette::dark().mode(), ThemeMode::Dark);
        assert_eq!(ThemePalette::light().mode(), ThemeMode::Light);
        assert!(std::ptr::eq(
            ThemePalette::dark().mode().palette(),
            ThemeMode::Dark.palette()
        ));
        assert!(std::ptr::eq(
            ThemePalette::light().mode().palette(),
            ThemeMode::Light.palette()
        ));
    }

    #[test]
    fn cta_label_and_brand_mark_meet_contrast() {
        for mode in [ThemeMode::Dark, ThemeMode::Light] {
            let t = mode.palette();
            assert_contrast(t.cta_fg, t.cta_bg, 4.5);
            assert_contrast(t.cta_fg, t.cta_bg_hover, 4.5);
            assert_contrast(t.cta_fg, t.cta_bg_active, 4.5);
            assert_contrast(t.danger_confirm_fg, t.danger_confirm_bg, 4.5);
            assert_contrast(t.danger_confirm_fg, t.danger_confirm_bg_hover, 4.5);
            assert_contrast(t.danger_confirm_fg, t.danger_confirm_bg_active, 4.5);
            for bg in [t.bg_shell, t.bg_canvas, t.bg_surface] {
                assert_contrast(t.brand, bg, 3.0);
            }
        }
    }

    #[test]
    fn shell_canvas_and_surface_are_distinct_layers() {
        for mode in [ThemeMode::Dark, ThemeMode::Light] {
            let t = mode.palette();
            assert_ne!(t.bg_shell, t.bg_canvas);
            assert_ne!(t.bg_canvas, t.bg_surface);
            assert_ne!(t.bg_shell, t.bg_sidebar);
        }
    }

    #[test]
    fn theme_defaults_to_dark_and_toggles_in_both_directions() {
        assert_eq!(ThemeMode::default(), ThemeMode::Dark);
        assert_eq!(ThemeMode::Dark.toggle(), ThemeMode::Light);
        assert_eq!(ThemeMode::Light.toggle(), ThemeMode::Dark);
        assert_eq!(
            ThemeMode::Dark.palette().bg_canvas,
            ThemePalette::dark().bg_canvas
        );
        assert_eq!(
            ThemeMode::Light.palette().bg_canvas,
            ThemePalette::light().bg_canvas
        );
    }

    #[test]
    fn hairline_snaps_to_one_physical_pixel_at_fractional_dpi() {
        assert_eq!(hairline_for_scale(1.0), px(1.0));
        assert!((f32::from(hairline_for_scale(1.5)) * 1.5 - 1.0).abs() < 1e-5);
        assert!((f32::from(hairline_for_scale(1.25)) * 1.25 - 1.0).abs() < 1e-5);
        assert_eq!(hairline_for_scale(2.0), px(0.5));
        assert_eq!(hairline_for_scale(3.0), px(0.5));
        assert_eq!(hairline_for_scale(0.0), px(1.0));
        assert_eq!(hairline_for_scale(f32::NAN), px(1.0));
    }

    #[test]
    fn focus_ring_uses_non_zero_blur_and_focus_border_meets_contrast() {
        for mode in [ThemeMode::Dark, ThemeMode::Light] {
            let t = mode.palette();
            assert!(
                t.focus_ring().blur_radius > px(0.0),
                "{mode:?} focus_ring blur_radius must be > 0 to avoid D3D11 NaN"
            );
            assert!(t.card_shadow().blur_radius > px(0.0));
            assert!(
                t.card_shadow().blur_radius < t.float_shadow().blur_radius,
                "{mode:?} card_shadow should use a tighter blur radius than float_shadow"
            );
            for bg in [t.bg_shell, t.bg_canvas, t.bg_surface, t.bg_selected] {
                let blended = composite_rgb(t.focus_border, bg);
                assert_contrast(blended, bg, 3.0);
            }
            let attn_bg = composite_rgb(t.banner_attention_bg, t.bg_canvas);
            assert_contrast(t.status_attention.fg, attn_bg, 4.5);
            let danger_bg = composite_rgb(t.banner_danger_bg, t.bg_canvas);
            assert_contrast(t.status_failed.fg, danger_bg, 4.5);
        }
    }

    #[test]
    fn focus_style_applies_only_during_keyboard_navigation() {
        let theme = ThemeMode::Dark.palette();
        {
            let _guard = enter_frame_chrome_values(false, px(1.0));
            let s = theme.focus_style(StyleRefinement::default());
            assert!(s.border_color.is_none());
            assert!(s.box_shadow.is_none());
            let input_s = theme.input_focus_style(StyleRefinement::default());
            assert_eq!(
                input_s.border_color,
                Some(gpui::rgb(theme.border_control).into())
            );
            assert!(input_s.box_shadow.is_none());
        }
        {
            let _guard = enter_frame_chrome_values(true, px(1.0));
            let s = theme.focus_style(StyleRefinement::default());
            assert_eq!(s.border_color, Some(theme.focus_border.into()));
            assert!(
                s.box_shadow.is_none(),
                "focus_style must not paint an interior-bleeding box shadow over transparent controls"
            );
        }
    }

    #[test]
    fn tooltip_tokens_meet_wcag_aa_contrast_and_use_non_zero_shadow_blur() {
        for mode in [ThemeMode::Dark, ThemeMode::Light] {
            let t = mode.palette();
            assert_contrast(t.text_tooltip_primary, t.bg_tooltip, 14.0);
            assert_contrast(t.text_tooltip_secondary, t.bg_tooltip, 4.5);
            assert_contrast(t.text_tooltip_kbd, t.bg_tooltip_kbd, 4.5);

            let shadows = tooltip_shadow(mode);
            assert_eq!(shadows, t.tooltip_shadow());
            assert!(
                shadows.len() >= 2,
                "{mode:?} tooltip_shadow should use multi-layer elevation"
            );
            for shadow in shadows {
                assert!(
                    shadow.blur_radius > px(0.0),
                    "{mode:?} tooltip_shadow layer must have non-zero blur_radius"
                );
            }
        }
    }
}
