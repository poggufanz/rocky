//! Workspace sidebar: repositories, agents, timeline sessions, and daemon footer.

use std::cell::RefCell;
use std::cmp::Reverse;
use std::ops::Range;
use std::rc::Rc;

use gpui::prelude::*;
use gpui::{
    Bounds, Context, Div, FocusHandle, FontWeight, Pixels, ScrollHandle, ScrollStrategy,
    SharedString, Stateful, UniformListScrollHandle, Window, div, point, px, rgb, svg,
    uniform_list,
};

use crate::atlas_model::ProjectId;
use crate::cards_model::{ActivityGroups, StatusFilter, TooltipLine};
use crate::cards_nav::reveal_row_offset;
use crate::clock::relative_time;
use crate::flow_model::{SessionTab, WorkspaceProject, remember_flow_project, session_tabs};
use crate::i18n::{InboxMsg, Msg, UiLang, inbox_text, tr, workspace_text};
use crate::theme_pref::ThemePreference;
use crate::ui::harness::{HarnessKind, harness_icon_with_theme, session_badge_tooltip};
use crate::ui::settings_kit as kit;
use crate::ui::status::{dot_el, status_marker};
use crate::ui::theme::{HairlineExt, StatusColors, ThemeMode, ThemePalette};
use crate::ui::title_bar::Tab;
use crate::ui::tooltip::{
    TOOLTIP_URL_MAX_W_PX, TooltipPlacement, TooltipSpec, TooltipTone, live_tooltip_spec, mono_font,
    with_rocky_tooltip,
};
use crate::ui::url_label::{
    format_repo_display, repo_tooltip_spec, shorten_inline_targets_text, wrap_url_for_tooltip,
};
use crate::view::Conn;

pub const SIDEBAR_WIDTH: f32 = 220.0;
pub const COMPACT_BELOW: f32 = 640.0;
pub const STACKED_SIDEBAR_MAX_H: f32 = 260.0;
pub const SIDEBAR_AGENTS_MAX: usize = 8;
const ROW_TEXT_SIZE: f32 = 13.5;
const EARLIER_ROW_STRIDE: f32 = 32.0;
const EARLIER_LIST_MAX_H: f32 = 320.0;

#[derive(Clone, PartialEq, Eq, Debug)]
pub enum WorkspaceAction {
    Navigate(Tab),
    Filter(StatusFilter),
    Project(Option<ProjectId>),
    Session(ProjectId, String),
    InboxFocus,
    ToggleSidebar,
    ToggleProjects,
    ToggleEarlier,
    ToggleInspector,
    ToggleTheme,
    SetTheme(ThemePreference),
    Connections,
    HelpMouseDown,
    HelpClick { is_mouse: bool },
}

pub type OnWorkspaceAction<T> = fn(&mut T, WorkspaceAction, &mut Window, &mut Context<T>);

/// How the sidebar sits inside the inner shell for the current tab, width, and toggle state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SidebarPlacement {
    /// Side column beside the canvas (`width >= COMPACT_BELOW`).
    Docked,
    /// Stacked block above the canvas (`width < COMPACT_BELOW`).
    Stacked,
}

/// Computes sidebar visibility and placement from the active tab, window width, and open toggle.
pub fn sidebar_placement(tab: Tab, width: f32, open: bool) -> Option<SidebarPlacement> {
    if tab == Tab::Settings || !open {
        return None;
    }
    Some(if width >= COMPACT_BELOW {
        SidebarPlacement::Docked
    } else {
        SidebarPlacement::Stacked
    })
}

/// True when the sidebar renders as a docked side column beside the canvas.
pub fn sidebar_docked(tab: Tab, width: f32, open: bool) -> bool {
    sidebar_placement(tab, width, open) == Some(SidebarPlacement::Docked)
}

/// Resolves the project shown on Timeline: explicit scope wins, otherwise the remembered project.
pub(crate) fn timeline_project_for_scope<'a>(
    projects: &'a [WorkspaceProject],
    scope: Option<&ProjectId>,
    remembered: &mut Option<ProjectId>,
) -> Option<&'a WorkspaceProject> {
    if let Some(id) = scope {
        projects.iter().find(|project| &project.id == id)
    } else {
        remember_flow_project(remembered, projects);
        projects
            .iter()
            .find(|project| Some(&project.id) == remembered.as_ref())
    }
}

struct TimelineRepoRow<'a> {
    project: &'a WorkspaceProject,
    selected: bool,
    action: WorkspaceAction,
}

fn timeline_repo_rows<'a>(
    projects: &'a [WorkspaceProject],
    active: Option<&WorkspaceProject>,
) -> Vec<TimelineRepoRow<'a>> {
    projects
        .iter()
        .map(|project| TimelineRepoRow {
            project,
            selected: active.is_some_and(|current| current.id == project.id),
            action: WorkspaceAction::Project(Some(project.id.clone())),
        })
        .collect()
}

/// Computes the target vertical scroll offset to reveal the focused sidebar row, if any.
pub(crate) fn reveal_focused_offset(
    focused_index: Option<usize>,
    rows: &[Option<Range<f32>>],
    viewport: Range<f32>,
    offset_y: f32,
    max_offset: f32,
) -> Option<f32> {
    let row = rows.get(focused_index?)?.clone()?;
    Some(reveal_row_offset(row, viewport, offset_y, max_offset))
}

#[cfg(test)]
pub(crate) type RecordedClick = Rc<dyn Fn(&gpui::ClickEvent, &mut Window, &mut gpui::App)>;

/// Result of handling a keyboard navigation or activation key while focus is in the virtual Earlier list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum VirtualEarlierKeyOutcome {
    Moved,
    Activate(WorkspaceAction),
}

fn virtual_earlier_outer_band(
    container: Range<f32>,
    viewport: Range<f32>,
    item_ix: usize,
    item_count: usize,
    inner_scroll_top: f32,
    strategy: ScrollStrategy,
) -> Range<f32> {
    let container_h = container.end - container.start;
    let viewport_h = viewport.end - viewport.start;
    if container_h <= viewport_h || item_count == 0 {
        return container;
    }
    let stride = EARLIER_ROW_STRIDE;
    let max_inner_scroll = (item_count as f32 * stride - container_h).max(0.0);
    let inner_top = inner_scroll_top.clamp(0.0, max_inner_scroll);
    let item_top = item_ix as f32 * stride;
    let item_bottom = item_top + stride;
    let next_inner_top = if item_top >= inner_top && item_bottom <= inner_top + container_h {
        inner_top
    } else {
        match strategy {
            ScrollStrategy::Top => item_top,
            ScrollStrategy::Bottom => (item_bottom - container_h).max(0.0),
            ScrollStrategy::Center => (item_top - (container_h - stride) * 0.5).max(0.0),
        }
        .clamp(0.0, max_inner_scroll)
    };
    let rel_top = (item_top - next_inner_top).clamp(0.0, (container_h - stride).max(0.0));
    let row_top = container.start + rel_top;
    row_top..(row_top + stride).min(container.end)
}

#[derive(Clone)]
struct VirtualEarlierNav {
    toggle_focus: FocusHandle,
    container_bounds: Rc<RefCell<Option<Bounds<Pixels>>>>,
    scroll: Option<UniformListScrollHandle>,
    handles: Rc<Vec<FocusHandle>>,
    actions: Rc<Vec<WorkspaceAction>>,
}

impl VirtualEarlierNav {
    fn focused_index(&self, window: &Window) -> Option<usize> {
        self.handles
            .iter()
            .position(|handle| handle.is_focused(window))
    }

    fn reveal_item(&self, ix: usize, strategy: ScrollStrategy, outer_scroll: &ScrollHandle) {
        let inner_scroll_top = self
            .scroll
            .as_ref()
            .map(|scroll| (-f32::from(scroll.0.borrow().base_handle.offset().y)).max(0.0))
            .unwrap_or(0.0);
        if let Some(scroll) = self.scroll.as_ref() {
            scroll.scroll_to_item(ix, strategy);
        }
        if let Some(rect) = *self.container_bounds.borrow() {
            let viewport = outer_scroll.bounds();
            let offset = outer_scroll.offset();
            let viewport_range = f32::from(viewport.top())..f32::from(viewport.bottom());
            let band = virtual_earlier_outer_band(
                f32::from(rect.top())..f32::from(rect.bottom()),
                viewport_range.clone(),
                ix,
                self.handles.len(),
                inner_scroll_top,
                strategy,
            );
            let y = reveal_row_offset(
                band,
                viewport_range,
                f32::from(offset.y),
                f32::from(outer_scroll.max_offset().height),
            );
            outer_scroll.set_offset(point(offset.x, px(y)));
        }
    }
}

