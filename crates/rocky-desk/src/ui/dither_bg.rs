//! Ordered 4x4 Bayer dither backdrop and its stepped phase clock.

use std::f32::consts::TAU;

use gpui::prelude::*;
use gpui::{Bounds, IntoElement, canvas, fill, point, px, rgba, size};

use crate::ui::theme::ThemeMode;

pub const GRID: f32 = 5.0;
pub const QUAD: f32 = 2.4;
pub const STEP_MS: u64 = 140;
pub const PHASE_STEP: f32 = TAU / 14.0;
pub const STATIC_PHASE: f32 = 0.5;
pub const REF_H: f32 = 820.0;
/// Top fade region (px) keeping the workspace subbar clear of dither dots.
pub const SUBBAR_FADE_START: f32 = 32.0;
pub const SUBBAR_FADE_END: f32 = 88.0;

fn workspace_top_fade(y: f32) -> f32 {
    if y >= SUBBAR_FADE_END {
        return 1.0;
    }
    if y <= SUBBAR_FADE_START {
        return 0.0;
    }
    let t = (y - SUBBAR_FADE_START) / (SUBBAR_FADE_END - SUBBAR_FADE_START);
    t * t * (3.0 - 2.0 * t)
}

pub const BAYER4: [[u8; 4]; 4] = [[0, 8, 2, 10], [12, 4, 14, 6], [3, 11, 1, 9], [15, 7, 13, 5]];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DitherMode {
    Workspace,
    SplitStrata,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DitherQuad {
    pub x: f32,
    pub y: f32,
    pub size: f32,
    pub rgba: u32,
}

#[derive(Debug, Default)]
pub struct DitherClock {
    phase: f32,
    last_step: Option<u64>,
    reduced: bool,
}

impl DitherClock {
    pub fn tick(&mut self, now_ms: u64, live: bool, reduced: bool) -> bool {
        if !live {
            return false;
        }
        if reduced {
            let turned_on = !self.reduced;
            self.reduced = true;
            self.last_step = None;
            return turned_on;
        }
        self.reduced = false;
        let due = self
            .last_step
            .is_none_or(|last| now_ms.saturating_sub(last) >= STEP_MS);
        if !due {
            return false;
        }
        self.last_step = Some(now_ms);
        self.phase = (self.phase + PHASE_STEP) % TAU;
        true
    }

    pub fn phase(&self) -> f32 {
        if self.reduced {
            STATIC_PHASE
        } else {
            self.phase
        }
    }
}

fn threshold(col: usize, row: usize) -> f32 {
    (f32::from(BAYER4[row % 4][col % 4]) + 0.5) / 16.0
}

fn lerp_u8(a: u8, b: u8, t: f32) -> u8 {
    (f32::from(a) + (f32::from(b) - f32::from(a)) * t)
        .round()
        .clamp(0.0, 255.0) as u8
}

fn theme_stops(theme: ThemeMode) -> ([u8; 3], [u8; 3], f32, f32) {
    match theme {
        ThemeMode::Dark => ([214, 108, 42], [148, 168, 196], 0.08, 0.44),
        ThemeMode::Light => ([197, 85, 36], [66, 84, 102], 0.05, 0.24),
    }
}

pub fn dither_quads(
    w: f32,
    h: f32,
    mode: DitherMode,
    theme: ThemeMode,
    phase: f32,
) -> Vec<DitherQuad> {
    if !w.is_finite() || !h.is_finite() || w <= 0.0 || h <= 0.0 {
        return Vec::new();
    }
    let h_ref = match mode {
        DitherMode::Workspace => h.min(REF_H),
        DitherMode::SplitStrata => h,
    };
    let h_limit = match mode {
        // Workspace density drops to zero before `ny == 1.0`.
        DitherMode::Workspace => h.min(h_ref),
        DitherMode::SplitStrata => h,
    };
    let (warm, cool, alpha_lo, alpha_hi) = theme_stops(theme);
    let offset = (GRID - QUAD) / 2.0;
    let mut quads = Vec::new();
    let mut row = 0usize;
    loop {
        let y = row as f32 * GRID + offset;
        if y + QUAD > h_limit {
            break;
        }
        let ny = y / h_ref;
        let mut col = 0usize;
        loop {
            let x = col as f32 * GRID + offset;
            if x + QUAD > w {
                break;
            }
            let nx = x / w;
            let (d, t) = match mode {
                DitherMode::Workspace => {
                    let v = (ny + 0.045 * (TAU * nx * 1.4 + phase).sin()).max(0.0);
                    let d = (1.0 - v * 1.48).max(0.0).powf(1.35) * workspace_top_fade(y);
                    let t = (0.55 * nx + 0.45 * ny).clamp(0.0, 1.0);
                    (d, t)
                }
                DitherMode::SplitStrata => {
                    let s = nx * 0.85 + ny * 0.55 + 0.05 * (TAU * ny * 1.8 + phase).sin();
                    let band = 0.5 + 0.5 * (TAU * s * 2.6).sin();
                    let d = (0.18 + 0.62 * band) * (0.55 + 0.45 * (1.0 - ny));
                    (d, ny.clamp(0.0, 1.0))
                }
            };
            if d > threshold(col, row) {
                let r = lerp_u8(warm[0], cool[0], t);
                let g = lerp_u8(warm[1], cool[1], t);
                let b = lerp_u8(warm[2], cool[2], t);
                let alpha = alpha_lo + (alpha_hi - alpha_lo) * d.clamp(0.0, 1.0);
                let a = (alpha * 255.0).round().clamp(0.0, 255.0) as u8;
                let packed = (u32::from(r) << 24)
                    | (u32::from(g) << 16)
                    | (u32::from(b) << 8)
                    | u32::from(a);
                quads.push(DitherQuad {
                    x,
                    y,
                    size: QUAD,
                    rgba: packed,
                });
            }
            col += 1;
        }
        row += 1;
    }
    quads
}

pub fn dither_backdrop(mode: DitherMode, theme: ThemeMode, phase: f32) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |bounds, (), window, _| {
            let w = f32::from(bounds.size.width);
            let h = f32::from(bounds.size.height);
            for q in dither_quads(w, h, mode, theme, phase) {
                let quad_bounds = Bounds::new(
                    point(bounds.origin.x + px(q.x), bounds.origin.y + px(q.y)),
                    size(px(q.size), px(q.size)),
                );
                window.paint_quad(fill(quad_bounds, rgba(q.rgba)));
            }
        },
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::theme::ThemeMode;

    #[test]
    fn wave_moves_with_phase_in_both_modes() {
        let cells = |mode, phase| {
            dither_quads(640.0, 480.0, mode, ThemeMode::Dark, phase)
                .iter()
                .map(|q| (q.x.to_bits(), q.y.to_bits()))
                .collect::<std::collections::HashSet<_>>()
        };
        for mode in [DitherMode::Workspace, DitherMode::SplitStrata] {
            assert_ne!(
                cells(mode, 0.0),
                cells(mode, std::f32::consts::PI),
                "{mode:?}"
            );
        }
    }

    #[test]
    fn bayer_threshold_reads_row_then_column() {
        assert_eq!(threshold(1, 0), 8.5 / 16.0);
        assert_eq!(threshold(0, 1), 12.5 / 16.0);
        assert_eq!(threshold(5, 4), threshold(1, 0));
    }

    #[test]
    fn workspace_wave_stays_in_the_top_three_quarters() {
        let quads = dither_quads(1120.0, 720.0, DitherMode::Workspace, ThemeMode::Dark, 0.0);
        assert!(!quads.is_empty());
        assert!(quads.iter().all(|q| q.y < 0.73 * 720.0));
    }

    #[test]
    fn workspace_wave_is_densest_below_subbar_and_fades_at_top() {
        let quads = dither_quads(1120.0, 720.0, DitherMode::Workspace, ThemeMode::Light, 0.0);
        let band = |lo: f32, hi: f32| quads.iter().filter(|q| q.y >= lo && q.y < hi).count();
        assert_eq!(
            band(0.0, SUBBAR_FADE_START),
            0,
            "subbar title band must remain clear of dither dots"
        );
        assert!(band(SUBBAR_FADE_END, SUBBAR_FADE_END + 60.0) > 2 * band(340.0, 400.0));
    }

    #[test]
    fn alpha_stays_inside_each_theme_range() {
        for (mode, lo, hi) in [
            (ThemeMode::Dark, 0.08, 0.44),
            (ThemeMode::Light, 0.05, 0.24),
        ] {
            for q in dither_quads(800.0, 600.0, DitherMode::Workspace, mode, 1.0) {
                let a = (q.rgba & 0xFF) as f32 / 255.0;
                assert!(a >= lo - 0.005 && a <= hi + 0.005, "{a}");
            }
        }
    }

    #[test]
    fn quad_count_is_bounded_on_a_4k_window() {
        // ponytail: per-quad paint; at this size it is the ceiling. Cache one image per phase if frames drag.
        assert!(
            dither_quads(3840.0, 2160.0, DitherMode::Workspace, ThemeMode::Dark, 0.0).len()
                < 50_000
        );
    }

    #[test]
    fn strata_fills_the_whole_panel() {
        let quads = dither_quads(500.0, 700.0, DitherMode::SplitStrata, ThemeMode::Dark, 0.0);
        assert!(quads.iter().any(|q| q.y < 175.0) && quads.iter().any(|q| q.y > 525.0));
    }

    #[test]
    fn clock_steps_every_140ms_while_live() {
        let mut c = DitherClock::default();
        assert!(c.tick(1_000, true, false));
        assert!(!c.tick(1_100, true, false));
        assert!(c.tick(1_140, true, false));
        assert!((c.phase() - 2.0 * PHASE_STEP).abs() < 1e-4);
    }

    #[test]
    fn clock_never_steps_when_not_live() {
        let mut c = DitherClock::default();
        let before = c.phase();
        for t in (0..10_000).step_by(100) {
            assert!(!c.tick(t, false, false));
        }
        assert_eq!(c.phase(), before);
    }

    #[test]
    fn clock_redraws_once_when_reduced_motion_turns_on() {
        let mut c = DitherClock::default();
        c.tick(0, true, false);
        assert!(c.tick(100, true, true));
        for t in (200..5_000).step_by(100) {
            assert!(!c.tick(t, true, true));
        }
        assert_eq!(c.phase(), STATIC_PHASE);
        assert!(c.tick(5_000, true, false)); // motion back on resumes stepping
    }

    #[test]
    fn non_positive_or_non_finite_bounds_produce_no_quads() {
        for (w, h) in [
            (0.0, 720.0),
            (1120.0, 0.0),
            (-10.0, 100.0),
            (f32::NAN, 100.0),
            (100.0, f32::INFINITY),
        ] {
            assert!(dither_quads(w, h, DitherMode::Workspace, ThemeMode::Dark, 0.0).is_empty());
            assert!(dither_quads(w, h, DitherMode::SplitStrata, ThemeMode::Light, 0.0).is_empty());
        }
    }

    #[test]
    fn clock_wraps_phase_modulo_tau() {
        let mut c = DitherClock::default();
        for i in 0..20u64 {
            assert!(c.tick(i * STEP_MS, true, false));
            assert!(c.phase() >= 0.0 && c.phase() < TAU);
        }
    }
}
