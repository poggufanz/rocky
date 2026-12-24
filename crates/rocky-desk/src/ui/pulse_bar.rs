//! Two-hour activity sparkline bar displayed beneath the Activity subbar.

use gpui::prelude::*;
use gpui::{
    BorderStyle, Bounds, Corners, Div, Edges, Hsla, Pixels, Point, canvas, div, point, px, quad,
    rgb, rgba, size,
};

use crate::cards_model::{PULSE_BUCKETS, Pulse, TooltipLine};
use crate::i18n::{Msg, UiLang, tr, workspace_text};
use crate::ui::theme::{HairlineExt, ThemePalette};
use crate::ui::tooltip::{TooltipPlacement, mono_font, rocky_tooltip};

/// Height of the two-hour pulse bar.
pub const PULSE_BAR_H: f32 = 40.0;

const SPARK_H: f32 = 24.0;
const SPARK_PAD_X: f32 = 2.0;
const SPARK_PAD_Y: f32 = 2.0;
const SPARK_BASELINE_H: f32 = 1.5;
const SPARK_MIN_BAR_H: f32 = 3.0;
const SPARK_MIN_BAR_W: f32 = 2.0;
const SPARK_MAX_BAR_W: f32 = 4.0;
const FAILED_TICK_W: f32 = 2.0;
const FAILED_TICK_H: f32 = 5.0;

/// Maps the 24 five-minute pulse buckets onto plot coordinates inside `(w, h)`.
///
/// `x` spans `[0, w]` across buckets `0..=23`; `y` maps `0` to `h` and the
/// busiest bucket (floored at 1) to `0.0`.
pub fn pulse_points(p: &Pulse, w: f32, h: f32) -> [(f32, f32); PULSE_BUCKETS] {
    let max = p.counts.iter().copied().max().unwrap_or(0).max(1) as f32;
    let last = (PULSE_BUCKETS - 1) as f32;
    std::array::from_fn(|i| {
        let x = (i as f32) * w / last;
        let y = h - h * (p.counts[i] as f32) / max;
        (x, y)
    })
}

fn pulse_window_label(lang: UiLang) -> &'static str {
    workspace_text(lang, "Last 2 hours", "2 jam terakhir")
}

fn pulse_tooltip(lang: UiLang, pulse: &Pulse) -> String {
    tr(
        lang,
        &Msg::PulseSummary {
            total: pulse.total,
            failed: pulse.failed_total,
        },
    )
}

fn failed_tick_bounds(
    origin: Point<Pixels>,
    canvas_w: f32,
    canvas_h: f32,
    pt: (f32, f32),
) -> Bounds<Pixels> {
    let tick_h = FAILED_TICK_H.min(canvas_h).max(0.0);
    let left =
        (SPARK_PAD_X + pt.0 - FAILED_TICK_W * 0.5).clamp(0.0, (canvas_w - FAILED_TICK_W).max(0.0));
    let top = (SPARK_PAD_Y + pt.1 - tick_h * 0.5).clamp(0.0, (canvas_h - tick_h).max(0.0));
    Bounds::new(
        point(origin.x + px(left), origin.y + px(top)),
        size(px(FAILED_TICK_W), px(tick_h)),
    )
}

fn spark_baseline_bounds(
    origin: Point<Pixels>,
    canvas_w: f32,
    canvas_h: f32,
) -> Option<Bounds<Pixels>> {
    let plot_w = (canvas_w - 2.0 * SPARK_PAD_X).max(0.0);
    let plot_h = (canvas_h - 2.0 * SPARK_PAD_Y).max(0.0);
    if plot_w <= 0.0 || plot_h <= 0.0 {
        return None;
    }
    let h = SPARK_BASELINE_H.min(plot_h);
    let top = (SPARK_PAD_Y + plot_h - h).clamp(0.0, (canvas_h - h).max(0.0));
    Some(Bounds::new(
        point(origin.x + px(SPARK_PAD_X), origin.y + px(top)),
        size(px(plot_w), px(h)),
    ))
}

fn spark_bar_bounds(
    origin: Point<Pixels>,
    canvas_w: f32,
    canvas_h: f32,
    plot_w: f32,
    plot_h: f32,
    pt: (f32, f32),
) -> Bounds<Pixels> {
    let slot_w = plot_w / (PULSE_BUCKETS as f32);
    let bar_w = (slot_w * 0.42)
        .clamp(SPARK_MIN_BAR_W, SPARK_MAX_BAR_W)
        .min(plot_w);
    let raw_h = (plot_h - pt.1).max(SPARK_MIN_BAR_H).min(plot_h);
    let left = (SPARK_PAD_X + pt.0 - bar_w * 0.5).clamp(0.0, (canvas_w - bar_w).max(0.0));
    let top = (SPARK_PAD_Y + plot_h - raw_h).clamp(0.0, (canvas_h - raw_h).max(0.0));
    Bounds::new(
        point(origin.x + px(left), origin.y + px(top)),
        size(px(bar_w), px(raw_h)),
    )
}

