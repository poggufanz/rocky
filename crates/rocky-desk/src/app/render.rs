//! Window composition for the workspace and its overlays.

use std::rc::Rc;

use gpui::prelude::*;
use gpui::{
    AnyElement, BorderStyle, Bounds, ContentMask, Context, Corners, CursorStyle, Decorations, Div,
    Edges, Entity, FontWeight, HitboxBehavior, Hsla, IntoElement, KeyDownEvent, MouseButton,
    Pixels, Render, SharedString, Stateful, Tiling, Window, WindowControls, canvas, deferred, div,
    point, px, quad, rgb, size,
};

use super::subviews::{
    ActivityFeedKey, DeskSubviews, InspectorKey, PulseBarKey, RailKey, SidebarKey, SubbarKey,
    TitleBarKey, cached_style_activity_feed, cached_style_inspector, cached_style_pulse_bar,
    cached_style_rail, cached_style_sidebar_docked, cached_style_subbar, cached_style_title_bar,
    cached_view,
};
use super::{DeskView, now_ms};
use crate::card_detail_model::{DetailState, DiffState};
use crate::cards_model::{ActivityGroups, ActivityId, InspectorPlacement, harness_for};
use crate::cards_nav::{CardAction, WorkspaceKeyAction, WorkspaceKeyState, map_workspace_key};
use crate::clock;
use crate::flow_model::session_tabs;
use crate::i18n::{
    CardMsg, InboxMsg, KnowledgeMsg, Msg, SetupMsg, UiLang, card_text, inbox_text, knowledge_text,
    tr, workspace_text,
};
use crate::now_model::LiveDetail;
use crate::onboarding_view::{OnboardingMode, autostart_banner_hidden, show_upgrade_banner};
use crate::settings_view::{View, show_autostart_banner};
use crate::setup_lines::setup_status_summary;
use crate::setup_settings::{repo_banner_digest, unassigned_connection_notices};
use crate::theme_pref::ThemePreference;
#[cfg(test)]
use crate::ui::atlas::LegendTestHooks;
use crate::ui::atlas::{
    AtlasAction, LEGEND_BTN_SIZE, LegendControlSpec, LegendPopoverLayout, TimelineControls,
    TimelineHandlers, TimelineNavigation, legend_popover_layout, resolve_legend_anchor_vertical,
    timeline_controls, timeline_controls_fit_subbar, timeline_legend_control,
    timeline_page_controls, timeline_session_pill_text,
};
use crate::ui::block_diff::block_diff_view;
use crate::ui::card_detail::card_detail_view;
use crate::ui::cards_view::{ActivityNavigation, OnCardAction};
use crate::ui::harness_modal::HarnessModal;
use crate::ui::inbox_dock::{OnInboxAction, inbox_dock, risky_inspector_banner, triage_inspector};
use crate::ui::inspector::{
    INSPECTOR_SLOT_WIDTH, Selection, inspector, inspector_column_with_hint, inspector_hint,
    live_body,
};
use crate::ui::knowledge_view::{
    knowledge_canvas, knowledge_controls, knowledge_controls_fit_subbar, knowledge_inspector_body,
    knowledge_inspector_empty_hint, knowledge_sidebar,
};
use crate::ui::modal::{card_modal, modal_title};
use crate::ui::motion;
use crate::ui::notices::setup_diagnostics;
use crate::ui::onboarding::{OnboardingChrome, OnboardingNavigation, onboarding_screen};
use crate::ui::pulse_bar::PULSE_BAR_H;
use crate::ui::rail::{RAIL_W, connections_badge, help_popover};
use crate::ui::settings_kit as kit;
use crate::ui::setup_settings::removed_screen;
use crate::ui::sidebar::{
    SIDEBAR_WIDTH, STACKED_SIDEBAR_MAX_H, SidebarNavigation, SidebarPlacement,
    VirtualEarlierKeyOutcome, WorkspaceAction, sidebar_placement, timeline_project_for_scope,
};
use crate::ui::subbar::{SUBBAR_H, activity_controls_fit_subbar, subbar, subbar_title};
use crate::ui::theme::{HairlineExt, ThemePalette, enter_frame_chrome, hairline};
use crate::ui::title_bar::{
    CLIENT_CORNER_RADIUS, CLIENT_SHADOW_SIZE, CaptionMode, TITLE_BAR_H, Tab, caption_mode,
    client_content_size, client_resize_cursor, client_resize_edge, show_title_bar,
};
use crate::ui::tooltip::{
    TooltipOverlayView, back_button, dismiss_tooltip, tooltip_surface_contains,
};

pub(super) const PAGE_PADDING: f32 = 12.0;
const PULSE_BAR_GAP: f32 = 4.0;
const SHELL_INSET: f32 = 10.0;
const SHELL_BORDER: f32 = 1.0;
const SHELL_RADIUS: f32 = 10.0;
const SHELL_CHROME_W: f32 = RAIL_W + SHELL_INSET + 2.0 * SHELL_BORDER;
pub(super) const MAX_CENTER_WIDTH: f32 = 1200.0;
/// Line box of 12 px control text under GPUI's default line height (phi, 1.618).
const CONTROL_LINE_H: f32 = 12.0 * 1.618;
/// Search box: its `min_h(26)` is outgrown by the line box plus 3 px vertical padding
/// and a 1 px border on each side (cards_view.rs `search_box`).
const SEARCH_CONTROL_H: f32 = CONTROL_LINE_H + 2.0 * 3.0 + 2.0;
/// Filter pill: its `min_h(24)` is outgrown by the line box plus `py_1` (4 px) and a
/// 1 px border on each side (sidebar.rs `control`).
const PILL_CONTROL_H: f32 = CONTROL_LINE_H + 2.0 * 4.0 + 2.0;
/// Worst-case height of the in-feed Activity controls at the 480 px minimum width:
/// 12 px top padding, the search box, 8 px gap, then two wrapped pill rows with a
/// 4 px row gap (long Indonesian labels with four-digit counts), about 110.3 px.
pub(super) const IN_FEED_CONTROLS_MAX_H: f32 =
    12.0 + SEARCH_CONTROL_H + 8.0 + PILL_CONTROL_H + 4.0 + PILL_CONTROL_H;
/// Minimum vertical space reserved for the scrollable feed when the compact stacked
/// sidebar is open: room for every in-feed control at offset zero, so Tab onto any
/// filter pill never lands on a clipped control, plus a sliver of the first row.
pub(super) const MIN_FEED_H: f32 = IN_FEED_CONTROLS_MAX_H + 14.0;
// Every in-feed control fits the reserved viewport at offset zero.
const _: () = assert!(IN_FEED_CONTROLS_MAX_H <= MIN_FEED_H);

pub(super) fn workspace_canvas_width(width: f32, compact: bool, side_inspector: bool) -> f32 {
    (width
        - SHELL_CHROME_W
        - if compact { 0.0 } else { SIDEBAR_WIDTH }
        - if side_inspector {
            INSPECTOR_SLOT_WIDTH
        } else {
            0.0
        })
    .max(0.0)
}

pub(super) fn workspace_content_width(width: f32, compact: bool, side_inspector: bool) -> f32 {
    (workspace_canvas_width(width, compact, side_inspector) - 2.0 * PAGE_PADDING)
        .clamp(0.0, MAX_CENTER_WIDTH)
}

/// Fixed vertical chrome outside the stacked sidebar and the scrollable feed.
pub(super) fn workspace_vertical_chrome(has_pulse: bool) -> f32 {
    TITLE_BAR_H
        + SHELL_INSET
        + 2.0 * SHELL_BORDER
        + SUBBAR_H
        + if has_pulse {
            PULSE_BAR_H + PULSE_BAR_GAP
        } else {
            0.0
        }
}

/// Maximum height for the compact stacked sidebar so the feed keeps at least `MIN_FEED_H`.
///
/// Keeps `STACKED_SIDEBAR_MAX_H` (260 px) whenever the window has room, and shrinks
/// on short windows so the stacked list scrolls inside its cap instead of squeezing out the feed.
pub(super) fn stacked_sidebar_max_height(window_height: f32, has_pulse: bool) -> f32 {
    let available = window_height - workspace_vertical_chrome(has_pulse) - MIN_FEED_H;
    available.clamp(0.0, STACKED_SIDEBAR_MAX_H)
}