/// Tracks sidebar focus handles and unscrolled row bounds so Tab/Shift+Tab reveals off-screen rows.
#[derive(Default, Clone)]
pub(crate) struct SidebarNavigation {
    focus: Vec<FocusHandle>,
    bounds: Rc<RefCell<Vec<Option<Bounds<Pixels>>>>>,
    virtual_earlier: Option<VirtualEarlierNav>,
    #[cfg(test)]
    keys: Vec<SharedString>,
    #[cfg(test)]
    clicks: Vec<Option<RecordedClick>>,
}

impl SidebarNavigation {
    pub(crate) fn register_keyed(
        &mut self,
        key: SharedString,
        window: &mut Window,
        cx: &mut gpui::App,
    ) -> (usize, FocusHandle) {
        let focus = window.use_keyed_state(key.clone(), cx, |_, cx| {
            cx.focus_handle().tab_index(0).tab_stop(true)
        });
        let index = self.focus.len();
        let handle = focus.read(cx).clone();
        self.focus.push(handle.clone());
        self.bounds.borrow_mut().push(None);
        #[cfg(test)]
        {
            self.keys.push(key);
            self.clicks.push(None);
        }
        (index, handle)
    }

    #[cfg(test)]
    pub(crate) fn record_click(&mut self, index: usize, handler: RecordedClick) {
        if let Some(slot) = self.clicks.get_mut(index) {
            *slot = Some(handler);
        }
    }

    #[cfg(test)]
    pub(crate) fn bounds_of(&self, key: &str) -> Option<Bounds<Pixels>> {
        let index = self.keys.iter().position(|k| k.as_ref() == key)?;
        *self.bounds.borrow().get(index)?
    }

    #[cfg(test)]
    pub(crate) fn click_handler_of(&self, key: &str) -> Option<RecordedClick> {
        let index = self.keys.iter().position(|k| k.as_ref() == key)?;
        self.clicks.get(index)?.clone()
    }

    #[cfg(test)]
    pub(crate) fn focus_handle_of(&self, key: &str) -> Option<&FocusHandle> {
        let index = self.keys.iter().position(|k| k.as_ref() == key)?;
        self.focus.get(index)
    }

    #[cfg(test)]
    pub(crate) fn registered_keys(&self) -> &[SharedString] {
        &self.keys
    }

    fn register<T: 'static>(
        &mut self,
        id: &str,
        window: &mut Window,
        cx: &mut Context<T>,
    ) -> (usize, FocusHandle) {
        self.register_keyed(
            SharedString::from(format!("sidebar-focus:{id}")),
            window,
            cx,
        )
    }

    pub(crate) fn capture_item(
        &self,
        index: usize,
        full_width: bool,
        child: impl IntoElement,
    ) -> Div {
        let bounds = Rc::clone(&self.bounds);
        let wrapper = if full_width {
            div().w_full().min_w_0()
        } else {
            div().flex_none()
        };
        wrapper
            .on_children_prepainted(move |children, window, _| {
                if let Some(mut row) = children.into_iter().next() {
                    row.origin -= window.element_offset();
                    if let Some(slot) = bounds.borrow_mut().get_mut(index) {
                        *slot = Some(row);
                    }
                }
            })
            .child(child)
    }

    fn capture_row(&self, index: usize, child: impl IntoElement) -> Div {
        self.capture_item(index, true, child)
    }

    /// Scrolls the sidebar minimally so whichever sidebar row currently has focus stays visible.
    pub(crate) fn reveal_focused(&self, scroll: &ScrollHandle, window: &Window) -> bool {
        let focused = self
            .focus
            .iter()
            .position(|handle| handle.is_focused(window));
        let bounds = self.bounds.borrow();
        let rows: Vec<Option<Range<f32>>> = bounds
            .iter()
            .map(|slot| slot.map(|row| f32::from(row.top())..f32::from(row.bottom())))
            .collect();
        let viewport = scroll.bounds();
        let offset = scroll.offset();
        let Some(y) = reveal_focused_offset(
            focused,
            &rows,
            f32::from(viewport.top())..f32::from(viewport.bottom()),
            f32::from(offset.y),
            f32::from(scroll.max_offset().height),
        ) else {
            return false;
        };
        scroll.set_offset(point(offset.x, px(y)));
        true
    }

    fn register_virtual_earlier(
        &mut self,
        toggle_focus: FocusHandle,
        container_bounds: Rc<RefCell<Option<Bounds<Pixels>>>>,
        scroll: Option<UniformListScrollHandle>,
        handles: Rc<Vec<FocusHandle>>,
        actions: Rc<Vec<WorkspaceAction>>,
    ) {
        self.virtual_earlier = Some(VirtualEarlierNav {
            toggle_focus,
            container_bounds,
            scroll,
            handles,
            actions,
        });
    }

    #[cfg(test)]
    pub(crate) fn earlier_focus_handles(&self) -> &[FocusHandle] {
        self.virtual_earlier
            .as_ref()
            .map(|nav| nav.handles.as_slice())
            .unwrap_or(&[])
    }

    /// Steps Tab / Shift+Tab across the virtualized Earlier list so off-screen sessions remain reachable.
    ///
    /// Returns `true` when focus moved inside the Earlier list (or back to its toggle),
    /// or `false` when normal window focus traversal should run (e.g. leaving the last item).
    pub(crate) fn step_virtual_tab(
        &self,
        backwards: bool,
        outer_scroll: &ScrollHandle,
        window: &mut Window,
    ) -> bool {
        let Some(earlier) = self.virtual_earlier.as_ref() else {
            return false;
        };
        if earlier.handles.is_empty() {
            return false;
        }
        if !backwards && earlier.toggle_focus.is_focused(window) {
            earlier.handles[0].focus(window);
            earlier.reveal_item(0, ScrollStrategy::Top, outer_scroll);
            return true;
        }
        let Some(ix) = earlier.focused_index(window) else {
            return false;
        };
        if backwards {
            if ix > 0 {
                earlier.handles[ix - 1].focus(window);
                earlier.reveal_item(ix - 1, ScrollStrategy::Top, outer_scroll);
            } else {
                earlier.toggle_focus.focus(window);
                self.reveal_focused(outer_scroll, window);
            }
            true
        } else if ix + 1 < earlier.handles.len() {
            earlier.handles[ix + 1].focus(window);
            earlier.reveal_item(ix + 1, ScrollStrategy::Bottom, outer_scroll);
            true
        } else {
            false
        }
    }

    /// Reveals the focused sidebar row after a window-level Tab/Shift+Tab step.
    ///
    /// When Shift+Tab enters the virtualized Earlier list from after the sidebar,
    /// redirects focus from whichever visible row happened to render last to the true final session.
    pub(crate) fn reveal_focused_after_tab(
        &self,
        backwards: bool,
        outer_scroll: &ScrollHandle,
        window: &mut Window,
    ) -> bool {
        if let Some(earlier) = self.virtual_earlier.as_ref()
            && let Some(ix) = earlier.focused_index(window)
        {
            if backwards && !earlier.handles.is_empty() {
                let last = earlier.handles.len() - 1;
                earlier.handles[last].focus(window);
                earlier.reveal_item(last, ScrollStrategy::Bottom, outer_scroll);
            } else {
                earlier.reveal_item(ix, ScrollStrategy::Top, outer_scroll);
            }
            return true;
        }
        self.reveal_focused(outer_scroll, window)
    }

    /// Handles ArrowUp/ArrowDown/Home/End/Enter/Space when focus is on a virtualized Earlier session.
    pub(crate) fn handle_virtual_earlier_key(
        &self,
        key: &str,
        outer_scroll: &ScrollHandle,
        window: &mut Window,
    ) -> Option<VirtualEarlierKeyOutcome> {
        let earlier = self.virtual_earlier.as_ref()?;
        let ix = earlier.focused_index(window)?;
        let len = earlier.handles.len();
        if len == 0 {
            return None;
        }
        match key {
            "down" => {
                let next = (ix + 1).min(len - 1);
                earlier.handles[next].focus(window);
                earlier.reveal_item(next, ScrollStrategy::Bottom, outer_scroll);
                Some(VirtualEarlierKeyOutcome::Moved)
            }
            "up" => {
                let prev = ix.saturating_sub(1);
                earlier.handles[prev].focus(window);
                earlier.reveal_item(prev, ScrollStrategy::Top, outer_scroll);
                Some(VirtualEarlierKeyOutcome::Moved)
            }
            "home" => {
                earlier.handles[0].focus(window);
                earlier.reveal_item(0, ScrollStrategy::Top, outer_scroll);
                Some(VirtualEarlierKeyOutcome::Moved)
            }
            "end" => {
                let last = len - 1;
                earlier.handles[last].focus(window);
                earlier.reveal_item(last, ScrollStrategy::Bottom, outer_scroll);
                Some(VirtualEarlierKeyOutcome::Moved)
            }
            "enter" | "space" => earlier
                .actions
                .get(ix)
                .cloned()
                .map(VirtualEarlierKeyOutcome::Activate),
            _ => None,
        }
    }
}

