//! Timeline views, subbar controls, and the anchored legend popover.

use gpui::prelude::*;
use gpui::{
    AnyElement, ClickEvent, Context, Div, FontWeight, MouseButton, SharedString, Window, deferred,
    div, px, rgb, svg,
};
use rocky_proto::pipe::AgentKey;

use crate::atlas_model::{AtlasLayout, ProjectId, SkyWindow, StepRef};
use crate::cards_model::TooltipLine;
use crate::flow_model::{SessionTab, WorkspaceProject};
use crate::i18n::{AtlasMsg, Msg, UiLang, atlas_text, tr};
use crate::ui::settings_kit as kit;
use crate::ui::theme::ThemePalette;
use crate::ui::tooltip::{live_tooltip, mono_font};
use crate::view::short8;

pub mod constellation_view;
pub mod detail_view;
pub mod sky_labels;
pub mod sky_paint;
pub mod sky_view;
pub mod star;

/// Minimum canvas width required to fit the Timeline controls beside the subbar title and toggles.
pub const TIMELINE_CONTROLS_MIN_W: f32 = 760.0;

const ICON_BTN_SIZE: f32 = 28.0;
const ICON_SIZE: f32 = 16.0;
const PILL_MAX_W: f32 = 190.0;
const LEGEND_PANEL_W: f32 = 340.0;
const WINDOWS: [(SkyWindow, &str); 3] = [
    (SkyWindow::Min10, "10"),
    (SkyWindow::Min30, "30"),
    (SkyWindow::Hours2, "120"),
];
const LAYOUTS: [(AtlasLayout, AtlasMsg, &str); 2] = [
    (AtlasLayout::Sky, AtlasMsg::SkyChart, "1"),
    (AtlasLayout::Constellation, AtlasMsg::Constellation, "2"),
];

/// User interactions emitted by the timeline views.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AtlasAction {
    SelectProject(ProjectId),
    SetLayout(AtlasLayout),
    SetWindow(SkyWindow),
    SetLegend(bool),
    SelectStep(StepRef),
    ShowTurn(AgentKey, u64),
    StepBy(bool),
    CopyStep,
}

/// Callback invoked when a timeline control is triggered.
pub type OnAtlasAction<T> = fn(&mut T, AtlasAction, &mut Window, &mut Context<T>);
/// Callback invoked on left mouse-down on the legend button before outside-click repaint.
pub type OnLegendMouseDown<T> = fn(&mut T, bool);
/// Callback invoked on legend button activation (`was_open`, `is_mouse`).
pub type OnLegendClick<T> = fn(&mut T, bool, bool, &mut Window, &mut Context<T>);

/// Callbacks wired from the workspace view into the Timeline subbar controls.
pub(crate) struct TimelineHandlers<T> {
    pub on_atlas: OnAtlasAction<T>,
    pub on_legend_mouse_down: OnLegendMouseDown<T>,
    pub on_legend_click: OnLegendClick<T>,
}

/// Returns true when the Timeline subbar controls fit beside the title and toggles on one row.
pub fn timeline_controls_fit_subbar(available_width: f32) -> bool {
    available_width.is_finite() && available_width >= TIMELINE_CONTROLS_MIN_W
}

/// Formats the session scope pill shown in the Timeline subbar (`repo · short8`).
pub fn timeline_session_pill_text(
    lang: UiLang,
    project: &WorkspaceProject,
    selected: Option<&SessionTab>,
) -> String {
    let name = project
        .name
        .as_deref()
        .filter(|n| !n.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| tr(lang, &Msg::UnknownRepo));
    match selected.map(|s| short8(&s.id)).filter(|id| !id.is_empty()) {
        Some(id) => format!("{name} \u{00b7} {id}"),
        None => name,
    }
}

pub(crate) struct TimelineControls<'a> {
    pub lang: UiLang,
    pub session_pill: Option<&'a str>,
    pub window: SkyWindow,
    pub layout: AtlasLayout,
    pub legend_open: bool,
}

fn session_pill(theme: &ThemePalette, label: &str) -> gpui::Stateful<Div> {
    div()
        .id("timeline-session-pill")
        .flex()
        .flex_none()
        .items_center()
        .min_w_0()
        .max_w(px(PILL_MAX_W))
        .min_h(px(24.0))
        .px(px(8.0))
        .py(px(3.0))
        .rounded(px(6.0))
        .bg(rgb(theme.bg_surface))
        .border_1()
        .border_color(rgb(theme.border_subtle))
        .child(kit::one_line(
            label.to_string(),
            div()
                .font_family(mono_font())
                .text_size(px(11.5))
                .text_color(rgb(theme.text_secondary)),
        ))
}

