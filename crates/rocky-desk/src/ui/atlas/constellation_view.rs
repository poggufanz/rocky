//! Constellation card: one turn of one agent session. Its steps sit evenly
//! spaced in order on a row per step kind, joined by a line, with one extra
//! row below for each subagent the turn spawned.

use gpui::prelude::*;
use gpui::{
    App, Context, Div, FontWeight, Pixels, SharedString, Stateful, TextStyle, Window, canvas, div,
    px, rgb,
};
use rocky_proto::pipe::{AgentKey, Status};

use super::sky_paint::{Seg, dashed, faint, line, paint_segs};
use super::sky_view::{BAND_LABEL_W, card_shell, mono_text};
use super::star::{hit_box, hit_side, legend_swatches};
use super::{AtlasAction, OnAtlasAction};
use crate::atlas_model::StepRef;
use crate::atlas_model::constellation::{CStar, CSub, ConstellationView, STEP_SPACING};
use crate::atlas_model::sky::{RowKind, StarKind};
use crate::cards_model::cut_to_limit;
use crate::clock::{local_hhmm, local_hhmmss};
use crate::i18n::{AtlasMsg, CardMsg, Msg, UiLang, atlas_text, card_text, tr};
use crate::ui::harness::{HarnessKind, harness_icon_with_theme};
use crate::ui::status::{failures_chip, status_pill};
use crate::ui::theme::{HairlineExt, ThemePalette};
use crate::ui::tooltip::{command_edit_tooltip, mono_font};
use crate::view::{age_secs, short8};

/// Narrowest the constellation plot gets, so a short turn still has room.
const CONSTELLATION_MIN_W: f32 = 640.0;
/// Distance between the edit, read, and cmd rows.
const PRIMARY_ROW_GAP: f32 = 90.0;
/// Distance between a subagent row and the row above it.
const SUB_ROW_GAP: f32 = 60.0;
/// Strip above the first row: room for labels above its stars.
const TOP_STRIP_H: f32 = 28.0;
/// Foot below the last row so labels below its stars are not clipped.
const FOOT_H: f32 = 36.0;
/// Height of the time tick strip above the plot.
const TICK_STRIP_H: f32 = 20.0;
const PRIMARY_ROWS: usize = 3;
const FIRST_STEP_GAP: f32 = 16.0;
/// Ticks closer than this to a placed one are dropped.
const TICK_MIN_GAP: f32 = 70.0;
const TICK_W: f32 = 56.0;
/// Outer width cap leaves a gap between labels two step columns apart.
const LABEL_MAX_W: f32 = STEP_SPACING * 2.0 - 8.0;
const LABEL_MAX_CHARS: usize = 13;
const LABEL_GAP: f32 = 3.0;
const LABEL_PAD: f32 = 2.0;
const LABEL_TEXT_GAP: f32 = 4.0;
const LABEL_NUMBER_SIZE: f32 = 11.5;
const LABEL_TARGET_SIZE: f32 = 10.5;
const HEADER_ICON: f32 = 18.0;
const LIVE_LINE_W: f32 = 1.5;
const LINE_W: f32 = 1.0;

/// X of step `n` (1-based), in plot pixels.
fn step_x(n: usize) -> f32 {
    BAND_LABEL_W + FIRST_STEP_GAP + (n as f32 - 1.0) * STEP_SPACING
}

/// X of the `j`-th (1-based) star of a subagent spawned after `after_n` steps.
/// A subagent that starts before the first step lines up with the parent's
/// own columns, so no star sits left of the first step.
fn sub_star_x(after_n: usize, j: usize) -> f32 {
    if after_n == 0 {
        return step_x(j);
    }
    step_x(after_n) + STEP_SPACING * (j as f32 - 0.5)
}

/// Row slot: edit, read, cmd, then one per subagent.
fn row_index(row: RowKind) -> usize {
    match row {
        RowKind::Edit => 0,
        RowKind::Read => 1,
        RowKind::Cmd => 2,
        RowKind::Sub(i) => PRIMARY_ROWS + i,
    }
}

/// Vertical center of row slot `index`, in plot pixels.
fn row_y_at(index: usize) -> f32 {
    let primary = index.min(PRIMARY_ROWS - 1) as f32 * PRIMARY_ROW_GAP;
    let subs = index.saturating_sub(PRIMARY_ROWS - 1) as f32 * SUB_ROW_GAP;
    TOP_STRIP_H + primary + subs
}

fn plot_height(subs: usize) -> f32 {
    row_y_at(PRIMARY_ROWS - 1 + subs) + FOOT_H
}

