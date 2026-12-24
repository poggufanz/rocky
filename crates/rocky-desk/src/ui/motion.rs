//! Measured GPUI micro-transitions and reduced-motion / window-visibility gates.

use std::cell::Cell;
use std::sync::atomic::{AtomicU8, Ordering};
use std::time::Duration;

use gpui::prelude::*;
use gpui::{
    Animation, AnimationElement, AnimationExt, AnyView, App, Context, ElementId, IntoElement,
    Render, RenderOnce, SharedString, Styled, Window, div, ease_out_quint, pulsating_between, px,
    rgb,
};

use crate::ui::theme::{HairlineExt, ThemeMode, ThemePalette};

const MAX_STAGGER_INDEX: usize = 8;
const TIMELINE_MAX_STAGGER: usize = 4;
const ENTER_RUN_MS: u32 = 170;
const ENTER_STEP_MS: u32 = 20;
const ENTER_OFFSET_PX: f32 = 6.0;
const POPOVER_RUN_MS: u64 = 120;
#[allow(dead_code)]
pub(crate) const POPOVER_EXIT_MS: u64 = 90;
const POPOVER_OFFSET_PX: f32 = -4.0;
pub(crate) const TOOLTIP_ENTER_MS: u64 = 160;
pub(crate) const TOOLTIP_EXIT_MS: u64 = 100;
pub(crate) const TOOLTIP_ENTER_TRAVEL_PX: f32 = 3.0;
pub(crate) const TOOLTIP_EXIT_TRAVEL_PX: f32 = 3.0;
const RAIL_INDICATOR_RUN_MS: u64 = 140;
const MODAL_RUN_MS: u64 = 170;
#[allow(dead_code)]
pub(crate) const MODAL_EXIT_MS: u64 = 120;
const EVIDENCE_FADE_RUN_MS: u64 = 140;
const EVIDENCE_MIN_OPACITY: f32 = 0.6;
const SLIDE_RIGHT_RUN_MS: u64 = 180;
const SLIDE_RIGHT_OFFSET_PX: f32 = 8.0;
pub(crate) const TOUR_STEP_ENTER_MS: u64 = 180;
pub(crate) const TOUR_STEP_OFFSET_PX: f32 = 8.0;
const TIMELINE_DELAY_MS: u32 = 0;
const TIMELINE_RUN_MS: u32 = 100;
const TIMELINE_STEP_MS: u32 = 20;
/// Reduced-motion animations finish at once. gpui divides elapsed time by the
/// duration, so a zero duration gives 0/0 = NaN on the first frame and trips its
/// delta assertion; one nanosecond gives a delta of 0 or a clamped 1 instead.
const REDUCED_DURATION: Duration = Duration::from_nanos(1);
const PULSE_MS: u64 = 1_800;
const PULSE_MIN_OPACITY: f32 = 0.45;
const PULSE_MAX_OPACITY: f32 = 1.0;

thread_local! {
    static WINDOW_ANIMATION_LIVE: Cell<bool> = const { Cell::new(true) };
}

pub(crate) struct MotionLiveGuard(bool);

impl Drop for MotionLiveGuard {
    fn drop(&mut self) {
        WINDOW_ANIMATION_LIVE.with(|c| c.set(self.0));
    }
}

/// Scopes whether repeating pulses may tick during this render pass (requires
/// active, visible window and reduced motion off).
pub(crate) fn enter_motion_live(live: bool) -> MotionLiveGuard {
    let prev = WINDOW_ANIMATION_LIVE.with(|c| c.replace(live));
    MotionLiveGuard(prev)
}

pub(crate) fn is_window_motion_live() -> bool {
    WINDOW_ANIMATION_LIVE.with(Cell::get)
}

const REDUCED_UNINIT: u8 = 0;
const REDUCED_FALSE: u8 = 1;
const REDUCED_TRUE: u8 = 2;

static REDUCED_MOTION_CACHE: AtomicU8 = AtomicU8::new(REDUCED_UNINIT);