#[cfg(test)]
pub(super) fn activity_feed_min_height(window_height: f32, stacked_sidebar: bool) -> f32 {
    let sidebar = if stacked_sidebar {
        stacked_sidebar_max_height(window_height, true)
    } else {
        0.0
    };
    window_height - workspace_vertical_chrome(true) - sidebar
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum TabStep {
    Modal,
    Workspace,
}

#[derive(Default)]
pub(super) struct WorkspaceNav {
    pub(super) activity: Option<ActivityNavigation>,
    pub(super) sidebar: Option<SidebarNavigation>,
    pub(super) timeline: Option<TimelineNavigation>,
    pub(super) onboarding: Option<OnboardingNavigation>,
}

struct ShellFrameGeometry {
    radius: f32,
    cutout_bounds: [Bounds<Pixels>; 4],
    cutout_radius: f32,
    cutout_border: f32,
    corner_masks: [Bounds<Pixels>; 4],
    /// 2r x 2r ring quads, one per corner, painted under `corner_masks`.
    border_corners: [Bounds<Pixels>; 4],
    /// r-thick straight strips between the corner squares: top, right, bottom, left.
    border_edges: [Bounds<Pixels>; 4],
}

fn shell_frame_geometry(bounds: Bounds<Pixels>, radius: f32) -> Option<ShellFrameGeometry> {
    let w = f32::from(bounds.size.width);
    let h = f32::from(bounds.size.height);
    if !w.is_finite() || !h.is_finite() || w <= 0.0 || h <= 0.0 {
        return None;
    }
    let r = radius.min(w / 2.0).min(h / 2.0).max(0.0);
    if r <= 0.0 {
        return None;
    }
    let pad = r;
    let cutout_radius = r + pad;
    // One circle per corner, centered on that corner's arc center. Within its
    // r x r mask it matches a shell-sized rounded rect, but its quad stays
    // 4r x 4r however large the shell grows, so the fragment cost is constant.
    let (x0, y0) = (bounds.origin.x + px(r), bounds.origin.y + px(r));
    let (x1, y1) = (
        bounds.bottom_right().x - px(r),
        bounds.bottom_right().y - px(r),
    );
    let circle = |cx: Pixels, cy: Pixels| {
        Bounds::new(
            point(cx - px(cutout_radius), cy - px(cutout_radius)),
            size(px(2.0 * cutout_radius), px(2.0 * cutout_radius)),
        )
    };
    let cutout_bounds = [
        circle(x0, y0),
        circle(x1, y0),
        circle(x0, y1),
        circle(x1, y1),
    ];
    // Inner arc at `r - 0.5` stays transparent inside the 1 px border (`r - 1.0`)
    // and paints opaque `bg_shell` outside the border's outer arc (`r`).
    let cutout_border = pad + SHELL_BORDER * 0.5;
    let corner_size = size(px(r), px(r));
    let corner_masks = [
        Bounds::new(bounds.origin, corner_size),
        Bounds::new(
            point(bounds.top_right().x - px(r), bounds.origin.y),
            corner_size,
        ),
        Bounds::new(
            point(bounds.origin.x, bounds.bottom_left().y - px(r)),
            corner_size,
        ),
        Bounds::new(
            point(
                bounds.bottom_right().x - px(r),
                bounds.bottom_right().y - px(r),
            ),
            corner_size,
        ),
    ];
    let ring = |cx: Pixels, cy: Pixels| {
        Bounds::new(
            point(cx - px(r), cy - px(r)),
            size(px(2.0 * r), px(2.0 * r)),
        )
    };
    let border_corners = [ring(x0, y0), ring(x1, y0), ring(x0, y1), ring(x1, y1)];
    // Each strip is r thick and carries a 1 px border on its outer side only,
    // so its edge goes through the same SDF antialiasing as the corner rings
    // and fractional scales give the same coverage on every side.
    let b = px(r);
    let border_edges = [
        Bounds::from_corners(point(x0, bounds.origin.y), point(x1, bounds.origin.y + b)),
        Bounds::from_corners(
            point(bounds.bottom_right().x - b, y0),
            point(bounds.bottom_right().x, y1),
        ),
        Bounds::from_corners(
            point(x0, bounds.bottom_right().y - b),
            point(x1, bounds.bottom_right().y),
        ),
        Bounds::from_corners(point(bounds.origin.x, y0), point(bounds.origin.x + b, y1)),
    ];
    Some(ShellFrameGeometry {
        radius: r,
        cutout_bounds,
        cutout_radius,
        cutout_border,
        corner_masks,
        border_corners,
        border_edges,
    })
}

/// Paints shell-colored corner cutouts and the 1 physical px rounded border above the
/// inner shell's children. GPUI 0.2.2 `overflow_hidden()` clips to a rectangle,
/// so opaque pane fills otherwise leak past the corner arc.
fn shell_frame_overlay(bg_shell: u32, border_color: gpui::Rgba, radius: f32) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |bounds, (), window, _| {
            let Some(geom) = shell_frame_geometry(bounds, radius) else {
                return;
            };
            let line = hairline(window);
            let shell_hsla = Hsla::from(rgb(bg_shell));
            let mut shell_clear = shell_hsla;
            shell_clear.a = 0.0;
            for (cutout_bounds, mask) in geom.cutout_bounds.into_iter().zip(geom.corner_masks) {
                let cutout = quad(
                    cutout_bounds,
                    Corners::all(px(geom.cutout_radius)),
                    shell_clear,
                    Edges::all(px(geom.cutout_border)),
                    shell_hsla,
                    BorderStyle::Solid,
                );
                window.with_content_mask(Some(ContentMask { bounds: mask }), |window| {
                    window.paint_quad(cutout);
                });
            }

            let border_hsla = Hsla::from(border_color);
            let mut border_clear = border_hsla;
            border_clear.a = 0.0;
            // Border corners: an r-radius ring per corner, masked to that corner.
            for (ring_bounds, mask) in geom.border_corners.into_iter().zip(geom.corner_masks) {
                let ring = quad(
                    ring_bounds,
                    Corners::all(px(geom.radius)),
                    border_clear,
                    Edges::all(line),
                    border_hsla,
                    BorderStyle::Solid,
                );
                window.with_content_mask(Some(ContentMask { bounds: mask }), |window| {
                    window.paint_quad(ring);
                });
            }
            // Straight edges between the corners: r-thick strips bordered on the
            // outer side, so no draw covers the shell interior.
            let none = Pixels::ZERO;
            let sides = [
                Edges {
                    top: line,
                    right: none,
                    bottom: none,
                    left: none,
                },
                Edges {
                    top: none,
                    right: line,
                    bottom: none,
                    left: none,
                },
                Edges {
                    top: none,
                    right: none,
                    bottom: line,
                    left: none,
                },
                Edges {
                    top: none,
                    right: none,
                    bottom: none,
                    left: line,
                },
            ];
            for (edge, side) in geom.border_edges.into_iter().zip(sides) {
                window.paint_quad(quad(
                    edge,
                    Corners::all(none),
                    border_clear,
                    side,
                    border_hsla,
                    BorderStyle::Solid,
                ));
            }
        },
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full()
}

fn wrap_linux_client_frame(inner: Div, theme: &ThemePalette, tiling: Tiling) -> Stateful<Div> {
    let shadow = px(CLIENT_SHADOW_SIZE);
    let radius = px(CLIENT_CORNER_RADIUS);
    let has_resize_edge = !(tiling.top && tiling.bottom && tiling.left && tiling.right);
    let mut frame = inner
        .cursor(CursorStyle::Arrow)
        .overflow_hidden()
        .border_color(theme.border_subtle)
        .on_mouse_move(|_, _, cx| cx.stop_propagation());
    if !(tiling.top || tiling.left) {
        frame = frame.rounded_tl(radius);
    }
    if !(tiling.top || tiling.right) {
        frame = frame.rounded_tr(radius);
    }
    if !(tiling.bottom || tiling.left) {
        frame = frame.rounded_bl(radius);
    }
    if !(tiling.bottom || tiling.right) {
        frame = frame.rounded_br(radius);
    }
    if !tiling.top {
        frame = frame.border_t_hairline();
    }
    if !tiling.bottom {
        frame = frame.border_b_hairline();
    }
    if !tiling.left {
        frame = frame.border_l_hairline();
    }
    if !tiling.right {
        frame = frame.border_r_hairline();
    }
    if !tiling.is_tiled() {
        frame = frame.shadow(vec![gpui::BoxShadow {
            color: Hsla {
                h: 0.0,
                s: 0.0,
                l: 0.0,
                a: 0.35,
            },
            blur_radius: px(8.0),
            spread_radius: px(0.0),
            offset: point(px(0.0), px(2.0)),
        }]);
    }

    let mut backdrop = div()
        .id("linux-csd-backdrop")
        .relative()
        .size_full()
        .bg(gpui::transparent_black());
    if !tiling.top {
        backdrop = backdrop.pt(shadow);
    }
    if !tiling.bottom {
        backdrop = backdrop.pb(shadow);
    }
    if !tiling.left {
        backdrop = backdrop.pl(shadow);
    }
    if !tiling.right {
        backdrop = backdrop.pr(shadow);
    }
    if has_resize_edge {
        backdrop = backdrop
            .child(
                canvas(
                    |_bounds, window, _cx| {
                        window.insert_hitbox(
                            Bounds::new(point(px(0.0), px(0.0)), window.viewport_size()),
                            HitboxBehavior::Normal,
                        )
                    },
                    move |_bounds, hitbox, window, _cx| {
                        let mouse = window.mouse_position();
                        let size = window.viewport_size();
                        let Some(edge) = client_resize_edge(mouse, shadow, size, tiling) else {
                            return;
                        };
                        window.set_cursor_style(client_resize_cursor(edge), &hitbox);
                    },
                )
                .absolute()
                .top_0()
                .left_0()
                .size_full(),
            )
            .on_mouse_move(|_, window, _| window.refresh())
            .on_mouse_down(MouseButton::Left, move |ev, window, _| {
                if let Some(edge) =
                    client_resize_edge(ev.position, shadow, window.viewport_size(), tiling)
                {
                    window.start_window_resize(edge);
                }
            });
    }
    backdrop.child(frame)
}

impl Render for DeskView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let _chrome = enter_frame_chrome(self.keyboard_nav, window);
        let motion_live =
            window.is_window_active() && self.window_visible && !motion::prefers_reduced_motion();
        let _motion = motion::enter_motion_live(motion_live);
        let theme = self.theme_mode.palette();
        let lang = self.ctl.ui_lang;
        let wall_now = now_ms();
        if self.display_now_ms == 0 || wall_now.saturating_sub(self.display_now_ms) >= 5_000 {
            self.display_now_ms = wall_now;
        }
        let now = self.display_now_ms;
        let view = self.ctl.view;
        let (caption, decorations) = self.effective_caption(window);
        let tiling = match decorations {
            Decorations::Client { tiling } => tiling,
            Decorations::Server => Tiling::default(),
        };
        let window_controls = window.window_controls();
        if caption == CaptionMode::LinuxClient {
            window.set_client_inset(px(CLIENT_SHADOW_SIZE));
        } else if cfg!(target_os = "linux") {
            window.set_client_inset(px(0.0));
        }
        let (width, height) = {
            #[cfg(test)]
            {
                self.viewport_override.unwrap_or_else(|| {
                    let viewport = window.viewport_size();
                    client_content_size(
                        (f32::from(viewport.width), f32::from(viewport.height)),
                        caption,
                        decorations,
                    )
                })
            }
            #[cfg(not(test))]
            {
                let viewport = window.viewport_size();
                client_content_size(
                    (f32::from(viewport.width), f32::from(viewport.height)),
                    caption,
                    decorations,
                )
            }
        };
        let maximized = window.is_maximized();
        self.last_render_width = width;
        self.last_render_height = height;
        self.last_motion_live = motion_live;
        self.last_maximized = maximized;
        self.last_caption_mode = caption;
        self.last_tiling = tiling;
        self.last_window_controls = window_controls;
        self.ensure_subviews(cx);
        let tooltip_overlay = self.ensure_tooltip_overlay(window, cx);
        self.sync_subviews(
            width,
            height,
            motion_live,
            maximized,
            caption,
            tiling,
            window_controls,
            cx,
        );
        let viewport_resized = self.sync_viewport_size(width, height);
        let placement = self.workspace_state.inspector_placement(width, view);
        let workspace = !matches!(view, View::Onboarding | View::Removed);
        let harness_open = self.is_harness_modal_open();
        let inspector_overlay = placement == Some(InspectorPlacement::Overlay);
        let help_open = self.help_popover_visible(width);
        let overlay_blocking =
            harness_open || inspector_overlay || self.legend_popover_visible(width) || help_open;
        if viewport_resized || (overlay_blocking && !self.last_overlay_blocking_tooltips) {
            tooltip_overlay.update(cx, |v, _| v.dismiss_silently());
        }
        self.last_overlay_blocking_tooltips = overlay_blocking;
        let show_brand = view != View::Onboarding;
        let has_outer_title_bar = show_title_bar(show_brand, caption.has_custom_caption());
        let (body, nav) = match view {
            View::Onboarding => {
                let checklist = self.onboarding_checklist();
                let (el, nav) = onboarding_screen(
                    theme,
                    &self.onboarding,
                    &checklist,
                    OnboardingChrome {
                        conn: self.ctl.model.conn(),
                        theme_mode: self.theme_mode,
                        keyboard_nav: self.keyboard_nav,
                        has_outer_title_bar,
                    },
                    lang,
                    width,
                    self.home_dir.as_deref(),
                    &self.onboarding_scroll,
                    window,
                    cx,
                    Self::on_onboarding_action,
                );
                #[cfg(test)]
                {
                    self.last_onboarding_nav = Some(nav.clone());
                }
                (
                    el.into_any_element(),
                    WorkspaceNav {
                        onboarding: Some(nav),
                        ..Default::default()
                    },
                )
            }
            View::Removed => (
                removed_screen(
                    theme,
                    lang,
                    &self.ctl.rocky_home.display().to_string(),
                    self.setup.removed_cleanup_errors(),
                    self.setup.notes(),
                    self.removed_copied_until
                        .is_some_and(|until| wall_now < until),
                    Self::copy_uninstall_command,
                    Self::finish_removed,
                    cx,
                )
                .into_any_element(),
                WorkspaceNav::default(),
            ),
            _ => self.workspace(width, height, placement, now, window, cx),
        };
        let page = div()
            .id("desk-page")
            .track_focus(&self.root_focus)
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .child(body);
        if inspector_overlay || harness_open {
            if !self.modal_focus.contains_focused(window, cx) {
                self.modal_focus.focus(window);
            }
        } else if window.focused(cx).is_none() || self.modal_focus.contains_focused(window, cx) {
            self.root_focus.focus(window);
        }

        let root_sized = div().relative().flex().flex_col();
        #[cfg(test)]
        let root_sized = if let Some((w, h)) = self.viewport_override {
            root_sized.w(px(w)).h(px(h))
        } else {
            root_sized.size_full()
        };
        #[cfg(not(test))]
        let root_sized = root_sized.size_full();
        let mut root = root_sized
            .bg(rgb(if workspace {
                theme.bg_shell
            } else {
                theme.bg_canvas
            }))
            .text_color(rgb(theme.text_primary))
            .capture_any_mouse_down(cx.listener(|this, ev: &gpui::MouseDownEvent, window, cx| {
                // Presses resting on the tooltip surface belong to its Copy
                // pill / monospace rows, never to window-level dismissal.
                if !tooltip_surface_contains(window, cx, ev.position) {
                    dismiss_tooltip(window, cx);
                }
                this.on_pointer_down(cx);
            }))
            .on_key_down(cx.listener(move |this, ev: &KeyDownEvent, window, cx| {
                this.on_root_key(ev, &nav, window, cx);
            }));
        if has_outer_title_bar {
            let title_bar_el = cached_view(
                &self
                    .subviews
                    .as_ref()
                    .expect("subviews initialized")
                    .title_bar,
                cached_style_title_bar(),
            );
            root = root.child(title_bar_el);
        }
        // A focusable ancestor would claim mouse-down from the Windows caption area.
        root = root.child(page);

        if harness_open {
            root = root.child(self.harness_dialog(window, cx));
        } else if inspector_overlay {
            root = root.child(self.card_overlay(theme, now, cx));
        } else if help_open {
            root = root.child(help_popover(
                theme,
                lang,
                self.help_shortcuts_open,
                &self.modal_focus,
                cx,
                Self::on_help_action,
            ));
        }
        let root = root.child(
            deferred(div().absolute().inset_0().child(tooltip_overlay)).with_priority(usize::MAX),
        );
        if caption == CaptionMode::LinuxClient
            && let Decorations::Client { tiling } = decorations
        {
            wrap_linux_client_frame(root, theme, tiling).into_any_element()
        } else {
            root.into_any_element()
        }
    }
}

