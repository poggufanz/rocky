//! Timeline views, subbar controls, and the anchored legend popover.

use std::cell::Cell;
#[cfg(test)]
use std::cell::RefCell;
use std::rc::Rc;

use gpui::prelude::*;
use gpui::{
    AnyElement, Bounds, ClickEvent, Context, Div, FontWeight, MouseButton, Pixels, SharedString,
    Stateful, Window, deferred, div, px, rgb, svg,
};
use rocky_proto::pipe::AgentKey;

use crate::atlas_model::{AtlasLayout, ProjectId, SkyWindow, StepRef};
use crate::cards_model::TooltipLine;
use crate::flow_model::{SessionTab, WorkspaceProject};
use crate::i18n::{AtlasMsg, Msg, UiLang, atlas_text, tr};
use crate::ui::motion;
use crate::ui::settings_kit as kit;
use crate::ui::sidebar::SidebarNavigation;
use crate::ui::theme::{HairlineExt, ThemePalette};
use crate::ui::tooltip::{
    TooltipPlacement, TooltipTone, mono_font, rocky_tooltip, with_rocky_tooltip,
};
use crate::ui::url_label::{format_repo_display, repo_tooltip_spec};
use crate::view::short8;

pub mod constellation_view;
pub mod detail_view;
pub mod sky_labels;
pub mod sky_paint;
pub mod sky_view;
pub mod star;

/// Reuses the sidebar's focus-and-bounds reveal tracker for narrow-width Timeline controls.
pub(crate) type TimelineNavigation = SidebarNavigation;

/// Minimum canvas width required to fit the Timeline controls beside the subbar title and toggles.
pub const TIMELINE_CONTROLS_MIN_W: f32 = 760.0;

pub const LEGEND_GAP: f32 = 6.0;
pub const LEGEND_EDGE_MARGIN: f32 = 8.0;
pub const LEGEND_PREFERRED_H: f32 = 260.0;
pub(crate) const LEGEND_BTN_SIZE: f32 = 28.0;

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

/// Vertical placement and height cap keeping the legend popover inside the window.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LegendPopoverLayout {
    pub open_upward: bool,
    pub max_height: f32,
}

/// Fits the anchored legend popover inside `[bounds_top, bounds_bottom]`:
/// opens upward when there is more room above the `?` button and less than
/// [`LEGEND_PREFERRED_H`] below, and caps height to the chosen side's available space.
pub fn legend_popover_layout(
    bounds_top: f32,
    bounds_bottom: f32,
    anchor_top: f32,
    anchor_bottom: f32,
) -> LegendPopoverLayout {
    let space_below = (bounds_bottom - anchor_bottom - LEGEND_GAP - LEGEND_EDGE_MARGIN).max(0.0);
    let space_above = (anchor_top - bounds_top - LEGEND_GAP - LEGEND_EDGE_MARGIN).max(0.0);
    let open_upward = space_below < LEGEND_PREFERRED_H && space_above > space_below;
    let max_height = if open_upward {
        space_above
    } else {
        space_below
    };
    LegendPopoverLayout {
        open_upward,
        max_height,
    }
}

/// Uses the measured `?` anchor vertical span when it lies within `[bounds_top, bounds_bottom]`,
/// otherwise falls back to the layout-estimated span.
pub(crate) fn resolve_legend_anchor_vertical(
    bounds_top: f32,
    bounds_bottom: f32,
    fallback_top: f32,
    fallback_bottom: f32,
    measured: Option<Bounds<Pixels>>,
) -> (f32, f32) {
    if let Some(b) = measured {
        let top = f32::from(b.top());
        let bottom = f32::from(b.bottom());
        if bottom > top && top >= bounds_top && bottom <= bounds_bottom {
            return (top, bottom);
        }
    }
    (fallback_top, fallback_bottom)
}

pub(crate) type SharedMouseDownHandler =
    Rc<dyn Fn(&gpui::MouseDownEvent, &mut Window, &mut gpui::App)>;
pub(crate) type SharedClickHandler = Rc<dyn Fn(&ClickEvent, &mut Window, &mut gpui::App)>;

