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
}

pub struct ThemePalette {
    pub bg_canvas: u32,
    pub bg_sidebar: u32,
    pub bg_surface: u32,
    pub bg_surface_hover: u32,
    pub bg_selected: u32,
    pub bg_elevated: u32,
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
            bg_canvas: 0x0B0C0F,
            bg_sidebar: 0x101216,
            bg_surface: 0x151820,
            bg_surface_hover: 0x1C202B,
            bg_selected: 0x1F2433,
            bg_elevated: 0x191D27,
            border_subtle: 0x222632,
            border_strong: 0x2E3444,
            border_control: 0x626B7E,
            border_danger: 0xC65B6B,
            text_primary: 0xF3F4F6,
            text_secondary: 0xA1A8B8,
            text_muted: 0x6B7280,
            accent: 0x93AEFF,
            status_running: StatusColors {
                bg: 0x222C4A,
                fg: 0xA5BBFF,
            },
            status_attention: StatusColors {
                bg: 0x38291D,
                fg: 0xF7BC7D,
            },
            status_done: StatusColors {
                bg: 0x193429,
                fg: 0x82E0AF,
            },
            status_failed: StatusColors {
                bg: 0x3C232B,
                fg: 0xFF9DA6,
            },
            diff_add_bg: 0x142D22,
            diff_add_fg: 0x94E2B4,
            diff_del_bg: 0x331E25,
            diff_del_fg: 0xFFA8AC,
        }
    }

    pub const fn light() -> Self {
        Self {
            bg_canvas: 0xF5F6F8,
            bg_sidebar: 0xEDEFF3,
            bg_surface: 0xFCFDFE,
            bg_surface_hover: 0xF2F4F8,
            bg_selected: 0xE6EDFC,
            bg_elevated: 0xFFFFFF,
            border_subtle: 0xE0E4EC,
            border_strong: 0xCCD2DE,
            border_control: 0x7A8396,
            border_danger: 0xC94656,
            text_primary: 0x202532,
            text_secondary: 0x515A6C,
            text_muted: 0x747D8E,
            accent: 0x224FC0,
            status_running: StatusColors {
                bg: 0xE5EDFF,
                fg: 0x2246A2,
            },
            status_attention: StatusColors {
                bg: 0xFCECD9,
                fg: 0x8E3B12,
            },
            status_done: StatusColors {
                bg: 0xE4F3EA,
                fg: 0x166534,
            },
            status_failed: StatusColors {
                bg: 0xFCE8EC,
                fg: 0xA52335,
            },
            diff_add_bg: 0xE8F6EC,
            diff_add_fg: 0x166534,
            diff_del_bg: 0xFDECEC,
            diff_del_fg: 0xB42318,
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
                    (actual.bg, actual.fg),
                    (expected.bg, expected.fg),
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
    fn canvas_sidebar_and_surface_have_distinct_nonzero_colors() {
        for theme in [ThemePalette::dark(), ThemePalette::light()] {
            assert_ne!(theme.bg_canvas, 0);
            assert_ne!(theme.bg_sidebar, 0);
            assert_ne!(theme.bg_surface, 0);
            assert_ne!(theme.bg_canvas, theme.bg_sidebar);
            assert_ne!(theme.bg_canvas, theme.bg_surface);
            assert_ne!(theme.bg_sidebar, theme.bg_surface);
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
