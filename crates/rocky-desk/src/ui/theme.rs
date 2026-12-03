//! Semantic RGB colors for the desk's two appearance modes.

use rocky_proto::pipe::Status;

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
    pub bg_selected: u32,
    pub bg_elevated: u32,
    /// Translucent RGBA surface (`gpui::rgba`). Use only behind short text.
    pub bg_frost: u32,
    pub border_subtle: u32,
    pub border_strong: u32,
    /// Non-text border for outlined controls and inputs (WCAG 1.4.11 >= 3:1).
    pub border_control: u32,
    /// Non-text border for danger controls and cards (WCAG 1.4.11 >= 3:1).
    pub border_danger: u32,
    pub text_primary: u32,
    pub text_secondary: u32,
    /// Disabled controls and decorative marks. Use secondary for readable small text.
    pub text_muted: u32,
    pub accent: u32,
    /// Non-text brand mark color (active rail bar, dither, shared-hotspot border, syntax-note book icon).
    pub brand: u32,
    pub cta_bg: u32,
    pub cta_fg: u32,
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
            bg_selected: 0x212836,
            bg_elevated: 0x11141C,
            bg_frost: 0x11141CE6,
            border_subtle: 0x22252A,
            border_strong: 0x2C3341,
            border_control: 0x606F85,
            border_danger: 0xF55A75,
            text_primary: 0xF4F7FB,
            text_secondary: 0x8E9EB2,
            text_muted: 0x647489,
            accent: 0xF4F7FB,
            brand: 0xC55524,
            cta_bg: 0xB84B1D,
            cta_fg: 0xFFFFFF,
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
            bg_selected: 0xEEF3F9,
            bg_elevated: 0xF8FAFD,
            bg_frost: 0xF8FAFDD6,
            border_subtle: 0xE2EBF4,
            border_strong: 0xCBD5E1,
            border_control: 0x76869A,
            border_danger: 0xC01537,
            text_primary: 0x0A2540,
            text_secondary: 0x52657A,
            text_muted: 0x7F8B9B,
            accent: 0x0A2540,
            brand: 0xC55524,
            cta_bg: 0x0A2540,
            cta_fg: 0xFFFFFF,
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

    /// Crisp outer focus ring that stays visible on both selected and unselected items.
    pub(crate) fn focus_ring(&self) -> gpui::BoxShadow {
        gpui::BoxShadow {
            color: gpui::rgb(self.accent).into(),
            offset: gpui::point(gpui::px(0.0), gpui::px(0.0)),
            blur_radius: gpui::px(0.0),
            spread_radius: gpui::px(1.5),
        }
    }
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
}