/// Captures the exact closures bound to the rendered `?` toggle and legend popover in tests.
#[cfg(test)]
#[derive(Default, Clone)]
pub(crate) struct LegendTestHooks {
    pub toggle_mouse_down: Rc<RefCell<Option<SharedMouseDownHandler>>>,
    pub toggle_click: Rc<RefCell<Option<SharedClickHandler>>>,
    pub popover_mouse_down_out: Rc<RefCell<Option<SharedMouseDownHandler>>>,
    pub popover_rendered: Rc<Cell<bool>>,
    pub popover_layout: Rc<Cell<Option<LegendPopoverLayout>>>,
}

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
    let locator = project.locator.as_deref().or(Some(project.id.0.as_str()));
    let name = format_repo_display(project.name.as_deref(), locator, false)
        .map(|d| d.label)
        .unwrap_or_else(|| tr(lang, &Msg::UnknownRepo));
    match selected.map(|s| short8(&s.id)).filter(|id| !id.is_empty()) {
        Some(id) => format!("{name} \u{00b7} {id}"),
        None => name,
    }
}

pub(crate) struct LegendControlSpec {
    pub lang: UiLang,
    pub layout: AtlasLayout,
    pub legend_open: bool,
    pub show_popover: bool,
    pub popover_layout: LegendPopoverLayout,
    pub anchor_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    #[cfg(test)]
    pub test_hooks: Option<LegendTestHooks>,
}

pub(crate) struct TimelineControls<'a> {
    pub lang: UiLang,
    pub session_pill: Option<&'a str>,
    pub session_pill_tooltip: Option<&'a str>,
    pub window: SkyWindow,
    pub layout: AtlasLayout,
    pub legend: LegendControlSpec,
}

fn session_pill(
    theme: &'static ThemePalette,
    lang: UiLang,
    label: &str,
    tooltip_target: Option<&str>,
) -> AnyElement {
    let pill = div()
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
        .border_hairline()
        .border_color(theme.border_subtle)
        .child(kit::one_line(
            label.to_string(),
            div()
                .font_family(mono_font())
                .text_size(px(11.5))
                .text_color(rgb(theme.text_secondary)),
        ));
    if let Some(target) = tooltip_target.filter(|t| !t.trim().is_empty()) {
        with_rocky_tooltip(
            "timeline-session-pill:tooltip",
            TooltipPlacement::Bottom,
            theme,
            repo_tooltip_spec(label, Some(target), TooltipTone::Neutral, lang),
            pill,
        )
    } else {
        pill.into_any_element()
    }
}

fn subbar_segment(
    theme: &ThemePalette,
    id: SharedString,
    label: String,
    selected: bool,
    handler: impl Fn(&ClickEvent, &mut Window, &mut gpui::App) + 'static,
) -> Stateful<Div> {
    kit::segment(theme, id, label, selected, true, handler)
        .min_w(px(24.0))
        .min_h(px(24.0))
        .px(px(8.0))
        .text_size(px(12.0))
        .flex()
        .items_center()
        .justify_center()
}

fn window_segment<T: 'static>(
    theme: &ThemePalette,
    lang: UiLang,
    current: SkyWindow,
    mut nav: Option<(&mut TimelineNavigation, &mut Window)>,
    cx: &mut Context<T>,
    on: OnAtlasAction<T>,
) -> Stateful<Div> {
    let options: Vec<AnyElement> = WINDOWS
        .into_iter()
        .map(|(target, key)| {
            let id = SharedString::from(format!("atlas-window-{key}"));
            let seg = subbar_segment(
                theme,
                id.clone(),
                atlas_text(lang, &AtlasMsg::WindowShort(target)),
                current == target,
                cx.listener(move |this, _, window, cx| {
                    on(this, AtlasAction::SetWindow(target), window, cx);
                }),
            );
            if let Some((nav, window)) = nav.as_mut() {
                let (index, focus) = nav.register_keyed(
                    SharedString::from(format!("timeline-focus:{id}")),
                    window,
                    cx,
                );
                nav.capture_item(index, false, seg.track_focus(&focus))
                    .into_any_element()
            } else {
                seg.into_any_element()
            }
        })
        .collect();
    div()
        .id("timeline-window-segment")
        .flex_none()
        .child(kit::segments(theme, options))
}