/// Agents shown in the sidebar Agents section, capped to keep the footer on screen.
pub struct SidebarAgents<'a> {
    pub shown: Vec<(&'a WorkspaceProject, &'a SessionTab)>,
    pub more: usize,
}

/// Selects sessions for the current project scope, ordered by recency descending and capped.
pub fn sidebar_agents<'a>(
    projects: &'a [WorkspaceProject],
    scope: Option<&ProjectId>,
) -> SidebarAgents<'a> {
    let mut rows: Vec<(&'a WorkspaceProject, &'a SessionTab)> = projects
        .iter()
        .filter(|project| scope.is_none_or(|id| &project.id == id))
        .flat_map(|project| {
            project
                .sessions
                .iter()
                .map(move |session| (project, session))
        })
        .collect();
    rows.sort_by_key(|(_, session)| Reverse(session.last_ms));
    let more = rows.len().saturating_sub(SIDEBAR_AGENTS_MAX);
    rows.truncate(SIDEBAR_AGENTS_MAX);
    SidebarAgents { shown: rows, more }
}

/// Visual tone for the sidebar daemon indicator dot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DaemonTone {
    Ok,
    Attention,
    Failed,
}

/// Daemon footer state: status dot tone, active agent count, and localized tooltip.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DaemonSummary {
    pub tone: DaemonTone,
    pub active: usize,
    pub tooltip: String,
}

/// Computes the daemon footer tone and tooltip for the current connection and Live count.
pub fn daemon_summary(conn: &Conn, active: usize, lang: UiLang) -> DaemonSummary {
    let (tone, tooltip) = match conn {
        Conn::Connected => (DaemonTone::Ok, tr(lang, &Msg::DaemonConnected { active })),
        Conn::Connecting => (
            DaemonTone::Attention,
            workspace_text(lang, "Connecting to Rocky", "Menghubungkan ke Rocky").into(),
        ),
        other => {
            let tone = if other.is_inactive() {
                DaemonTone::Failed
            } else {
                DaemonTone::Attention
            };
            let tooltip = other
                .banner_msg()
                .map(|(msg, _)| tr(lang, &msg))
                .unwrap_or_default();
            (tone, tooltip)
        }
    };
    DaemonSummary {
        tone,
        active,
        tooltip,
    }
}

fn daemon_dot_color(theme: &ThemePalette, tone: DaemonTone) -> u32 {
    match tone {
        DaemonTone::Ok => theme.status_done.dot,
        DaemonTone::Attention => theme.status_attention.dot,
        DaemonTone::Failed => theme.status_failed.dot,
    }
}

const fn daemon_tooltip_tone(tone: DaemonTone) -> TooltipTone {
    match tone {
        DaemonTone::Ok => TooltipTone::Ok,
        DaemonTone::Attention => TooltipTone::Live,
        DaemonTone::Failed => TooltipTone::Fail,
    }
}

pub(crate) struct Sidebar<'a> {
    pub mode: ThemeMode,
    pub lang: UiLang,
    pub active: Tab,
    pub conn: Conn,
    /// Agents the daemon reports as active, independent of the Activity search and scope.
    pub active_agents: usize,
    /// Global active inbox attention count (`risky_count + triage_count`).
    pub inbox_count: u32,
    /// True when the user opened Inbox focus mode from the top Activity sidebar shortcut.
    pub inbox_focus: bool,
    pub projects: &'a [WorkspaceProject],
    pub timeline_project: Option<&'a WorkspaceProject>,
    pub project: Option<&'a ProjectId>,
    pub session: Option<&'a str>,
    pub scroll: &'a ScrollHandle,
    pub earlier_scroll: Option<&'a UniformListScrollHandle>,
    pub compact: bool,
    pub stacked_max_h: f32,
    pub show_projects: bool,
    pub earlier_open: bool,
    pub now_ms: u64,
}

pub(crate) fn sidebar<T: 'static>(
    data: Sidebar<'_>,
    window: &mut Window,
    cx: &mut Context<T>,
    on: OnWorkspaceAction<T>,
) -> (Div, SidebarNavigation) {
    let theme = data.mode.palette();
    let mut nav = SidebarNavigation::default();
    let content = if data.active == Tab::Flow {
        timeline_sections(&data, theme, &mut nav, window, cx, on)
    } else {
        activity_sections(&data, theme, &mut nav, window, cx, on)
    };

    let mut panel = div()
        .flex()
        .flex_col()
        .flex_none()
        .min_h_0()
        .bg(rgb(theme.bg_sidebar))
        .border_color(theme.border_subtle);
    panel = if data.compact {
        panel
            .w_full()
            .max_h(px(data.stacked_max_h))
            .border_b_hairline()
    } else {
        panel.w(px(SIDEBAR_WIDTH)).h_full().border_r_hairline()
    };
    let scroll_el = div()
        .id("workspace-sidebar-scroll")
        .track_scroll(data.scroll)
        .flex_1()
        .min_h_0()
        .overflow_y_scroll()
        .px(px(12.0))
        .py(px(if data.compact && !data.show_projects {
            4.0
        } else if data.compact {
            8.0
        } else {
            12.0
        }))
        .child(content);
    let mut el = panel.child(scroll_el);
    if !data.compact {
        el = el.child(daemon_footer(theme, &data));
    }
    (el, nav)
}

struct SidebarLabels {
    repositories: &'static str,
    all_repositories: &'static str,
    agents: &'static str,
    sessions: &'static str,
    earlier: &'static str,
    earlier_note: &'static str,
}

fn sidebar_labels(lang: UiLang) -> SidebarLabels {
    SidebarLabels {
        repositories: workspace_text(lang, "Repositories", "Repositori"),
        all_repositories: workspace_text(lang, "All repositories", "Semua repositori"),
        agents: workspace_text(lang, "Agents", "Agen"),
        sessions: workspace_text(lang, "Sessions", "Sesi"),
        earlier: workspace_text(lang, "Earlier", "Sebelumnya"),
        earlier_note: workspace_text(
            lang,
            "No steps in the last 10 min",
            "Tidak ada langkah dalam 10 menit terakhir",
        ),
    }
}

/// Formatted bilingual label for the top Activity sidebar Inbox shortcut.
pub fn inbox_shortcut_label(lang: UiLang, count: u32) -> String {
    inbox_text(lang, &InboxMsg::NeedsAttentionCount { n: count })
}

fn inbox_shortcut_row<T: 'static>(
    data: &Sidebar<'_>,
    theme: &'static ThemePalette,
    nav: &mut SidebarNavigation,
    window: &mut Window,
    cx: &mut Context<T>,
    on: OnWorkspaceAction<T>,
) -> Div {
    let selected = data.active == Tab::Agents && data.inbox_focus;
    let (index, focus) = nav.register("workspace-inbox-focus", window, cx);
    let dot_color = if data.inbox_count > 0 {
        theme.status_attention.dot
    } else {
        theme.text_muted
    };
    let count_fg = if data.inbox_count > 0 {
        theme.status_attention.fg
    } else {
        theme.text_secondary
    };
    let unverified = data.conn.is_inactive() && data.inbox_count == 0;
    let tooltip_lines = if unverified {
        vec![
            TooltipLine::text(inbox_text(data.lang, &InboxMsg::NeedsAttention)),
            TooltipLine::text(workspace_text(
                data.lang,
                "Local service isn't connected",
                "Layanan lokal belum terhubung",
            )),
        ]
    } else if data.inbox_count > 0 {
        vec![TooltipLine::text(inbox_shortcut_label(
            data.lang,
            data.inbox_count,
        ))]
    } else {
        vec![
            TooltipLine::text(inbox_shortcut_label(data.lang, 0)),
            TooltipLine::text(inbox_text(data.lang, &InboxMsg::SidebarFocusTooltipClear)),
        ]
    };
    let tooltip = TooltipSpec::from_lines(tooltip_lines).with_tone(if data.inbox_count > 0 {
        TooltipTone::Live
    } else {
        TooltipTone::Neutral
    });
    let mut row = sidebar_row(theme, "workspace-inbox-focus", selected)
        .track_focus(&focus)
        .child(dot_el(dot_color))
        .child(row_text(
            theme,
            inbox_text(data.lang, &InboxMsg::NeedsAttention),
            selected,
        ));
    if !unverified {
        row = row.child(count_badge(theme, count_fg, data.inbox_count as usize));
    }
    let row = row.on_click(cx.listener(move |this, _, window, cx| {
        on(this, WorkspaceAction::InboxFocus, window, cx);
    }));
    nav.capture_row(
        index,
        live_tooltip_spec("workspace-inbox-focus:tooltip", theme, tooltip, row),
    )
}