#[cfg(test)]
static REDUCED_MOTION_QUERIES: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(0);

/// Evaluates a 1D cubic-bezier curve `B(u)` for control points `(0,0), (x1,y1), (x2,y2), (1,1)`
/// using Newton-Raphson iteration with bisection fallback.
pub(crate) fn cubic_bezier(x1: f32, y1: f32, x2: f32, y2: f32, t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    if t <= 0.0 || t >= 1.0 {
        return t;
    }
    let sample_x = |u: f32| {
        let inv = 1.0 - u;
        3.0 * inv * inv * u * x1 + 3.0 * inv * u * u * x2 + u * u * u
    };
    let sample_dx = |u: f32| {
        let inv = 1.0 - u;
        3.0 * inv * inv * x1 + 6.0 * inv * u * (x2 - x1) + 3.0 * u * u * (1.0 - x2)
    };
    let sample_y = |u: f32| {
        let inv = 1.0 - u;
        3.0 * inv * inv * u * y1 + 3.0 * inv * u * u * y2 + u * u * u
    };
    let mut u = t;
    for _ in 0..6 {
        let err = sample_x(u) - t;
        if err.abs() < 1e-5 {
            return sample_y(u).clamp(0.0, 1.0);
        }
        let dx = sample_dx(u);
        if dx.abs() < 1e-6 {
            break;
        }
        u = (u - err / dx).clamp(0.0, 1.0);
    }
    let (mut lo, mut hi) = (0.0_f32, 1.0_f32);
    for _ in 0..16 {
        let mid = 0.5 * (lo + hi);
        if sample_x(mid) < t {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    sample_y(0.5 * (lo + hi)).clamp(0.0, 1.0)
}

/// Design-spec enter curve: cubic-bezier(0.2, 0.8, 0.2, 1.0).
pub(crate) fn ease_enter(t: f32) -> f32 {
    cubic_bezier(0.2, 0.8, 0.2, 1.0, t)
}

/// Design-spec exit curve: cubic-bezier(0.4, 0.0, 1.0, 1.0).
#[allow(dead_code)]
pub(crate) fn ease_exit(t: f32) -> f32 {
    cubic_bezier(0.4, 0.0, 1.0, 1.0, t)
}

/// Design-spec move/indicator curve: cubic-bezier(0.2, 0.0, 0.0, 1.0).
#[allow(dead_code)]
pub(crate) fn ease_move(t: f32) -> f32 {
    cubic_bezier(0.2, 0.0, 0.0, 1.0, t)
}

fn query_os_reduced_motion() -> bool {
    #[cfg(test)]
    REDUCED_MOTION_QUERIES.fetch_add(1, Ordering::Relaxed);
    if let Ok(val) = std::env::var("ROCKY_REDUCED_MOTION") {
        let v = val.trim().to_ascii_lowercase();
        if matches!(v.as_str(), "1" | "true" | "yes" | "on") {
            return true;
        }
        if matches!(v.as_str(), "0" | "false" | "no" | "off") {
            return false;
        }
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            SPI_GETCLIENTAREAANIMATION, SystemParametersInfoW,
        };
        let mut enabled: i32 = 1;
        // SAFETY: `enabled` is a valid stack `BOOL` out-pointer for `SPI_GETCLIENTAREAANIMATION`.
        let ok = unsafe {
            SystemParametersInfoW(
                SPI_GETCLIENTAREAANIMATION,
                0,
                (&mut enabled as *mut i32).cast(),
                0,
            )
        };
        ok != 0 && enabled == 0
    }
    #[cfg(target_os = "linux")]
    {
        linux_reduced_motion()
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        false
    }
}

#[cfg(target_os = "linux")]
fn linux_reduced_motion() -> bool {
    if let Ok(out) = std::process::Command::new("gsettings")
        .args(["get", "org.gnome.desktop.interface", "enable-animations"])
        .output()
        && out.status.success()
    {
        let text = String::from_utf8_lossy(&out.stdout);
        if text.trim().eq_ignore_ascii_case("false") {
            return true;
        }
    }
    let config_dir = std::env::var_os("XDG_CONFIG_HOME")
        .map(std::path::PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| std::path::PathBuf::from(h).join(".config")));
    if let Some(dir) = config_dir {
        for sub in ["gtk-4.0/settings.ini", "gtk-3.0/settings.ini"] {
            if let Ok(contents) = std::fs::read_to_string(dir.join(sub)) {
                for line in contents.lines() {
                    let line = line.trim();
                    if let Some(val) = line.strip_prefix("gtk-enable-animations")
                        && let Some((_, rhs)) = val.split_once('=')
                        && matches!(rhs.trim().to_ascii_lowercase().as_str(), "0" | "false")
                    {
                        return true;
                    }
                }
            }
        }
    }
    false
}

