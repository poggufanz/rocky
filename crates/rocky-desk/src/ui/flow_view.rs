//! Flow page: agents on the left, files on the right, one strand per turn
//! that read or changed a file. Strands bundle where several agents meet on
//! one file, so a busy file reads as a thick knot without any extra chrome.
//!
//! Encoding, kept to what the data says:
//! - thin grey strand: the agent read the file;
//! - heavier ink strand: the agent changed it;
//! - blue: the agent's turn is still open (the one accent, as in Now);
//! - more strands in a bundle: more turns did it (up to four drawn).

use gpui::prelude::*;
use gpui::{
    Bounds, Context, Div, FontWeight, Hsla, PathBuilder, Pixels, Point, SharedString, Window,
    canvas, div, point, px, relative, rgb,
};

use crate::atlas_model::ProjectId;
use crate::cards_model::TooltipLine;
use crate::clock::local_hhmmss;
use crate::flow_model::{EdgeKind, FlowGraph, RecordedTurn, SessionTab, SessionTabs};
use crate::i18n::{CardMsg, UiLang, card_text, workspace_text};
use crate::ui::card_detail::{SectionInset, timeline_section};
use crate::ui::cards_view::{CardAction, OnCardAction};
use crate::ui::harness::{HarnessKind, session_badge_tooltip, session_badge_with_theme};
use crate::ui::motion;
use crate::ui::settings_kit as kit;
use crate::ui::sidebar::{OnWorkspaceAction, WorkspaceAction, control, count_badge};
use crate::ui::theme::{ThemeMode, ThemePalette};
use crate::ui::tooltip::{mono_font, tooltip_view};

pub(crate) fn timeline_tabs<T: 'static>(
    theme: &'static ThemePalette,
    lang: UiLang,
    project: &ProjectId,
    tabs: &SessionTabs<'_>,
    earlier_open: bool,
    cx: &mut Context<T>,
    on: OnWorkspaceAction<T>,
) -> Div {
    let selected = tabs.selected.map(|s| s.id.as_str());
    let mut recent = div().flex().flex_wrap().items_center().gap_2();
    for session in &tabs.recent {
        recent = recent.child(session_tab(theme, lang, project, session, selected, cx, on));
    }
    if let Some(session) = tabs
        .selected
        .filter(|s| !earlier_open && tabs.earlier.contains(s))
    {
        recent = recent.child(session_tab(theme, lang, project, session, selected, cx, on));
    }
    if !tabs.earlier.is_empty() {
        recent = recent.child(
            control(theme, "flow-earlier-toggle", earlier_open)
                .child(workspace_text(lang, "Earlier", "Sebelumnya"))
                .child(count_badge(theme, theme.text_secondary, tabs.earlier.len()))
                .child(if earlier_open { "▾" } else { "▸" })
                .on_click(cx.listener(move |this, _, window, cx| {
                    on(this, WorkspaceAction::ToggleEarlier, window, cx);
                })),
        );
    }
    let mut strip = div().flex().flex_col().gap_2().child(recent);
    if earlier_open && !tabs.earlier.is_empty() {
        let mut list = div().flex().flex_wrap().gap_2().child(
            div().w_full().child(kit::note_line(
                theme,
                workspace_text(
                    lang,
                    "No steps in the last 10 min",
                    "Tidak ada langkah dalam 10 menit terakhir",
                )
                .into(),
            )),
        );
        for session in &tabs.earlier {
            list = list.child(session_tab(theme, lang, project, session, selected, cx, on));
        }
        strip = strip.child(
            div()
                .id("flow-earlier-sessions")
                .max_h(px(158.0))
                .overflow_y_scroll()
                .p_2()
                .rounded(px(8.0))
                .bg(rgb(theme.bg_sidebar))
                .child(list),
        );
    }
    strip
}

fn session_tab_button_id(session_id: &str) -> SharedString {
    SharedString::from(format!("flow-session:{session_id}"))
}

fn session_tab_tooltip_id(mode: ThemeMode, lang: UiLang, session: &SessionTab) -> SharedString {
    let kind = HarnessKind::from_id(session.harness.as_deref());
    SharedString::from(format!(
        "flow-session-tip:{}:{mode:?}:{lang:?}:{:?}:{}:{}",
        session.id,
        session.status,
        kind.display_name(),
        session.title,
    ))
}