impl DeskView {
    fn effective_caption(&self, window: &Window) -> (CaptionMode, Decorations) {
        #[cfg(test)]
        {
            self.caption_override
                .unwrap_or_else(|| (caption_mode(window), window.window_decorations()))
        }
        #[cfg(not(test))]
        {
            (caption_mode(window), window.window_decorations())
        }
    }

    fn ensure_tooltip_overlay(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<TooltipOverlayView> {
        if let Some(overlay) = self.tooltip_overlay.as_ref() {
            return overlay.clone();
        }
        let overlay = cx.new(|cx| TooltipOverlayView::new(window, cx));
        self.tooltip_overlay = Some(overlay.clone());
        overlay
    }
    pub(super) fn ensure_subviews(&mut self, cx: &mut Context<Self>) {
        if self.subviews.is_some() {
            return;
        }
        let desk = cx.entity().downgrade();
        let subviews = DeskSubviews::new(
            desk,
            self.search_focus.clone(),
            self.rail_scroll.clone(),
            self.sidebar_scroll.clone(),
            cx,
        );
        self.subviews = Some(subviews);
        cx.observe_self(|desk, cx| desk.on_desk_notified(cx))
            .detach();
    }

    pub(super) fn on_desk_notified(&mut self, cx: &mut Context<Self>) {
        let wall_now = now_ms();
        if self.display_now_ms == 0 || wall_now.saturating_sub(self.display_now_ms) >= 5_000 {
            self.display_now_ms = wall_now;
        }
        self.sync_subviews(
            self.last_render_width,
            self.last_render_height,
            self.last_motion_live,
            self.last_maximized,
            self.last_caption_mode,
            self.last_tiling,
            self.last_window_controls,
            cx,
        );
    }

    pub(super) fn upgrade_banner_visible(&self) -> bool {
        show_upgrade_banner(
            self.ctl.model.health().setup.consent_state,
            self.ctl.model.settings(),
            self.upgrade_banner_dismissed,
        )
    }

    pub(super) fn has_activity_banners(&self) -> bool {
        let conn = self.ctl.model.conn().banner_msg().is_some();
        let autostart = !autostart_banner_hidden(self.ctl.view, self.onboarding.answered())
            && show_autostart_banner(self.ctl.tray_start, self.ctl.model.settings());
        let upgrade = self.upgrade_banner_visible();
        let repos = !self.setup.pending().is_empty();
        conn || autostart || upgrade || repos
    }

    fn activity_banner_signature(&self) -> u64 {
        // FNV-1a over the banner header state plus a digest of everything the
        // repo banners draw (identities, in-flight button, errors), so any
        // banner change, resize, appearing or vanishing invalidates the feed.
        let mut hash = 0xcbf2_9ce4_8422_2325_u64;
        let mix = |hash: &mut u64, value: u64| {
            *hash ^= value;
            *hash = hash.wrapping_mul(0x100_0000_01b3);
        };
        mix(&mut hash, self.ctl.model.conn() as u64);
        mix(&mut hash, u64::from(self.ctl.state.is_connecting()));
        mix(&mut hash, u64::from(self.upgrade_banner_visible()));
        mix(
            &mut hash,
            u64::from(
                !autostart_banner_hidden(self.ctl.view, self.onboarding.answered())
                    && show_autostart_banner(self.ctl.tray_start, self.ctl.model.settings()),
            ),
        );
        mix(&mut hash, u64::from(self.ctl.autostart_failed));
        mix(
            &mut hash,
            repo_banner_digest(self.setup.pending(), &self.requests, &self.setup),
        );
        hash
    }

    fn upgrade_banner(&self, cx: &mut Context<Self>) -> Option<gpui::Stateful<Div>> {
        if !self.upgrade_banner_visible() {
            return None;
        }
        let theme = self.theme_mode.palette();
        let lang = self.ctl.ui_lang;
        Some(
            div()
                .id("upgrade-onboarding-banner")
                .flex()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap_2()
                .px_3()
                .py_2()
                .rounded(px(8.0))
                .bg(rgb(theme.bg_surface))
                .border_hairline()
                .border_color(theme.border_subtle)
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_sm()
                        .text_color(rgb(theme.text_primary))
                        .child(tr(lang, &Msg::Setup(SetupMsg::UpgradeBannerMessage))),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .child(kit::button(
                            theme,
                            SharedString::from("upgrade-banner-open"),
                            tr(lang, &Msg::Setup(SetupMsg::UpgradeBannerAction)),
                            kit::Weight::Normal,
                            true,
                            cx.listener(|this, _, _, cx| this.open_onboarding_upgrade(cx)),
                        ))
                        .child(kit::button(
                            theme,
                            SharedString::from("upgrade-banner-dismiss"),
                            tr(lang, &Msg::Setup(SetupMsg::UpgradeBannerDismiss)),
                            kit::Weight::Quiet,
                            true,
                            cx.listener(|this, _, _, cx| {
                                this.upgrade_banner_dismissed = true;
                                cx.notify();
                            }),
                        )),
                ),
        )
    }

    pub(super) fn render_activity_banners(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let mut stack = div().flex().flex_col().gap_3().w_full();
        let inbox_owns_disconnected = self.attention.focus_mode()
            && self.ctl.model.conn().is_inactive()
            && self.attention.snapshot_revision().is_none();
        if !inbox_owns_disconnected && let Some(conn_banner) = self.conn_banner(cx) {
            stack = stack.child(conn_banner);
        }
        if let Some(upgrade_banner) = self.upgrade_banner(cx) {
            stack = stack.child(upgrade_banner);
        }
        if let Some(banner) = self.banner(cx) {
            stack = stack.child(banner);
        }
        let (banners, _) = self.repo_banners(&[], cx);
        stack.children(banners).into_any_element()
    }

    pub(super) fn render_inbox_dock(
        &mut self,
        canvas_width: f32,
        now_ms: u64,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        inbox_dock(
            self.theme_mode.palette(),
            self.ctl.ui_lang,
            &self.attention,
            self.ctl.model.conn(),
            canvas_width,
            now_ms,
            cx,
            Self::on_inbox_action,
        )
        .into_any_element()
    }