fn subbar_segment(
    theme: &ThemePalette,
    id: SharedString,
    label: String,
    selected: bool,
    handler: impl Fn(&ClickEvent, &mut Window, &mut gpui::App) + 'static,
) -> AnyElement {
    kit::segment(theme, id, label, selected, true, handler)
        .min_w(px(24.0))
        .min_h(px(24.0))
        .px(px(8.0))
        .text_size(px(12.0))
        .flex()
        .items_center()
        .justify_center()
        .into_any_element()
}

fn window_segment<T: 'static>(
    theme: &ThemePalette,
    lang: UiLang,
    current: SkyWindow,
    cx: &mut Context<T>,
    on: OnAtlasAction<T>,
) -> gpui::Stateful<Div> {
    let options: Vec<AnyElement> = WINDOWS
        .into_iter()
        .map(|(target, key)| {
            subbar_segment(
                theme,
                SharedString::from(format!("atlas-window-{key}")),
                atlas_text(lang, &AtlasMsg::WindowShort(target)),
                current == target,
                cx.listener(move |this, _, window, cx| {
                    on(this, AtlasAction::SetWindow(target), window, cx);
                }),
            )
        })
        .collect();
    div()
        .id("timeline-window-segment")
        .flex_none()
        .child(kit::segments(theme, options))
}

fn mode_segment<T: 'static>(
    theme: &ThemePalette,
    lang: UiLang,
    current: AtlasLayout,
    cx: &mut Context<T>,
    on: OnAtlasAction<T>,
) -> gpui::Stateful<Div> {
    let options: Vec<AnyElement> = LAYOUTS
        .iter()
        .map(|(target, msg, key)| {
            let target = *target;
            subbar_segment(
                theme,
                SharedString::from(format!("atlas-layout-{key}")),
                atlas_text(lang, msg),
                current == target,
                cx.listener(move |this, _, window, cx| {
                    on(this, AtlasAction::SetLayout(target), window, cx);
                }),
            )
        })
        .collect();
    div()
        .id("timeline-mode-segment")
        .flex_none()
        .child(kit::segments(theme, options))
}

fn legend_panel_shell(theme: &ThemePalette) -> Div {
    div()
        .flex()
        .flex_col()
        .gap(px(8.0))
        .w(px(LEGEND_PANEL_W))
        .p(px(12.0))
        .rounded(px(8.0))
        .bg(rgb(theme.bg_elevated))
        .border_1()
        .border_color(rgb(theme.border_subtle))
        .shadow(vec![theme.float_shadow()])
}

fn legend_popover<T: 'static>(
    theme: &'static ThemePalette,
    lang: UiLang,
    layout: AtlasLayout,
    cx: &mut Context<T>,
    on: OnAtlasAction<T>,
) -> AnyElement {
    let body = match layout {
        AtlasLayout::Sky => sky_view::legend(theme, lang),
        AtlasLayout::Constellation => constellation_view::legend(theme, lang),
    };
    let panel = legend_panel_shell(theme)
        .id("atlas-legend-popover")
        .occlude()
        .absolute()
        .top_full()
        .right_0()
        .mt(px(6.0))
        .on_mouse_down_out(cx.listener(move |this, _, window, cx| {
            on(this, AtlasAction::SetLegend(false), window, cx);
        }))
        .child(
            div()
                .text_size(px(12.0))
                .font_weight(FontWeight::MEDIUM)
                .text_color(rgb(theme.text_primary))
                .child(atlas_text(lang, &AtlasMsg::Legend)),
        )
        .child(body);
    deferred(panel).with_priority(1).into_any_element()
}