fn activity_sections<T: 'static>(
    data: &Sidebar<'_>,
    theme: &'static ThemePalette,
    nav: &mut SidebarNavigation,
    window: &mut Window,
    cx: &mut Context<T>,
    on: OnWorkspaceAction<T>,
) -> Div {
    let labels = sidebar_labels(data.lang);
    let repos_label = labels.repositories;
    let mut repos = div().flex().flex_col().gap(px(2.0));
    if data.compact {
        let (index, focus) = nav.register("workspace-projects", window, cx);
        let toggle = sidebar_row(theme, "workspace-projects", data.show_projects)
            .track_focus(&focus)
            .justify_between()
            .child(repos_label)
            .child(if data.show_projects { "▾" } else { "▸" })
            .on_click(cx.listener(move |this, _, window, cx| {
                on(this, WorkspaceAction::ToggleProjects, window, cx);
            }));
        repos = repos.child(
            div()
                .flex()
                .items_center()
                .gap(px(8.0))
                .w_full()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(nav.capture_row(index, toggle)),
                )
                .child(daemon_indicator(theme, data)),
        );
    }

    let mut body = div().flex().flex_col().gap(px(12.0));
    if !data.compact || data.show_projects {
        let inbox_row = inbox_shortcut_row(data, theme, nav, window, cx, on);
        if data.compact {
            repos = repos.child(inbox_row);
        } else {
            body = body.child(div().flex().flex_col().gap(px(2.0)).child(inbox_row));
            repos = repos.child(heading(theme, repos_label));
        }
        let all_selected =
            data.active != Tab::Settings && !data.inbox_focus && data.project.is_none();
        let (index, focus) = nav.register("workspace-all-projects", window, cx);
        let all_row = sidebar_row(theme, "workspace-all-projects", all_selected)
            .track_focus(&focus)
            .child(row_text(theme, labels.all_repositories, all_selected))
            .on_click(cx.listener(move |this, _, window, cx| {
                on(this, WorkspaceAction::Project(None), window, cx);
            }));
        repos = repos.child(nav.capture_row(index, all_row));
        for project in data.projects {
            let selected = data.active != Tab::Settings
                && !data.inbox_focus
                && data.project == Some(&project.id)
                && data.session.is_none();
            repos = repos.child(repo_row(
                data,
                theme,
                project,
                selected,
                WorkspaceAction::Project(Some(project.id.clone())),
                nav,
                window,
                cx,
                on,
            ));
        }
        body = body.child(repos);

        let agents = sidebar_agents(data.projects, data.project);
        if !agents.shown.is_empty() {
            let mut agent_list = div()
                .flex()
                .flex_col()
                .gap(px(2.0))
                .child(heading(theme, labels.agents));
            for (project, session) in agents.shown {
                agent_list = agent_list.child(agent_row(
                    data, theme, project, session, nav, window, cx, on,
                ));
            }
            if agents.more > 0 {
                agent_list = agent_list.child(
                    div()
                        .px(px(8.0))
                        .py(px(2.0))
                        .text_size(px(12.0))
                        .text_color(rgb(theme.text_secondary))
                        .child(tr(data.lang, &Msg::SidebarMoreAgents { n: agents.more })),
                );
            }
            body = body.child(agent_list);
        }
    } else {
        body = body.child(repos);
    }
    body
}

fn timeline_sections<T: 'static>(
    data: &Sidebar<'_>,
    theme: &'static ThemePalette,
    nav: &mut SidebarNavigation,
    window: &mut Window,
    cx: &mut Context<T>,
    on: OnWorkspaceAction<T>,
) -> Div {
    let labels = sidebar_labels(data.lang);
    let sessions_label = labels.sessions;
    let mut body = div().flex().flex_col().gap(px(12.0));
    if data.compact {
        let (index, focus) = nav.register("workspace-projects", window, cx);
        let toggle = sidebar_row(theme, "workspace-projects", data.show_projects)
            .track_focus(&focus)
            .justify_between()
            .child(sessions_label)
            .child(if data.show_projects { "▾" } else { "▸" })
            .on_click(cx.listener(move |this, _, window, cx| {
                on(this, WorkspaceAction::ToggleProjects, window, cx);
            }));
        body = body.child(
            div()
                .flex()
                .items_center()
                .gap(px(8.0))
                .w_full()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(nav.capture_row(index, toggle)),
                )
                .child(daemon_indicator(theme, data)),
        );
        if !data.show_projects {
            return body;
        }
    }

    let repo_rows = timeline_repo_rows(data.projects, data.timeline_project);
    if !repo_rows.is_empty() {
        let mut repos = div()
            .flex()
            .flex_col()
            .gap(px(2.0))
            .child(heading(theme, labels.repositories));
        for row in repo_rows {
            repos = repos.child(repo_row(
                data,
                theme,
                row.project,
                row.selected,
                row.action,
                nav,
                window,
                cx,
                on,
            ));
        }
        body = body.child(repos);
    }

    let mut sessions = div()
        .flex()
        .flex_col()
        .gap(px(8.0))
        .child(heading(theme, sessions_label));
    let Some(project) = data.timeline_project else {
        return body.child(sessions);
    };
    let active_session = data.session.filter(|_| data.project == Some(&project.id));
    let tabs = session_tabs(&project.sessions, active_session, data.now_ms);
    let selected = tabs.selected.map(|s| s.id.as_str());

    let mut recent = div().flex().flex_col().gap(px(2.0));
    let mut has_recent = false;
    for session in &tabs.recent {
        has_recent = true;
        recent = recent.child(timeline_session_row(
            theme,
            data.lang,
            &project.id,
            session,
            selected,
            nav,
            window,
            cx,
            on,
        ));
    }
    if let Some(session) = tabs
        .selected
        .filter(|s| !data.earlier_open && tabs.earlier.contains(s))
    {
        has_recent = true;
        recent = recent.child(timeline_session_row(
            theme,
            data.lang,
            &project.id,
            session,
            selected,
            nav,
            window,
            cx,
            on,
        ));
    }
    if has_recent {
        sessions = sessions.child(recent);
    }

    if !tabs.earlier.is_empty() {
        let (index, toggle_focus) = nav.register("flow-earlier-toggle", window, cx);
        let toggle = sidebar_row(theme, "flow-earlier-toggle", data.earlier_open)
            .track_focus(&toggle_focus)
            .justify_between()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .child(labels.earlier)
                    .child(count_badge(theme, theme.text_secondary, tabs.earlier.len())),
            )
            .child(if data.earlier_open { "▾" } else { "▸" })
            .on_click(cx.listener(move |this, _, window, cx| {
                on(this, WorkspaceAction::ToggleEarlier, window, cx);
            }));
        let mut earlier = div()
            .flex()
            .flex_col()
            .gap(px(2.0))
            .child(nav.capture_row(index, toggle));
        if data.earlier_open {
            earlier = earlier.child(
                div()
                    .px(px(8.0))
                    .py(px(2.0))
                    .child(kit::note_line(theme, labels.earlier_note.into())),
            );
            let earlier_items: Rc<Vec<SessionTab>> =
                Rc::new(tabs.earlier.iter().map(|s| (*s).clone()).collect());
            let count = earlier_items.len();
            let earlier_handles: Rc<Vec<FocusHandle>> = Rc::new(
                earlier_items
                    .iter()
                    .map(|session| {
                        let key = SharedString::from(format!(
                            "sidebar-focus:{}",
                            session_focus_id(&project.id.0, &session.id)
                        ));
                        window
                            .use_keyed_state(key, cx, |_, cx| {
                                cx.focus_handle().tab_index(0).tab_stop(true)
                            })
                            .read(cx)
                            .clone()
                    })
                    .collect(),
            );
            let earlier_actions: Rc<Vec<WorkspaceAction>> = Rc::new(
                earlier_items
                    .iter()
                    .map(|session| WorkspaceAction::Session(project.id.clone(), session.id.clone()))
                    .collect(),
            );
            let list_h = (count as f32 * EARLIER_ROW_STRIDE).min(EARLIER_LIST_MAX_H);
            let project_id = project.id.clone();
            let selected_owned = selected.map(str::to_owned);
            let lang = data.lang;
            let entity = cx.entity().downgrade();
            let list_handles = Rc::clone(&earlier_handles);
            let mut list_el =
                uniform_list("flow-earlier-list", count, move |range, _window, _cx| {
                    range
                        .filter_map(|ix| earlier_items.get(ix).zip(list_handles.get(ix)))
                        .map(|(session, focus)| {
                            let project_id = project_id.clone();
                            let session_id = session.id.clone();
                            let is_selected =
                                selected_owned.as_deref() == Some(session_id.as_str());
                            let kind = HarnessKind::from_id(session.harness.as_deref());
                            let button_id = session_tab_button_id(&session_id);
                            let tooltip_key = session_tab_tooltip_key(&session_id);
                            let (short_title, url_targets) =
                                shorten_inline_targets_text(&session.title);
                            let tooltip = session_tab_tooltip_spec(lang, session, &url_targets);
                            let entity = entity.clone();
                            let row = sidebar_row(theme, button_id, is_selected)
                                .track_focus(focus)
                                .h(px(EARLIER_ROW_STRIDE - 2.0))
                                .child(harness_icon_with_theme(theme, &kind, px(14.0)))
                                .child(row_text(theme, short_title, is_selected))
                                .child(status_marker(theme, session.status))
                                .on_click(move |_, window, cx| {
                                    let _ = entity.update(cx, |this, cx| {
                                        on(
                                            this,
                                            WorkspaceAction::Session(
                                                project_id.clone(),
                                                session_id.clone(),
                                            ),
                                            window,
                                            cx,
                                        );
                                    });
                                });
                            div()
                                .w_full()
                                .h(px(EARLIER_ROW_STRIDE))
                                .pb(px(2.0))
                                .child(live_tooltip_spec(tooltip_key, theme, tooltip, row))
                        })
                        .collect()
                })
                .w_full()
                .h(px(list_h));
            if let Some(handle) = data.earlier_scroll {
                list_el = list_el.track_scroll(handle.clone());
            }
            let container_bounds = Rc::new(RefCell::new(None));
            let captured_bounds = Rc::clone(&container_bounds);
            let list_wrap = div()
                .w_full()
                .min_w_0()
                .on_children_prepainted(move |children, window, _| {
                    if let Some(mut rect) = children.into_iter().next() {
                        rect.origin -= window.element_offset();
                        *captured_bounds.borrow_mut() = Some(rect);
                    }
                })
                .child(list_el);
            nav.register_virtual_earlier(
                toggle_focus,
                container_bounds,
                data.earlier_scroll.cloned(),
                earlier_handles,
                earlier_actions,
            );
            earlier = earlier.child(list_wrap);
        }
        sessions = sessions.child(earlier);
    }
    body.child(sessions)
}