/// Refreshes the cached OS reduced-motion preference and returns `(value, changed)`.
///
/// Called once at startup and on the 5-second slow tick so `Render::render()` never
/// issues a Win32 `SystemParametersInfoW` syscall per element.
pub(crate) fn refresh_reduced_motion() -> (bool, bool) {
    let reduced = query_os_reduced_motion();
    let encoded = if reduced { REDUCED_TRUE } else { REDUCED_FALSE };
    let prev = REDUCED_MOTION_CACHE.swap(encoded, Ordering::Relaxed);
    let changed = prev != REDUCED_UNINIT && prev != encoded;
    (reduced, changed)
}

/// Returns the cached OS reduced-motion preference (`SPI_GETCLIENTAREAANIMATION` on Windows),
/// initializing it once on first call and falling back safely to `false` off Windows.
pub(crate) fn prefers_reduced_motion() -> bool {
    match REDUCED_MOTION_CACHE.load(Ordering::Relaxed) {
        REDUCED_FALSE => false,
        REDUCED_TRUE => true,
        _ => refresh_reduced_motion().0,
    }
}

fn enter_frame(delta: f32, reduced: bool) -> (f32, f32) {
    if reduced {
        (1.0, 0.0)
    } else {
        (delta, ENTER_OFFSET_PX * (1.0 - delta))
    }
}

fn popover_frame(delta: f32, reduced: bool) -> (f32, f32) {
    if reduced {
        (1.0, 0.0)
    } else {
        (delta, POPOVER_OFFSET_PX * (1.0 - delta))
    }
}

/// Smooth deceleration (`1 - (1 - t)^3`) for tooltip pop-up entrances.
pub(crate) fn ease_out_cubic(t: f32) -> f32 {
    let u = 1.0 - t.clamp(0.0, 1.0);
    1.0 - u * u * u
}

/// Smooth deceleration (`1 - (1 - t)^2`) for tooltip exit fades.
pub(crate) fn ease_out_quad(t: f32) -> f32 {
    let u = 1.0 - t.clamp(0.0, 1.0);
    1.0 - u * u
}

/// Evaluates `(opacity, travel_px, shadow_scale)` for a tooltip pop-up frame.
pub(crate) fn tooltip_enter_frame(
    raw_t: f32,
    start_opacity: f32,
    start_travel_frac: f32,
    reduced: bool,
) -> (f32, f32, f32) {
    if reduced {
        return (1.0, 0.0, 1.0);
    }
    let eased = ease_out_cubic(raw_t);
    let opacity = (start_opacity + (1.0 - start_opacity) * eased).clamp(0.0, 1.0);
    let travel = TOOLTIP_ENTER_TRAVEL_PX * start_travel_frac.clamp(0.0, 1.0) * (1.0 - eased);
    let shadow_scale = 0.55 + 0.45 * eased;
    (opacity, travel, shadow_scale)
}