    #[allow(clippy::too_many_arguments)]
    fn sync_subviews(
        &mut self,
        width: f32,
        height: f32,
        motion_live: bool,
        maximized: bool,
        caption_mode: CaptionMode,
        tiling: Tiling,
        window_controls: WindowControls,
        cx: &mut Context<Self>,
    ) {
        let Some(sub) = self.subviews.as_ref() else {
            return;
        };
        let title_bar_entity = sub.title_bar.clone();
        let rail_entity = sub.rail.clone();
        let sidebar_entity = sub.sidebar.clone();
        let subbar_entity = sub.subbar.clone();
        let pulse_bar_entity = sub.pulse_bar.clone();
        let activity_feed_entity = sub.activity_feed.clone();
        let inspector_entity = sub.inspector.clone();

        let lang = self.ctl.ui_lang;
        let now = self.display_now_ms;
        let view = self.ctl.view;
        let tab = self.active_tab();
        let settings = tab == Tab::Settings;
        let placement = self.workspace_state.inspector_placement(width, view);
        let side_inspector = placement == Some(InspectorPlacement::Side);
        let sidebar_layout = sidebar_placement(tab, width, self.sidebar_open);
        let docked = sidebar_layout == Some(SidebarPlacement::Docked);
        let compact = sidebar_layout == Some(SidebarPlacement::Stacked);
        let controls_in_feed = self.activity_controls_in_feed(width);
        let inbox_count = self.attention.global_attention_count();
        let inbox_focus = self.attention.focus_mode();
        let inbox_rev = self.attention.revision();
        let controls_in_subbar = tab == Tab::Agents && !controls_in_feed && !inbox_focus;
        let conn = self.ctl.model.conn();

        let show_brand = view != View::Onboarding;
        if show_title_bar(show_brand, caption_mode.has_custom_caption()) {
            let title_key = TitleBarKey {
                theme_mode: self.theme_mode,
                lang,
                show_brand,
                keyboard_nav: self.keyboard_nav,
                maximized,
                caption_mode,
                tiling,
                window_controls,
            };
            title_bar_entity.update(cx, |v, cx| {
                if v.sync(title_key) {
                    cx.notify();
                }
            });
        }

        if matches!(view, View::Onboarding | View::Removed) {
            return;
        }

        let projects = self.projects_cache.projects(
            &self.cards.history,
            &self.ctl.model,
            &self.linger,
            now,
            lang,
        );
        let projects_gen = self.projects_cache.generation();
        let scope = self.workspace_state.project.clone();
        let project = projects.iter().find(|p| Some(&p.id) == scope.as_ref());
        let session = self.workspace_state.session.as_deref();
        let scope_name = scope.as_ref().map(|id| {
            project
                .and_then(|p| p.name.clone())
                .filter(|name| !name.is_empty())
                .unwrap_or_else(|| {
                    if id.0.is_empty() {
                        tr(lang, &Msg::UnknownRepo)
                    } else {
                        crate::cards_model::last_path_segment(&id.0)
                    }
                })
        });
        let scope_tooltip = (tab == Tab::Agents)
            .then(|| {
                scope.as_ref().and_then(|id| {
                    crate::ui::url_label::format_repo_display(
                        project.and_then(|p| p.name.as_deref()),
                        project
                            .and_then(|p| p.locator.as_deref())
                            .or(Some(id.0.as_str())),
                        false,
                    )
                    .and_then(|d| d.tooltip_target)
                })
            })
            .flatten();
        let title = if tab == Tab::Agents && inbox_focus {
            inbox_text(lang, &InboxMsg::NeedsAttention)
        } else {
            subbar_title(tab, lang, scope_name.as_deref())
        };
        let groups = self.activity_cache.groups(
            &self.cards,
            lang,
            (scope.as_ref(), session),
            self.ctl.model.agents(),
            self.ctl.model.agents_revision(),
            &self.linger,
            now,
        );
        let activity_gen = self.activity_cache.generation();
        let activity_pulse = (tab == Tab::Agents).then(|| {
            self.pulse_cache.pulse(
                &self.cards.history,
                (scope.as_ref(), session),
                self.ctl.model.agents(),
                self.ctl.model.agents_revision(),
                &self.linger,
                now,
            )
        });
        let selected = self.selected_activity(now);
        let warnings = self.ctl.model.warnings(&clock::local_hhmm);
        let connections = setup_status_summary(
            lang,
            self.ctl
                .model
                .editable()
                .then_some(&self.ctl.model.health().setup),
            self.setup.harness_off(),
            warnings.len(),
        );
        let timeline_project = (tab == Tab::Flow)
            .then(|| timeline_project_for_scope(&projects, scope.as_ref(), &mut self.flow_project))
            .flatten()
            .map(|p| p.id.clone());

        let rail_key = RailKey {
            theme_mode: self.theme_mode,
            lang,
            tab,
            badge: connections_badge(warnings.len(), conn.is_inactive()),
            inbox_count,
            connections,
            connections_open: self.is_harness_modal_open(),
            help_open: self.help_popover_visible(width),
            show_theme_toggle: !caption_mode.has_custom_caption(),
            keyboard_nav: self.keyboard_nav,
            motion_live,
        };
        rail_entity.update(cx, |v, cx| {
            if v.sync(rail_key) {
                cx.notify();
            }
        });

        if sidebar_layout.is_some() {
            let stacked_max_h = stacked_sidebar_max_height(height, activity_pulse.is_some());
            let sidebar_key = SidebarKey {
                theme_mode: self.theme_mode,
                lang,
                active: tab,
                conn,
                active_agents: self.ctl.model.active_agent_count(),
                inbox_count,
                inbox_focus,
                projects_gen,
                timeline_project,
                project: scope.clone(),
                session: self.workspace_state.session.clone(),
                compact,
                stacked_max_h_bits: stacked_max_h.to_bits(),
                show_projects: self.compact_projects_open,
                earlier_open: self.earlier_open,
                now_ms: now,
                keyboard_nav: self.keyboard_nav,
            };
            let projects_rc = Rc::clone(&projects);
            sidebar_entity.update(cx, |v, cx| {
                if v.sync(sidebar_key, projects_rc) {
                    cx.notify();
                }
            });
        }

        if tab != Tab::Flow {
            let subbar_key = SubbarKey {
                theme_mode: self.theme_mode,
                lang,
                tab,
                title,
                title_tooltip: scope_tooltip,
                sidebar_toggle: (!settings).then_some(self.sidebar_open),
                inspector_toggle: (!settings).then_some(self.workspace_state.inspector_open),
                align_max_w_bits: settings.then_some(880.0_f32.to_bits()),
                controls_in_subbar,
                filter: self.activity_filter,
                group_counts: groups.counts_array(),
                search_text: self.search.text.clone(),
                keyboard_nav: self.keyboard_nav,
            };
            let groups_rc = Rc::clone(&groups);
            let search = self.search.clone();
            subbar_entity.update(cx, |v, cx| {
                if v.sync(subbar_key, groups_rc, search) {
                    cx.notify();
                }
            });
        }

        if let Some(pulse) = activity_pulse {
            let pulse_key = PulseBarKey {
                theme_mode: self.theme_mode,
                lang,
                pulse,
                keyboard_nav: self.keyboard_nav,
            };
            pulse_bar_entity.update(cx, |v, cx| {
                if v.sync(pulse_key) {
                    cx.notify();
                }
            });

            let list_model = self.cards.activity_list();
            let canvas_w = workspace_canvas_width(width, !docked, side_inspector);
            let content_w = workspace_content_width(width, !docked, side_inspector);
            let feed_key = ActivityFeedKey {
                theme_mode: self.theme_mode,
                lang,
                activity_gen,
                selected: selected.clone(),
                filter: self.activity_filter,
                search_text: self.search.text.clone(),
                controls_in_feed,
                has_banners: self.has_activity_banners(),
                banner_sig: self.activity_banner_signature(),
                has_inbox_dock: self.attention.dock_visible(),
                inbox_focus,
                inbox_rev,
                canvas_width_bits: canvas_w.to_bits(),
                notes_hidden: placement == Some(InspectorPlacement::Overlay),
                loading: list_model.loading() && !conn.is_inactive(),
                empty: list_model.empty_msg_for_conn(scope.as_ref(), conn),
                has_more: list_model.has_more(),
                syntax_rev: self.syntax_revision,
                now_ms: now,
                keyboard_nav: self.keyboard_nav,
                motion_live,
                width_bucket: (content_w / 16.0).round() as u32,
            };
            let groups_rc = Rc::clone(&groups);
            let search = self.search.clone();
            activity_feed_entity.update(cx, |v, cx| {
                if v.sync(feed_key, groups_rc, search) {
                    cx.notify();
                }
            });
        }

        if side_inspector {
            let inspector_key = InspectorKey {
                theme_mode: self.theme_mode,
                lang,
                view,
                selected,
                activity_gen,
                agents_rev: self.ctl.model.agents_revision(),
                timelines_rev: self.ctl.model.timelines_revision(),
                detail_rev: self.detail_revision,
                inbox_rev,
                now_ms: now,
                keyboard_nav: self.keyboard_nav,
                motion_live,
            };
            inspector_entity.update(cx, |v, cx| {
                if v.sync(inspector_key) {
                    cx.notify();
                }
            });
        }
    }

    pub(super) fn on_pointer_down(&mut self, cx: &mut Context<Self>) {
        if self.keyboard_nav {
            self.keyboard_nav = false;
            cx.notify();
        }
    }

    /// True when the Activity filter pills and search box render inside the scrollable feed
    /// instead of on the single-row subbar.
    pub(super) fn activity_controls_in_feed(&self, width: f32) -> bool {
        let tab = self.active_tab();
        if tab != Tab::Agents {
            return false;
        }
        let docked =
            sidebar_placement(tab, width, self.sidebar_open) == Some(SidebarPlacement::Docked);
        let side_inspector = self
            .workspace_state
            .inspector_placement(width, self.ctl.view)
            == Some(InspectorPlacement::Side);
        let canvas_width = workspace_canvas_width(width, !docked, side_inspector);
        !activity_controls_fit_subbar(canvas_width)
    }

    pub(super) fn handle_tab_navigation(
        &mut self,
        width: f32,
        modal_open: bool,
        step: impl FnOnce(&Self, TabStep) -> bool,
    ) {
        if modal_open {
            let _ = step(self, TabStep::Modal);
        } else if step(self, TabStep::Workspace) && self.activity_controls_in_feed(width) {
            self.activity_scroll.set_offset(Default::default());
            if let Some(sub) = self.subviews.as_ref() {
                sub.scroll_activity_to_top();
            }
        }
    }

    fn step_modal_focus(&self, backwards: bool, window: &mut Window, cx: &Context<Self>) {
        let step = |window: &mut Window| {
            if backwards {
                window.focus_prev();
            } else {
                window.focus_next();
            }
        };
        let in_modal = |window: &Window| {
            self.modal_focus.contains_focused(window, cx) && !self.modal_focus.is_focused(window)
        };
        step(window);
        if in_modal(window) {
            return;
        }
        let first_outside = window.focused(cx);
        for _ in 0..512 {
            step(window);
            if in_modal(window) {
                return;
            }
            if window.focused(cx) == first_outside {
                break;
            }
        }
        self.modal_focus.focus(window);
    }

    /// True when the rail Help popover should paint and receive Escape.
    pub(super) fn help_popover_visible(&self, width: f32) -> bool {
        !matches!(self.ctl.view, View::Onboarding | View::Removed)
            && self.help_popover_open
            && !self.is_modal_open_at_width(width)
    }

    /// Closes transient popovers and clears stored anchors whenever the window size changes.
    pub(super) fn sync_viewport_size(&mut self, width: f32, height: f32) -> bool {
        let current = (width, height);
        let resized = self.last_viewport_size.is_some_and(|prev| prev != current);
        if resized {
            self.legend_anchor_bounds.set(None);
            if self.atlas.legend_open {
                self.atlas.legend_open = false;
                self.legend_closing_click = false;
            }
            if self.help_popover_open {
                self.help_popover_open = false;
                self.help_shortcuts_open = false;
                self.help_closing_click = false;
            }
        }
        self.last_viewport_size = Some(current);
        resized
    }

    /// True when the Timeline legend popover should paint and receive Escape (never over a modal or diff).
    pub(super) fn legend_popover_visible(&self, width: f32) -> bool {
        let view = self.ctl.view;
        let modal_open = self.is_harness_modal_open()
            || self.workspace_state.inspector_placement(width, view)
                == Some(InspectorPlacement::Overlay);
        self.active_tab() == Tab::Flow
            && matches!(view, View::Agents | View::CardDetail)
            && self.atlas.legend_open
            && !modal_open
    }