fn project_needs_disambiguation(projects: &[WorkspaceProject], target: &WorkspaceProject) -> bool {
    let Some(compact) = format_repo_display(
        target.name.as_deref(),
        target.locator.as_deref().or(Some(&target.id.0)),
        false,
    ) else {
        return false;
    };
    projects
        .iter()
        .filter(|other| other.id != target.id)
        .filter_map(|other| {
            format_repo_display(
                other.name.as_deref(),
                other.locator.as_deref().or(Some(&other.id.0)),
                false,
            )
        })
        .any(|other| other.label.eq_ignore_ascii_case(&compact.label))
}

#[allow(clippy::too_many_arguments)]
fn repo_row<T: 'static>(
    data: &Sidebar<'_>,
    theme: &'static ThemePalette,
    project: &WorkspaceProject,
    selected: bool,
    action: WorkspaceAction,
    nav: &mut SidebarNavigation,
    window: &mut Window,
    cx: &mut Context<T>,
    on: OnWorkspaceAction<T>,
) -> Div {
    let disambiguate = project_needs_disambiguation(data.projects, project);
    let locator = project.locator.as_deref().or(Some(project.id.0.as_str()));
    let repo_display = format_repo_display(project.name.as_deref(), locator, disambiguate);
    let name = repo_display
        .as_ref()
        .map(|d| d.label.clone())
        .unwrap_or_else(|| tr(data.lang, &Msg::NoRepository));
    let context_name = repo_display
        .as_ref()
        .map(|d| d.context_title.as_str())
        .unwrap_or(&name);
    let id = project.id.clone();
    let row_id = format!("project:{}", id.0);
    let (index, focus) = nav.register(&row_id, window, cx);
    let tooltip_key = SharedString::from(format!("{row_id}:tooltip"));
    let tooltip = repo_tooltip_spec(
        format!(
            "{context_name} \u{00b7} {}",
            tr(data.lang, &Msg::Status(project.status))
        ),
        repo_display
            .as_ref()
            .and_then(|d| d.tooltip_target.as_deref()),
        TooltipTone::from_status(project.status),
        data.lang,
    );
    let row = sidebar_row(theme, row_id, selected)
        .track_focus(&focus)
        .child(status_marker(theme, project.status))
        .child(row_text(theme, name, selected))
        .child(
            div()
                .flex_none()
                .font_family(mono_font())
                .text_size(px(11.5))
                .text_color(rgb(theme.text_secondary))
                .whitespace_nowrap()
                .child(relative_time(data.lang, data.now_ms, project.last_ms)),
        )
        .on_click(cx.listener(move |this, _, window, cx| {
            on(this, action.clone(), window, cx);
        }));
    nav.capture_row(index, live_tooltip_spec(tooltip_key, theme, tooltip, row))
}

#[allow(clippy::too_many_arguments)]
fn agent_row<T: 'static>(
    data: &Sidebar<'_>,
    theme: &'static ThemePalette,
    project: &WorkspaceProject,
    session: &SessionTab,
    nav: &mut SidebarNavigation,
    window: &mut Window,
    cx: &mut Context<T>,
    on: OnWorkspaceAction<T>,
) -> Div {
    let selected = data.active != Tab::Settings
        && data.project == Some(&project.id)
        && data.session == Some(session.id.as_str());
    let project_id = project.id.clone();
    let session_id = session.id.clone();
    let row_id = format!("project-{}", session_focus_id(&project_id.0, &session_id));
    let (index, focus) = nav.register(&session_focus_id(&project_id.0, &session_id), window, cx);
    let kind = HarnessKind::from_id(session.harness.as_deref());
    let tooltip_key = SharedString::from(format!("{row_id}:tooltip"));
    let (short_title, url_targets) = shorten_inline_targets_text(&session.title);
    let tooltip = session_tab_tooltip_spec(data.lang, session, &url_targets);
    let row = sidebar_row(theme, row_id, selected)
        .track_focus(&focus)
        .child(harness_icon_with_theme(theme, &kind, px(14.0)))
        .child(row_text(theme, short_title, selected))
        .child(status_marker(theme, session.status))
        .on_click(cx.listener(move |this, _, window, cx| {
            on(
                this,
                WorkspaceAction::Session(project_id.clone(), session_id.clone()),
                window,
                cx,
            );
        }));
    nav.capture_row(index, live_tooltip_spec(tooltip_key, theme, tooltip, row))
}

/// Unambiguous focus key for one session row: the project length prefix keeps
/// `("/r", "topic:s")` and `("/r:topic", "s")` apart, and Timeline and Activity
/// share it so a row's handle never moves to another repository's session.
pub(crate) fn session_focus_id(project: &str, session: &str) -> String {
    format!("session:{}:{project}:{session}", project.len())
}

fn session_tab_button_id(session_id: &str) -> SharedString {
    SharedString::from(format!("flow-session:{session_id}"))
}

fn session_tab_tooltip_key(session_id: &str) -> SharedString {
    SharedString::from(format!("flow-session:{session_id}:tooltip"))
}

fn session_tab_tooltip(lang: UiLang, session: &SessionTab) -> Vec<TooltipLine> {
    let kind = HarnessKind::from_id(session.harness.as_deref());
    let (short_title, _) = shorten_inline_targets_text(&session.title);
    vec![
        TooltipLine::text(short_title),
        session_badge_tooltip(lang, &kind, session.status),
    ]
}

fn session_tab_tooltip_spec(
    lang: UiLang,
    session: &SessionTab,
    url_targets: &[crate::ui::url_label::FormattedTarget],
) -> TooltipSpec {
    let mut spec = TooltipSpec::from_lines(session_tab_tooltip(lang, session))
        .with_tone(TooltipTone::from_status(session.status));
    if !url_targets.is_empty() {
        for target in url_targets.iter().take(2) {
            spec = spec.with_mono(wrap_url_for_tooltip(
                &target.tooltip_url,
                crate::ui::url_label::TOOLTIP_URL_WRAP_COLS,
            ));
        }
        spec = spec
            .with_copy_targets(
                url_targets.iter().map(|t| t.tooltip_url.clone()).collect(),
                lang,
            )
            .with_max_width(TOOLTIP_URL_MAX_W_PX);
    }
    spec
}