/// Evaluates `(opacity, travel_px, shadow_scale)` for a tooltip exit frame.
pub(crate) fn tooltip_exit_frame(raw_t: f32, start_opacity: f32, reduced: bool) -> (f32, f32, f32) {
    if reduced {
        return (0.0, 0.0, 0.55);
    }
    let eased = ease_out_quad(raw_t);
    let opacity = (start_opacity * (1.0 - eased)).clamp(0.0, 1.0);
    let travel = TOOLTIP_EXIT_TRAVEL_PX * eased;
    let shadow_scale = 1.0 - 0.35 * eased;
    (opacity, travel, shadow_scale)
}

fn evidence_frame(delta: f32, reduced: bool) -> f32 {
    if reduced {
        1.0
    } else {
        EVIDENCE_MIN_OPACITY + (1.0 - EVIDENCE_MIN_OPACITY) * delta
    }
}

fn slide_frame(delta: f32, reduced: bool) -> (f32, f32) {
    if reduced {
        (1.0, 0.0)
    } else {
        (delta, SLIDE_RIGHT_OFFSET_PX * (1.0 - delta))
    }
}

fn pulse_opacity(delta: f32, reduced: bool) -> f32 {
    if reduced { 1.0 } else { delta }
}

/// Maps a staggered animation's progress (`0.0..=1.0`) to one item's progress (`0.0..=1.0`).
///
/// The combined animation spans `run_ms + min(index, 8) * step_ms`.
#[cfg(test)]
pub(crate) fn stagger(delta: f32, index: usize, step_ms: u32, run_ms: u32) -> f32 {
    stagger_capped(delta, index, MAX_STAGGER_INDEX, step_ms, run_ms)
}

fn stagger_capped(delta: f32, index: usize, cap: usize, step_ms: u32, run_ms: u32) -> f32 {
    if delta.is_nan() {
        return 0.0;
    }
    if run_ms == 0 {
        return if delta >= 1.0 { 1.0 } else { 0.0 };
    }
    let delay_ms = (index.min(cap) as u32).saturating_mul(step_ms) as f32;
    let run = run_ms as f32;
    let total = run + delay_ms;
    ((delta * total - delay_ms) / run).clamp(0.0, 1.0)
}

/// Fades in from 0 to 1 and slides up from 6 px over 150 ms.
#[allow(dead_code)]
pub(crate) fn enter<E: Styled + IntoElement + 'static>(
    el: E,
    id: impl Into<ElementId>,
    index: usize,
) -> AnimationElement<E> {
    enter_staggered(
        el,
        id,
        index,
        MAX_STAGGER_INDEX,
        ENTER_STEP_MS,
        ENTER_RUN_MS,
        0,
    )
}

/// Fades in and slides up 6 px per timeline step (20 ms stagger, capped at 4 items -> max 180 ms).
pub(crate) fn timeline_enter<E: Styled + IntoElement + 'static>(
    el: E,
    id: impl Into<ElementId>,
    index: usize,
) -> AnimationElement<E> {
    enter_staggered(
        el,
        id,
        index,
        TIMELINE_MAX_STAGGER,
        TIMELINE_STEP_MS,
        TIMELINE_RUN_MS,
        TIMELINE_DELAY_MS,
    )
}

/// Subtle 140 ms ease-out-quint entrance for the active rail bar on tab switch.
pub(crate) fn rail_indicator<E: Styled + IntoElement + 'static>(
    el: E,
    id: impl Into<ElementId>,
) -> AnimationElement<E> {
    if prefers_reduced_motion() {
        return el.with_animation(id, Animation::new(REDUCED_DURATION), |el, _| {
            el.opacity(1.0)
        });
    }
    el.with_animation(
        id,
        Animation::new(Duration::from_millis(RAIL_INDICATOR_RUN_MS)).with_easing(ease_out_quint()),
        |el, delta| el.opacity(delta),
    )
}