fn session_tab_tooltip(lang: UiLang, session: &SessionTab) -> Vec<TooltipLine> {
    let kind = HarnessKind::from_id(session.harness.as_deref());
    vec![
        TooltipLine::text(&session.title),
        session_badge_tooltip(lang, &kind, session.status),
    ]
}

fn session_tab<T: 'static>(
    theme: &'static ThemePalette,
    lang: UiLang,
    project: &ProjectId,
    session: &SessionTab,
    selected: Option<&str>,
    cx: &mut Context<T>,
    on: OnWorkspaceAction<T>,
) -> impl IntoElement {
    let project = project.clone();
    let id = session.id.clone();
    let lines = session_tab_tooltip(lang, session);
    // Keep the focusable tab button's ID fixed so keyboard focus survives status
    // updates, while keying the inner full-interior tooltip wrapper by status and
    // presentation so GPUI drops any stale open tooltip on repaint.
    control(theme, session_tab_button_id(&id), selected == Some(&id))
        .max_w_full()
        .p_0()
        .child(
            div()
                .id(session_tab_tooltip_id(theme.mode(), lang, session))
                .flex()
                .items_center()
                .gap(px(6.0))
                .min_w_0()
                .max_w_full()
                .px_2()
                .py_1()
                .child(session_badge_with_theme(
                    theme,
                    &HarnessKind::from_id(session.harness.as_deref()),
                    session.status,
                    px(15.0),
                ))
                .child(
                    div()
                        .max_w(px(160.0))
                        .min_w_0()
                        .truncate()
                        .child(session.title.clone()),
                )
                .tooltip(move |window, cx| tooltip_view(theme, lines.clone(), window, cx)),
        )
        .on_click(cx.listener(move |this, _, window, cx| {
            on(
                this,
                WorkspaceAction::Session(project.clone(), id.clone()),
                window,
                cx,
            );
        }))
}

pub(crate) fn recorded_timeline_section<T: 'static>(
    theme: &'static ThemePalette,
    lang: UiLang,
    turns: &[RecordedTurn],
    cx: &mut Context<T>,
    on: OnCardAction<T>,
) -> Div {
    let mut content = div().flex().flex_col().gap_2().child(
        div()
            .text_sm()
            .font_weight(FontWeight::SEMIBOLD)
            .child(workspace_text(
                lang,
                "Recorded timeline",
                "Linimasa tercatat",
            )),
    );
    for turn in turns {
        let card_id = turn.card_id.clone();
        let mut card = div()
            .rounded(px(8.0))
            .bg(rgb(theme.bg_surface))
            .border_1()
            .border_color(rgb(theme.border_subtle))
            .p_2()
            .child(
                control(theme, format!("flow-turn:{card_id}"), false)
                    .child(
                        div()
                            .flex_none()
                            .text_color(rgb(theme.text_secondary))
                            .child(local_hhmmss(turn.started_ms)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .child(turn.title.clone()),
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        on(this, CardAction::OpenDetail(card_id.clone()), window, cx);
                    })),
            );
        if !turn.steps.is_empty() || turn.more.is_some() {
            card = card.child(timeline_section(
                theme,
                lang,
                &turn.card_id,
                None,
                &turn.steps,
                turn.more.as_deref(),
                SectionInset::Card,
            ));
        }
        content = content.child(card);
    }
    content
}

const ROW_H: f32 = 30.0;
const PAD_Y: f32 = 14.0;
const MIN_ROWS: usize = 3;
/// Share of the panel width for agent labels; strands start at its edge.
const LEFT_FRAC: f32 = 0.30;
/// Share of the panel width for file labels; strands end at its edge.
const RIGHT_FRAC: f32 = 0.36;
const SUB_INDENT: f32 = 14.0;
const NODE: f32 = 8.0;
const MAX_STRANDS: u32 = 4;

/// Which row the pointer is over, to bring its strands forward.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FlowHover {
    Lane(usize),
    File(usize),
}

/// Called when the pointer enters (`true`) or leaves (`false`) a row.
pub type OnFlowHover<T> = fn(&mut T, FlowHover, bool, &mut Context<T>);