#[allow(clippy::too_many_arguments)]
fn timeline_session_row<T: 'static>(
    theme: &'static ThemePalette,
    lang: UiLang,
    project: &ProjectId,
    session: &SessionTab,
    selected: Option<&str>,
    nav: &mut SidebarNavigation,
    window: &mut Window,
    cx: &mut Context<T>,
    on: OnWorkspaceAction<T>,
) -> Div {
    let project_id = project.clone();
    let session_id = session.id.clone();
    let is_selected = selected == Some(session_id.as_str());
    let kind = HarnessKind::from_id(session.harness.as_deref());
    let button_id = session_tab_button_id(&session_id);
    let (index, focus) = nav.register(&session_focus_id(&project_id.0, &session_id), window, cx);
    let tooltip_key = session_tab_tooltip_key(&session_id);
    let (short_title, url_targets) = shorten_inline_targets_text(&session.title);
    let tooltip = session_tab_tooltip_spec(lang, session, &url_targets);
    let row = sidebar_row(theme, button_id, is_selected)
        .track_focus(&focus)
        .child(harness_icon_with_theme(theme, &kind, px(14.0)))
        .child(row_text(theme, short_title, is_selected))
        .child(status_marker(theme, session.status))
        .on_click(cx.listener(move |this, _, window, cx| {
            on(
                this,
                WorkspaceAction::Session(project_id.clone(), session_id.clone()),
                window,
                cx,
            );
        }));
    nav.capture_row(index, live_tooltip_spec(tooltip_key, theme, tooltip, row))
}

fn daemon_indicator(theme: &'static ThemePalette, data: &Sidebar<'_>) -> impl IntoElement {
    let summary = daemon_summary(&data.conn, data.active_agents, data.lang);
    let indicator = div()
        .id("sidebar-daemon-footer")
        .flex()
        .flex_none()
        .items_center()
        .gap(px(6.0))
        .min_h(px(24.0))
        .child(dot_el(daemon_dot_color(theme, summary.tone)))
        .child(
            svg()
                .path("icons/signal.svg")
                .size(px(14.0))
                .flex_shrink_0()
                .text_color(rgb(theme.text_secondary)),
        )
        .child(
            div()
                .font_family(mono_font())
                .text_size(px(11.5))
                .text_color(rgb(theme.text_secondary))
                .child(summary.active.to_string()),
        );
    with_rocky_tooltip(
        "sidebar-daemon-footer:tooltip",
        TooltipPlacement::Top,
        theme,
        TooltipSpec::from_lines(vec![TooltipLine::text(summary.tooltip)])
            .with_tone(daemon_tooltip_tone(summary.tone)),
        indicator,
    )
}

fn daemon_footer(theme: &'static ThemePalette, data: &Sidebar<'_>) -> Div {
    div()
        .flex_none()
        .border_t_hairline()
        .border_color(theme.border_subtle)
        .px(px(12.0))
        .py(px(8.0))
        .child(daemon_indicator(theme, data))
}

fn row_text_style(theme: &ThemePalette, selected: bool) -> Div {
    div()
        .text_size(px(ROW_TEXT_SIZE))
        .text_color(rgb(if selected {
            theme.text_primary
        } else {
            theme.text_secondary
        }))
        .when(selected, |el| el.font_weight(FontWeight::MEDIUM))
}

fn row_text(theme: &ThemePalette, text: impl Into<SharedString>, selected: bool) -> Div {
    div()
        .flex_1()
        .min_w_0()
        .child(kit::one_line(text, row_text_style(theme, selected)))
}

fn heading(theme: &ThemePalette, label: impl IntoElement) -> Div {
    div()
        .px(px(8.0))
        .pb(px(4.0))
        .text_size(px(12.0))
        .font_weight(FontWeight::MEDIUM)
        .text_color(rgb(theme.text_secondary))
        .child(label)
}

fn sidebar_row(theme: &ThemePalette, id: impl Into<SharedString>, selected: bool) -> Stateful<Div> {
    div()
        .id(id.into())
        .tab_index(0)
        .flex()
        .items_center()
        .gap(px(8.0))
        .w_full()
        .min_w_0()
        .min_h(px(28.0))
        .px(px(8.0))
        .py(px(4.0))
        .rounded(px(8.0))
        .border_hairline()
        .border_color(gpui::transparent_black())
        .when(selected, |el| {
            el.bg(rgb(theme.bg_selected))
                .text_color(rgb(theme.text_primary))
                .font_weight(FontWeight::MEDIUM)
        })
        .when(!selected, |el| el.text_color(rgb(theme.text_secondary)))
        .text_size(px(ROW_TEXT_SIZE))
        .cursor_pointer()
        .hover(|s| s.bg(rgb(theme.bg_surface_hover)))
        .focus(|s| theme.focus_style(s))
}

pub(crate) fn filter_label(lang: UiLang, filter: StatusFilter) -> &'static str {
    match filter {
        StatusFilter::All => workspace_text(lang, "All", "Semua"),
        StatusFilter::Live => workspace_text(lang, "Live", "Berjalan"),
        StatusFilter::Failed => workspace_text(lang, "Failed", "Gagal"),
        StatusFilter::Done => workspace_text(lang, "Done", "Selesai"),
    }
}

pub(crate) fn group_colors(theme: &ThemePalette, filter: StatusFilter) -> StatusColors {
    match filter {
        StatusFilter::All => StatusColors {
            bg: theme.bg_surface_hover,
            fg: theme.text_secondary,
            dot: theme.text_secondary,
        },
        StatusFilter::Live => theme.status_running,
        StatusFilter::Failed => theme.status_failed,
        StatusFilter::Done => theme.status_done,
    }
}

pub(crate) fn group_color(theme: &ThemePalette, filter: StatusFilter) -> u32 {
    group_colors(theme, filter).fg
}

pub(crate) fn filter_count_color(theme: &ThemePalette, filter: StatusFilter, count: usize) -> u32 {
    if count == 0 || filter == StatusFilter::All {
        theme.text_secondary
    } else {
        group_color(theme, filter)
    }
}

pub(crate) fn status_filters<T: 'static>(
    theme: &ThemePalette,
    lang: UiLang,
    groups: &ActivityGroups,
    selected: Option<StatusFilter>,
    column: bool,
    cx: &mut Context<T>,
    on: OnWorkspaceAction<T>,
) -> Div {
    let mut tray = div()
        .flex()
        .gap(px(2.0))
        .p(px(2.0))
        .rounded(px(7.0))
        .bg(rgb(theme.bg_surface_hover))
        .max_w_full();
    tray = if column {
        tray.flex_col()
    } else {
        tray.items_center().flex_wrap()
    };
    for (filter, count) in groups.counts() {
        let is_selected = selected == Some(filter);
        let mut item = div()
            .id(SharedString::from(format!("status-filter:{filter:?}")))
            .tab_index(0)
            .flex()
            .items_center()
            .when(column, |el| el.justify_between())
            .gap(px(5.0))
            .min_w_0()
            .min_h(px(24.0))
            .px(px(8.0))
            .py(px(2.0))
            .rounded(px(5.0))
            .border_hairline()
            .text_size(px(12.0))
            .whitespace_nowrap()
            .focus(|s| theme.focus_style(s))
            .child(filter_label(lang, filter))
            .child(
                div()
                    .flex_none()
                    .font_family(mono_font())
                    .font_weight(FontWeight::NORMAL)
                    .text_size(px(11.0))
                    .text_color(rgb(filter_count_color(theme, filter, count)))
                    .child(count.to_string()),
            );
        item = if is_selected {
            item.bg(rgb(theme.bg_selected))
                .border_color(theme.border_control_rest)
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(rgb(theme.text_primary))
        } else {
            item.border_color(gpui::transparent_black())
                .text_color(rgb(theme.text_secondary))
                .cursor_pointer()
                .hover(|s| {
                    s.bg(rgb(theme.bg_surface))
                        .text_color(rgb(theme.text_primary))
                })
                .active(|s| s.bg(rgb(theme.bg_surface_active)))
        };
        tray = tray.child(item.on_click(cx.listener(move |this, _, window, cx| {
            on(this, WorkspaceAction::Filter(filter), window, cx);
        })));
    }
    tray
}

pub(crate) fn count_badge(theme: &ThemePalette, color: u32, count: usize) -> Div {
    div()
        .flex_none()
        .px(px(6.0))
        .rounded_full()
        .bg(rgb(theme.bg_surface_hover))
        .font_family(mono_font())
        .text_size(px(11.5))
        .text_color(rgb(color))
        .child(count.to_string())
}

pub(crate) fn control(
    theme: &ThemePalette,
    id: impl Into<SharedString>,
    selected: bool,
) -> Stateful<Div> {
    div()
        .id(id.into())
        .tab_index(0)
        .flex()
        .items_center()
        .gap(px(6.0))
        .min_w_0()
        .min_h(px(24.0))
        .px_2()
        .py_1()
        .rounded(px(6.0))
        .border_hairline()
        .border_color(if selected {
            theme.border_control_rest
        } else {
            theme.border_subtle
        })
        .bg(rgb(if selected {
            theme.bg_selected
        } else {
            theme.bg_sidebar
        }))
        .when(selected, |el| el.font_weight(FontWeight::MEDIUM))
        .text_size(px(12.0))
        .cursor_pointer()
        .hover(|s| {
            s.bg(rgb(theme.bg_surface_hover))
                .border_color(theme.border_control_hover)
        })
        .focus(|s| theme.focus_style(s))
}