    pub(super) fn timeline_legend_layout(&self, height: f32, stacked: bool) -> LegendPopoverLayout {
        let bounds_top = TITLE_BAR_H + SHELL_BORDER;
        let bounds_bottom = (height - SHELL_INSET - SHELL_BORDER).max(bounds_top);
        let stacked_h = if stacked && self.compact_projects_open {
            stacked_sidebar_max_height(height, false)
        } else {
            0.0
        };
        let fallback_top = bounds_top + stacked_h + (SUBBAR_H - LEGEND_BTN_SIZE) / 2.0;
        let fallback_bottom = fallback_top + LEGEND_BTN_SIZE;
        let (anchor_top, anchor_bottom) = resolve_legend_anchor_vertical(
            bounds_top,
            bounds_bottom,
            fallback_top,
            fallback_bottom,
            self.legend_anchor_bounds.get(),
        );
        legend_popover_layout(bounds_top, bounds_bottom, anchor_top, anchor_bottom)
    }

    fn is_modal_open_at_width(&self, width: f32) -> bool {
        let view = self.ctl.view;
        let harness_open = self.is_harness_modal_open();
        let inspector_overlay = self.workspace_state.inspector_placement(width, view)
            == Some(InspectorPlacement::Overlay);
        harness_open || inspector_overlay
    }

    pub(super) fn on_root_key(
        &mut self,
        ev: &KeyDownEvent,
        nav: &WorkspaceNav,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let width = f32::from(window.viewport_size().width);
        self.on_root_key_at_width(ev, nav, width, window, cx);
    }

    pub(super) fn on_root_key_at_width(
        &mut self,
        ev: &KeyDownEvent,
        nav: &WorkspaceNav,
        width: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let key = ev.keystroke.key.as_str();
        let m = ev.keystroke.modifiers;
        if matches!(key, "escape" | "tab") {
            dismiss_tooltip(window, cx);
        }
        if matches!(key, "tab" | "up" | "down" | "left" | "right") {
            self.keyboard_nav = true;
        }
        if key == "tab" {
            let modal_open = self.is_modal_open_at_width(width) || self.help_popover_visible(width);
            let mut sidebar_moved = false;
            self.handle_tab_navigation(width, modal_open, |this, step| match step {
                TabStep::Modal => {
                    this.step_modal_focus(m.shift, window, cx);
                    false
                }
                TabStep::Workspace => {
                    let sidebar = this
                        .subviews
                        .as_ref()
                        .and_then(|s| s.sidebar_nav.borrow().clone())
                        .or_else(|| nav.sidebar.clone());
                    let handled_virtual = sidebar
                        .as_ref()
                        .is_some_and(|s| s.step_virtual_tab(m.shift, &this.sidebar_scroll, window));
                    if handled_virtual {
                        sidebar_moved = true;
                    } else {
                        if m.shift {
                            window.focus_prev();
                        } else {
                            window.focus_next();
                        }
                        if let Some(sidebar) = sidebar.as_ref()
                            && sidebar.reveal_focused_after_tab(
                                m.shift,
                                &this.sidebar_scroll,
                                window,
                            )
                        {
                            sidebar_moved = true;
                        }
                    }
                    if let Some(rail_nav) = this
                        .subviews
                        .as_ref()
                        .and_then(|s| s.rail_nav.borrow().clone())
                    {
                        rail_nav.reveal_focused(&this.rail_scroll, window);
                    }
                    if let Some(timeline) = nav.timeline.as_ref() {
                        timeline.reveal_focused(&this.timeline_scroll, window);
                    }
                    if let Some(onboarding) = nav.onboarding.as_ref() {
                        onboarding.reveal_focused(&this.onboarding_scroll, window);
                    }
                    this.search_focus.is_focused(window)
                }
            });
            if sidebar_moved && let Some(sub) = self.subviews.as_ref() {
                sub.sidebar.update(cx, |_, cx| cx.notify());
            }
            cx.stop_propagation();
            cx.notify();
            return;
        }

        if !(m.control || m.alt || m.platform || m.function || m.shift) {
            let sidebar = self
                .subviews
                .as_ref()
                .and_then(|s| s.sidebar_nav.borrow().clone())
                .or_else(|| nav.sidebar.clone());
            if let Some(outcome) = sidebar
                .as_ref()
                .and_then(|s| s.handle_virtual_earlier_key(key, &self.sidebar_scroll, window))
            {
                self.keyboard_nav = true;
                match outcome {
                    VirtualEarlierKeyOutcome::Moved => {
                        if let Some(sub) = self.subviews.as_ref() {
                            sub.sidebar.update(cx, |_, cx| cx.notify());
                        }
                        cx.notify();
                    }
                    VirtualEarlierKeyOutcome::Activate(action) => {
                        self.on_workspace_action(action, window, cx);
                    }
                }
                cx.stop_propagation();
                return;
            }
        }

        if key == "escape" && !ev.is_held {
            let mut cancelled_confirm = false;
            if self.setup.disconnect_asked().is_some() {
                self.setup.cancel_disconnect();
                cancelled_confirm = true;
            } else if self.setup.purge_asked().is_some() {
                self.setup.cancel_purge();
                cancelled_confirm = true;
            } else if matches!(
                self.setup.remove,
                crate::setup_settings::RemoveFlow::Confirm
            ) {
                self.setup.cancel_remove();
                cancelled_confirm = true;
            } else if self.attention.retire_asked().is_some() {
                self.attention.cancel_retire_ask();
                self.detail_revision = self.detail_revision.wrapping_add(1);
                cancelled_confirm = true;
            }
            if cancelled_confirm {
                self.keyboard_nav = true;
                cx.notify();
                cx.stop_propagation();
                return;
            }
        }
        if self.active_tab() == Tab::Settings && self.settings_field_focused(window) {
            if key == "escape" && !ev.is_held {
                self.root_focus.focus(window);
                cx.notify();
                cx.stop_propagation();
            }
            return;
        }
        if self.on_knowledge_key(ev, window, cx) {
            self.keyboard_nav = true;
            cx.stop_propagation();
            return;
        }

        let slash = ev.keystroke.key_char.as_deref() == Some("/");
        let selected = self.selected_activity(now_ms());
        let live_activity = (self.active_tab() == Tab::Agents)
            .then(|| {
                self.subviews
                    .as_ref()
                    .map(|s| s.activity_nav.borrow().clone())
            })
            .flatten();
        let activity = nav.activity.as_ref().or(live_activity.as_ref());
        let action = map_workspace_key(
            if slash { "/" } else { key },
            m.control || m.alt || m.platform || m.function || (m.shift && !slash),
            ev.is_held,
            WorkspaceKeyState {
                view: self.ctl.view,
                activity_rows: activity.map(|activity| activity.rows.as_slice()),
                selected: selected.as_ref(),
                detail: self.card_detail.as_ref(),
                search_focused: self.search_focus.is_focused(window),
                page_or_row_focused: key == "enter"
                    && (self.root_focus.is_focused(window)
                        || activity
                            .zip(selected.as_ref())
                            .is_some_and(|(activity, selected)| {
                                activity.selected_has_focus(selected, window)
                            })),
                modal_panel_focused: self.modal_focus.is_focused(window),
                harness_open: self.is_harness_modal_open(),
                help_open: self.help_popover_visible(width),
                inspector_open: self.workspace_state.inspector_open,
                legend_open: self.legend_popover_visible(width),
                onboarding_reopen: self.ctl.view == View::Onboarding
                    && self.onboarding.mode == OnboardingMode::Reopen,
            },
        );
        match action {
            Some(WorkspaceKeyAction::Card(action)) => {
                self.keyboard_nav = true;
                self.on_card_action(action, window, cx);
            }
            Some(WorkspaceKeyAction::FocusActivity(row)) => {
                self.keyboard_nav = true;
                if let Some(activity) = activity {
                    activity.focus_and_reveal(row, &self.activity_scroll, window, cx);
                    self.on_card_action(CardAction::open_activity(&activity.rows[row]), window, cx);
                }
            }
            Some(WorkspaceKeyAction::CloseHarness) => {
                self.keyboard_nav = true;
                self.show_harness_modal(HarnessModal::Closed, window, cx);
            }
            Some(WorkspaceKeyAction::CloseHelp) => {
                self.keyboard_nav = true;
                self.help_popover_open = false;
                self.help_shortcuts_open = false;
                self.help_closing_click = false;
                if let Some(prev) = self.return_focus.take() {
                    prev.focus(window);
                } else {
                    self.root_focus.focus(window);
                }
                cx.notify();
            }
            Some(WorkspaceKeyAction::CloseLegend) => {
                self.keyboard_nav = true;
                self.on_atlas_action(AtlasAction::SetLegend(false), window, cx);
            }
            Some(WorkspaceKeyAction::CloseOnboardingReopen) => {
                self.keyboard_nav = true;
                self.close_reopen_onboarding(cx);
            }
            Some(WorkspaceKeyAction::LeaveSearch) => {
                self.keyboard_nav = true;
                self.root_focus.focus(window);
                cx.notify();
            }
            Some(WorkspaceKeyAction::ToggleTheme) => {
                self.keyboard_nav = true;
                self.on_workspace_action(WorkspaceAction::ToggleTheme, window, cx);
            }
            None => {
                if self.on_atlas_key(ev, window, cx) {
                    self.keyboard_nav = true;
                    cx.stop_propagation();
                } else if self.keyboard_nav && matches!(key, "up" | "down" | "left" | "right") {
                    cx.notify();
                }
                return;
            }
        }
        cx.stop_propagation();
    }

