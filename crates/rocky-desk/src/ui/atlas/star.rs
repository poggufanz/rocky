//! The star mark shared by the Sky chart and the Constellation, and the
//! legend swatches that explain it.

use gpui::prelude::*;
use gpui::{Div, FontWeight, PathBuilder, canvas, div, point, px, rgb};

use crate::atlas_model::sky::StarKind;
use crate::i18n::{AtlasMsg, UiLang, atlas_text};
use crate::ui::theme::ThemePalette;

/// Room around a star's disc for its halo and selection ring.
const STAR_MARGIN: f32 = 8.0;
const FAILED_RING_W: f32 = 1.7;
const LIVE_RING_W: f32 = 1.6;
/// How far outside the disc a live star's ring sits.
const LIVE_RING_GAP: f32 = 4.0;
/// How far outside the disc the selection ring sits.
const SELECT_RING_GAP: f32 = 6.0;
const SELECT_RING_W: f32 = 1.2;
const CROSS_BAR_H: f32 = 1.5;
const LEGEND_SMALL: f32 = 2.5;
const LEGEND_MEDIUM: f32 = 3.7;
const LEGEND_LARGE: f32 = 6.0;
const LEGEND_FAILED: f32 = 4.5;

/// Side of the square box a star of `radius` occupies, so every kind of star
/// has the same hit box logic.
pub(crate) fn star_box(radius: f32) -> f32 {
    2.0 * (radius + STAR_MARGIN)
}

/// A circle centered in a `side` box, `diameter` across.
fn centered(side: f32, diameter: f32) -> Div {
    let offset = (side - diameter) / 2.0;
    div()
        .absolute()
        .left(px(offset))
        .top(px(offset))
        .size(px(diameter))
        .rounded_full()
}

/// A ring of `diameter` with a `width` border and no fill.
fn ring(side: f32, diameter: f32, width: f32, color: u32) -> Div {
    centered(side, diameter)
        .border(px(width))
        .border_color(rgb(color))
}

/// The failed star's disc uses the surface color with a failure-colored ring.
pub(crate) fn failed_disc(theme: &ThemePalette, side: f32, radius: f32) -> Div {
    centered(side, 2.0 * radius)
        .bg(rgb(theme.bg_surface))
        .border(px(FAILED_RING_W))
        .border_color(rgb(theme.status_failed.fg))
}

/// The failed star's two diagonals in box coordinates.
fn failed_cross(side: f32, radius: f32) -> [((f32, f32), (f32, f32)); 2] {
    let center = side / 2.0;
    let half = radius * 0.5;
    let offset = half * std::f32::consts::FRAC_1_SQRT_2;
    let near = center - offset;
    let far = center + offset;
    [((near, near), (far, far)), ((near, far), (far, near))]
}

/// The dashed ring that marks the selected star.
pub(crate) fn selection_ring(theme: &ThemePalette, side: f32, radius: f32) -> Div {
    centered(side, 2.0 * (radius + SELECT_RING_GAP))
        .border(px(SELECT_RING_W))
        .border_dashed()
        .border_color(rgb(theme.text_primary))
}

/// A live star: a filled dot inside a ring.
fn live(el: Div, side: f32, radius: f32, color: u32) -> Div {
    el.child(centered(side, 2.0 * radius).bg(rgb(color)))
        .child(ring(
            side,
            2.0 * (radius + LIVE_RING_GAP),
            LIVE_RING_W,
            color,
        ))
}

/// One star's visual: a square box with the shape centered. Click handling
/// and placement belong to the caller.
pub(crate) fn star(theme: &ThemePalette, kind: StarKind, radius: f32, selected: bool) -> Div {
    let side = star_box(radius);
    let mut el = div().relative().flex_none().size(px(side));
    el = match kind {
        StarKind::Plain => el.child(centered(side, 2.0 * radius).bg(rgb(theme.text_primary))),
        StarKind::Failed => {
            let color = rgb(theme.status_failed.fg);
            el.child(failed_disc(theme, side, radius)).child(
                canvas(
                    |_, _, _| (),
                    move |bounds, (), window, _| {
                        let at = |(x, y)| point(bounds.origin.x + px(x), bounds.origin.y + px(y));
                        for (a, b) in failed_cross(side, radius) {
                            let mut path = PathBuilder::stroke(px(CROSS_BAR_H));
                            path.move_to(at(a));
                            path.line_to(at(b));
                            if let Ok(path) = path.build() {
                                window.paint_path(path, color);
                            }
                        }
                    },
                )
                .absolute()
                .top_0()
                .left_0()
                .size(px(side)),
            )
        }
        StarKind::Running => live(el, side, radius, theme.status_running.fg),
        StarKind::Waiting => live(el, side, radius, theme.status_attention.fg),
    };
    if selected {
        el = el.child(selection_ring(theme, side, radius));
    }
    el
}

/// Smallest clickable side of a star (minimum 24x24px hit target).
const HIT_MIN: f32 = 24.0;

/// Side of a star's clickable box: at least [`HIT_MIN`].
pub(crate) fn hit_side(radius: f32) -> f32 {
    star_box(radius).max(HIT_MIN)
}