fn main_point(star: &CStar) -> (f32, f32) {
    (step_x(star.n), row_y_at(row_index(star.row)))
}

fn sub_points(sub: &CSub, sub_idx: usize) -> Vec<(f32, f32)> {
    let y = row_y_at(PRIMARY_ROWS + sub_idx);
    (1..=sub.stars.len())
        .map(|j| (sub_star_x(sub.after_n, j), y))
        .collect()
}

fn plot_width(view: &ConstellationView) -> f32 {
    let main = view
        .stars
        .iter()
        .map(|star| label_left(step_x(star.n), star.radius));
    let subs = view.subs.iter().flat_map(|sub| {
        sub.stars
            .iter()
            .enumerate()
            .map(move |(i, star)| label_left(sub_star_x(sub.after_n, i + 1), star.radius))
    });
    let last_label_left = main.chain(subs).fold(0.0_f32, f32::max);
    (last_label_left + LABEL_MAX_W).max(CONSTELLATION_MIN_W)
}

/// Steps that get a time tick: x and time, first, failed, and last, minus
/// any that would crowd one already placed.
fn tick_steps(view: &ConstellationView) -> Vec<(f32, u64)> {
    let first = view.stars.first();
    let failed = view.stars.iter().filter(|s| s.kind == StarKind::Failed);
    let candidates = first.into_iter().chain(failed).chain(view.stars.last());
    let mut placed: Vec<(f32, u64)> = Vec::new();
    for star in candidates {
        let x = step_x(star.n);
        if placed.iter().all(|(at, _)| (x - at).abs() >= TICK_MIN_GAP) {
            placed.push((x, star.step.ms));
        }
    }
    placed
}

/// The turn is still running: the session works or waits and its last step
/// is a live one.
fn is_live(view: &ConstellationView) -> bool {
    let active = matches!(view.status, Status::Working | Status::NeedsYou);
    let live_tail = view
        .stars
        .last()
        .is_some_and(|s| matches!(s.kind, StarKind::Running | StarKind::Waiting));
    active && live_tail
}

fn polyline_color(theme: &ThemePalette, view: &ConstellationView) -> u32 {
    if is_live(view) {
        theme.status_running.fg
    } else {
        theme.text_muted
    }
}

/// Where a subagent's spawn link leaves the parent line: halfway between
/// step `after_n` and the next, clamped to the first and last step.
fn spawn_point(view: &ConstellationView, after_n: usize) -> (f32, f32) {
    let (Some(first), Some(last)) = (view.stars.first(), view.stars.last()) else {
        return (step_x(1), row_y_at(0));
    };
    if after_n == 0 {
        return main_point(first);
    }
    match (view.stars.get(after_n - 1), view.stars.get(after_n)) {
        (Some(a), Some(b)) => {
            let (pa, pb) = (main_point(a), main_point(b));
            ((pa.0 + pb.0) / 2.0, (pa.1 + pb.1) / 2.0)
        }
        _ => main_point(last),
    }
}

/// Top of a star's label: above the star or below it.
fn label_top(y: f32, radius: f32, above: bool) -> f32 {
    if above {
        y - radius - 18.0
    } else {
        y + radius + 5.0
    }
}

fn label_left(x: f32, radius: f32) -> f32 {
    x + radius + LABEL_GAP
}

/// Step guides, row guides, the turn's line, subagent lines, and spawn links.
fn constellation_segments(
    theme: &ThemePalette,
    view: &ConstellationView,
    width: f32,
    height: f32,
) -> Vec<Seg> {
    let grid_color = theme.subtle_line_rgb();
    let mut out: Vec<Seg> = view
        .stars
        .iter()
        .map(|s| {
            let x = step_x(s.n);
            faint(line((x, 0.0), (x, height), LINE_W, grid_color), 0.6)
        })
        .collect();
    out.extend((0..PRIMARY_ROWS + view.subs.len()).map(|i| {
        let y = row_y_at(i);
        dashed(line((0.0, y), (width, y), LINE_W, grid_color))
    }));
    let (main_w, main_color) = if is_live(view) {
        (LIVE_LINE_W, polyline_color(theme, view))
    } else {
        (LINE_W, polyline_color(theme, view))
    };
    let main: Vec<(f32, f32)> = view.stars.iter().map(main_point).collect();
    out.extend(
        main.windows(2)
            .map(|w| line(w[0], w[1], main_w, main_color)),
    );
    for (i, sub) in view.subs.iter().enumerate() {
        let points = sub_points(sub, i);
        out.extend(
            points
                .windows(2)
                .map(|w| line(w[0], w[1], LINE_W, theme.text_muted)),
        );
        // No parent segment to drop from when the sub starts before step 1.
        if let (Some(&first), true) = (points.first(), sub.after_n > 0) {
            let from = spawn_point(view, sub.after_n);
            out.push(dashed(line(from, first, LINE_W, main_color)));
        }
    }
    out
}