/// Renders the Flow page. `empty_copy` explains an empty graph: the cards
/// list's own empty message when there are no cards at all.
#[allow(clippy::too_many_arguments)]
pub fn flow_section<T: 'static>(
    theme: &'static ThemePalette,
    lang: UiLang,
    graph: &FlowGraph,
    loading: bool,
    no_cards: Option<CardMsg>,
    hover: Option<FlowHover>,
    cx: &mut Context<T>,
    on_action: OnCardAction<T>,
    on_hover: OnFlowHover<T>,
) -> Div {
    let mut section = div().flex().flex_col().gap(px(10.0)).pt(px(4.0));

    if graph.lanes.is_empty() {
        let copy = if loading {
            CardMsg::Loading
        } else {
            no_cards.unwrap_or(CardMsg::FlowEmpty)
        };
        let note = div()
            .px(px(14.0))
            .py(px(18.0))
            .rounded(px(8.0))
            .bg(rgb(theme.bg_surface))
            .border_1()
            .border_color(rgb(theme.border_subtle))
            .text_size(px(12.5))
            .text_color(rgb(theme.text_secondary))
            .child(card_text(lang, &copy));
        let note = if loading {
            motion::pulse(note, SharedString::from("flow-loading")).into_any_element()
        } else {
            note.into_any_element()
        };
        return section.child(note);
    }

    section = section.child(header(theme, lang, graph.turns));
    section = section.child(panel(theme, graph, lang, hover, cx, on_action, on_hover));

    let mut more: Vec<String> = Vec::new();
    if graph.hidden_lanes > 0 {
        more.push(card_text(
            lang,
            &CardMsg::FlowMoreAgents {
                n: graph.hidden_lanes,
            },
        ));
    }
    if graph.hidden_files > 0 {
        more.push(card_text(
            lang,
            &CardMsg::FlowMoreFiles {
                n: graph.hidden_files,
            },
        ));
    }
    if !more.is_empty() {
        section = section.child(
            div()
                .px(px(2.0))
                .text_size(px(12.0))
                .text_color(rgb(theme.text_secondary))
                .child(more.join(" \u{00b7} ")),
        );
    }
    section
}

fn header(theme: &ThemePalette, lang: UiLang, turns: usize) -> Div {
    div()
        .flex()
        .flex_wrap()
        .items_center()
        .justify_between()
        .gap(px(8.0))
        .px(px(2.0))
        .child(
            div()
                .min_w_0()
                .text_size(px(12.5))
                .text_color(rgb(theme.text_secondary))
                .child(card_text(lang, &CardMsg::FlowCaption { turns })),
        )
        .child(
            div()
                .flex()
                .flex_none()
                .items_center()
                .gap(px(12.0))
                .text_size(px(12.0))
                .text_color(rgb(theme.text_secondary))
                .child(legend_item(
                    swatch_line(theme.text_muted, 1.0),
                    card_text(lang, &CardMsg::FlowLegendRead),
                ))
                .child(legend_item(
                    swatch_line(theme.text_primary, 2.0),
                    card_text(lang, &CardMsg::FlowLegendChanged),
                ))
                .child(legend_item(
                    swatch_line(theme.status_running.fg, 2.0),
                    card_text(lang, &CardMsg::FlowLegendWorking),
                )),
        )
}

fn legend_item(swatch: Div, label: String) -> Div {
    div()
        .flex()
        .items_center()
        .gap(px(5.0))
        .child(swatch)
        .child(label)
}

fn swatch_line(color: u32, thickness: f32) -> Div {
    div().w(px(16.0)).h(px(thickness)).bg(rgb(color))
}

fn rows(graph: &FlowGraph) -> usize {
    graph.lanes.len().max(graph.files.len()).max(MIN_ROWS)
}

/// Center of row `i` when `count` rows are centered among `total`.
fn row_y(i: usize, count: usize, total: usize) -> f32 {
    let offset = (total - count) as f32 * ROW_H / 2.0;
    PAD_Y + offset + i as f32 * ROW_H + ROW_H / 2.0
}