/// Renders the `?` legend toggle button and, when open, its anchored floating panel.
pub(crate) fn timeline_legend_control<T: 'static>(
    theme: &'static ThemePalette,
    lang: UiLang,
    layout: AtlasLayout,
    legend_open: bool,
    cx: &mut Context<T>,
    handlers: TimelineHandlers<T>,
) -> gpui::Stateful<Div> {
    let TimelineHandlers {
        on_atlas: on,
        on_legend_mouse_down: on_down,
        on_legend_click: on_click,
    } = handlers;
    let icon_color = if legend_open {
        theme.text_primary
    } else {
        theme.text_secondary
    };
    let btn = div()
        .id("atlas-legend-toggle")
        .tab_index(0)
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(px(ICON_BTN_SIZE))
        .rounded(px(6.0))
        .border_1()
        .border_color(gpui::transparent_black())
        .when(legend_open, |el| el.bg(rgb(theme.bg_surface_hover)))
        .cursor_pointer()
        .hover(|s| s.bg(rgb(theme.bg_surface_hover)))
        .focus(|s| {
            s.border_color(rgb(theme.accent))
                .shadow(vec![theme.focus_ring()])
        })
        .child(
            svg()
                .path("icons/help.svg")
                .size(px(ICON_SIZE))
                .flex_shrink_0()
                .text_color(rgb(icon_color)),
        )
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, _, _, _| on_down(this, legend_open)),
        )
        .on_click(cx.listener(move |this, ev: &ClickEvent, window, cx| {
            on_click(
                this,
                legend_open,
                matches!(ev, ClickEvent::Mouse(_)),
                window,
                cx,
            );
        }));
    let tip = live_tooltip(
        SharedString::from("atlas-legend-toggle:tooltip"),
        theme,
        vec![TooltipLine::text(atlas_text(lang, &AtlasMsg::Legend))],
        btn,
    );
    let mut anchor = div()
        .id("timeline-legend-control")
        .relative()
        .flex_none()
        .child(tip);
    if legend_open {
        anchor = anchor.child(legend_popover(theme, lang, layout, cx, on));
    }
    anchor
}

fn build_timeline_controls_row<C: ParentElement + Styled>(
    container: C,
    pill: Option<impl IntoElement>,
    window: impl IntoElement,
    mode: impl IntoElement,
    legend: Option<impl IntoElement>,
    in_page: bool,
) -> C {
    let container = if in_page {
        container
            .flex()
            .flex_wrap()
            .items_center()
            .gap_2()
            .w_full()
            .max_w_full()
    } else {
        container.flex().flex_none().items_center().gap_2()
    };
    let container = match pill {
        Some(pill) => container.child(pill),
        None => container,
    };
    let container = container.child(window).child(mode);
    match legend {
        Some(legend) => container.child(legend),
        None => container,
    }
}

/// Builds the full single-row Timeline subbar controls: session pill, window, mode, and legend.
pub(crate) fn timeline_controls<T: 'static>(
    theme: &'static ThemePalette,
    spec: TimelineControls<'_>,
    cx: &mut Context<T>,
    handlers: TimelineHandlers<T>,
) -> AnyElement {
    let on = handlers.on_atlas;
    let pill = spec.session_pill.map(|label| session_pill(theme, label));
    let window = window_segment(theme, spec.lang, spec.window, cx, on);
    let mode = mode_segment(theme, spec.lang, spec.layout, cx, on);
    let legend = timeline_legend_control(
        theme,
        spec.lang,
        spec.layout,
        spec.legend_open,
        cx,
        handlers,
    );
    build_timeline_controls_row(div(), pill, window, mode, Some(legend), false).into_any_element()
}

/// Builds the narrow-width wrapping Timeline controls rendered inside the page above the chart.
pub(crate) fn timeline_page_controls<T: 'static>(
    theme: &'static ThemePalette,
    spec: TimelineControls<'_>,
    cx: &mut Context<T>,
    on: OnAtlasAction<T>,
) -> AnyElement {
    let pill = spec.session_pill.map(|label| session_pill(theme, label));
    let window = window_segment(theme, spec.lang, spec.window, cx, on);
    let mode = mode_segment(theme, spec.lang, spec.layout, cx, on);
    build_timeline_controls_row(div(), pill, window, mode, None::<Div>, true).into_any_element()
}

#[cfg(test)]
mod tests {
    use gpui::{Element, ElementId, Fill, Hsla, Stateful, StyleRefinement, Styled, rgb};
    use rocky_proto::pipe::Status;

    use super::*;
    use crate::ui::theme::ThemeMode;