#[cfg(test)]
mod tests {
    use rocky_proto::pipe::Status;

    use super::*;
    use crate::ui::tooltip::CardTooltip;

    #[test]
    fn session_focus_ids_stay_distinct_when_ids_contain_colons() {
        assert_ne!(
            session_focus_id("/r", "topic:s"),
            session_focus_id("/r:topic", "s")
        );
        assert_ne!(session_focus_id("/a", "s"), session_focus_id("/b", "s"));
        assert_eq!(session_focus_id("/a", "s"), session_focus_id("/a", "s"));
    }

    fn test_session(id: &str, last_ms: u64) -> SessionTab {
        SessionTab {
            id: id.into(),
            harness: Some("claude-code".into()),
            title: format!("Session {id}"),
            status: Status::Working,
            last_ms,
            last_step_ms: Some(last_ms),
        }
    }

    fn test_project(id: &str, sessions: Vec<SessionTab>) -> WorkspaceProject {
        let last_ms = sessions.iter().map(|s| s.last_ms).max().unwrap_or(0);
        WorkspaceProject {
            id: ProjectId(id.into()),
            name: Some(id.into()),
            locator: None,
            status: Status::Working,
            last_ms,
            sessions,
        }
    }

    #[test]
    fn sidebar_agents_caps_rows_and_counts_the_rest() {
        let sessions = (1..=20)
            .map(|ms| test_session(&format!("s{ms}"), ms))
            .collect();
        let projects = vec![test_project("repo-a", sessions)];
        let a = sidebar_agents(&projects, None);
        assert_eq!(a.shown.len(), SIDEBAR_AGENTS_MAX);
        assert_eq!(a.shown[0].1.last_ms, 20);
        assert_eq!(a.more, 12);
    }

    #[test]
    fn sidebar_agents_follow_the_scope() {
        let first = ProjectId("repo-a".into());
        let second = ProjectId("repo-b".into());
        let projects = vec![
            test_project(
                &first.0,
                vec![test_session("a1", 10), test_session("a2", 30)],
            ),
            test_project(
                &second.0,
                vec![test_session("b1", 20), test_session("b2", 40)],
            ),
        ];
        let scoped = sidebar_agents(&projects, Some(&second));
        assert_eq!(scoped.shown.len(), 2);
        assert_eq!(scoped.more, 0);
        assert!(scoped.shown.iter().all(|(p, _)| p.id == second));
    }

    #[test]
    fn daemon_summary_names_state_and_count() {
        let ok = daemon_summary(&Conn::Connected, 2, UiLang::En);
        assert_eq!(
            (ok.tone, ok.tooltip.as_str()),
            (DaemonTone::Ok, "Rocky connected \u{00b7} 2 active agents")
        );
        assert_eq!(
            daemon_summary(&Conn::Connected, 1, UiLang::En).tooltip,
            "Rocky connected \u{00b7} 1 active agent"
        );
        assert_eq!(
            daemon_summary(&Conn::Connected, 2, UiLang::Id).tooltip,
            "Rocky terhubung \u{00b7} 2 agen aktif"
        );
        assert_eq!(
            daemon_summary(&Conn::Connecting, 0, UiLang::En).tone,
            DaemonTone::Attention
        );
        assert_eq!(
            daemon_summary(&Conn::Disconnected, 0, UiLang::En).tone,
            DaemonTone::Failed
        );
    }

    #[test]
    fn daemon_summary_covers_connecting_and_banner_states() {
        assert_eq!(
            daemon_summary(&Conn::Connecting, 0, UiLang::En).tooltip,
            "Connecting to Rocky"
        );
        assert_eq!(
            daemon_summary(&Conn::Connecting, 0, UiLang::Id).tooltip,
            "Menghubungkan ke Rocky"
        );
        let tied = daemon_summary(&Conn::TiedToJob, 1, UiLang::En);
        assert_eq!(tied.tone, DaemonTone::Attention);
        assert_eq!(tied.active, 1);
        assert_eq!(tied.tooltip, tr(UiLang::En, &Msg::ConnTiedToJob));
        for conn in [
            Conn::Disconnected,
            Conn::VersionMismatch,
            Conn::ServerUnverified,
            Conn::KeepsCrashing,
            Conn::Unresponsive,
        ] {
            let (msg, _) = conn.banner_msg().expect("banner copy");
            for lang in [UiLang::En, UiLang::Id] {
                let summary = daemon_summary(&conn, 0, lang);
                assert_eq!(summary.tone, DaemonTone::Failed, "{conn:?} {lang:?}");
                assert_eq!(summary.tooltip, tr(lang, &msg), "{conn:?} {lang:?}");
            }
        }
        for mode in [ThemeMode::Dark, ThemeMode::Light] {
            let theme = mode.palette();
            assert_eq!(
                daemon_dot_color(theme, DaemonTone::Ok),
                theme.status_done.dot
            );
            assert_eq!(
                daemon_dot_color(theme, DaemonTone::Attention),
                theme.status_attention.dot
            );
            assert_eq!(
                daemon_dot_color(theme, DaemonTone::Failed),
                theme.status_failed.dot
            );
        }
    }

    #[test]
    fn sidebar_docks_only_when_wide_open_and_not_settings() {
        assert!(sidebar_docked(Tab::Agents, 1120.0, true));
        assert!(sidebar_docked(Tab::Flow, 1120.0, true));
        assert!(!sidebar_docked(Tab::Agents, 1120.0, false));
        assert!(!sidebar_docked(Tab::Agents, 600.0, true));
        assert!(!sidebar_docked(Tab::Settings, 1120.0, true));
    }

    #[test]
    fn sidebar_placement_gates_visibility_on_open_and_splits_stacked_at_breakpoint() {
        for tab in [Tab::Agents, Tab::Flow] {
            assert_eq!(
                sidebar_placement(tab, 639.0, true),
                Some(SidebarPlacement::Stacked)
            );
            assert_eq!(sidebar_placement(tab, 639.0, false), None);
            assert_eq!(
                sidebar_placement(tab, 640.0, true),
                Some(SidebarPlacement::Docked)
            );
            assert_eq!(sidebar_placement(tab, 640.0, false), None);
        }
        for (width, open) in [(639.0, true), (639.0, false), (640.0, true), (1120.0, true)] {
            assert_eq!(sidebar_placement(Tab::Settings, width, open), None);
        }
    }

    #[test]
    fn picking_another_repository_on_timeline_keeps_timeline_active_and_switches_sessions() {
        use crate::settings_view::View;
        use crate::workspace_model::WorkspaceState;

        let repo_a = ProjectId("repo-a".into());
        let repo_b = ProjectId("repo-b".into());
        let projects = vec![
            test_project(&repo_a.0, vec![test_session("a1", 100)]),
            test_project(
                &repo_b.0,
                vec![test_session("b1", 200), test_session("b2", 250)],
            ),
        ];

        let mut state = WorkspaceState::default();
        let mut view = View::Agents;
        assert!(state.select_tab(Tab::Flow, &mut view));
        let mut remembered = None;

        // Initially defaults to repo A while on Timeline.
        let active_before =
            timeline_project_for_scope(&projects, state.project.as_ref(), &mut remembered)
                .expect("initial timeline project");
        assert_eq!(active_before.id, repo_a);
        let rows_before = timeline_repo_rows(&projects, Some(active_before));
        assert_eq!(rows_before.len(), 2);
        assert!(rows_before[0].selected);
        assert!(!rows_before[1].selected);
        assert_eq!(
            rows_before[1].action,
            WorkspaceAction::Project(Some(repo_b.clone()))
        );

        // Picking repo B via WorkspaceAction::Project keeps Timeline active and switches to B's sessions.
        let WorkspaceAction::Project(next_scope) = rows_before[1].action.clone() else {
            panic!("expected WorkspaceAction::Project");
        };
        state.select_scope(next_scope, None, &mut view);
        assert_eq!(state.active_tab(view), Tab::Flow);
        assert_eq!(state.project.as_ref(), Some(&repo_b));
        assert_eq!(state.session, None);

        let active_after =
            timeline_project_for_scope(&projects, state.project.as_ref(), &mut remembered)
                .expect("switched timeline project");
        assert_eq!(active_after.id, repo_b);
        let rows_after = timeline_repo_rows(&projects, Some(active_after));
        assert!(!rows_after[0].selected);
        assert!(rows_after[1].selected);

        let tabs = session_tabs(&active_after.sessions, None, 260);
        let ids: Vec<&str> = tabs.recent.iter().map(|s| s.id.as_str()).collect();
        assert_eq!(ids, vec!["b1", "b2"]);
    }