/// Renders the frosted two-hour activity sparkline strip beneath the Activity subbar.
pub fn pulse_bar(theme: &'static ThemePalette, lang: UiLang, pulse: &Pulse) -> Div {
    let pulse = *pulse;
    let bar_color = Hsla::from(rgb(theme.text_secondary));
    let baseline_color = bar_color.opacity(0.32);
    let fail_color = Hsla::from(rgb(theme.status_failed.dot));
    let sparkline = canvas(
        |_, _, _| (),
        move |bounds, (), window, _| {
            let canvas_w = f32::from(bounds.size.width);
            let canvas_h = f32::from(bounds.size.height);
            if !canvas_w.is_finite() || !canvas_h.is_finite() || canvas_w <= 0.0 || canvas_h <= 0.0
            {
                return;
            }
            let plot_w = (canvas_w - 2.0 * SPARK_PAD_X).max(0.0);
            let plot_h = (canvas_h - 2.0 * SPARK_PAD_Y).max(0.0);
            if plot_w <= 0.0 || plot_h <= 0.0 {
                return;
            }
            let pts = pulse_points(&pulse, plot_w, plot_h);
            let mut clear = bar_color;
            clear.a = 0.0;
            if let Some(baseline) = spark_baseline_bounds(bounds.origin, canvas_w, canvas_h) {
                window.paint_quad(quad(
                    baseline,
                    Corners::all(px(0.5)),
                    baseline_color,
                    Edges::all(Pixels::ZERO),
                    clear,
                    BorderStyle::Solid,
                ));
            }
            for ((pt, count), failed) in pts.into_iter().zip(pulse.counts).zip(pulse.failed) {
                if count > 0 {
                    let bar =
                        spark_bar_bounds(bounds.origin, canvas_w, canvas_h, plot_w, plot_h, pt);
                    window.paint_quad(quad(
                        bar,
                        Corners::all(px(1.0)),
                        bar_color,
                        Edges::all(Pixels::ZERO),
                        clear,
                        BorderStyle::Solid,
                    ));
                }
                if failed > 0 {
                    let tick = failed_tick_bounds(bounds.origin, canvas_w, canvas_h, pt);
                    window.paint_quad(quad(
                        tick,
                        Corners::all(px(1.0)),
                        fail_color,
                        Edges::all(Pixels::ZERO),
                        clear,
                        BorderStyle::Solid,
                    ));
                }
            }
        },
    )
    .flex_1()
    .min_w_0()
    .h(px(SPARK_H));

    let inner = div()
        .id("activity-pulse-bar")
        .size_full()
        .overflow_hidden()
        .flex()
        .items_center()
        .gap(px(12.0))
        .px(px(12.0))
        .child(
            div()
                .flex_none()
                .whitespace_nowrap()
                .text_size(px(12.0))
                .text_color(rgb(theme.text_secondary))
                .child(pulse_window_label(lang)),
        )
        .child(sparkline)
        .child(
            div()
                .flex_none()
                .whitespace_nowrap()
                .font_family(mono_font())
                .text_size(px(11.5))
                .text_color(rgb(theme.text_primary))
                .child(pulse.total.to_string()),
        );

    div()
        .w_full()
        .h(px(PULSE_BAR_H))
        .rounded(px(8.0))
        .bg(rgba(theme.bg_frost))
        .border_hairline()
        .border_color(theme.border_subtle)
        .shadow(vec![theme.card_shadow()])
        .child(rocky_tooltip(
            "activity-pulse-bar:tooltip",
            TooltipPlacement::Bottom,
            theme,
            vec![TooltipLine::text(pulse_tooltip(lang, &pulse))],
            inner,
        ))
}

#[cfg(test)]
mod tests {
    use gpui::{Fill, Hsla, Styled, rgba};

    use super::*;
    use crate::ui::theme::ThemeMode;

    #[test]
    fn pulse_points_scale_to_the_busiest_bucket() {
        let mut p = Pulse::default();
        p.counts[23] = 4;
        p.counts[0] = 2;
        let pts = pulse_points(&p, 230.0, 20.0);
        assert_eq!(pts[0], (0.0, 10.0));
        assert_eq!(pts[23], (230.0, 0.0));
        assert_eq!(pulse_points(&Pulse::default(), 230.0, 20.0)[5].1, 20.0); // flat, no divide by zero
    }

