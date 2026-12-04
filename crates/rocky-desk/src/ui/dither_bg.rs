//! Ordered 4x4 Bayer dither backdrop, isolated 60fps view, and phase clocks.

use std::cell::Cell;
use std::f32::consts::TAU;
use std::rc::Rc;
use std::sync::OnceLock;
use std::time::Instant;

use gpui::prelude::*;
use gpui::{
    Bounds, ContentMask, Context, EntityId, IntoElement, Pixels, Render, Window, canvas, div, fill,
    point, px, rgb, rgba, size,
};

use crate::ui::theme::ThemeMode;

pub const GRID: f32 = 5.0;
pub const WIDE_GRID: f32 = 6.0;
pub const WIDE_VIEWPORT_W: f32 = 1600.0;
pub const QUAD: f32 = 2.4;
pub const STEP_MS: u64 = 140;
pub const PHASE_STEP: f32 = TAU / 14.0;
pub const CYCLE_SECS: f32 = 12.0;
pub const MAX_DT_SECS: f32 = 0.05;
pub const STATIC_PHASE: f32 = 0.5;
pub const REF_H: f32 = 820.0;
/// Top fade region (px) keeping the workspace subbar clear of dither dots.
pub const SUBBAR_FADE_START: f32 = 32.0;
pub const SUBBAR_FADE_END: f32 = 88.0;

pub const BAYER4: [[u8; 4]; 4] = [[0, 8, 2, 10], [12, 4, 14, 6], [3, 11, 1, 9], [15, 7, 13, 5]];

/// Lookup table replacing per-cell `powf(1.35)` inside the workspace wave loop.
fn pow135_lut() -> &'static [f32; 256] {
    static LUT: OnceLock<[f32; 256]> = OnceLock::new();
    LUT.get_or_init(|| std::array::from_fn(|i| (i as f32 / 255.0).powf(1.35)))
}

#[inline]
fn pow135_fast(v: f32) -> f32 {
    if v <= 0.0 {
        return 0.0;
    }
    if v >= 1.0 {
        return 1.0;
    }
    let idx = (v * 255.0).round() as usize;
    pow135_lut()[idx.min(255)]
}

#[inline]
pub fn grid_for_width(w: f32) -> f32 {
    if w > WIDE_VIEWPORT_W { WIDE_GRID } else { GRID }
}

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

/// Shared measured bounds slot reported by the foreground canvas/split panel so
/// Layer 0 [`DitherBackdropView`] paints inside the exact target region.
pub type DitherSlotBounds = Rc<Cell<Option<Bounds<Pixels>>>>;

/// Isolated VSync-driven dither view that animates at display refresh rate
/// without invalidating or re-laying-out the cached foreground workspace view.
pub struct DitherBackdropView {
    mode: Option<DitherMode>,
    theme: ThemeMode,
    phase: f32,
    last_frame: Option<Instant>,
    window_active: bool,
    visible: bool,
    reduced_motion: bool,
    slot_bounds: DitherSlotBounds,
}

impl DitherBackdropView {
    pub fn new(
        mode: Option<DitherMode>,
        theme: ThemeMode,
        reduced_motion: bool,
        slot_bounds: DitherSlotBounds,
    ) -> Self {
        Self {
            mode,
            theme,
            phase: 0.0,
            last_frame: None,
            window_active: false,
            visible: true,
            reduced_motion,
            slot_bounds,
        }
    }

    /// True only while the backdrop should request continuous VSync animation frames.
    pub fn should_animate(&self) -> bool {
        self.mode.is_some() && self.window_active && self.visible && !self.reduced_motion
    }

    /// Phase actually painted on screen (frozen at [`STATIC_PHASE`] under reduced motion).
    pub fn effective_phase(&self) -> f32 {
        if self.reduced_motion {
            STATIC_PHASE
        } else {
            self.phase
        }
    }

    /// Advances the continuous phase clock using clamped delta time. Returns `true`
    /// when another animation frame should be requested.
    pub fn advance_frame(&mut self, now: Instant) -> bool {
        if !self.should_animate() {
            self.last_frame = None;
            return false;
        }
        let dt = self.last_frame.map_or(0.0, |prev| {
            now.saturating_duration_since(prev)
                .as_secs_f32()
                .min(MAX_DT_SECS)
        });
        self.last_frame = Some(now);
        self.phase = (self.phase + dt * (TAU / CYCLE_SECS)) % TAU;
        true
    }