    #[test]
    fn sidebar_reveal_focused_offset_scrolls_minimally_in_both_directions() {
        let rows = vec![
            Some(100.0..130.0),
            Some(132.0..162.0),
            Some(360.0..390.0),
            None,
        ];
        let viewport = 100.0..300.0;

        // Nothing focused or unmeasured row -> no scroll change.
        assert_eq!(
            reveal_focused_offset(None, &rows, viewport.clone(), 0.0, 400.0),
            None
        );
        assert_eq!(
            reveal_focused_offset(Some(3), &rows, viewport.clone(), 0.0, 400.0),
            None
        );

        // Already visible row stays put.
        assert_eq!(
            reveal_focused_offset(Some(1), &rows, viewport.clone(), 0.0, 400.0),
            Some(0.0)
        );

        // Tab forward to a row below the viewport scrolls down minimally.
        assert_eq!(
            reveal_focused_offset(Some(2), &rows, viewport.clone(), 0.0, 400.0),
            Some(-90.0)
        );

        // Shift+Tab backward to a row above the viewport scrolls up minimally.
        assert_eq!(
            reveal_focused_offset(Some(1), &rows, viewport, -200.0, 400.0),
            Some(-32.0)
        );
    }

    #[test]
    fn virtual_earlier_outer_band_handles_tall_and_short_sidebars() {
        // When the capped Earlier list fits inside the sidebar viewport, reveal the full list.
        let container = 200.0..520.0;
        assert_eq!(
            virtual_earlier_outer_band(
                container.clone(),
                0.0..600.0,
                14,
                20,
                0.0,
                ScrollStrategy::Bottom,
            ),
            container
        );

        // In a short stacked sidebar with inner scroll 0, reveal the focused row's band.
        let short_viewport = 0.0..260.0;
        assert_eq!(
            virtual_earlier_outer_band(
                container.clone(),
                short_viewport.clone(),
                0,
                30,
                0.0,
                ScrollStrategy::Top,
            ),
            200.0..(200.0 + EARLIER_ROW_STRIDE)
        );
        assert_eq!(
            virtual_earlier_outer_band(
                container.clone(),
                short_viewport.clone(),
                29,
                30,
                0.0,
                ScrollStrategy::Bottom,
            ),
            (520.0 - EARLIER_ROW_STRIDE)..520.0
        );

        // Stacked sidebar with scrolled inner list (inner_scroll_top = 512 => items 16..26 visible):
        // pressing Up to session 16 keeps inner scroll at 512, so session 16 sits at the TOP
        // of the container (60..92), causing outer reveal to scroll up from -120 to -60.
        let stacked_container = 60.0..380.0;
        let band_16 = virtual_earlier_outer_band(
            stacked_container.clone(),
            short_viewport.clone(),
            16,
            30,
            512.0,
            ScrollStrategy::Top,
        );
        assert_eq!(band_16, 60.0..92.0);
        assert_eq!(
            reveal_row_offset(band_16, short_viewport.clone(), -120.0, 200.0),
            -60.0
        );

        // Pressing Down to off-screen session 26 advances inner scroll to 544, placing row 26
        // at the bottom of the container (348..380).
        let band_26 = virtual_earlier_outer_band(
            stacked_container,
            short_viewport,
            26,
            30,
            512.0,
            ScrollStrategy::Bottom,
        );
        assert_eq!(band_26, 348.0..380.0);
    }

    #[test]
    fn sidebar_row_and_text_use_body_13_5_px() {
        let theme = ThemeMode::Dark.palette();
        assert_eq!(ROW_TEXT_SIZE, 13.5);
        let mut row = sidebar_row(theme, "test-row", false);
        assert_eq!(
            row.style().text.as_ref().and_then(|t| t.font_size),
            Some(px(13.5).into())
        );
        let mut text = row_text_style(theme, false);
        assert_eq!(
            text.style().text.as_ref().and_then(|t| t.font_size),
            Some(px(13.5).into())
        );
    }

    #[test]
    fn filter_labels_and_colors_match_live_failed_done_groups() {
        assert_eq!(filter_label(UiLang::En, StatusFilter::All), "All");
        assert_eq!(filter_label(UiLang::Id, StatusFilter::All), "Semua");
        assert_eq!(filter_label(UiLang::En, StatusFilter::Live), "Live");
        assert_eq!(filter_label(UiLang::Id, StatusFilter::Live), "Berjalan");
        assert_eq!(filter_label(UiLang::En, StatusFilter::Failed), "Failed");
        assert_eq!(filter_label(UiLang::Id, StatusFilter::Failed), "Gagal");
        assert_eq!(filter_label(UiLang::En, StatusFilter::Done), "Done");
        assert_eq!(filter_label(UiLang::Id, StatusFilter::Done), "Selesai");

        let en = sidebar_labels(UiLang::En);
        assert_eq!(en.repositories, "Repositories");
        assert_eq!(en.all_repositories, "All repositories");
        assert_eq!(en.agents, "Agents");
        assert_eq!(en.sessions, "Sessions");
        assert_eq!(en.earlier, "Earlier");
        assert_eq!(en.earlier_note, "No steps in the last 10 min");

        let id = sidebar_labels(UiLang::Id);
        assert_eq!(id.repositories, "Repositori");
        assert_eq!(id.all_repositories, "Semua repositori");
        assert_eq!(id.agents, "Agen");
        assert_eq!(id.sessions, "Sesi");
        assert_eq!(id.earlier, "Sebelumnya");
        assert_eq!(id.earlier_note, "Tidak ada langkah dalam 10 menit terakhir");

        for mode in [ThemeMode::Dark, ThemeMode::Light] {
            let theme = mode.palette();
            assert_eq!(
                group_color(theme, StatusFilter::Live),
                theme.status_running.fg
            );
            assert_eq!(
                group_color(theme, StatusFilter::Failed),
                theme.status_failed.fg
            );
            assert_eq!(group_color(theme, StatusFilter::Done), theme.status_done.fg);
            // Zero counts stay calm neutral; non-zero status counts use semantic tint.
            for filter in [
                StatusFilter::All,
                StatusFilter::Live,
                StatusFilter::Failed,
                StatusFilter::Done,
            ] {
                assert_eq!(filter_count_color(theme, filter, 0), theme.text_secondary);
            }
            assert_eq!(
                filter_count_color(theme, StatusFilter::All, 3),
                theme.text_secondary
            );
            assert_eq!(
                filter_count_color(theme, StatusFilter::Live, 2),
                theme.status_running.fg
            );
            assert_eq!(
                filter_count_color(theme, StatusFilter::Failed, 1),
                theme.status_failed.fg
            );
            assert_eq!(
                filter_count_color(theme, StatusFilter::Done, 4),
                theme.status_done.fg
            );
        }
    }

    #[test]
    fn session_tab_tooltip_preserves_title_and_names_status_in_both_languages() {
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
    fn session_tab_keeps_stable_owner_and_syncs_tooltip_across_status_transitions() {
        let mut session = SessionTab {
            id: "s1".into(),
            harness: Some("claude-code".into()),
            title: "Fix auth retry loop".into(),
            status: Status::Working,
            last_ms: 100,
            last_step_ms: Some(100),
        };
        let button_id = session_tab_button_id(&session.id);
        let tooltip_key = session_tab_tooltip_key(&session.id);
        assert_eq!(button_id, SharedString::from("flow-session:s1"));
        assert_eq!(tooltip_key, SharedString::from("flow-session:s1:tooltip"));

        let dark = ThemeMode::Dark.palette();
        let mut tip = CardTooltip::new(dark, session_tab_tooltip(UiLang::En, &session));

        for (status, title) in [
            (Status::NeedsYou, "Fix auth retry loop"),
            (Status::Done, "Fix auth retry loop"),
            (Status::Failed, "Fix auth retry loop"),
            (Status::Working, "Updated prompt"),
        ] {
            session.status = status;
            session.title = title.into();
            assert_eq!(session_tab_button_id(&session.id), button_id);
            assert_eq!(session_tab_tooltip_key(&session.id), tooltip_key);
            let lines = session_tab_tooltip(UiLang::En, &session);
            assert!(tip.sync(dark, &lines));
            assert!(!tip.sync(dark, &lines));
        }
    }

    #[test]
    fn inbox_shortcut_label_renders_bilingual_counts() {
        assert_eq!(inbox_shortcut_label(UiLang::En, 0), "Needs attention (0)");
        assert_eq!(inbox_shortcut_label(UiLang::En, 4), "Needs attention (4)");
        assert_eq!(inbox_shortcut_label(UiLang::Id, 0), "Perlu perhatianmu (0)");
        assert_eq!(inbox_shortcut_label(UiLang::Id, 4), "Perlu perhatianmu (4)");
    }
}