fn mode_segment<T: 'static>(
    theme: &'static ThemePalette,
    lang: UiLang,
    current: AtlasLayout,
    mut nav: Option<(&mut TimelineNavigation, &mut Window)>,
    cx: &mut Context<T>,
    on: OnAtlasAction<T>,
) -> Stateful<Div> {
    let options: Vec<AnyElement> = LAYOUTS
        .iter()
        .map(|(target, msg, key)| {
            let target = *target;
            let id = SharedString::from(format!("atlas-layout-{key}"));
            let seg = subbar_segment(
                theme,
                id.clone(),
                atlas_text(lang, msg),
                current == target,
                cx.listener(move |this, _, window, cx| {
                    on(this, AtlasAction::SetLayout(target), window, cx);
                }),
            );
            let tooltip_key = SharedString::from(format!("{id}:tooltip"));
            let tooltip_lines = vec![TooltipLine::text(atlas_text(
                lang,
                &AtlasMsg::LayoutShortcut(target),
            ))];
            if let Some((nav, window)) = nav.as_mut() {
                let (index, focus) = nav.register_keyed(
                    SharedString::from(format!("timeline-focus:{id}")),
                    window,
                    cx,
                );
                let tip = rocky_tooltip(
                    tooltip_key,
                    TooltipPlacement::Bottom,
                    theme,
                    tooltip_lines,
                    seg.track_focus(&focus),
                );
                nav.capture_item(index, false, tip).into_any_element()
            } else {
                rocky_tooltip(
                    tooltip_key,
                    TooltipPlacement::Bottom,
                    theme,
                    tooltip_lines,
                    seg,
                )
            }
        })
        .collect();
    div()
        .id("timeline-mode-segment")
        .flex_none()
        .child(kit::segments(theme, options))
}

fn legend_panel_shell(theme: &ThemePalette, layout: LegendPopoverLayout) -> Stateful<Div> {
    let panel = div()
        .id("atlas-legend-popover")
        .occlude()
        .absolute()
        .right_0()
        .flex()
        .flex_col()
        .gap(px(8.0))
        .w(px(LEGEND_PANEL_W))
        .max_h(px(layout.max_height))
        .overflow_y_scroll()
        .p(px(12.0))
        .rounded(px(8.0))
        .bg(rgb(theme.bg_elevated))
        .border_hairline()
        .border_color(theme.border_subtle)
        .shadow(vec![theme.float_shadow()]);
    if layout.open_upward {
        panel.bottom_full().mb(px(LEGEND_GAP))
    } else {
        panel.top_full().mt(px(LEGEND_GAP))
    }
}

fn legend_popover<T: 'static>(
    theme: &'static ThemePalette,
    spec: &LegendControlSpec,
    cx: &mut Context<T>,
    on: OnAtlasAction<T>,
) -> AnyElement {
    let body = match spec.layout {
        AtlasLayout::Sky => sky_view::legend(theme, spec.lang),
        AtlasLayout::Constellation => constellation_view::legend(theme, spec.lang),
    };
    let on_out: SharedMouseDownHandler = Rc::new(cx.listener(move |this, _, window, cx| {
        on(this, AtlasAction::SetLegend(false), window, cx);
    }));
    #[cfg(test)]
    if let Some(hooks) = spec.test_hooks.as_ref() {
        *hooks.popover_mouse_down_out.borrow_mut() = Some(Rc::clone(&on_out));
        hooks.popover_rendered.set(true);
        hooks.popover_layout.set(Some(spec.popover_layout));
    }
    let panel = legend_panel_shell(theme, spec.popover_layout)
        .on_mouse_down_out(move |ev, window, cx| on_out(ev, window, cx))
        .child(
            div()
                .text_size(px(12.0))
                .font_weight(FontWeight::MEDIUM)
                .text_color(rgb(theme.text_primary))
                .child(atlas_text(spec.lang, &AtlasMsg::Legend)),
        )
        .child(body);
    let animated = motion::popover_enter(panel, SharedString::from("atlas-legend-popover-enter"));
    deferred(animated).with_priority(1).into_any_element()
}