/// 120 ms ease-out-quint fade + slight vertical drop (`-4px -> 0`) for floating popovers.
pub(crate) fn popover_enter<E: Styled + IntoElement + 'static>(
    el: E,
    id: impl Into<ElementId>,
) -> AnimationElement<E> {
    if prefers_reduced_motion() {
        return el.with_animation(id, Animation::new(REDUCED_DURATION), |el, delta| {
            let (opacity, offset) = popover_frame(delta, true);
            el.opacity(opacity).mt(px(offset))
        });
    }
    el.with_animation(
        id,
        Animation::new(Duration::from_millis(POPOVER_RUN_MS)).with_easing(ease_out_quint()),
        |el, delta| {
            let (opacity, offset) = popover_frame(delta, false);
            el.opacity(opacity).mt(px(offset))
        },
    )
}

/// 150 ms ease-out-quint opacity entrance for modal backdrops.
pub(crate) fn modal_scrim<E: Styled + IntoElement + 'static>(
    el: E,
    id: impl Into<ElementId>,
) -> AnimationElement<E> {
    if prefers_reduced_motion() {
        return el.with_animation(id, Animation::new(REDUCED_DURATION), |el, _| {
            el.opacity(1.0)
        });
    }
    el.with_animation(
        id,
        Animation::new(Duration::from_millis(MODAL_RUN_MS)).with_easing(ease_out_quint()),
        |el, delta| el.opacity(delta),
    )
}

/// 150 ms ease-out-quint entrance for modal panels.
pub(crate) fn modal_enter<E: Styled + IntoElement + 'static>(
    el: E,
    id: impl Into<ElementId>,
) -> AnimationElement<E> {
    enter_staggered(el, id, 0, 0, 0, MODAL_RUN_MS as u32, 0)
}

/// Gentle 120 ms opacity fade (`0.6 -> 1.0`) when switching Evidence Card content.
pub(crate) fn evidence_fade<E: Styled + IntoElement + 'static>(
    el: E,
    id: impl Into<ElementId>,
) -> AnimationElement<E> {
    if prefers_reduced_motion() {
        return el.with_animation(id, Animation::new(REDUCED_DURATION), |el, delta| {
            el.opacity(evidence_frame(delta, true))
        });
    }
    el.with_animation(
        id,
        Animation::new(Duration::from_millis(EVIDENCE_FADE_RUN_MS)).with_easing(ease_out_quint()),
        |el, delta| el.opacity(evidence_frame(delta, false)),
    )
}

fn enter_staggered<E: Styled + IntoElement + 'static>(
    el: E,
    id: impl Into<ElementId>,
    index: usize,
    cap: usize,
    step_ms: u32,
    run_ms: u32,
    delay_ms: u32,
) -> AnimationElement<E> {
    let reduced = prefers_reduced_motion();
    if reduced {
        return el.with_animation(id, Animation::new(REDUCED_DURATION), move |el, delta| {
            let (opacity, offset) = enter_frame(delta, true);
            el.opacity(opacity).relative().top(px(offset))
        });
    }
    let active_ms = run_ms.saturating_add((index.min(cap) as u32).saturating_mul(step_ms));
    let total_ms = delay_ms.saturating_add(active_ms);
    let ease = ease_out_quint();
    el.with_animation(
        id,
        Animation::new(Duration::from_millis(u64::from(total_ms))).with_easing(move |delta| {
            let shifted = if delay_ms == 0 || active_ms == 0 {
                delta
            } else {
                let delay_frac = delay_ms as f32 / total_ms as f32;
                ((delta - delay_frac) / (1.0 - delay_frac)).clamp(0.0, 1.0)
            };
            ease(stagger_capped(shifted, index, cap, step_ms, run_ms))
        }),
        |el, delta| {
            let (opacity, offset) = enter_frame(delta, false);
            el.opacity(opacity).relative().top(px(offset))
        },
    )
}