    pub(super) fn workspace(
        &mut self,
        width: f32,
        height: f32,
        placement: Option<InspectorPlacement>,
        now: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> (AnyElement, WorkspaceNav) {
        self.sync_viewport_size(width, height);
        self.ensure_subviews(cx);
        let theme = self.theme_mode.palette();
        let lang = self.ctl.ui_lang;
        let tab = self.active_tab();
        let settings = tab == Tab::Settings;
        let sidebar_layout = sidebar_placement(tab, width, self.sidebar_open);
        let docked = sidebar_layout == Some(SidebarPlacement::Docked);
        let stacked = sidebar_layout == Some(SidebarPlacement::Stacked);
        let side_inspector = placement == Some(InspectorPlacement::Side);
        let canvas_width = workspace_canvas_width(width, !docked, side_inspector);
        let content_width = workspace_content_width(width, !docked, side_inspector);
        let timeline_controls_in_page =
            tab == Tab::Flow && !timeline_controls_fit_subbar(canvas_width);

        let subviews = self.subviews.as_ref().expect("subviews initialized");
        let rail_entity = subviews.rail.clone();
        let sidebar_entity = subviews.sidebar.clone();
        let subbar_entity = subviews.subbar.clone();
        let pulse_bar_entity = subviews.pulse_bar.clone();
        let activity_feed_entity = subviews.activity_feed.clone();
        let inspector_entity = subviews.inspector.clone();
        let activity_nav = (tab == Tab::Agents).then(|| subviews.activity_nav.borrow().clone());
        let sidebar_nav = subviews.sidebar_nav.borrow().clone();

        let mut timeline_nav = None;
        let mut custom_sidebar: Option<AnyElement> = None;
        let subbar_el: AnyElement;
        let main_body: AnyElement;

        if tab == Tab::Agents {
            #[cfg(test)]
            {
                self.last_timeline_nav = None;
                self.last_legend_hooks = None;
            }
            subbar_el = cached_view(&subbar_entity, cached_style_subbar()).into_any_element();
            main_body =
                cached_view(&activity_feed_entity, cached_style_activity_feed()).into_any_element();
        } else if tab == Tab::Knowledge {
            #[cfg(test)]
            {
                self.last_timeline_nav = None;
                self.last_legend_hooks = None;
            }
            let projects = self.projects_cache.projects(
                &self.cards.history,
                &self.ctl.model,
                &self.linger,
                now,
                lang,
            );
            if let Some(layout) = sidebar_layout {
                let stacked_max_h = stacked_sidebar_max_height(height, false);
                custom_sidebar = Some(
                    knowledge_sidebar(
                        theme,
                        lang,
                        &self.knowledge,
                        &projects,
                        layout == SidebarPlacement::Stacked,
                        stacked_max_h,
                        &self.knowledge_sidebar_scroll,
                        cx,
                        Self::on_knowledge_action,
                    )
                    .into_any_element(),
                );
            }
            let controls_in_subbar = knowledge_controls_fit_subbar(canvas_width);
            let controls = if controls_in_subbar {
                knowledge_controls(
                    theme,
                    lang,
                    &self.knowledge,
                    &self.knowledge_search_focus,
                    false,
                    cx,
                    Self::on_knowledge_action,
                    Self::on_knowledge_search_key,
                )
                .into_any_element()
            } else {
                div().into_any_element()
            };
            let title = subbar_title(tab, lang, None);
            subbar_el = subbar(
                theme,
                lang,
                title,
                None,
                Some(self.sidebar_open),
                Some(self.workspace_state.inspector_open),
                None,
                controls,
                cx,
                Self::on_workspace_action,
            )
            .into_any_element();
            main_body = knowledge_canvas(
                theme,
                lang,
                &self.knowledge,
                self.ctl.model.conn(),
                !controls_in_subbar,
                &self.knowledge_search_focus,
                &self.knowledge_list_scroll,
                now,
                cx,
                Self::on_knowledge_action,
                Self::on_knowledge_search_key,
            )
            .into_any_element();
        } else {
            let projects = self.projects_cache.projects(
                &self.cards.history,
                &self.ctl.model,
                &self.linger,
                now,
                lang,
            );
            let scope = self.workspace_state.project.clone();
            let project = projects.iter().find(|p| Some(&p.id) == scope.as_ref());
            let scope_name = scope.as_ref().map(|id| {
                project
                    .and_then(|p| p.name.clone())
                    .filter(|name| !name.is_empty())
                    .unwrap_or_else(|| {
                        if id.0.is_empty() {
                            tr(lang, &Msg::UnknownRepo)
                        } else {
                            crate::cards_model::last_path_segment(&id.0)
                        }
                    })
            });
            let title = subbar_title(tab, lang, scope_name.as_deref());
            let warnings = self.ctl.model.warnings(&clock::local_hhmm);
            let connections = setup_status_summary(
                lang,
                self.ctl
                    .model
                    .editable()
                    .then_some(&self.ctl.model.health().setup),
                self.setup.harness_off(),
                warnings.len(),
            );
            let timeline_project = (tab == Tab::Flow)
                .then(|| {
                    timeline_project_for_scope(&projects, scope.as_ref(), &mut self.flow_project)
                })
                .flatten();
            let timeline_pill = timeline_project.map(|project| {
                let active_session = self
                    .workspace_state
                    .session
                    .as_deref()
                    .filter(|_| self.workspace_state.project.as_ref() == Some(&project.id));
                let tabs = session_tabs(&project.sessions, active_session, now);
                let resolved = super::atlas_wiring::resolve_timeline_session(&tabs).map(|(s, _)| s);
                timeline_session_pill_text(lang, project, resolved)
            });
            let timeline_pill_tooltip = timeline_project.and_then(|project| {
                crate::ui::url_label::format_repo_display(
                    project.name.as_deref(),
                    project.locator.as_deref().or(Some(project.id.0.as_str())),
                    false,
                )
                .and_then(|d| d.tooltip_target)
            });

            let mut page = div().flex().flex_col().gap_3().w_full();
            if timeline_controls_in_page {
                let (controls_el, nav) = timeline_page_controls(
                    theme,
                    lang,
                    timeline_pill.as_deref(),
                    timeline_pill_tooltip.as_deref(),
                    self.atlas.window,
                    self.atlas.layout,
                    window,
                    cx,
                    Self::on_atlas_action,
                );
                timeline_nav = Some(nav);
                page = page.child(controls_el);
            }
            #[cfg(test)]
            {
                self.last_timeline_nav = timeline_nav.clone();
            }
            if let Some(conn_banner) = self.conn_banner(cx) {
                page = page.child(conn_banner);
            }
            if let Some(banner) = self.banner(cx) {
                page = page.child(banner);
            }
            page = if settings {
                page.child(self.settings_content(&warnings, connections, cx))
            } else {
                let (banners, _) = self.repo_banners(&[], cx);
                page.children(banners).child(self.flow_content(
                    timeline_project,
                    content_width,
                    now,
                    cx,
                ))
            };
            let max_width = px(if settings { 880.0 } else { MAX_CENTER_WIDTH });
            let mut scroller = div()
                .id(SharedString::from(format!("workspace:{tab:?}")))
                .flex_1()
                .min_w_0()
                .min_h_0()
                .overflow_y_scroll()
                .p(px(PAGE_PADDING))
                .flex()
                .flex_col()
                .items_center()
                .child(page.flex_none().max_w(max_width));
            if tab == Tab::Flow {
                scroller = scroller.track_scroll(&self.timeline_scroll);
            } else if tab == Tab::Settings {
                scroller = scroller.track_scroll(&self.settings_scroll);
            }
            main_body = scroller.into_any_element();

            #[cfg(test)]
            let legend_hooks = (tab == Tab::Flow).then(LegendTestHooks::default);
            #[cfg(test)]
            {
                self.last_legend_hooks = legend_hooks.clone();
            }
            subbar_el = if tab == Tab::Flow {
                let legend = LegendControlSpec {
                    lang,
                    layout: self.atlas.layout,
                    legend_open: self.atlas.legend_open,
                    show_popover: self.legend_popover_visible(width),
                    popover_layout: self.timeline_legend_layout(height, stacked),
                    anchor_bounds: Rc::clone(&self.legend_anchor_bounds),
                    #[cfg(test)]
                    test_hooks: legend_hooks,
                };
                let handlers = TimelineHandlers {
                    on_atlas: Self::on_atlas_action,
                    on_legend_mouse_down: Self::on_legend_mouse_down,
                    on_legend_click: Self::on_legend_click,
                };
                let controls = if !timeline_controls_in_page {
                    timeline_controls(
                        theme,
                        TimelineControls {
                            lang,
                            session_pill: timeline_pill.as_deref(),
                            session_pill_tooltip: timeline_pill_tooltip.as_deref(),
                            window: self.atlas.window,
                            layout: self.atlas.layout,
                            legend,
                        },
                        cx,
                        handlers,
                    )
                } else {
                    timeline_legend_control(theme, legend, cx, handlers).into_any_element()
                };
                subbar(
                    theme,
                    lang,
                    title,
                    None,
                    Some(self.sidebar_open),
                    Some(self.workspace_state.inspector_open),
                    None,
                    controls,
                    cx,
                    Self::on_workspace_action,
                )
                .into_any_element()
            } else {
                cached_view(&subbar_entity, cached_style_subbar()).into_any_element()
            };
        }

        let mut canvas = div()
            .relative()
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .bg(rgb(theme.bg_canvas))
            .child(subbar_el);
        if tab == Tab::Agents {
            canvas = canvas.child(
                div()
                    .flex()
                    .flex_none()
                    .justify_center()
                    .w_full()
                    .px(px(PAGE_PADDING))
                    .pb(px(PULSE_BAR_GAP))
                    .child(cached_view(
                        &pulse_bar_entity,
                        cached_style_pulse_bar(MAX_CENTER_WIDTH),
                    )),
            );
        }
        let canvas = canvas.child(main_body);

        let mut inner_shell = div()
            .relative()
            .flex()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .size_full()
            .rounded(px(SHELL_RADIUS))
            .p(px(SHELL_BORDER))
            .overflow_hidden()
            .bg(rgb(theme.bg_canvas));
        if stacked {
            inner_shell = inner_shell.flex_col();
        }
        if let Some(sidebar_el) = custom_sidebar {
            inner_shell = inner_shell.child(sidebar_el);
        } else if let Some(layout) = sidebar_layout {
            if layout == SidebarPlacement::Docked {
                inner_shell =
                    inner_shell.child(cached_view(&sidebar_entity, cached_style_sidebar_docked()));
            } else {
                inner_shell = inner_shell.child(sidebar_entity);
            }
        }
        inner_shell = inner_shell.child(canvas);
        if side_inspector {
            if tab == Tab::Knowledge {
                let body = knowledge_inspector_body(
                    theme,
                    lang,
                    &self.knowledge,
                    cx,
                    Self::on_knowledge_action,
                );
                let hint = knowledge_inspector_empty_hint(theme, lang, self.knowledge.kind());
                inner_shell = inner_shell.child(inspector_column_with_hint(
                    theme,
                    lang,
                    body,
                    Some(hint),
                    cx,
                    Self::on_card_action,
                ));
            } else {
                inner_shell =
                    inner_shell.child(cached_view(&inspector_entity, cached_style_inspector()));
            }
        }
        inner_shell = inner_shell.child(shell_frame_overlay(
            theme.bg_shell,
            theme.border_subtle,
            SHELL_RADIUS,
        ));
        let nav_rail = cached_view(&rail_entity, cached_style_rail());
        let mut inner_wrap = div()
            .flex()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .pr(px(SHELL_INSET))
            .pb(px(SHELL_INSET))
            .child(inner_shell);
        if !self.last_caption_mode.has_custom_caption() {
            inner_wrap = inner_wrap.pt(px(SHELL_INSET));
        }
        let shell = div()
            .flex()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .w_full()
            .bg(rgb(theme.bg_shell))
            .child(nav_rail)
            .child(inner_wrap);
        (
            shell.into_any_element(),
            WorkspaceNav {
                activity: activity_nav,
                sidebar: sidebar_nav,
                timeline: timeline_nav,
                onboarding: None,
            },
        )
    }

    fn conn_banner(&self, cx: &mut Context<Self>) -> Option<gpui::Stateful<Div>> {
        let conn = self.ctl.model.conn();
        let (msg, retryable) = conn.banner_msg()?;
        let theme = self.theme_mode.palette();
        let lang = self.ctl.ui_lang;
        let (bg, border, fg) = if conn.is_inactive() {
            (
                theme.banner_danger_bg,
                theme.banner_danger_border,
                theme.status_failed.fg,
            )
        } else {
            (
                theme.banner_attention_bg,
                theme.banner_attention_border,
                theme.status_attention.fg,
            )
        };
        let mut banner = div()
            .id("conn-banner")
            .flex()
            .flex_wrap()
            .items_center()
            .justify_between()
            .gap_2()
            .px_3()
            .py_2()
            .rounded(px(8.0))
            .bg(bg)
            .border_hairline()
            .border_color(border)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_sm()
                    .text_color(rgb(fg))
                    .child(tr(lang, &msg)),
            );
        if retryable {
            banner = banner.child(kit::button(
                theme,
                SharedString::from("conn-reconnect"),
                workspace_text(lang, "Reconnect", "Hubungkan ulang").to_string(),
                kit::Weight::Primary,
                !self.ctl.state.is_connecting(),
                cx.listener(|this, _, _, cx| this.reconnect(cx)),
            ));
        }
        Some(banner)
    }