/// Renders the `?` legend toggle button and, when open and not occluded by a modal, its floating panel.
pub(crate) fn timeline_legend_control<T: 'static>(
    theme: &'static ThemePalette,
    spec: LegendControlSpec,
    cx: &mut Context<T>,
    handlers: TimelineHandlers<T>,
) -> Stateful<Div> {
    let TimelineHandlers {
        on_atlas: on,
        on_legend_mouse_down: on_down,
        on_legend_click: on_click,
    } = handlers;
    let legend_open = spec.legend_open;
    let icon_color = if legend_open {
        theme.text_primary
    } else {
        theme.text_secondary
    };
    let mouse_down: SharedMouseDownHandler =
        Rc::new(cx.listener(move |this, _, _, _| on_down(this, legend_open)));
    let click: SharedClickHandler =
        Rc::new(cx.listener(move |this, ev: &ClickEvent, window, cx| {
            on_click(
                this,
                legend_open,
                matches!(ev, ClickEvent::Mouse(_)),
                window,
                cx,
            );
        }));
    #[cfg(test)]
    if let Some(hooks) = spec.test_hooks.as_ref() {
        *hooks.toggle_mouse_down.borrow_mut() = Some(Rc::clone(&mouse_down));
        *hooks.toggle_click.borrow_mut() = Some(Rc::clone(&click));
        *hooks.popover_mouse_down_out.borrow_mut() = None;
        hooks.popover_rendered.set(false);
        hooks.popover_layout.set(None);
    }
    let btn = div()
        .id("atlas-legend-toggle")
        .tab_index(0)
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(px(LEGEND_BTN_SIZE))
        .rounded(px(6.0))
        .border_hairline()
        .border_color(gpui::transparent_black())
        .when(legend_open, |el| el.bg(rgb(theme.bg_surface_hover)))
        .cursor_pointer()
        .hover(|s| s.bg(rgb(theme.bg_surface_hover)))
        .focus(|s| theme.focus_style(s))
        .child(
            svg()
                .path("icons/help.svg")
                .size(px(ICON_SIZE))
                .flex_shrink_0()
                .text_color(rgb(icon_color)),
        )
        .on_mouse_down(MouseButton::Left, move |ev, window, cx| {
            mouse_down(ev, window, cx);
        })
        .on_click(move |ev, window, cx| click(ev, window, cx));
    let anchor_bounds = Rc::clone(&spec.anchor_bounds);
    let button_el: AnyElement = if spec.legend_open {
        btn.into_any_element()
    } else {
        rocky_tooltip(
            SharedString::from("atlas-legend-toggle:tooltip"),
            TooltipPlacement::Bottom,
            theme,
            vec![TooltipLine::text(atlas_text(spec.lang, &AtlasMsg::Legend))],
            btn,
        )
    };
    let measured_button = div()
        .flex_none()
        .on_children_prepainted(move |children, window, _| {
            if let Some(bounds) = children.into_iter().next()
                && anchor_bounds.get() != Some(bounds)
            {
                anchor_bounds.set(Some(bounds));
                // `refresh()` is ignored while drawing; schedule the redraw for the next frame.
                // The equality guard stops further requests once the bounds settle.
                window.on_next_frame(|window, _| window.refresh());
            }
        })
        .child(button_el);
    let mut anchor = div()
        .id("timeline-legend-control")
        .relative()
        .flex_none()
        .child(measured_button);
    if spec.show_popover {
        anchor = anchor.child(legend_popover(theme, &spec, cx, on));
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
    let pill = spec
        .session_pill
        .map(|label| session_pill(theme, spec.lang, label, spec.session_pill_tooltip));
    let window = window_segment(theme, spec.lang, spec.window, None, cx, on);
    let mode = mode_segment(theme, spec.lang, spec.layout, None, cx, on);
    let legend = timeline_legend_control(theme, spec.legend, cx, handlers);
    build_timeline_controls_row(div(), pill, window, mode, Some(legend), false).into_any_element()
}

/// Builds the narrow-width wrapping Timeline controls rendered inside the scrollable page,
/// tracking each segment's focus handle and unscrolled bounds for Tab/Shift+Tab reveal.
#[allow(clippy::too_many_arguments)]
pub(crate) fn timeline_page_controls<T: 'static>(
    theme: &'static ThemePalette,
    lang: UiLang,
    session_pill_text: Option<&str>,
    session_pill_tooltip: Option<&str>,
    current_window: SkyWindow,
    current_layout: AtlasLayout,
    window: &mut Window,
    cx: &mut Context<T>,
    on: OnAtlasAction<T>,
) -> (AnyElement, TimelineNavigation) {
    let mut nav = TimelineNavigation::default();
    let pill =
        session_pill_text.map(|label| session_pill(theme, lang, label, session_pill_tooltip));
    let win = window_segment(
        theme,
        lang,
        current_window,
        Some((&mut nav, window)),
        cx,
        on,
    );
    let mode = mode_segment(
        theme,
        lang,
        current_layout,
        Some((&mut nav, window)),
        cx,
        on,
    );
    let el =
        build_timeline_controls_row(div(), pill, win, mode, None::<Div>, true).into_any_element();
    (el, nav)
}