    pub fn set_window_active_initial(&mut self, active: bool) {
        self.window_active = active;
        if self.should_animate() {
            self.last_frame = Some(Instant::now());
        }
    }

    pub fn set_window_active(&mut self, active: bool, cx: &mut Context<Self>) {
        if self.window_active == active {
            return;
        }
        self.window_active = active;
        if self.should_animate() {
            self.last_frame = Some(Instant::now());
            cx.notify();
        } else {
            self.last_frame = None;
        }
    }

    pub fn set_visible(&mut self, visible: bool, cx: &mut Context<Self>) {
        if self.visible == visible {
            return;
        }
        self.visible = visible;
        if self.should_animate() {
            self.last_frame = Some(Instant::now());
            cx.notify();
        } else {
            self.last_frame = None;
        }
    }

    pub fn sync_surface(
        &mut self,
        mode: Option<DitherMode>,
        theme: ThemeMode,
        reduced_motion: bool,
        cx: &mut Context<Self>,
    ) {
        let changed =
            self.mode != mode || self.theme != theme || self.reduced_motion != reduced_motion;
        if !changed {
            return;
        }
        self.mode = mode;
        self.theme = theme;
        self.reduced_motion = reduced_motion;
        if self.should_animate() {
            self.last_frame = Some(Instant::now());
        } else {
            self.last_frame = None;
        }
        cx.notify();
    }
}

impl Render for DitherBackdropView {
    fn render(&mut self, window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        if self.advance_frame(Instant::now()) {
            // Marks only `DitherBackdropView` dirty on the next VSync frame.
            window.request_animation_frame();
        }
        let Some(mode) = self.mode else {
            return div()
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .into_any_element();
        };
        let theme = self.theme;
        let phase = self.effective_phase();
        let slot_bounds = Rc::clone(&self.slot_bounds);
        let bg_canvas = theme.palette().bg_canvas;
        canvas(
            |_, _, _| (),
            move |bounds, (), window, _| {
                let target = slot_bounds.get().unwrap_or(bounds);
                window.with_content_mask(Some(ContentMask { bounds: target }), |window| {
                    window.paint_quad(fill(target, rgb(bg_canvas)));
                    paint_dither_direct(window, target, mode, theme, phase);
                });
            },
        )
        .absolute()
        .top_0()
        .left_0()
        .size_full()
        .into_any_element()
    }
}