/// Directional 180 ms slide (8 px) for Guided Onboarding Tour steps and What's New switches.
/// `forward = true` slides in from the right (+8 -> 0); `forward = false` slides in from the left (-8 -> 0).
pub(crate) fn step_transition<E: Styled + IntoElement + 'static>(
    el: E,
    id: impl Into<ElementId>,
    forward: bool,
) -> AnimationElement<E> {
    if prefers_reduced_motion() {
        return el.with_animation(id, Animation::new(REDUCED_DURATION), |el, _| {
            el.opacity(1.0).relative().left(px(0.0))
        });
    }
    let dir = if forward { 1.0 } else { -1.0 };
    el.with_animation(
        id,
        Animation::new(Duration::from_millis(TOUR_STEP_ENTER_MS)).with_easing(ease_enter),
        move |el, delta| {
            let offset = dir * TOUR_STEP_OFFSET_PX * (1.0 - delta);
            el.opacity(delta).relative().left(px(offset))
        },
    )
}

/// Fades in from 0 to 1 and slides in from 8 px on the right over 180 ms.
pub(crate) fn slide_from_right<E: Styled + IntoElement + 'static>(
    el: E,
    id: impl Into<ElementId>,
) -> AnimationElement<E> {
    if prefers_reduced_motion() {
        return el.with_animation(id, Animation::new(REDUCED_DURATION), |el, delta| {
            let (opacity, offset) = slide_frame(delta, true);
            el.opacity(opacity).relative().left(px(offset))
        });
    }
    el.with_animation(
        id,
        Animation::new(Duration::from_millis(SLIDE_RIGHT_RUN_MS)).with_easing(ease_enter),
        |el, delta| {
            let (opacity, offset) = slide_frame(delta, false);
            el.opacity(opacity).relative().left(px(offset))
        },
    )
}

/// Pulses element opacity between 0.45 and 1.0 on a repeating 1.8 s sinusoidal cycle,
/// gated on an active visible window and reduced motion off.
pub(crate) fn pulse<E: Styled + IntoElement + 'static>(
    el: E,
    id: impl Into<ElementId>,
) -> AnimationElement<E> {
    if prefers_reduced_motion() || !is_window_motion_live() {
        return el.with_animation(id, Animation::new(REDUCED_DURATION), |el, delta| {
            el.opacity(pulse_opacity(delta, true))
        });
    }
    el.with_animation(
        id,
        Animation::new(Duration::from_millis(PULSE_MS))
            .repeat()
            .with_easing(pulsating_between(PULSE_MIN_OPACITY, PULSE_MAX_OPACITY)),
        |el, delta| el.opacity(pulse_opacity(delta, false)),
    )
}

struct IsolatedPulseView {
    id: SharedString,
    text: SharedString,
    mode: ThemeMode,
    boxed: bool,
    motion_live: bool,
}

impl Render for IsolatedPulseView {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let _motion = enter_motion_live(self.motion_live);
        let theme = self.mode.palette();
        let inner = if self.boxed {
            div()
                .px(px(14.0))
                .py(px(18.0))
                .rounded(px(8.0))
                .bg(rgb(theme.bg_surface))
                .border_hairline()
                .border_color(theme.border_subtle)
                .text_size(px(12.5))
                .text_color(rgb(theme.text_secondary))
                .child(self.text.clone())
        } else {
            div()
                .text_sm()
                .text_color(rgb(theme.text_secondary))
                .child(self.text.clone())
        };
        pulse(inner, self.id.clone())
    }
}

#[derive(IntoElement)]
struct IsolatedPulse {
    id: SharedString,
    text: SharedString,
    mode: ThemeMode,
    boxed: bool,
}