/// The clickable box of a star, centered on the star. Placement, id, and
/// click handling belong to the caller.
pub(crate) fn hit_box(
    theme: &ThemePalette,
    kind: StarKind,
    radius: f32,
    selected: bool,
    command_edit: bool,
) -> Div {
    let side = hit_side(radius);
    div()
        .relative()
        .size(px(side))
        .rounded_full()
        .flex()
        .items_center()
        .justify_center()
        .child(star(theme, kind, radius, selected))
        .when(command_edit, |el| {
            el.child(ring(side, 2.0 * (radius + 2.5), 1.5, theme.accent))
        })
}

fn legend_item(swatch: Div, text: String) -> Div {
    div()
        .flex()
        .items_center()
        .gap(px(4.0))
        .max_w_full()
        .min_w_0()
        .child(swatch.flex_none())
        .child(div().min_w_0().child(text))
}

fn size_swatches(theme: &ThemePalette) -> Div {
    let dots = [LEGEND_SMALL, LEGEND_MEDIUM, LEGEND_LARGE]
        .into_iter()
        .map(|r| star(theme, StarKind::Plain, r, false));
    div().flex().items_center().children(dots)
}

/// Legend for star size, failed, and running, as one wrapping row.
pub(crate) fn legend_swatches(theme: &ThemePalette, lang: UiLang) -> Div {
    div()
        .flex()
        .flex_wrap()
        .items_center()
        .gap_x(px(14.0))
        .gap_y(px(4.0))
        .text_size(px(11.5))
        .text_color(rgb(theme.text_secondary))
        .child(legend_item(
            size_swatches(theme),
            atlas_text(lang, &AtlasMsg::LegendSize),
        ))
        .child(legend_item(
            star(theme, StarKind::Failed, LEGEND_FAILED, false),
            atlas_text(lang, &AtlasMsg::LegendFailed),
        ))
        .child(legend_item(
            star(theme, StarKind::Running, LEGEND_FAILED, false),
            atlas_text(lang, &AtlasMsg::LegendRunning),
        ))
}

/// Bold mono text used beside a star: failed in red, live in blue.
pub(crate) fn star_caption(text: String, color: u32) -> Div {
    div()
        .whitespace_nowrap()
        .font_family(crate::ui::tooltip::mono_font())
        .text_size(px(11.0))
        .font_weight(FontWeight::MEDIUM)
        .text_color(rgb(color))
        .child(text)
}

#[cfg(test)]
mod tests {
    use gpui::{BorderStyle, Fill, Hsla, Styled, rgb};

    use super::{CROSS_BAR_H, failed_cross, failed_disc, hit_side, selection_ring, star, star_box};
    use crate::atlas_model::sky::StarKind;
    use crate::ui::theme::ThemePalette;

    const THEME: &ThemePalette = &ThemePalette::dark();

    #[test]
    fn failed_cross_is_two_diagonals() {
        let diagonals = failed_cross(star_box(4.5), 4.5);
        for ((ax, ay), (bx, by)) in diagonals {
            assert!((bx - ax).abs() > 0.0 && (by - ay).abs() > 0.0);
            assert!(
                ((bx - ax).abs() - (by - ay).abs()).abs() < 1e-4,
                "45 degrees"
            );
        }
        let [first, second] = diagonals.map(|((ax, ay), (bx, by))| (bx - ax) * (by - ay));
        assert!(first * second < 0.0, "opposite slopes");
    }

    #[test]
    fn failed_cross_stays_inside_the_disc() {
        for radius in [2.5_f32, 4.5, 6.0] {
            let side = star_box(radius);
            let c = side / 2.0;
            for (a, b) in failed_cross(side, radius) {
                assert_eq!(((a.0 + b.0) / 2.0, (a.1 + b.1) / 2.0), (c, c));
                for (x, y) in [a, b] {
                    let arm = (x - c).hypot(y - c);
                    assert!((arm - radius * 0.5).abs() < 1e-4, "arm half-length");
                    assert!(arm.hypot(CROSS_BAR_H / 2.0) < radius);
                }
            }
        }
    }

    #[test]
    fn failed_star_has_red_ring() {
        let mut disc = failed_disc(THEME, star_box(4.5), 4.5);
        let style = disc.style();
        assert_eq!(
            style.border_color,
            Some(Hsla::from(rgb(THEME.status_failed.fg)))
        );
        assert_eq!(
            style.background,
            Some(Fill::from(Hsla::from(rgb(THEME.bg_surface))))
        );
    }

    #[test]
    fn selected_star_gets_dashed_ring() {
        let mut ring = selection_ring(THEME, star_box(4.5), 4.5);
        let style = ring.style();
        assert_eq!(style.border_style, Some(BorderStyle::Dashed));
        assert_eq!(
            style.border_color,
            Some(Hsla::from(rgb(THEME.text_primary)))
        );
    }

    #[test]
    fn every_kind_shares_one_square_box() {
        for kind in [
            StarKind::Plain,
            StarKind::Failed,
            StarKind::Running,
            StarKind::Waiting,
        ] {
            let mut el = star(THEME, kind, 3.7, true);
            let size = el.style().size.clone();
            assert_eq!(size.width, size.height, "{kind:?}");
        }
    }

    #[test]
    fn star_hit_target_is_at_least_24px() {
        assert!(hit_side(2.5) >= 24.0);
        assert!(hit_side(3.7) >= 24.0);
        assert!(hit_side(6.0) >= 24.0);
    }
}