    fn appearance_section(&self, cx: &mut Context<Self>) -> Div {
        let theme = self.theme_mode.palette();
        let lang = self.ctl.ui_lang;
        let (section_title, row_title, row_note) = appearance_copy(lang);
        let options: Vec<AnyElement> = [
            ThemePreference::Auto,
            ThemePreference::Dark,
            ThemePreference::Light,
        ]
        .into_iter()
        .map(|pref| {
            let label = theme_pref_label(lang, pref);
            kit::segment(
                theme,
                SharedString::from(format!("theme:{pref:?}")),
                label.to_string(),
                self.theme_pref == pref,
                true,
                cx.listener(move |this, _, window, cx| {
                    this.on_workspace_action(WorkspaceAction::SetTheme(pref), window, cx);
                }),
            )
            .min_w(px(24.0))
            .min_h(px(24.0))
            .flex()
            .items_center()
            .justify_center()
            .into_any_element()
        })
        .collect();
        let active_lang = self
            .ctl
            .model
            .settings()
            .map(|s| s.lang)
            .unwrap_or(self.lang_pref);
        let lang_options: Vec<AnyElement> = [
            (rocky_proto::settings::Lang::Auto, Msg::LangAuto),
            (rocky_proto::settings::Lang::En, Msg::LangEn),
            (rocky_proto::settings::Lang::Id, Msg::LangId),
        ]
        .into_iter()
        .map(|(value, label)| {
            kit::segment(
                theme,
                SharedString::from(format!("lang:{value:?}")),
                tr(lang, &label),
                active_lang == value,
                true,
                cx.listener(move |this, _, _, cx| this.choose_lang(value, cx)),
            )
            .min_w(px(24.0))
            .min_h(px(24.0))
            .flex()
            .items_center()
            .justify_center()
            .into_any_element()
        })
        .collect();
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(kit::section(theme, section_title.to_string(), None))
            .child(kit::group(
                theme,
                vec![
                    kit::row(
                        theme,
                        row_title,
                        Some(row_note.to_string()),
                        Some(kit::segments(theme, options).into_any_element()),
                    )
                    .into_any_element(),
                    kit::row(
                        theme,
                        tr(lang, &Msg::Setup(SetupMsg::SettingsLanguage)),
                        Some(tr(lang, &Msg::Setup(SetupMsg::SettingsLanguageNote))),
                        Some(kit::segments(theme, lang_options).into_any_element()),
                    )
                    .into_any_element(),
                ],
            ))
    }

    fn settings_content(
        &mut self,
        warnings: &[Msg],
        summary: String,
        cx: &mut Context<Self>,
    ) -> Div {
        let theme = self.theme_mode.palette();
        let lang = self.ctl.ui_lang;
        let rows = self.setup.connection_rows(&self.ctl.model.health().setup);
        let other_warnings = unassigned_connection_notices(&rows, warnings);
        let mut page = div()
            .flex()
            .flex_col()
            .gap_3()
            .child(self.appearance_section(cx))
            .child(self.connections_panel(summary, cx));
        if !other_warnings.is_empty() {
            page = page.child(setup_diagnostics(
                theme,
                lang,
                &other_warnings,
                self.home_dir.as_deref(),
            ));
        }
        page.child(self.settings_panel(cx))
            .child(self.setup_panel(cx))
            .child(div().flex().justify_end().pb_3().child(kit::button(
                theme,
                SharedString::from("quit"),
                tr(lang, &Msg::MenuQuit),
                kit::Weight::Normal,
                true,
                cx.listener(|this, _, _, cx| this.quit(cx)),
            )))
    }

    pub(super) fn selected_activity(&self, now: u64) -> Option<ActivityId> {
        if !matches!(self.ctl.view, View::CardDetail | View::BlockDiff) {
            return None;
        }
        self.card_detail
            .as_ref()
            .map(|d| ActivityId::Card(d.card_id().into()))
            .or_else(|| {
                self.live_detail
                    .as_ref()
                    .and_then(|live| live.activity_id(&self.linger, now))
            })
    }

    fn current_live_detail(&self, now: u64) -> Option<LiveDetail> {
        self.live_detail
            .as_ref()?
            .detail(&self.ctl.model, self.ctl.ui_lang, now)
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn build_inspector_body<T: 'static>(
        &self,
        theme: &'static ThemePalette,
        groups: &ActivityGroups,
        selected: Option<&ActivityId>,
        now: u64,
        cx: &mut Context<T>,
        on: OnCardAction<T>,
        on_inbox: OnInboxAction<T>,
    ) -> Div {
        if let Some(triage_item) = self.attention.selected_triage_item() {
            return triage_inspector(
                theme,
                self.ctl.ui_lang,
                triage_item,
                self.attention.is_item_busy(&triage_item.id),
                self.attention.error(),
                self.attention.can_retry(),
                self.attention.retire_single_asked(&triage_item.id),
                now,
                true,
                cx,
                on_inbox,
                on,
            );
        }
        let preview = selected.and_then(|id| groups.find(id));
        let live = self.current_live_detail(now);
        let harness = preview
            .and_then(|row| row.harness.as_deref())
            .or_else(|| live.as_ref().and_then(|live| live.harness.as_deref()))
            .or_else(|| {
                let DetailState::Ready(view) = self.card_detail.as_ref()?.state() else {
                    return None;
                };
                harness_for(
                    self.ctl.model.agents(),
                    &view.summary.project_id,
                    &view.summary.key,
                )
            });
        let inbox_banner = self.attention.selected_risky_item().map(|item| {
            risky_inspector_banner(
                theme,
                self.ctl.ui_lang,
                item,
                self.attention.is_item_busy(&item.id),
                self.attention.error(),
                self.attention.can_retry(),
                cx,
                on_inbox,
            )
            .into_any_element()
        });
        inspector(
            theme,
            self.ctl.ui_lang,
            Selection {
                detail: self.card_detail.as_ref(),
                live: live.as_ref(),
                preview: preview.map(|row| &row.summary),
                harness,
                grace: preview
                    .and_then(|row| row.grace)
                    .or_else(|| live.as_ref().and_then(|live| live.grace)),
                inbox_banner,
            },
            now,
            cx,
            on,
        )
    }

    fn sync_diff_list_state(&mut self) {
        let next = self
            .block_diff
            .as_ref()
            .and_then(|diff| match diff.state() {
                DiffState::Page { lines, page, .. } => Some(super::DiffListKey {
                    card_id: diff.card_id().to_owned(),
                    seq: diff.seq(),
                    page: *page,
                    lines_len: lines.len(),
                    open_syntax_note: diff.open_syntax_note(),
                }),
                _ => None,
            });
        if self.diff_list_key == next {
            return;
        }
        match (&self.diff_list_key, &next) {
            (Some(a), Some(b))
                if a.card_id == b.card_id
                    && a.seq == b.seq
                    && a.page == b.page
                    && a.lines_len == b.lines_len =>
            {
                // Same diff page, only a syntax note expanded/collapsed: remeasure while keeping scroll.
                let top = self.diff_list.logical_scroll_top();
                self.diff_list.splice(0..b.lines_len, b.lines_len);
                self.diff_list.scroll_to(top);
            }
            (_, Some(b)) => {
                self.diff_list.reset(b.lines_len);
            }
            (_, None) => {
                self.diff_list.reset(0);
            }
        }
        self.diff_list_key = next;
    }

    fn card_overlay(
        &mut self,
        theme: &'static ThemePalette,
        now: u64,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let lang = self.ctl.ui_lang;
        if self.active_tab() == Tab::Knowledge {
            let key = self
                .knowledge
                .selected_id()
                .map(|id| format!("knowledge:{id}"))
                .unwrap_or_else(|| "knowledge".to_string());
            let leading = modal_title(theme, knowledge_text(lang, &KnowledgeMsg::InspectorTitle))
                .into_any_element();
            let body = knowledge_inspector_body(
                theme,
                lang,
                &self.knowledge,
                cx,
                Self::on_knowledge_action,
            )
            .map(|(_, b)| b.into_any_element())
            .unwrap_or_else(|| {
                div()
                    .p(px(14.0))
                    .child(knowledge_inspector_empty_hint(
                        theme,
                        lang,
                        self.knowledge.kind(),
                    ))
                    .into_any_element()
            });
            let top_inset = if self.last_caption_mode.has_custom_caption() {
                TITLE_BAR_H
            } else {
                0.0
            };
            return card_modal(
                theme,
                lang,
                &key,
                leading,
                body,
                &self.modal_focus,
                top_inset,
                cx,
                Self::close_modal,
            )
            .into_any_element();
        }
        self.sync_diff_list_state();
        let live = self.current_live_detail(now);
        let selected_triage = self.attention.selected_triage_item().cloned();
        let selected_risky = self.attention.selected_risky_item().cloned();
        let key = selected_triage
            .as_ref()
            .map(|item| format!("inbox-triage:{}", item.id))
            .or_else(|| {
                self.selected_activity(now)
                    .or_else(|| {
                        let summary = &live.as_ref()?.summary;
                        Some(ActivityId::Live(
                            summary.project_id.clone(),
                            summary.key.clone(),
                        ))
                    })
                    .map(|id| format!("{id:?}"))
            })
            .unwrap_or_default();
        let is_diff = self.ctl.view == View::BlockDiff;
        let leading = if is_diff {
            back_button(
                theme,
                "diff-back",
                card_text(lang, &CardMsg::BackDone),
                |this: &mut Self, window, cx| {
                    this.on_card_action(CardAction::BackFromDiff, window, cx)
                },
                cx,
            )
            .into_any_element()
        } else if selected_triage.is_some() {
            modal_title(theme, inbox_text(lang, &InboxMsg::InspectorRuleTitle)).into_any_element()
        } else {
            modal_title(theme, card_text(lang, &CardMsg::CardModalTitle)).into_any_element()
        };
        let body = if is_diff {
            block_diff_view(
                theme,
                lang,
                self.card_detail.as_ref(),
                self.block_diff.as_ref(),
                &self.syntax_glossary,
                &self.diff_list,
                cx,
                Self::on_card_action,
            )
            .into_any_element()
        } else if let Some(triage_item) = selected_triage.as_ref() {
            triage_inspector(
                theme,
                lang,
                triage_item,
                self.attention.is_item_busy(&triage_item.id),
                self.attention.error(),
                self.attention.can_retry(),
                self.attention.retire_single_asked(&triage_item.id),
                now,
                false,
                cx,
                Self::on_inbox_action,
                Self::on_card_action,
            )
            .into_any_element()
        } else if let Some(live) = live {
            div()
                .flex()
                .flex_col()
                .gap_2()
                .child(
                    div()
                        .text_lg()
                        .font_weight(FontWeight::MEDIUM)
                        .child(live.summary.title.clone()),
                )
                .child(live_body(theme, lang, &live, cx, Self::on_card_action))
                .into_any_element()
        } else if self.card_detail.is_some() {
            let detail_el = card_detail_view(
                theme,
                lang,
                self.card_detail.as_ref(),
                cx,
                Self::on_card_action,
            )
            .into_any_element();
            if let Some(risky_item) = selected_risky.as_ref() {
                let banner = risky_inspector_banner(
                    theme,
                    lang,
                    risky_item,
                    self.attention.is_item_busy(&risky_item.id),
                    self.attention.error(),
                    self.attention.can_retry(),
                    cx,
                    Self::on_inbox_action,
                );
                div()
                    .flex()
                    .flex_col()
                    .gap_3()
                    .child(banner)
                    .child(detail_el)
                    .into_any_element()
            } else {
                detail_el
            }
        } else {
            inspector_hint(theme, lang).into_any_element()
        };
        let top_inset = if self.last_caption_mode.has_custom_caption() {
            TITLE_BAR_H
        } else {
            0.0
        };
        card_modal(
            theme,
            lang,
            &key,
            leading,
            body,
            &self.modal_focus,
            top_inset,
            cx,
            Self::close_modal,
        )
        .into_any_element()
    }
}