impl RenderOnce for IsolatedPulse {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let motion_live = is_window_motion_live();
        let state_key = SharedString::from(format!("isolated-pulse:{}", self.id));
        let id = self.id.clone();
        let text = self.text.clone();
        let mode = self.mode;
        let boxed = self.boxed;
        let entity = window.use_keyed_state(state_key, cx, move |_, cx| {
            cx.new(move |_| IsolatedPulseView {
                id,
                text,
                mode,
                boxed,
                motion_live,
            })
        });
        let view = entity.read(cx).clone();
        view.update(cx, |v, cx| {
            let changed = v.id != self.id
                || v.text != self.text
                || v.mode != self.mode
                || v.boxed != self.boxed
                || v.motion_live != motion_live;
            if changed {
                v.id = self.id;
                v.text = self.text;
                v.mode = self.mode;
                v.boxed = self.boxed;
                v.motion_live = motion_live;
                cx.notify();
            }
        });
        AnyView::from(view)
    }
}

/// Renders a pulsing loading label inside its own small GPUI `Entity` so the
/// repeating 60 fps animation never dirties sibling cached views.
pub(crate) fn isolated_pulse(
    id: impl Into<SharedString>,
    text: impl Into<SharedString>,
    theme: &'static ThemePalette,
    boxed: bool,
) -> impl IntoElement {
    IsolatedPulse {
        id: id.into(),
        text: text.into(),
        mode: theme.mode(),
        boxed,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reduced_motion_skips_offsets_fades_and_pulse() {
        for delta in [0.0, 0.25, 0.5, 1.0] {
            assert_eq!(enter_frame(delta, true), (1.0, 0.0));
            assert_eq!(popover_frame(delta, true), (1.0, 0.0));
            assert_eq!(tooltip_enter_frame(delta, 0.0, 1.0, true), (1.0, 0.0, 1.0));
            assert_eq!(tooltip_exit_frame(delta, 1.0, true), (0.0, 0.0, 0.55));
            assert_eq!(evidence_frame(delta, true), 1.0);
            assert_eq!(slide_frame(delta, true), (1.0, 0.0));
            assert_eq!(pulse_opacity(delta, true), 1.0);
        }
        assert_eq!(enter_frame(0.0, false), (0.0, ENTER_OFFSET_PX));
        assert_eq!(popover_frame(0.0, false), (0.0, POPOVER_OFFSET_PX));
        assert_eq!(
            tooltip_enter_frame(0.0, 0.0, 1.0, false),
            (0.0, TOOLTIP_ENTER_TRAVEL_PX, 0.55)
        );
        assert_eq!(tooltip_enter_frame(1.0, 0.0, 1.0, false), (1.0, 0.0, 1.0));
        let (mid_op, mid_travel, mid_shadow) = tooltip_enter_frame(0.5, 0.0, 1.0, false);
        assert!(mid_op > 0.5 && mid_op < 1.0);
        assert!(mid_travel > 0.0 && mid_travel < TOOLTIP_ENTER_TRAVEL_PX);
        assert!(mid_shadow > 0.55 && mid_shadow < 1.0);
        assert_eq!(evidence_frame(0.0, false), EVIDENCE_MIN_OPACITY);
        assert_eq!(evidence_frame(1.0, false), 1.0);
        assert_eq!(slide_frame(0.0, false), (0.0, SLIDE_RIGHT_OFFSET_PX));
        assert_eq!(pulse_opacity(0.45, false), 0.45);
    }

    #[test]
    fn timeline_enter_duration_caps_at_180ms() {
        let max_total_ms =
            TIMELINE_DELAY_MS + TIMELINE_RUN_MS + (TIMELINE_MAX_STAGGER as u32) * TIMELINE_STEP_MS;
        assert!(
            max_total_ms <= 180,
            "expected <= 180ms, got {max_total_ms}ms"
        );
        // Items past the 4-item cap share the exact same delay.
        for delta in [0.0, 0.25, 0.5, 0.75, 1.0] {
            let at_4 = stagger_capped(
                delta,
                TIMELINE_MAX_STAGGER,
                TIMELINE_MAX_STAGGER,
                TIMELINE_STEP_MS,
                TIMELINE_RUN_MS,
            );
            let at_9 = stagger_capped(
                delta,
                9,
                TIMELINE_MAX_STAGGER,
                TIMELINE_STEP_MS,
                TIMELINE_RUN_MS,
            );
            assert_eq!(at_4, at_9);
        }
    }

    #[test]
    fn motion_live_guard_scopes_and_restores_state() {
        assert!(is_window_motion_live());
        {
            let _guard = enter_motion_live(false);
            assert!(!is_window_motion_live());
        }
        assert!(is_window_motion_live());
    }

    #[test]
    fn stagger_starts_at_zero_and_ends_at_one_for_first_item() {
        assert_eq!(stagger(0.0, 0, 30, 220), 0.0);
        assert_eq!(stagger(1.0, 0, 30, 220), 1.0);
        assert!((stagger(0.5, 0, 30, 220) - 0.5).abs() < 1e-6);
    }

    #[test]
    fn stagger_holds_later_item_at_zero_until_delay_passes() {
        // index 3 -> delay 90 ms, run 220 ms, total 310 ms.
        assert_eq!(stagger(0.0, 3, 30, 220), 0.0);
        assert_eq!(stagger(45.0 / 310.0, 3, 30, 220), 0.0);
        assert_eq!(stagger(90.0 / 310.0, 3, 30, 220), 0.0);

        let mid = stagger(200.0 / 310.0, 3, 30, 220);
        assert!((mid - 0.5).abs() < 1e-5, "expected 0.5, got {mid}");
        assert_eq!(stagger(1.0, 3, 30, 220), 1.0);
    }

    #[test]
    fn stagger_caps_delay_at_index_eight() {
        let mid = stagger(0.75, 8, 30, 220);
        assert!(
            mid > 0.0 && mid < 1.0,
            "expected partial progress, got {mid}"
        );
        for delta in [0.0, 0.25, 0.5, 0.75, 1.0] {
            let at_8 = stagger(delta, 8, 30, 220);
            assert_eq!(stagger(delta, 9, 30, 220), at_8);
            assert_eq!(stagger(delta, 40, 30, 220), at_8);
        }
    }

    #[test]
    fn prefers_reduced_motion_uses_cached_atomic_after_initialization() {
        let (initial, _) = refresh_reduced_motion();
        let before = REDUCED_MOTION_QUERIES.load(Ordering::Relaxed);
        for _ in 0..32 {
            assert_eq!(prefers_reduced_motion(), initial);
        }
        let after = REDUCED_MOTION_QUERIES.load(Ordering::Relaxed);
        assert_eq!(
            after, before,
            "prefers_reduced_motion must not issue OS syscalls once cached"
        );
        let (refreshed, _) = refresh_reduced_motion();
        assert_eq!(refreshed, initial);
        assert!(
            REDUCED_MOTION_QUERIES.load(Ordering::Relaxed) > after,
            "refresh_reduced_motion should re-query the OS"
        );
    }

    #[test]
    fn stagger_clamps_output_to_unit_interval() {
        assert_eq!(stagger(-0.5, 0, 30, 220), 0.0);
        assert_eq!(stagger(-1.0, 4, 30, 220), 0.0);
        assert_eq!(stagger(1.5, 0, 30, 220), 1.0);
        assert_eq!(stagger(2.0, 5, 40, 180), 1.0);
    }

    #[test]
    fn cubic_bezier_curves_are_monotonic_and_hit_endpoints() {
        for curve in [ease_enter, ease_exit, ease_move] {
            assert_eq!(curve(0.0), 0.0);
            assert_eq!(curve(1.0), 1.0);
            let mut prev = 0.0;
            for step in 1..=20 {
                let t = step as f32 / 20.0;
                let y = curve(t);
                assert!(
                    y >= prev - 1e-4 && y <= 1.0,
                    "non-monotonic at t={t}: {y} < {prev}"
                );
                prev = y;
            }
        }
        // Enter decelerates quickly (y(0.5) > 0.5), exit accelerates (y(0.5) < 0.5).
        assert!(ease_enter(0.5) > 0.5);
        assert!(ease_exit(0.5) < 0.5);
    }
}