fn panel<T: 'static>(
    theme: &'static ThemePalette,
    graph: &FlowGraph,
    lang: UiLang,
    hover: Option<FlowHover>,
    cx: &mut Context<T>,
    on_action: OnCardAction<T>,
    on_hover: OnFlowHover<T>,
) -> Div {
    let total = rows(graph);
    let height = total as f32 * ROW_H + 2.0 * PAD_Y;
    let strands = strand_specs(theme, graph, hover, total);

    let mut panel = div()
        .relative()
        .w_full()
        .h(px(height))
        .bg(rgb(theme.bg_surface))
        .border_1()
        .border_color(rgb(theme.border_subtle))
        .rounded(px(8.0))
        .overflow_hidden()
        .child(
            canvas(
                move |_, _, _| (),
                move |bounds, (), window, _| paint_strands(bounds, &strands, window),
            )
            .absolute()
            .top_0()
            .left_0()
            .size_full(),
        );

    // Nodes go on after the labels so a label's hover fill never covers them.
    let mut nodes: Vec<Div> = Vec::new();
    let lane_count = graph.lanes.len();
    for (i, lane) in graph.lanes.iter().enumerate() {
        let y = row_y(i, lane_count, total);
        let lit = hover.is_none_or(|h| lane_lit(graph, h, i));
        nodes.push(node(
            theme,
            NodeSide::Left,
            y,
            if lane.working {
                theme.status_running.fg
            } else {
                theme.text_primary
            },
            true,
            lit,
        ));
        let card_id = lane.latest_card.clone();
        let indent = if lane.parent.is_some() {
            SUB_INDENT
        } else {
            0.0
        };
        let mut label = div()
            .id(SharedString::from(format!("flow-lane-{i}")))
            .tab_index(0)
            .absolute()
            .left_0()
            .top(px(y - ROW_H / 2.0))
            .w(relative(LEFT_FRAC))
            .h(px(ROW_H))
            .flex()
            .items_center()
            .gap(px(6.0))
            .pl(px(12.0 + indent))
            .pr(px(12.0))
            .border_1()
            .border_color(gpui::transparent_black())
            .cursor_pointer()
            .hover(|s| s.bg(rgb(theme.bg_surface_hover)))
            .focus(|s| s.border_color(rgb(theme.accent)))
            .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                on_hover(this, FlowHover::Lane(i), *hovered, cx);
            }))
            .on_click(cx.listener(move |this, _, window, cx| {
                on_action(this, CardAction::OpenDetail(card_id.clone()), window, cx);
            }))
            .tooltip({
                let lines = vec![TooltipLine::text(card_text(lang, &CardMsg::FlowOpenLatest))];
                move |window, cx| tooltip_view(theme, lines.clone(), window, cx)
            })
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .text_size(px(13.0))
                    .font_weight(if lane.parent.is_some() {
                        FontWeight::NORMAL
                    } else {
                        FontWeight::MEDIUM
                    })
                    .text_color(rgb(if lit {
                        theme.text_primary
                    } else {
                        theme.text_secondary
                    }))
                    .child(if lane.label.is_empty() {
                        card_text(lang, &CardMsg::MainAgent)
                    } else {
                        lane.label.clone()
                    }),
            );
        if lane.parent.is_none() && !lane.short_id.is_empty() {
            label = label.child(
                div()
                    .flex_none()
                    .font_family(mono_font())
                    .text_size(px(11.0))
                    .text_color(rgb(theme.text_secondary))
                    .child(lane.short_id.clone()),
            );
        }
        panel = panel.child(label);
    }

    let file_count = graph.files.len();
    for (i, file) in graph.files.iter().enumerate() {
        let y = row_y(i, file_count, total);
        let lit = hover.is_none_or(|h| file_lit(graph, h, i));
        let changed = file.changers > 0;
        nodes.push(node(
            theme,
            NodeSide::Right,
            y,
            if changed {
                theme.text_primary
            } else {
                theme.text_muted
            },
            changed,
            lit,
        ));
        let card_id = file.latest_card.clone();
        let mut lines = vec![TooltipLine::text(&file.full)];
        if file.changers > 0 {
            lines.push(TooltipLine::text(card_text(
                lang,
                &CardMsg::FlowChangedBy { n: file.changers },
            )));
        }
        if file.readers > 0 {
            lines.push(TooltipLine::text(card_text(
                lang,
                &CardMsg::FlowReadBy { n: file.readers },
            )));
        }
        lines.push(TooltipLine::text(card_text(lang, &CardMsg::FlowOpenLatest)));
        panel = panel.child(
            div()
                .id(SharedString::from(format!("flow-file-{i}")))
                .tab_index(0)
                .absolute()
                .right_0()
                .top(px(y - ROW_H / 2.0))
                .w(relative(RIGHT_FRAC))
                .h(px(ROW_H))
                .flex()
                .items_center()
                .pl(px(14.0))
                .pr(px(12.0))
                .border_1()
                .border_color(gpui::transparent_black())
                .cursor_pointer()
                .hover(|s| s.bg(rgb(theme.bg_surface_hover)))
                .focus(|s| s.border_color(rgb(theme.accent)))
                .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                    on_hover(this, FlowHover::File(i), *hovered, cx);
                }))
                .on_click(cx.listener(move |this, _, window, cx| {
                    on_action(this, CardAction::OpenDetail(card_id.clone()), window, cx);
                }))
                .tooltip(move |window, cx| tooltip_view(theme, lines.clone(), window, cx))
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .font_family(mono_font())
                        .text_size(px(12.0))
                        .text_color(rgb(if lit && changed {
                            theme.text_primary
                        } else {
                            theme.text_secondary
                        }))
                        .child(file.label.clone()),
                ),
        );
    }
    panel.children(nodes)
}