fn theme_pref_label(lang: UiLang, pref: ThemePreference) -> &'static str {
    match pref {
        ThemePreference::Auto => workspace_text(lang, "Auto", "Otomatis"),
        ThemePreference::Dark => workspace_text(lang, "Dark", "Gelap"),
        ThemePreference::Light => workspace_text(lang, "Light", "Terang"),
    }
}

fn appearance_copy(lang: UiLang) -> (&'static str, &'static str, &'static str) {
    (
        workspace_text(lang, "Appearance", "Tampilan"),
        workspace_text(lang, "Theme", "Tema"),
        workspace_text(
            lang,
            "Auto follows your system appearance.",
            "Otomatis mengikuti tampilan sistem Anda.",
        ),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn appearance_settings_copy_renders_en_and_id() {
        assert_eq!(
            appearance_copy(UiLang::En),
            (
                "Appearance",
                "Theme",
                "Auto follows your system appearance.",
            )
        );
        assert_eq!(
            appearance_copy(UiLang::Id),
            (
                "Tampilan",
                "Tema",
                "Otomatis mengikuti tampilan sistem Anda.",
            )
        );
        assert_eq!(theme_pref_label(UiLang::En, ThemePreference::Auto), "Auto");
        assert_eq!(
            theme_pref_label(UiLang::Id, ThemePreference::Auto),
            "Otomatis"
        );
        assert_eq!(theme_pref_label(UiLang::En, ThemePreference::Dark), "Dark");
        assert_eq!(theme_pref_label(UiLang::Id, ThemePreference::Dark), "Gelap");
        assert_eq!(
            theme_pref_label(UiLang::En, ThemePreference::Light),
            "Light"
        );
        assert_eq!(
            theme_pref_label(UiLang::Id, ThemePreference::Light),
            "Terang"
        );
    }

    #[test]
    fn shell_frame_geometry_aligns_cutout_arc_and_clamps_small_bounds() {
        let bounds = Bounds::new(point(px(54.0), px(44.0)), size(px(800.0), px(600.0)));
        let geom = shell_frame_geometry(bounds, SHELL_RADIUS).expect("valid shell bounds");
        assert_eq!(geom.radius, SHELL_RADIUS);
        // Each cutout circle shares its corner's arc center with the 1 px outer border.
        let r = px(SHELL_RADIUS);
        let arc_centers = [
            bounds.origin + point(r, r),
            point(bounds.bottom_right().x - r, bounds.origin.y + r),
            point(bounds.origin.x + r, bounds.bottom_right().y - r),
            bounds.bottom_right() - point(r, r),
        ];
        for (cutout, center) in geom.cutout_bounds.iter().zip(arc_centers) {
            assert_eq!(
                cutout.origin + point(px(geom.cutout_radius), px(geom.cutout_radius)),
                center
            );
        }
        // Cutout quads stay corner-local: their area does not grow with the shell.
        let huge = Bounds::new(point(px(54.0), px(44.0)), size(px(3800.0), px(2100.0)));
        let huge_geom = shell_frame_geometry(huge, SHELL_RADIUS).expect("valid shell bounds");
        for (a, b) in geom
            .cutout_bounds
            .iter()
            .zip(huge_geom.cutout_bounds.iter())
        {
            assert_eq!(a.size, b.size);
            assert!(f32::from(a.size.width) <= 4.0 * SHELL_RADIUS);
        }
        // Border draws stay local too: corner rings keep their size, and each
        // straight edge is 1 px thick, so no border draw covers the interior.
        for (a, b) in geom
            .border_corners
            .iter()
            .zip(huge_geom.border_corners.iter())
        {
            assert_eq!(a.size, b.size);
            assert_eq!(a.size, size(px(2.0 * SHELL_RADIUS), px(2.0 * SHELL_RADIUS)));
        }
        for edge in huge_geom.border_edges {
            let thin = f32::from(edge.size.width).min(f32::from(edge.size.height));
            assert_eq!(thin, SHELL_RADIUS);
            for mask in huge_geom.corner_masks {
                assert!(!edge.intersects(&mask), "edge overlaps a corner mask");
            }
        }
        // Cutout inner arc sits at `r - 0.5`: transparent inside `r - 1.0`, opaque outside `r`.
        assert_eq!(geom.cutout_radius - geom.cutout_border, SHELL_RADIUS - 0.5);
        // Cutout outer circle encloses the sharp corner vertex at `r * sqrt(2)`.
        assert!(geom.cutout_radius > SHELL_RADIUS * std::f32::consts::SQRT_2);
        for mask in geom.corner_masks {
            assert_eq!(mask.size, size(px(SHELL_RADIUS), px(SHELL_RADIUS)));
            assert!(mask.origin.x >= bounds.origin.x && mask.origin.y >= bounds.origin.y);
            assert!(
                mask.bottom_right().x <= bounds.bottom_right().x
                    && mask.bottom_right().y <= bounds.bottom_right().y
            );
        }

        let small = Bounds::new(point(px(0.0), px(0.0)), size(px(12.0), px(16.0)));
        assert_eq!(
            shell_frame_geometry(small, SHELL_RADIUS).unwrap().radius,
            6.0
        );
        assert!(
            shell_frame_geometry(
                Bounds::new(point(px(0.0), px(0.0)), size(px(0.0), px(100.0))),
                SHELL_RADIUS
            )
            .is_none()
        );
    }

    #[test]
    fn activity_controls_move_to_feed_at_480_and_1020_with_side_inspector() {
        // 480 px minimum viewport (stacked sidebar, overlay inspector).
        let at_480 = workspace_canvas_width(480.0, true, false);
        assert_eq!(at_480, 480.0 - SHELL_CHROME_W);
        assert!(!crate::ui::subbar::activity_controls_fit_subbar(at_480));

        // 1020 px with the side inspector open, both with sidebar docked and closed.
        let at_1020_docked = workspace_canvas_width(1020.0, false, true);
        assert_eq!(
            at_1020_docked,
            1020.0 - SHELL_CHROME_W - SIDEBAR_WIDTH - INSPECTOR_SLOT_WIDTH
        );
        assert!(!crate::ui::subbar::activity_controls_fit_subbar(
            at_1020_docked
        ));

        let at_1020_sidebar_closed = workspace_canvas_width(1020.0, true, true);
        assert_eq!(
            at_1020_sidebar_closed,
            1020.0 - SHELL_CHROME_W - INSPECTOR_SLOT_WIDTH
        );
        assert!(!crate::ui::subbar::activity_controls_fit_subbar(
            at_1020_sidebar_closed
        ));

        // 1120 px default window with sidebar docked and inspector closed keeps controls in subbar.
        let at_1120_default = workspace_canvas_width(1120.0, false, false);
        assert_eq!(at_1120_default, 1120.0 - SHELL_CHROME_W - SIDEBAR_WIDTH);
        assert!(crate::ui::subbar::activity_controls_fit_subbar(
            at_1120_default
        ));
    }

    #[test]
    fn activity_feed_keeps_usable_height_at_minimum_window_with_stacked_sidebar() {
        let min_h = super::super::window::WINDOW_MIN_H;
        let cap_at_min = stacked_sidebar_max_height(min_h, true);
        assert!(cap_at_min > 0.0);
        assert!(cap_at_min < crate::ui::sidebar::STACKED_SIDEBAR_MAX_H);
        let remaining = activity_feed_min_height(min_h, true);
        assert!(
            remaining >= MIN_FEED_H,
            "expected at least {MIN_FEED_H} px feed height at 480x420 with stacked sidebar expanded, got {remaining}"
        );

        // When the window has enough height, the stacked sidebar keeps its full 260 px cap.
        let full_room_h = workspace_vertical_chrome(true)
            + MIN_FEED_H
            + crate::ui::sidebar::STACKED_SIDEBAR_MAX_H;
        assert_eq!(
            stacked_sidebar_max_height(full_room_h, true),
            crate::ui::sidebar::STACKED_SIDEBAR_MAX_H
        );
        assert!(
            stacked_sidebar_max_height(full_room_h - 1.0, true)
                < crate::ui::sidebar::STACKED_SIDEBAR_MAX_H
        );
        assert_eq!(
            stacked_sidebar_max_height(720.0, true),
            crate::ui::sidebar::STACKED_SIDEBAR_MAX_H
        );
        assert!(activity_feed_min_height(720.0, true) >= MIN_FEED_H);

        // Without the Pulse bar (Timeline), the stacked sidebar gets more room while still preserving MIN_FEED_H.
        let timeline_cap = stacked_sidebar_max_height(min_h, false);
        assert!(timeline_cap > cap_at_min);
        assert!(min_h - workspace_vertical_chrome(false) - timeline_cap >= MIN_FEED_H);
    }
}