fn empty_text(lang: UiLang) -> String {
    tr(lang, &Msg::NoAgents)
}

fn empty_line(theme: &ThemePalette, lang: UiLang) -> Div {
    div()
        .text_size(px(12.5))
        .text_color(rgb(theme.text_secondary))
        .child(empty_text(lang))
}

/// The Constellation card for `view`, or a one-line empty card when no agent
/// has been recorded.
pub fn constellation_card<T: 'static>(
    theme: &'static ThemePalette,
    lang: UiLang,
    view: Option<&ConstellationView>,
    selected: Option<&StepRef>,
    now_ms: u64,
    cx: &mut Context<T>,
    on: OnAtlasAction<T>,
) -> Div {
    let Some(view) = view else {
        return card_shell(theme).child(empty_line(theme, lang));
    };
    card_shell(theme)
        .child(header_title(theme, lang, view))
        .child(header_meta(theme, lang, view, now_ms, cx, on))
        .child(plot_scroller().child(plot_column(theme, lang, view, selected, cx, on)))
}

fn header_title(theme: &ThemePalette, lang: UiLang, view: &ConstellationView) -> Div {
    let title = div()
        .flex_1()
        .min_w(px(0.0))
        .truncate()
        .italic()
        .text_size(px(14.0))
        .text_color(rgb(theme.text_primary))
        .children(view.title.clone());
    div()
        .flex()
        .items_baseline()
        .gap(px(10.0))
        .child(
            div()
                .flex_none()
                .whitespace_nowrap()
                .text_size(px(15.0))
                .font_weight(FontWeight::MEDIUM)
                .text_color(rgb(theme.text_primary))
                .child(atlas_text(lang, &AtlasMsg::Constellation)),
        )
        .child(title)
}

fn session_text(view: &ConstellationView) -> String {
    let id = short8(&view.session_id);
    match &view.branch {
        Some(branch) => format!("@ {branch} {id}"),
        None => id,
    }
}

fn header_meta<T: 'static>(
    theme: &ThemePalette,
    lang: UiLang,
    view: &ConstellationView,
    now_ms: u64,
    cx: &mut Context<T>,
    on: OnAtlasAction<T>,
) -> Div {
    let kind = HarnessKind::from_id(view.harness.as_deref());
    let age = tr(
        lang,
        &Msg::Age {
            secs: age_secs(now_ms, view.last_event_ms),
        },
    );
    let steps = AtlasMsg::TurnSteps {
        at: local_hhmm(view.start_ms),
        n: view.stars.len(),
    };
    let mut row = div()
        .flex()
        .flex_wrap()
        .items_center()
        .gap(px(8.0))
        .child(harness_icon_with_theme(theme, &kind, px(HEADER_ICON)))
        .child(
            div()
                .flex_none()
                .whitespace_nowrap()
                .text_size(px(12.5))
                .font_weight(FontWeight::MEDIUM)
                .text_color(rgb(theme.text_primary))
                .child(kind.display_name()),
        )
        .child(
            mono_text(11.0, theme.text_secondary)
                .flex_none()
                .child(session_text(view)),
        )
        .child(status_pill(theme, lang, view.status))
        .child(
            mono_text(11.5, theme.timer_color(view.status))
                .flex_none()
                .child(age),
        )
        .child(
            div()
                .flex_none()
                .whitespace_nowrap()
                .text_size(px(12.0))
                .text_color(rgb(theme.text_secondary))
                .child(atlas_text(lang, &steps)),
        );
    if view.failed > 0 {
        let n = u32::try_from(view.failed).unwrap_or(u32::MAX);
        let chip = card_text(lang, &CardMsg::FailuresChip { n });
        row = row.child(failures_chip(theme, chip));
    }
    row.child(turn_buttons(theme, lang, view, cx, on))
}

/// Shared look of the previous and next turn buttons.
fn button_chrome<E: Styled>(theme: &ThemePalette, el: E) -> E {
    el.flex_shrink_0()
        .py(px(3.0))
        .px(px(9.0))
        .rounded(px(6.0))
        .border_hairline()
        .border_color(theme.border_control_rest)
        .whitespace_nowrap()
        .text_size(px(12.0))
}