    #[test]
    fn pulse_points_cover_full_span_for_single_and_uniform_buckets() {
        let mut single = Pulse::default();
        single.counts[11] = 7;
        let pts = pulse_points(&single, 230.0, 20.0);
        assert_eq!(pts[0], (0.0, 20.0));
        assert_eq!(pts[11], (110.0, 0.0));
        assert_eq!(pts[23], (230.0, 20.0));

        let uniform = Pulse {
            counts: [3; PULSE_BUCKETS],
            ..Pulse::default()
        };
        let pts = pulse_points(&uniform, 230.0, 20.0);
        assert!(pts.iter().all(|(_, y)| *y == 0.0));
    }

    #[test]
    fn pulse_bar_uses_frosted_surface_shadow_and_40px_height() {
        let p = Pulse {
            total: 4,
            failed_total: 1,
            ..Pulse::default()
        };
        for mode in [ThemeMode::Dark, ThemeMode::Light] {
            let theme = mode.palette();
            let mut bar = pulse_bar(theme, UiLang::En, &p);
            let style = bar.style();
            assert_eq!(style.size.height, Some(px(PULSE_BAR_H).into()));
            assert_eq!(style.corner_radii.top_left, Some(px(8.0).into()));
            assert_eq!(
                style.background,
                Some(Fill::from(Hsla::from(rgba(theme.bg_frost))))
            );
            assert_eq!(
                style.box_shadow.as_deref(),
                Some(&[theme.card_shadow()][..])
            );
        }
    }

    #[test]
    fn pulse_tooltip_names_updates_and_failed_in_both_languages() {
        let p = Pulse {
            total: 6,
            failed_total: 2,
            ..Pulse::default()
        };
        assert_eq!(pulse_window_label(UiLang::En), "Last 2 hours");
        assert_eq!(pulse_window_label(UiLang::Id), "2 jam terakhir");
        assert_eq!(pulse_tooltip(UiLang::En, &p), "6 updates \u{00b7} 2 failed");
        assert_eq!(
            pulse_tooltip(UiLang::Id, &p),
            "6 pembaruan \u{00b7} 2 gagal"
        );
    }

    #[test]
    fn failed_tick_bounds_stay_inside_canvas_with_2px_width() {
        let origin = point(px(10.0), px(20.0));
        let canvas_w = 234.0;
        let canvas_h = SPARK_H;
        for pt in [
            (0.0, 0.0),
            (0.0, 20.0),
            (115.0, 10.0),
            (230.0, 0.0),
            (230.0, 20.0),
        ] {
            let tick = failed_tick_bounds(origin, canvas_w, canvas_h, pt);
            assert_eq!(tick.size.width, px(FAILED_TICK_W));
            assert!(tick.origin.x >= origin.x);
            assert!(tick.origin.y >= origin.y);
            assert!(tick.bottom_right().x <= origin.x + px(canvas_w));
            assert!(tick.bottom_right().y <= origin.y + px(canvas_h));
        }
    }

    #[test]
    fn sparkline_quad_bars_stay_inside_canvas_and_scale_with_counts() {
        let origin = point(px(12.0), px(8.0));
        let canvas_w = 240.0;
        let canvas_h = SPARK_H;
        let plot_w = canvas_w - 2.0 * SPARK_PAD_X;
        let plot_h = canvas_h - 2.0 * SPARK_PAD_Y;

        let baseline =
            spark_baseline_bounds(origin, canvas_w, canvas_h).expect("baseline quad exists");
        assert_eq!(baseline.size.width, px(plot_w));
        assert_eq!(baseline.size.height, px(SPARK_BASELINE_H));
        assert!(baseline.origin.x >= origin.x);
        assert!(baseline.bottom_right().y <= origin.y + px(canvas_h));

        let mut p = Pulse::default();
        p.counts[0] = 1;
        p.counts[12] = 4;
        p.counts[23] = 2;
        let pts = pulse_points(&p, plot_w, plot_h);
        let low = spark_bar_bounds(origin, canvas_w, canvas_h, plot_w, plot_h, pts[0]);
        let peak = spark_bar_bounds(origin, canvas_w, canvas_h, plot_w, plot_h, pts[12]);
        let mid = spark_bar_bounds(origin, canvas_w, canvas_h, plot_w, plot_h, pts[23]);

        assert!(peak.size.height > mid.size.height);
        assert!(mid.size.height > low.size.height);
        assert!(low.size.height >= px(SPARK_MIN_BAR_H));
        for bar in [low, peak, mid] {
            assert!(bar.size.width >= px(SPARK_MIN_BAR_W));
            assert!(bar.size.width <= px(SPARK_MAX_BAR_W));
            assert!(bar.origin.x >= origin.x);
            assert!(bar.origin.y >= origin.y);
            assert!(bar.bottom_right().x <= origin.x + px(canvas_w));
            assert!(bar.bottom_right().y <= origin.y + px(canvas_h));
        }
    }
}