#[derive(Clone, Copy)]
enum NodeSide {
    Left,
    Right,
}

/// A node dot on the strand edge. Filled for agents and changed files,
/// a ring for files only read.
fn node(theme: &ThemePalette, side: NodeSide, y: f32, color: u32, filled: bool, lit: bool) -> Div {
    let color = if lit { color } else { theme.border_subtle };
    let el = div()
        .absolute()
        .top(px(y - NODE / 2.0))
        .w(px(NODE))
        .h(px(NODE))
        .rounded_full()
        .border(px(1.5))
        .border_color(rgb(color))
        .bg(rgb(if filled { color } else { theme.bg_surface }));
    match side {
        NodeSide::Left => el.left(relative(LEFT_FRAC)).ml(px(-NODE / 2.0)),
        NodeSide::Right => el.right(relative(RIGHT_FRAC)).mr(px(-NODE / 2.0)),
    }
}

fn lane_lit(graph: &FlowGraph, hover: FlowHover, lane: usize) -> bool {
    match hover {
        FlowHover::Lane(l) => l == lane || graph.lanes.get(lane).and_then(|x| x.parent) == Some(l),
        FlowHover::File(f) => graph.edges.iter().any(|e| e.file == f && e.lane == lane),
    }
}

fn file_lit(graph: &FlowGraph, hover: FlowHover, file: usize) -> bool {
    match hover {
        FlowHover::File(f) => f == file,
        FlowHover::Lane(l) => graph
            .edges
            .iter()
            .any(|e| e.file == file && lane_lit(graph, FlowHover::Lane(l), e.lane)),
    }
}

/// One curve to paint, in panel-relative units: x as a share of the width,
/// y in pixels from the top.
#[derive(Clone, Copy)]
struct StrandSpec {
    from: (f32, f32),
    to: (f32, f32),
    /// Pixel offsets of this strand inside its bundle, at each end.
    spread: (f32, f32),
    width: f32,
    color: u32,
    /// A branch bows left of the agent column instead of crossing the panel.
    branch: bool,
}

fn strand_specs(
    theme: &ThemePalette,
    graph: &FlowGraph,
    hover: Option<FlowHover>,
    total: usize,
) -> Vec<StrandSpec> {
    let lanes = graph.lanes.len();
    let files = graph.files.len();
    let left = LEFT_FRAC;
    let right = 1.0 - RIGHT_FRAC;
    let mut out = Vec::new();

    for (i, lane) in graph.lanes.iter().enumerate() {
        if let Some(parent) = lane.parent {
            let lit = hover.is_none_or(|h| lane_lit(graph, h, i));
            out.push(StrandSpec {
                from: (left, row_y(parent, lanes, total)),
                to: (left, row_y(i, lanes, total)),
                spread: (0.0, 0.0),
                width: 1.2,
                color: if lit {
                    theme.text_muted
                } else {
                    theme.border_subtle
                },
                branch: true,
            });
        }
    }

    // Faded strands first so lit ones paint on top of them.
    let mut edges: Vec<_> = graph.edges.iter().collect();
    edges.sort_by_key(|e| {
        let lit = hover.is_none_or(|h| edge_lit(graph, h, e.lane, e.file));
        (lit, e.kind == EdgeKind::Change)
    });
    for e in edges {
        let lane = &graph.lanes[e.lane];
        let lit = hover.is_none_or(|h| edge_lit(graph, h, e.lane, e.file));
        let (width, base) = match e.kind {
            EdgeKind::Read => (1.0, theme.text_muted),
            EdgeKind::Change => (1.6, theme.text_primary),
        };
        let color = match (lit, lane.working) {
            (false, _) => theme.border_subtle,
            (true, true) => theme.status_running.fg,
            (true, false) => base,
        };
        let n = e.turns.clamp(1, MAX_STRANDS);
        for k in 0..n {
            let centered = k as f32 - (n - 1) as f32 / 2.0;
            out.push(StrandSpec {
                from: (left, row_y(e.lane, lanes, total)),
                to: (right, row_y(e.file, files, total)),
                spread: (centered * 2.2, centered * 1.2),
                width,
                color,
                branch: false,
            });
        }
    }
    out
}