fn next_button_disabled(theme: &ThemePalette, lang: UiLang) -> Div {
    button_chrome(theme, div())
        .text_color(rgb(theme.text_muted))
        .cursor_default()
        .child(atlas_text(lang, &AtlasMsg::NextTurn))
}

fn turn_button<T: 'static>(
    theme: &ThemePalette,
    id: &'static str,
    text: String,
    target: (AgentKey, u64),
    cx: &mut Context<T>,
    on: OnAtlasAction<T>,
) -> Stateful<Div> {
    button_chrome(theme, div().id(id))
        .tab_index(0)
        .text_color(rgb(theme.text_primary))
        .cursor_pointer()
        .hover(|s| {
            s.bg(rgb(theme.bg_surface_hover))
                .border_color(theme.border_control_hover)
        })
        .focus(|s| theme.focus_style(s))
        .on_click(cx.listener(move |this, _, window, cx| {
            let (key, start) = target.clone();
            on(this, AtlasAction::ShowTurn(key, start), window, cx);
        }))
        .child(text)
}

fn turn_buttons<T: 'static>(
    theme: &ThemePalette,
    lang: UiLang,
    view: &ConstellationView,
    cx: &mut Context<T>,
    on: OnAtlasAction<T>,
) -> Div {
    let mut row = div().flex().flex_shrink_0().gap(px(6.0)).ml_auto();
    if let Some(prev) = view.prev_turn {
        let text = atlas_text(
            lang,
            &AtlasMsg::PrevTurn {
                at: local_hhmm(prev),
            },
        );
        row = row.child(turn_button(
            theme,
            "atlas-turn-prev",
            text,
            (view.key.clone(), prev),
            cx,
            on,
        ));
    }
    match view.next_turn {
        Some(next) => row.child(turn_button(
            theme,
            "atlas-turn-next",
            atlas_text(lang, &AtlasMsg::NextTurn),
            (view.key.clone(), next),
            cx,
            on,
        )),
        None => row.child(next_button_disabled(theme, lang)),
    }
}

fn plot_scroller() -> Stateful<Div> {
    div()
        .id("atlas-constellation-scroll")
        .w_full()
        .overflow_x_scroll()
}

fn plot_column<T: 'static>(
    theme: &'static ThemePalette,
    lang: UiLang,
    view: &ConstellationView,
    selected: Option<&StepRef>,
    cx: &mut Context<T>,
    on: OnAtlasAction<T>,
) -> Div {
    div()
        .flex()
        .flex_col()
        .flex_none()
        .w(px(plot_width(view)))
        .child(tick_strip(theme, view))
        .child(plot_body(theme, lang, view, selected, cx, on))
}

fn tick_strip(theme: &ThemePalette, view: &ConstellationView) -> Div {
    let ticks = tick_steps(view).into_iter().map(|(x, ms)| {
        mono_text(10.5, theme.text_secondary)
            .absolute()
            .top(px(3.0))
            .left(px(x - TICK_W / 2.0))
            .w(px(TICK_W))
            .flex()
            .justify_center()
            .child(local_hhmmss(ms))
    });
    div()
        .relative()
        .flex_none()
        .h(px(TICK_STRIP_H))
        .children(ticks)
}

fn row_names(theme: &ThemePalette, lang: UiLang, view: &ConstellationView) -> Vec<Div> {
    let fixed = [
        (RowKind::Edit, AtlasMsg::RowEdit),
        (RowKind::Read, AtlasMsg::RowRead),
        (RowKind::Cmd, AtlasMsg::RowCmd),
    ]
    .map(|(row, msg)| (row_index(row), atlas_text(lang, &msg)));
    let subs = view
        .subs
        .iter()
        .enumerate()
        .map(|(i, s)| (PRIMARY_ROWS + i, s.label.clone()));
    fixed
        .into_iter()
        .chain(subs)
        .map(|(index, name)| {
            mono_text(11.0, theme.text_secondary)
                .absolute()
                .top(px(row_y_at(index) - 7.0))
                .left_0()
                .w(px(BAND_LABEL_W - 8.0))
                .flex()
                .justify_end()
                .truncate()
                .child(name)
        })
        .collect()
}