/// Zero-paint probe element placed inside the transparent canvas or split panel
/// to report its exact window bounds to [`DitherBackdropView`].
pub fn dither_slot_probe(
    slot_bounds: DitherSlotBounds,
    dither_entity: Option<EntityId>,
) -> impl IntoElement {
    canvas(
        move |bounds, window, _| {
            if slot_bounds.get() != Some(bounds) {
                slot_bounds.set(Some(bounds));
                if let Some(entity) = dither_entity {
                    window.on_next_frame(move |_, cx| cx.notify(entity));
                }
            }
        },
        |_, (), _, _| {},
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full()
}

#[cfg(test)]
#[inline]
fn threshold(col: usize, row: usize) -> f32 {
    (f32::from(BAYER4[row & 3][col & 3]) + 0.5) / 16.0
}

#[inline]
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

#[inline]
fn pack_rgba(r: u8, g: u8, b: u8, a: u8) -> u32 {
    (u32::from(r) << 24) | (u32::from(g) << 16) | (u32::from(b) << 8) | u32::from(a)
}

/// Iterates every visible dither quad without allocating a quad buffer, hoisting
/// trigonometry out of the inner loop.
fn for_each_dither_quad(
    w: f32,
    h: f32,
    mode: DitherMode,
    theme: ThemeMode,
    phase: f32,
    mut emit: impl FnMut(f32, f32, f32, u32),
) {
    if !w.is_finite() || !h.is_finite() || w <= 0.0 || h <= 0.0 {
        return;
    }
    let grid = grid_for_width(w);
    let offset = (grid - QUAD) * 0.5;
    let h_ref = match mode {
        DitherMode::Workspace => h.min(REF_H),
        DitherMode::SplitStrata => h,
    };
    let h_limit = match mode {
        DitherMode::Workspace => h.min(h_ref),
        DitherMode::SplitStrata => h,
    };
    let (warm, cool, alpha_lo, alpha_hi) = theme_stops(theme);
    let alpha_span = alpha_hi - alpha_lo;
    let inv_w = 1.0 / w;
    let inv_h_ref = 1.0 / h_ref;

    let cols = if w >= offset + QUAD {
        (((w - offset - QUAD) / grid).floor() as usize) + 1
    } else {
        return;
    };
    let rows = if h_limit >= offset + QUAD {
        (((h_limit - offset - QUAD) / grid).floor() as usize) + 1
    } else {
        return;
    };

    match mode {
        DitherMode::Workspace => {
            // Hoist column-only wave `sin()` out of the inner loop (~144x fewer trig calls).
            let mut col_x = [0.0f32; 1024];
            let mut col_wave = [0.0f32; 1024];
            let mut col_t_base = [0.0f32; 1024];
            let col_count = cols.min(col_x.len());
            for col in 0..col_count {
                let x = col as f32 * grid + offset;
                let nx = x * inv_w;
                col_x[col] = x;
                col_wave[col] = 0.045 * (TAU * nx * 1.4 + phase).sin();
                col_t_base[col] = 0.55 * nx;
            }
            for row in 0..rows {
                let y = row as f32 * grid + offset;
                let top_fade = workspace_top_fade(y);
                if top_fade <= 0.0 {
                    continue;
                }
                let ny = y * inv_h_ref;
                let row_t = 0.45 * ny;
                let bayer_row = &BAYER4[row & 3];
                for col in 0..col_count {
                    let v = (ny + col_wave[col]).max(0.0);
                    let raw = (1.0 - v * 1.48).max(0.0);
                    if raw <= 0.0 {
                        continue;
                    }
                    let d = pow135_fast(raw) * top_fade;
                    let thr = (f32::from(bayer_row[col & 3]) + 0.5) / 16.0;
                    if d > thr {
                        let t = (col_t_base[col] + row_t).clamp(0.0, 1.0);
                        let r = lerp_u8(warm[0], cool[0], t);
                        let g = lerp_u8(warm[1], cool[1], t);
                        let b = lerp_u8(warm[2], cool[2], t);
                        let alpha = alpha_lo + alpha_span * d.clamp(0.0, 1.0);
                        let a = (alpha * 255.0).round().clamp(0.0, 255.0) as u8;
                        emit(col_x[col], y, QUAD, pack_rgba(r, g, b, a));
                    }
                }
            }
        }
        DitherMode::SplitStrata => {
            let mut col_x = [0.0f32; 1024];
            let mut col_nx = [0.0f32; 1024];
            let col_count = cols.min(col_x.len());
            for col in 0..col_count {
                let x = col as f32 * grid + offset;
                col_x[col] = x;
                col_nx[col] = x * inv_w * 0.85;
            }
            for row in 0..rows {
                let y = row as f32 * grid + offset;
                let ny = y * inv_h_ref;
                let row_s = ny * 0.55 + 0.05 * (TAU * ny * 1.8 + phase).sin();
                let row_scale = 0.55 + 0.45 * (1.0 - ny);
                let t = ny.clamp(0.0, 1.0);
                let r = lerp_u8(warm[0], cool[0], t);
                let g = lerp_u8(warm[1], cool[1], t);
                let b = lerp_u8(warm[2], cool[2], t);
                let bayer_row = &BAYER4[row & 3];
                for col in 0..col_count {
                    let s = col_nx[col] + row_s;
                    let band = 0.5 + 0.5 * (TAU * s * 2.6).sin();
                    let d = (0.18 + 0.62 * band) * row_scale;
                    let thr = (f32::from(bayer_row[col & 3]) + 0.5) / 16.0;
                    if d > thr {
                        let alpha = alpha_lo + alpha_span * d.clamp(0.0, 1.0);
                        let a = (alpha * 255.0).round().clamp(0.0, 255.0) as u8;
                        emit(col_x[col], y, QUAD, pack_rgba(r, g, b, a));
                    }
                }
            }
        }
    }
}

/// Paints the dither pattern directly onto `window` inside `bounds` with zero heap allocations.
pub fn paint_dither_direct(
    window: &mut Window,
    bounds: Bounds<Pixels>,
    mode: DitherMode,
    theme: ThemeMode,
    phase: f32,
) {
    let w = f32::from(bounds.size.width);
    let h = f32::from(bounds.size.height);
    let ox = bounds.origin.x;
    let oy = bounds.origin.y;
    for_each_dither_quad(w, h, mode, theme, phase, |x, y, quad_size, packed| {
        let quad_bounds = Bounds::new(
            point(ox + px(x), oy + px(y)),
            size(px(quad_size), px(quad_size)),
        );
        window.paint_quad(fill(quad_bounds, rgba(packed)));
    });
}

pub fn dither_quads(
    w: f32,
    h: f32,
    mode: DitherMode,
    theme: ThemeMode,
    phase: f32,
) -> Vec<DitherQuad> {
    let mut quads = Vec::new();
    for_each_dither_quad(w, h, mode, theme, phase, |x, y, quad_size, packed| {
        quads.push(DitherQuad {
            x,
            y,
            size: quad_size,
            rgba: packed,
        });
    });
    quads
}

pub fn dither_backdrop(mode: DitherMode, theme: ThemeMode, phase: f32) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |bounds, (), window, _| {
            paint_dither_direct(window, bounds, mode, theme, phase);
        },
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full()
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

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
        assert_eq!(grid_for_width(1120.0), GRID);
        assert_eq!(grid_for_width(3840.0), WIDE_GRID);
        assert!(
            dither_quads(3840.0, 2160.0, DitherMode::Workspace, ThemeMode::Dark, 0.0).len()
                < 35_000
        );
    }

    #[test]
    fn strata_fills_the_whole_panel() {
        let quads = dither_quads(500.0, 700.0, DitherMode::SplitStrata, ThemeMode::Dark, 0.0);
        assert!(quads.iter().any(|q| q.y < 175.0) && quads.iter().any(|q| q.y > 525.0));
    }

    #[test]
    fn pow135_lut_matches_powf_within_one_percent() {
        for i in 0..=255 {
            let x = i as f32 / 255.0;
            assert!((pow135_fast(x) - x.powf(1.35)).abs() < 0.01);
        }
    }

    #[test]
    fn backdrop_view_stops_when_hidden_unfocused_or_reduced_motion_and_resumes_smoothly() {
        let slot: DitherSlotBounds = Default::default();
        let mut view =
            DitherBackdropView::new(Some(DitherMode::Workspace), ThemeMode::Dark, false, slot);
        let t0 = Instant::now();

        // Starts unfocused -> does not animate.
        assert!(!view.should_animate());
        assert!(!view.advance_frame(t0));
        assert_eq!(view.effective_phase(), 0.0);

        // Becomes active and visible -> advances smoothly with clamped dt.
        view.window_active = true;
        assert!(view.should_animate());
        assert!(view.advance_frame(t0));
        let t1 = t0 + Duration::from_millis(16);
        assert!(view.advance_frame(t1));
        let p1 = view.effective_phase();
        assert!(p1 > 0.0 && p1 < 0.02);

        // Large wake gap after sleep is clamped to MAX_DT_SECS (no phase jump).
        let t2 = t1 + Duration::from_secs(30);
        assert!(view.advance_frame(t2));
        let p2 = view.effective_phase();
        let max_step = MAX_DT_SECS * (TAU / CYCLE_SECS);
        assert!((p2 - p1 - max_step).abs() < 1e-4);

        // Hidden in tray -> 0 frames, phase stops advancing.
        view.visible = false;
        assert!(!view.should_animate());
        assert!(!view.advance_frame(t2 + Duration::from_millis(16)));
        assert_eq!(view.effective_phase(), p2);

        // Reduced motion -> freezes at STATIC_PHASE and stops frames.
        view.visible = true;
        view.reduced_motion = true;
        assert!(!view.should_animate());
        assert!(!view.advance_frame(t2 + Duration::from_millis(32)));
        assert_eq!(view.effective_phase(), STATIC_PHASE);

        // Reduced motion off + visible + active -> resumes smoothly from prior phase.
        view.reduced_motion = false;
        assert!(view.should_animate());
        let t3 = t2 + Duration::from_millis(48);
        assert!(view.advance_frame(t3));
        assert!(view.advance_frame(t3 + Duration::from_millis(16)));
        assert!(view.effective_phase() > p2);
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
    fn clock_reduced_motion_turns_on_from_initial_state() {
        let mut c = DitherClock::default();
        assert!(c.tick(0, true, true));
        assert_eq!(c.phase(), STATIC_PHASE);
        assert!(!c.tick(140, true, true));
    }
}