fn edge_lit(graph: &FlowGraph, hover: FlowHover, lane: usize, file: usize) -> bool {
    match hover {
        FlowHover::File(f) => f == file,
        FlowHover::Lane(l) => lane == l || graph.lanes.get(lane).and_then(|x| x.parent) == Some(l),
    }
}

fn paint_strands(bounds: Bounds<Pixels>, strands: &[StrandSpec], window: &mut Window) {
    let w = f32::from(bounds.size.width);
    let at = |x_frac: f32, y: f32| -> Point<Pixels> {
        point(bounds.origin.x + px(x_frac * w), bounds.origin.y + px(y))
    };
    for s in strands {
        let mut path = PathBuilder::stroke(px(s.width));
        if s.branch {
            let from = at(s.from.0, s.from.1);
            let to = at(s.to.0, s.to.1);
            let bow = px(16.0);
            path.move_to(from);
            path.cubic_bezier_to(
                to,
                point(from.x - bow, from.y + px(8.0)),
                point(to.x - bow, to.y - px(8.0)),
            );
        } else {
            let from = at(s.from.0, s.from.1 + s.spread.0);
            let to = at(s.to.0, s.to.1 + s.spread.1);
            let dx = to.x - from.x;
            // Control points pulled half the span inward give the S-curve;
            // the bundle offset shifts them a little so strands fan, not stack.
            let pull = dx * 0.5;
            path.move_to(from);
            path.cubic_bezier_to(
                to,
                point(from.x + pull + px(s.spread.0), from.y),
                point(to.x - pull + px(s.spread.1), to.y),
            );
        }
        if let Ok(path) = path.build() {
            window.paint_path(path, Hsla::from(rgb(s.color)));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(target_os = "windows")]
    #[test]
    #[ignore = "requires a Windows desktop and native fonts"]
    fn native_flow_header_keeps_caption_on_one_line() {
        use gpui::{AppContext, Application, Render, WindowOptions};
        use std::{cell::RefCell, rc::Rc};

        type Samples = Rc<RefCell<Vec<(UiLang, f32, Vec<Bounds<Pixels>>, Pixels, Pixels)>>>;
        struct Probe(Samples);

        impl Render for Probe {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                let turns = 20;
                div()
                    .flex()
                    .flex_col()
                    .children([UiLang::En, UiLang::Id].into_iter().flat_map(|lang| {
                        // 640 with sidebar (also 1020 with inspector), 480 compact, and roomy.
                        [376.0, 456.0, 720.0].map(|width| {
                            let capture = self.0.clone();
                            div().flex().flex_col().w(px(width)).child(
                                header(&ThemePalette::dark(), lang, turns).on_children_prepainted(
                                    move |bounds, window, _| {
                                        let mut style = window.text_style();
                                        style.font_size = px(12.5).into();
                                        let caption =
                                            card_text(lang, &CardMsg::FlowCaption { turns });
                                        let unwrapped = window
                                            .text_system()
                                            .layout_line(
                                                &caption,
                                                px(12.5),
                                                &[style.to_run(caption.len())],
                                                None,
                                            )
                                            .width;
                                        let row_height = style
                                            .line_height
                                            .to_pixels(px(12.5).into(), window.rem_size());
                                        capture
                                            .borrow_mut()
                                            .push((lang, width, bounds, unwrapped, row_height));
                                    },
                                ),
                            )
                        })
                    }))
            }
        }

        let samples = Samples::default();
        let capture = samples.clone();
        Application::new().run(move |cx| {
            let options = WindowOptions {
                show: false,
                focus: false,
                ..Default::default()
            };
            cx.open_window(options, |_, cx| cx.new(|_| Probe(capture)))
                .unwrap();
            cx.quit();
        });

        let samples = samples.borrow();
        for (lang, width, bounds, unwrapped, row_height) in samples.iter() {
            eprintln!(
                "{lang:?} at {width}px: caption {:?}, legend {:?}, caption needs {unwrapped:?} × {row_height:?}",
                bounds[0], bounds[1]
            );
        }
        assert!(samples.len() >= 6);
        for (_, width, bounds, unwrapped, row_height) in samples.iter() {
            let [caption, legend] = bounds.as_slice() else {
                panic!("expected caption and legend")
            };
            assert!(caption.size.width >= *unwrapped);
            assert!((caption.size.height - *row_height).abs() <= px(1.0));
            if *width <= 456.0 {
                assert!(legend.top() >= caption.bottom() + px(7.0));
            } else {
                assert!(legend.left() >= caption.right() + px(7.0));
                assert!((legend.center().y - caption.center().y).abs() <= px(1.0));
            }
        }
    }

    #[test]
    fn rows_center_the_shorter_column() {
        // Two rows centered among four start one row down.
        assert_eq!(row_y(0, 2, 4), PAD_Y + ROW_H + ROW_H / 2.0);
        assert_eq!(row_y(0, 4, 4), PAD_Y + ROW_H / 2.0);
    }

    #[test]
    fn session_tab_tooltip_preserves_title_and_names_status_in_both_languages() {
        use crate::i18n::{Msg, tr};
        use rocky_proto::pipe::Status;

        let working = SessionTab {
            id: "s1".into(),
            harness: Some("claude-code".into()),
            title: "Fix auth retry loop".into(),
            status: Status::Working,
            last_ms: 100,
            last_step_ms: Some(100),
        };
        let failed = SessionTab {
            id: "s2".into(),
            harness: None,
            title: "Check migration".into(),
            status: Status::Failed,
            last_ms: 90,
            last_step_ms: None,
        };
        for lang in [UiLang::En, UiLang::Id] {
            let lines = session_tab_tooltip(lang, &working);
            assert_eq!(
                lines,
                vec![
                    TooltipLine::text("Fix auth retry loop"),
                    TooltipLine::text(format!(
                        "Claude Code \u{00b7} {}",
                        tr(lang, &Msg::Status(Status::Working))
                    )),
                ]
            );
            let lines = session_tab_tooltip(lang, &failed);
            let expected_agent = workspace_text(lang, "Agent", "Agen");
            assert_eq!(
                lines,
                vec![
                    TooltipLine::text("Check migration"),
                    TooltipLine::text(format!(
                        "{expected_agent} \u{00b7} {}",
                        tr(lang, &Msg::Status(Status::Failed))
                    )),
                ]
            );
        }
    }

    #[test]
    fn session_tab_status_change_resets_tooltip_id_while_keeping_button_id() {
        use rocky_proto::pipe::Status;

        let working = SessionTab {
            id: "s1".into(),
            harness: Some("claude-code".into()),
            title: "Fix auth retry loop".into(),
            status: Status::Working,
            last_ms: 100,
            last_step_ms: Some(100),
        };
        let needs_you = SessionTab {
            status: Status::NeedsYou,
            ..working.clone()
        };
        let retitled = SessionTab {
            title: "Updated prompt".into(),
            ..working.clone()
        };

        // Focusable tab button identity stays constant across status/title updates.
        assert_eq!(
            session_tab_button_id(&working.id),
            session_tab_button_id(&needs_you.id)
        );
        assert_eq!(
            session_tab_button_id(&working.id),
            SharedString::from("flow-session:s1")
        );

        // Tooltip identity is stable when unchanged, and changes on status/lang/theme/title.
        let tip_working = session_tab_tooltip_id(ThemeMode::Dark, UiLang::En, &working);
        assert_eq!(
            tip_working,
            session_tab_tooltip_id(ThemeMode::Dark, UiLang::En, &working)
        );
        assert_ne!(
            tip_working,
            session_tab_tooltip_id(ThemeMode::Dark, UiLang::En, &needs_you)
        );
        assert_ne!(
            tip_working,
            session_tab_tooltip_id(ThemeMode::Light, UiLang::En, &working)
        );
        assert_ne!(
            tip_working,
            session_tab_tooltip_id(ThemeMode::Dark, UiLang::Id, &working)
        );
        assert_ne!(
            tip_working,
            session_tab_tooltip_id(ThemeMode::Dark, UiLang::En, &retitled)
        );
    }
}