fn plot_body<T: 'static>(
    theme: &'static ThemePalette,
    lang: UiLang,
    view: &ConstellationView,
    selected: Option<&StepRef>,
    cx: &mut Context<T>,
    on: OnAtlasAction<T>,
) -> Div {
    let width = plot_width(view);
    let height = plot_height(view.subs.len());
    let segs = constellation_segments(theme, view, width, height);
    let lines = canvas(
        move |_, _, _| (),
        move |bounds, (), window, _| paint_segs(bounds, &segs, window),
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full();
    let mut plot = div()
        .relative()
        .flex_none()
        .w(px(width))
        .h(px(height))
        .child(lines)
        .children(row_names(theme, lang, view));
    for star in &view.stars {
        let id = SharedString::from(format!("atlas-cstar-{}", star.n));
        plot = add_star(
            (theme, lang),
            plot,
            (id, main_point(star)),
            star,
            selected,
            cx,
            on,
        );
    }
    for (i, sub) in view.subs.iter().enumerate() {
        for (j, (star, at)) in sub.stars.iter().zip(sub_points(sub, i)).enumerate() {
            let id = SharedString::from(format!("atlas-csub-{i}-{j}"));
            plot = add_star((theme, lang), plot, (id, at), star, selected, cx, on);
        }
    }
    plot
}

/// Adds one star's label and clickable mark to the plot.
fn add_star<T: 'static>(
    (theme, lang): (&'static ThemePalette, UiLang),
    plot: Div,
    (id, at): (SharedString, (f32, f32)),
    star: &CStar,
    selected: Option<&StepRef>,
    cx: &mut Context<T>,
    on: OnAtlasAction<T>,
) -> Div {
    let on_it = selected == Some(&star.step);
    plot.child(star_label(theme, star, at)).child(star_button(
        (theme, lang),
        id,
        star,
        at,
        on_it,
        cx,
        on,
    ))
}

fn label_text(label: &str) -> String {
    cut_to_limit(label, LABEL_MAX_CHARS)
}

fn label_width(window: &Window, text: &str, size: f32, style: &TextStyle) -> Pixels {
    text.split('\n')
        .filter(|line| !line.is_empty())
        .map(|line| {
            window
                .text_system()
                .layout_line(line, px(size), &[style.to_run(line.len())], None)
                .width
        })
        .fold(px(0.0), Pixels::max)
        .ceil()
}

fn fit_label_text(
    text: String,
    number_width: Pixels,
    mut width: impl FnMut(&str) -> Pixels,
) -> String {
    let available = px(LABEL_MAX_W - 2.0 * LABEL_PAD - LABEL_TEXT_GAP) - number_width;
    if width(&text) <= available {
        return text;
    }
    let prefix = text.strip_suffix('…').unwrap_or(&text);
    for (end, _) in prefix.char_indices().rev() {
        let candidate = format!("{}…", &prefix[..end]);
        if width(&candidate) <= available {
            return candidate;
        }
    }
    String::new()
}

#[derive(gpui::IntoElement)]
struct LabelTarget {
    text: String,
    number: SharedString,
    color: u32,
}

impl LabelTarget {
    fn text_for_display(self, window: &Window) -> String {
        let mut target_style = window.text_style();
        target_style.font_family = mono_font().into();
        let mut number_style = target_style.clone();
        number_style.font_weight = FontWeight::MEDIUM;
        let number_width = label_width(window, &self.number, LABEL_NUMBER_SIZE, &number_style);
        fit_label_text(self.text, number_width, |text| {
            label_width(window, text, LABEL_TARGET_SIZE, &target_style)
        })
    }
}

impl RenderOnce for LabelTarget {
    fn render(self, window: &mut Window, _: &mut App) -> impl IntoElement {
        // GPUI 0.2.2 can reuse nowrap text shaped before flex assigns its width.
        mono_text(LABEL_TARGET_SIZE, self.color).child(self.text_for_display(window))
    }
}

/// Number and shortened target on a plate above the plotted lines.
fn star_label(theme: &ThemePalette, star: &CStar, (x, y): (f32, f32)) -> Div {
    let failed = star.kind == StarKind::Failed;
    let (number_color, target_color) = if failed {
        (theme.status_failed.fg, theme.status_failed.fg)
    } else {
        (theme.text_primary, theme.text_secondary)
    };
    let number = SharedString::from(star.n.to_string());
    div()
        .absolute()
        .left(px(label_left(x, star.radius)))
        .top(px(label_top(y, star.radius, star.above)))
        .max_w(px(LABEL_MAX_W))
        .bg(rgb(theme.bg_surface))
        .px(px(LABEL_PAD))
        .rounded(px(3.0))
        .flex()
        .gap(px(LABEL_TEXT_GAP))
        .child(
            mono_text(LABEL_NUMBER_SIZE, number_color)
                .flex_none()
                .font_weight(FontWeight::MEDIUM)
                .child(number.clone()),
        )
        .child(LabelTarget {
            text: label_text(&star.label),
            number,
            color: target_color,
        })
}

fn star_button<T: 'static>(
    (theme, lang): (&'static ThemePalette, UiLang),
    id: SharedString,
    star: &CStar,
    (x, y): (f32, f32),
    selected: bool,
    cx: &mut Context<T>,
    on: OnAtlasAction<T>,
) -> impl IntoElement {
    let step = star.step.clone();
    let side = hit_side(star.radius);
    let tooltip_id = SharedString::from(format!("{id}:tooltip"));
    let button = hit_box(
        theme,
        star.kind,
        star.radius,
        selected,
        star.edited_files > 0,
    )
    .absolute()
    .left(px(x - side / 2.0))
    .top(px(y - side / 2.0))
    .id(id)
    .tab_index(0)
    .border_hairline()
    .border_color(gpui::transparent_black())
    .cursor_pointer()
    .hover(|s| s.bg(rgb(theme.bg_surface_hover)))
    .focus(|s| theme.focus_style(s))
    .on_click(cx.listener(move |this, _, window, cx| {
        on(this, AtlasAction::SelectStep(step.clone()), window, cx);
    }));
    command_edit_tooltip(tooltip_id, theme, lang, star.edited_files, button)
}

pub(crate) fn legend(theme: &ThemePalette, lang: UiLang) -> Div {
    let note = |msg: AtlasMsg| {
        div()
            .text_size(px(11.5))
            .text_color(rgb(theme.text_secondary))
            .child(atlas_text(lang, &msg))
    };
    div()
        .flex()
        .flex_col()
        .gap(px(4.0))
        .child(legend_swatches(theme, lang))
        .child(note(AtlasMsg::LegendRows))
        .child(note(AtlasMsg::ClickStar))
}

#[cfg(test)]
mod tests {
    use gpui::{CursorStyle, Hsla, Styled, px, rgb};
    use rocky_proto::pipe::{AgentKey, Status};

    use super::{
        CONSTELLATION_MIN_W, LABEL_MAX_CHARS, constellation_segments, empty_line, empty_text,
        fit_label_text, is_live, label_text, label_top, main_point, next_button_disabled,
        plot_height, plot_width, polyline_color, row_y_at, spawn_point, star_label, step_x,
        sub_star_x, tick_steps,
    };
    use crate::atlas_model::StepRef;
    use crate::atlas_model::constellation::{CStar, CSub, ConstellationView};
    use crate::atlas_model::sky::{RowKind, StarKind};
    use crate::i18n::UiLang;
    use crate::ui::theme::ThemePalette;

    const THEME: &ThemePalette = &ThemePalette::dark();
    const PLATE_WIDTH: f32 = 104.0;

    fn key() -> AgentKey {
        AgentKey {
            session_id: "s".into(),
            agent_id: String::new(),
        }
    }

    fn cstar(n: usize, kind: StarKind) -> CStar {
        CStar {
            n,
            step: StepRef {
                key: key(),
                ms: 1_000 * n as u64,
            },
            row: RowKind::Edit,
            radius: 3.7,
            kind,
            edited_files: 0,
            label: format!("f{n}"),
            above: n % 2 == 1,
        }
    }

    fn view(kinds: &[StarKind], status: Status) -> ConstellationView {
        ConstellationView {
            key: key(),
            harness: None,
            branch: None,
            session_id: "abcdefghij".into(),
            status,
            last_event_ms: 0,
            title: None,
            start_ms: 0,
            stars: kinds
                .iter()
                .enumerate()
                .map(|(i, k)| cstar(i + 1, *k))
                .collect(),
            subs: vec![],
            failed: 0,
            prev_turn: None,
            next_turn: None,
        }
    }

    fn text_color(style: &gpui::StyleRefinement) -> Option<Hsla> {
        style.text.as_ref().and_then(|t| t.color)
    }

    #[test]
    fn step_x_uses_fixed_spacing() {
        assert_eq!(step_x(1), 80.0);
        assert_eq!(step_x(2), 136.0);
    }

    #[test]
    fn sub_star_sits_half_a_step_after_its_parent_step() {
        assert_eq!(sub_star_x(2, 1), step_x(2) + 28.0);
        assert_eq!(sub_star_x(2, 2), step_x(2) + 84.0);
    }

    #[test]
    fn sub_that_starts_before_the_first_step_aligns_with_the_first_columns() {
        assert_eq!(sub_star_x(0, 1), step_x(1));
        assert_eq!(sub_star_x(0, 2), step_x(2));
        assert_eq!(sub_star_x(3, 1), step_x(3) + 28.0);
    }

    #[test]
    fn no_spawn_link_when_the_sub_starts_before_the_first_step() {
        let with_sub = |after_n| {
            let mut v = view(&[StarKind::Plain; 4], Status::Idle);
            v.subs.push(CSub {
                key: key(),
                label: "sub".into(),
                after_n,
                stars: vec![cstar(1, StarKind::Plain)],
            });
            constellation_segments(THEME, &v, 640.0, 300.0).len()
        };
        assert_eq!(with_sub(3), with_sub(0) + 1);
    }

    #[test]
    fn rows_are_spaced_by_kind() {
        assert_eq!(row_y_at(1) - row_y_at(0), 90.0);
        assert_eq!(row_y_at(2) - row_y_at(1), 90.0);
        assert_eq!(row_y_at(3) - row_y_at(2), 60.0);
        assert_eq!(row_y_at(4) - row_y_at(3), 60.0);
        assert_eq!(plot_height(0), row_y_at(2) + 36.0);
        assert_eq!(plot_height(2), row_y_at(4) + 36.0);
    }

    #[test]
    fn plot_is_at_least_min_wide_and_fits_the_last_main_label() {
        let one = view(&[StarKind::Plain], Status::Idle);
        assert_eq!(plot_width(&one), CONSTELLATION_MIN_W);
        let mut many = view(&[StarKind::Plain; 20], Status::Idle);
        let last = many.stars.last_mut().unwrap();
        last.radius = 6.0;
        let right_edge = step_x(last.n) + last.radius + 3.0 + PLATE_WIDTH;
        assert_eq!(plot_width(&many), right_edge);
    }

    #[test]
    fn plot_fits_the_rightmost_subagent_label_past_the_last_main_step() {
        let mut v = view(&[StarKind::Plain; 2], Status::Idle);
        let mut last = cstar(3, StarKind::Plain);
        last.radius = 2.5;
        let right_edge = sub_star_x(20, 3) + last.radius + 3.0 + PLATE_WIDTH;
        v.subs.push(CSub {
            key: key(),
            label: "sub".into(),
            after_n: 20,
            stars: vec![cstar(1, StarKind::Plain), cstar(2, StarKind::Plain), last],
        });
        assert_eq!(plot_width(&v), right_edge);
    }

    #[test]
    fn spawn_link_leaves_the_parent_line_between_two_steps() {
        let v = view(&[StarKind::Plain; 3], Status::Idle);
        assert_eq!(spawn_point(&v, 0), (step_x(1), row_y_at(0)));
        assert_eq!(spawn_point(&v, 1), (step_x(1) + 28.0, row_y_at(0)));
        assert_eq!(spawn_point(&v, 9), (step_x(3), row_y_at(0)));
    }

    #[test]
    fn ticks_mark_first_failed_last_and_skip_crowded_ones() {
        let kinds = [
            StarKind::Plain,
            StarKind::Plain,
            StarKind::Failed,
            StarKind::Plain,
            StarKind::Plain,
        ];
        let ticks = tick_steps(&view(&kinds, Status::Idle));
        let times: Vec<u64> = ticks.iter().map(|t| t.1).collect();
        assert_eq!(times, vec![1_000, 3_000, 5_000]);
        let close = tick_steps(&view(&[StarKind::Plain, StarKind::Plain], Status::Idle));
        assert_eq!(close.len(), 1);
    }

    #[test]
    fn live_turn_line_is_blue_else_dim() {
        let live = view(&[StarKind::Plain, StarKind::Running], Status::Working);
        assert!(is_live(&live));
        assert_eq!(polyline_color(THEME, &live), THEME.status_running.fg);
        let done = view(&[StarKind::Plain, StarKind::Plain], Status::Working);
        assert_eq!(polyline_color(THEME, &done), THEME.text_muted);
        let idle = view(&[StarKind::Running], Status::Idle);
        assert_eq!(polyline_color(THEME, &idle), THEME.text_muted);
    }

    #[test]
    fn labels_sit_above_or_below_the_star() {
        assert!(label_top(100.0, 4.0, true) < 100.0 - 4.0);
        assert!(label_top(100.0, 4.0, false) > 100.0 + 4.0);
    }

    #[test]
    fn step_labels_end_in_an_ellipsis_when_cut() {
        let long = "C:/SharredData/project/rocky-cli/rocky/crates/rocky-desk/src/ui/flow_view.rs";
        let out = label_text(long);
        assert!(out.ends_with('\u{2026}'));
        assert_eq!(out.chars().count(), LABEL_MAX_CHARS);
        assert_eq!(label_text("cargo test"), "cargo test");
    }

    #[test]
    fn step_label_plate_bounds_wide_text_and_multi_digit_steps() {
        let mut star = cstar(101, StarKind::Plain);
        star.radius = 6.0;
        star.label = "東京駅新大阪名古屋札幌路線図".into();
        let mut next = cstar(103, StarKind::Plain);
        next.radius = 2.5;

        let mut plate = star_label(THEME, &star, main_point(&star));
        let style = plate.style();
        assert_eq!(style.max_size.width, Some(px(PLATE_WIDTH).into()));
        assert_eq!(style.padding.left, Some(px(2.0).into()));
        assert_eq!(style.padding.right, Some(px(2.0).into()));
        assert_eq!(style.background, Some(rgb(THEME.bg_surface).into()));
        let left = step_x(star.n) + star.radius + 3.0;
        let next_left = step_x(next.n) + next.radius + 3.0;
        assert_eq!(style.inset.left, Some(px(left).into()));
        assert_eq!(
            star_label(THEME, &next, main_point(&next))
                .style()
                .inset
                .left,
            Some(px(next_left).into())
        );
        assert!(left + PLATE_WIDTH < next_left);
    }

    #[test]
    fn step_label_target_fits_after_reserving_number_width() {
        let text = "abcdefghijklm";
        let width = |s: &str| px(s.chars().count() as f32 * 6.0);
        assert_eq!(fit_label_text(text.into(), px(7.0), width), text);
        let drawn = fit_label_text(text.into(), px(21.0), width);
        assert_eq!(drawn, "abcdefghijk…");
        assert!(px(21.0 + 4.0 + 4.0) + width(&drawn) <= px(PLATE_WIDTH));
    }

    #[cfg(target_os = "windows")]
    #[test]
    #[ignore = "requires a Windows desktop and native fonts"]
    fn step_label_uses_native_fallback_width() {
        use gpui::{
            AppContext, Application, Context, FontWeight, IntoElement, Render, Window,
            WindowOptions, div,
        };

        struct Probe;
        impl Render for Probe {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div()
            }
        }

        Application::new().run(|cx| {
            let options = WindowOptions {
                show: false,
                focus: false,
                ..Default::default()
            };
            cx.open_window(options, |window, cx| {
                let mut style = window.text_style();
                style.font_family = crate::ui::tooltip::mono_font().into();
                let mut number_style = style.clone();
                number_style.font_weight = FontWeight::MEDIUM;
                let system = window.text_system();
                let raw = label_text("東京駅新大阪名古屋札幌路線図");
                let before = system.layout_line(&raw, px(10.5), &[style.to_run(raw.len())], None);
                let number = system.layout_line("101", px(11.5), &[number_style.to_run(3)], None);
                let target = super::LabelTarget {
                    text: raw.clone(),
                    number: "101".into(),
                    color: THEME.text_secondary,
                };
                let drawn = target.text_for_display(window);
                let after =
                    system.layout_line(&drawn, px(10.5), &[style.to_run(drawn.len())], None);
                let budget = px(PLATE_WIDTH - 2.0 * 2.0 - 4.0) - number.width.ceil();
                eprintln!(
                    "step 101 target {raw:?} ({:?}) → {drawn:?} ({:?}), budget {budget:?}",
                    before.width, after.width
                );
                let mono = system.resolve_font(&style.font());
                assert!(before.runs.iter().any(|run| run.font_id != mono));
                assert!(before.width.ceil() > budget);
                assert!(drawn.chars().count() < raw.chars().count());
                assert!(drawn.ends_with('…'));
                assert!(after.width.ceil() <= budget);
                cx.new(|_| Probe)
            })
            .unwrap();
            cx.quit();
        });
    }

    #[test]
    fn next_turn_disabled_without_a_next_turn() {
        let mut button = next_button_disabled(THEME, UiLang::En);
        let style = button.style();
        assert_eq!(text_color(style), Some(Hsla::from(rgb(THEME.text_muted))));
        assert_eq!(style.mouse_cursor, Some(CursorStyle::Arrow));
    }

    #[test]
    fn empty_view_shows_no_agents_line() {
        assert_eq!(empty_text(UiLang::En), "No agents recorded yet.");
        let mut line = empty_line(THEME, UiLang::En);
        assert_eq!(
            text_color(line.style()),
            Some(Hsla::from(rgb(THEME.text_secondary)))
        );
    }
}