    #[test]
    fn timeline_session_pill_formats_named_and_unknown_repos_in_both_languages() {
        let named = WorkspaceProject {
            id: ProjectId("/repos/rocky-cli".into()),
            name: Some("rocky-cli".into()),
            status: Status::Working,
            last_ms: 100,
            sessions: Vec::new(),
        };
        let unknown = WorkspaceProject {
            id: ProjectId(String::new()),
            name: None,
            status: Status::Idle,
            last_ms: 100,
            sessions: Vec::new(),
        };
        let session = SessionTab {
            id: "01a235ec9999".into(),
            harness: Some("claude-code".into()),
            title: "Fix tests".into(),
            status: Status::Working,
            last_ms: 100,
            last_step_ms: Some(100),
        };
        assert_eq!(
            timeline_session_pill_text(UiLang::En, &named, Some(&session)),
            "rocky-cli \u{00b7} 01a235ec"
        );
        assert_eq!(
            timeline_session_pill_text(UiLang::Id, &named, Some(&session)),
            "rocky-cli \u{00b7} 01a235ec"
        );
        assert_eq!(
            timeline_session_pill_text(UiLang::En, &named, None),
            "rocky-cli"
        );
        assert_eq!(
            timeline_session_pill_text(UiLang::En, &unknown, Some(&session)),
            format!("{} \u{00b7} 01a235ec", tr(UiLang::En, &Msg::UnknownRepo))
        );
        assert_eq!(
            timeline_session_pill_text(UiLang::Id, &unknown, Some(&session)),
            format!("{} \u{00b7} 01a235ec", tr(UiLang::Id, &Msg::UnknownRepo))
        );
    }

    #[test]
    fn timeline_controls_fit_subbar_depends_on_available_width() {
        assert!(!timeline_controls_fit_subbar(f32::NAN));
        assert!(!timeline_controls_fit_subbar(414.0));
        assert!(!timeline_controls_fit_subbar(TIMELINE_CONTROLS_MIN_W - 1.0));
        assert!(timeline_controls_fit_subbar(TIMELINE_CONTROLS_MIN_W));
        assert!(timeline_controls_fit_subbar(834.0));
    }

    #[test]
    fn legend_panel_shell_uses_solid_elevated_surface_and_float_shadow() {
        for mode in [ThemeMode::Dark, ThemeMode::Light] {
            let theme = mode.palette();
            let mut panel = legend_panel_shell(theme);
            let style = panel.style();
            assert_eq!(
                style.background,
                Some(Fill::from(Hsla::from(rgb(theme.bg_elevated))))
            );
            assert_eq!(
                style.box_shadow.as_deref(),
                Some(&[theme.float_shadow()][..])
            );
        }
    }

    #[test]
    fn timeline_controls_row_keeps_exact_control_order() {
        #[derive(Default)]
        struct RecordedRow {
            style: StyleRefinement,
            child_ids: Vec<Option<ElementId>>,
        }

        impl Styled for RecordedRow {
            fn style(&mut self) -> &mut StyleRefinement {
                &mut self.style
            }
        }

        impl ParentElement for RecordedRow {
            fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
                for mut el in elements {
                    let id = el
                        .downcast_mut::<Stateful<Div>>()
                        .and_then(|d| Element::id(d));
                    self.child_ids.push(id);
                }
            }
        }

        let in_subbar = build_timeline_controls_row(
            RecordedRow::default(),
            Some(div().id("timeline-session-pill")),
            div().id("timeline-window-segment"),
            div().id("timeline-mode-segment"),
            Some(div().id("timeline-legend-control")),
            false,
        );
        assert_eq!(
            in_subbar.child_ids,
            vec![
                Some(ElementId::Name("timeline-session-pill".into())),
                Some(ElementId::Name("timeline-window-segment".into())),
                Some(ElementId::Name("timeline-mode-segment".into())),
                Some(ElementId::Name("timeline-legend-control".into())),
            ]
        );
        assert_ne!(in_subbar.style.flex_wrap, Some(gpui::FlexWrap::Wrap));

        let in_page = build_timeline_controls_row(
            RecordedRow::default(),
            Some(div().id("timeline-session-pill")),
            div().id("timeline-window-segment"),
            div().id("timeline-mode-segment"),
            None::<Stateful<Div>>,
            true,
        );
        assert_eq!(
            in_page.child_ids,
            vec![
                Some(ElementId::Name("timeline-session-pill".into())),
                Some(ElementId::Name("timeline-window-segment".into())),
                Some(ElementId::Name("timeline-mode-segment".into())),
            ]
        );
        assert_eq!(in_page.style.flex_wrap, Some(gpui::FlexWrap::Wrap));
    }
}