#[cfg(test)]
mod tests {
    use gpui::{
        Element, ElementId, Fill, Hsla, Length, Overflow, Stateful, StyleRefinement, Styled, rgb,
    };
    use rocky_proto::pipe::Status;

    use super::*;
    use crate::ui::theme::ThemeMode;

    #[test]
    fn timeline_session_pill_formats_named_and_unknown_repos_in_both_languages() {
        let named = WorkspaceProject {
            id: ProjectId("/repos/rocky-cli".into()),
            name: Some("rocky-cli".into()),
            locator: Some("/repos/rocky-cli".into()),
            status: Status::Working,
            last_ms: 100,
            sessions: Vec::new(),
        };
        let unknown = WorkspaceProject {
            id: ProjectId(String::new()),
            name: None,
            locator: None,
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
    fn legend_popover_layout_flips_upward_and_caps_height_at_480x420_with_stacked_sidebar() {
        // Inner shell at 480x420: top = 45 px (title bar 44 + border 1), bottom = 409 px (420 - 10 - 1).
        let bounds_top = 45.0;
        let bounds_bottom = 409.0;

        // Populated stacked Timeline sidebar at its cap (~191.7 px): `?` sits at [246.7, 274.7].
        let anchor_top = 246.7;
        let anchor_bottom = anchor_top + LEGEND_BTN_SIZE;
        let stacked = legend_popover_layout(bounds_top, bounds_bottom, anchor_top, anchor_bottom);
        assert!(
            stacked.open_upward,
            "legend must flip upward when more room exists above at 480x420"
        );
        assert!(
            anchor_top - LEGEND_GAP - stacked.max_height >= bounds_top + LEGEND_EDGE_MARGIN - 0.01,
            "upward legend must stay inside inner shell top"
        );
        assert!(stacked.max_height > 150.0 && stacked.max_height < 200.0);

        // Collapsed stacked sidebar (~68 px): more room below than above -> opens downward and caps height.
        let collapsed_top = bounds_top + 68.0 + 10.0;
        let collapsed_bottom = collapsed_top + LEGEND_BTN_SIZE;
        let collapsed =
            legend_popover_layout(bounds_top, bounds_bottom, collapsed_top, collapsed_bottom);
        assert!(!collapsed.open_upward);
        assert!(
            collapsed_bottom + LEGEND_GAP + collapsed.max_height
                <= bounds_bottom - LEGEND_EDGE_MARGIN + 0.01
        );

        // Standard 1120x720 window with docked sidebar: plenty of room below -> opens downward.
        let wide = legend_popover_layout(45.0, 709.0, 55.0, 83.0);
        assert!(!wide.open_upward);
        assert!(wide.max_height >= 600.0);
    }

    #[test]
    fn legend_panel_shell_uses_solid_elevated_surface_float_shadow_scroll_and_direction() {
        let down = LegendPopoverLayout {
            open_upward: false,
            max_height: 220.0,
        };
        let up = LegendPopoverLayout {
            open_upward: true,
            max_height: 185.0,
        };
        for mode in [ThemeMode::Dark, ThemeMode::Light] {
            let theme = mode.palette();
            let mut panel = legend_panel_shell(theme, down);
            let style = panel.style();
            assert_eq!(
                style.background,
                Some(Fill::from(Hsla::from(rgb(theme.bg_elevated))))
            );
            assert_eq!(
                style.box_shadow.as_deref(),
                Some(&[theme.float_shadow()][..])
            );
            assert_eq!(style.overflow.y, Some(Overflow::Scroll));
            assert_eq!(style.max_size.height, Some(Length::from(px(220.0))));
            assert!(style.inset.top.is_some());
            assert!(style.inset.bottom.is_none());

            let mut flipped = legend_panel_shell(theme, up);
            let up_style = flipped.style();
            assert_eq!(up_style.overflow.y, Some(Overflow::Scroll));
            assert_eq!(up_style.max_size.height, Some(Length::from(px(185.0))));
            assert!(up_style.inset.bottom.is_some());
            assert!(up_style.inset.top.is_none());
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
