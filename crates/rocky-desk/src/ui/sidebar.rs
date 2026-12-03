//! Workspace sidebar: repositories, agents, timeline sessions, and daemon footer.

use std::cmp::Reverse;

use gpui::prelude::*;
use gpui::{Context, Div, FontWeight, SharedString, Stateful, Window, div, px, rgb, svg};

use crate::atlas_model::ProjectId;
use crate::cards_model::{ActivityGroups, StatusFilter, TooltipLine};
use crate::clock::relative_time;
use crate::flow_model::{SessionTab, WorkspaceProject, session_tabs};
use crate::i18n::{Msg, UiLang, tr, workspace_text};
use crate::theme_pref::ThemePreference;
use crate::ui::harness::{HarnessKind, harness_icon_with_theme, session_badge_tooltip};
use crate::ui::settings_kit as kit;
use crate::ui::status::dot_el;
use crate::ui::theme::{StatusColors, ThemeMode, ThemePalette};
use crate::ui::title_bar::Tab;
use crate::ui::tooltip::{live_tooltip, mono_font};
use crate::view::Conn;

pub const SIDEBAR_WIDTH: f32 = 220.0;
pub const COMPACT_BELOW: f32 = 640.0;
pub const SIDEBAR_AGENTS_MAX: usize = 8;

#[derive(Clone)]
pub enum WorkspaceAction {
    Navigate(Tab),
    Filter(StatusFilter),
    Project(Option<ProjectId>),
    Session(ProjectId, String),
    ToggleSidebar,
    ToggleProjects,
    ToggleEarlier,
    ToggleInspector,
    ToggleTheme,
    SetTheme(ThemePreference),
    Connections,
}

pub type OnWorkspaceAction<T> = fn(&mut T, WorkspaceAction, &mut Window, &mut Context<T>);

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
            workspace_text(lang, "Connecting to rockyd", "Menghubungkan ke rockyd").into(),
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

/// True when the sidebar renders as a docked side column beside the canvas.
pub fn sidebar_docked(tab: Tab, width: f32, open: bool) -> bool {
    tab != Tab::Settings && width >= COMPACT_BELOW && open
}

fn live_count(groups: &ActivityGroups) -> usize {
    groups
        .counts()
        .find_map(|(filter, count)| (filter == StatusFilter::Live).then_some(count))
        .unwrap_or(0)
}

fn daemon_dot_color(theme: &ThemePalette, tone: DaemonTone) -> u32 {
    match tone {
        DaemonTone::Ok => theme.status_done.dot,
        DaemonTone::Attention => theme.status_attention.dot,
        DaemonTone::Failed => theme.status_failed.dot,
    }
}

pub(crate) struct Sidebar<'a> {
    pub mode: ThemeMode,
    pub lang: UiLang,
    pub active: Tab,
    pub conn: Conn,
    pub groups: &'a ActivityGroups,
    pub projects: &'a [WorkspaceProject],
    pub timeline_project: Option<&'a WorkspaceProject>,
    pub project: Option<&'a ProjectId>,
    pub session: Option<&'a str>,
    pub compact: bool,
    pub show_projects: bool,
    pub earlier_open: bool,
    pub now_ms: u64,
}

pub(crate) fn sidebar<T: 'static>(
    data: Sidebar<'_>,
    cx: &mut Context<T>,
    on: OnWorkspaceAction<T>,
) -> Div {
    let theme = data.mode.palette();
    let content = if data.active == Tab::Flow {
        timeline_sections(&data, theme, cx, on)
    } else {
        activity_sections(&data, theme, cx, on)
    };

    let mut panel = div()
        .flex()
        .flex_col()
        .flex_none()
        .min_h_0()
        .bg(rgb(theme.bg_sidebar))
        .border_color(rgb(theme.border_subtle));
    panel = if data.compact {
        panel.w_full().max_h(px(260.0)).border_b_1()
    } else {
        panel.w(px(SIDEBAR_WIDTH)).h_full().border_r_1()
    };
    panel
        .child(
            div()
                .id("workspace-sidebar-scroll")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .p(px(12.0))
                .child(content),
        )
        .child(daemon_footer(theme, &data))
}

fn activity_sections<T: 'static>(
    data: &Sidebar<'_>,
    theme: &'static ThemePalette,
    cx: &mut Context<T>,
    on: OnWorkspaceAction<T>,
) -> Div {
    let repos_label = workspace_text(data.lang, "Repositories", "Repositori");
    let mut repos = div().flex().flex_col().gap(px(2.0));
    if data.compact {
        repos = repos.child(
            sidebar_row(theme, "workspace-projects", data.show_projects)
                .justify_between()
                .child(repos_label)
                .child(if data.show_projects { "▾" } else { "▸" })
                .on_click(cx.listener(move |this, _, window, cx| {
                    on(this, WorkspaceAction::ToggleProjects, window, cx);
                })),
        );
    } else {
        repos = repos.child(heading(theme, repos_label));
    }

    let mut body = div().flex().flex_col().gap(px(12.0));
    if !data.compact || data.show_projects {
        let all_selected = data.active != Tab::Settings && data.project.is_none();
        repos = repos.child(
            sidebar_row(theme, "workspace-all-projects", all_selected)
                .child(row_text(
                    theme,
                    workspace_text(data.lang, "All repositories", "Semua repositori"),
                    all_selected,
                ))
                .on_click(cx.listener(move |this, _, window, cx| {
                    on(this, WorkspaceAction::Project(None), window, cx);
                })),
        );
        for project in data.projects {
            repos = repos.child(repo_row(data, theme, project, cx, on));
        }
        body = body.child(repos);

        let agents = sidebar_agents(data.projects, data.project);
        if !agents.shown.is_empty() {
            let mut agent_list = div()
                .flex()
                .flex_col()
                .gap(px(2.0))
                .child(heading(theme, workspace_text(data.lang, "Agents", "Agen")));
            for (project, session) in agents.shown {
                agent_list = agent_list.child(agent_row(data, theme, project, session, cx, on));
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
    cx: &mut Context<T>,
    on: OnWorkspaceAction<T>,
) -> Div {
    let sessions_label = workspace_text(data.lang, "Sessions", "Sesi");
    let mut body = div().flex().flex_col().gap(px(8.0));
    if data.compact {
        body = body.child(
            sidebar_row(theme, "workspace-projects", data.show_projects)
                .justify_between()
                .child(sessions_label)
                .child(if data.show_projects { "▾" } else { "▸" })
                .on_click(cx.listener(move |this, _, window, cx| {
                    on(this, WorkspaceAction::ToggleProjects, window, cx);
                })),
        );
        if !data.show_projects {
            return body;
        }
    } else {
        body = body.child(heading(theme, sessions_label));
    }

    let Some(project) = data.timeline_project else {
        return body;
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
            cx,
            on,
        ));
    }
    if has_recent {
        body = body.child(recent);
    }

    if !tabs.earlier.is_empty() {
        let mut earlier = div().flex().flex_col().gap(px(2.0)).child(
            sidebar_row(theme, "flow-earlier-toggle", data.earlier_open)
                .justify_between()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .child(workspace_text(data.lang, "Earlier", "Sebelumnya"))
                        .child(count_badge(theme, theme.text_secondary, tabs.earlier.len())),
                )
                .child(if data.earlier_open { "▾" } else { "▸" })
                .on_click(cx.listener(move |this, _, window, cx| {
                    on(this, WorkspaceAction::ToggleEarlier, window, cx);
                })),
        );
        if data.earlier_open {
            earlier = earlier.child(
                div().px(px(8.0)).py(px(2.0)).child(kit::note_line(
                    theme,
                    workspace_text(
                        data.lang,
                        "No steps in the last 10 min",
                        "Tidak ada langkah dalam 10 menit terakhir",
                    )
                    .into(),
                )),
            );
            for session in &tabs.earlier {
                earlier = earlier.child(timeline_session_row(
                    theme,
                    data.lang,
                    &project.id,
                    session,
                    selected,
                    cx,
                    on,
                ));
            }
        }
        body = body.child(earlier);
    }
    body
}

fn repo_row<T: 'static>(
    data: &Sidebar<'_>,
    theme: &'static ThemePalette,
    project: &WorkspaceProject,
    cx: &mut Context<T>,
    on: OnWorkspaceAction<T>,
) -> impl IntoElement {
    let name = project
        .name
        .clone()
        .unwrap_or_else(|| tr(data.lang, &Msg::UnknownRepo));
    let selected =
        data.active != Tab::Settings && data.project == Some(&project.id) && data.session.is_none();
    let id = project.id.clone();
    let tooltip_key = SharedString::from(format!("project:{}:tooltip", id.0));
    let tooltip_lines = vec![TooltipLine::text(format!(
        "{name} \u{00b7} {}",
        tr(data.lang, &Msg::Status(project.status))
    ))];
    let row = sidebar_row(theme, format!("project:{}", id.0), selected)
        .child(dot_el(theme.status_colors(project.status).dot))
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
            on(this, WorkspaceAction::Project(Some(id.clone())), window, cx);
        }));
    live_tooltip(tooltip_key, theme, tooltip_lines, row)
}

fn agent_row<T: 'static>(
    data: &Sidebar<'_>,
    theme: &'static ThemePalette,
    project: &WorkspaceProject,
    session: &SessionTab,
    cx: &mut Context<T>,
    on: OnWorkspaceAction<T>,
) -> impl IntoElement {
    let selected = data.active != Tab::Settings
        && data.project == Some(&project.id)
        && data.session == Some(session.id.as_str());
    let project_id = project.id.clone();
    let session_id = session.id.clone();
    let kind = HarnessKind::from_id(session.harness.as_deref());
    let tooltip_key = SharedString::from(format!(
        "project-session:{}:{session_id}:tooltip",
        project_id.0
    ));
    let tooltip_lines = session_tab_tooltip(data.lang, session);
    let row = sidebar_row(
        theme,
        format!("project-session:{}:{session_id}", project_id.0),
        selected,
    )
    .child(harness_icon_with_theme(theme, &kind, px(14.0)))
    .child(row_text(theme, session.title.clone(), selected))
    .child(dot_el(theme.status_colors(session.status).dot))
    .on_click(cx.listener(move |this, _, window, cx| {
        on(
            this,
            WorkspaceAction::Session(project_id.clone(), session_id.clone()),
            window,
            cx,
        );
    }));
    live_tooltip(tooltip_key, theme, tooltip_lines, row)
}

fn session_tab_button_id(session_id: &str) -> SharedString {
    SharedString::from(format!("flow-session:{session_id}"))
}

fn session_tab_tooltip_key(session_id: &str) -> SharedString {
    SharedString::from(format!("flow-session:{session_id}:tooltip"))
}

fn session_tab_tooltip(lang: UiLang, session: &SessionTab) -> Vec<TooltipLine> {
    let kind = HarnessKind::from_id(session.harness.as_deref());
    vec![
        TooltipLine::text(&session.title),
        session_badge_tooltip(lang, &kind, session.status),
    ]
}

fn timeline_session_row<T: 'static>(
    theme: &'static ThemePalette,
    lang: UiLang,
    project: &ProjectId,
    session: &SessionTab,
    selected: Option<&str>,
    cx: &mut Context<T>,
    on: OnWorkspaceAction<T>,
) -> impl IntoElement {
    let project_id = project.clone();
    let session_id = session.id.clone();
    let is_selected = selected == Some(session_id.as_str());
    let kind = HarnessKind::from_id(session.harness.as_deref());
    let button_id = session_tab_button_id(&session_id);
    let tooltip_key = session_tab_tooltip_key(&session_id);
    let lines = session_tab_tooltip(lang, session);
    let row = sidebar_row(theme, button_id, is_selected)
        .child(harness_icon_with_theme(theme, &kind, px(14.0)))
        .child(row_text(theme, session.title.clone(), is_selected))
        .child(dot_el(theme.status_colors(session.status).dot))
        .on_click(cx.listener(move |this, _, window, cx| {
            on(
                this,
                WorkspaceAction::Session(project_id.clone(), session_id.clone()),
                window,
                cx,
            );
        }));
    live_tooltip(tooltip_key, theme, lines, row)
}

fn daemon_footer(theme: &'static ThemePalette, data: &Sidebar<'_>) -> Div {
    let summary = daemon_summary(&data.conn, live_count(data.groups), data.lang);
    let indicator = div()
        .id("sidebar-daemon-footer")
        .flex()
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
    div()
        .flex_none()
        .border_t_1()
        .border_color(rgb(theme.border_subtle))
        .px(px(12.0))
        .py(px(8.0))
        .child(live_tooltip(
            "sidebar-daemon-footer:tooltip",
            theme,
            vec![TooltipLine::text(summary.tooltip)],
            indicator,
        ))
}

fn row_text(theme: &ThemePalette, text: impl Into<SharedString>, selected: bool) -> Div {
    let style = div()
        .text_size(px(13.0))
        .text_color(rgb(if selected {
            theme.text_primary
        } else {
            theme.text_secondary
        }))
        .when(selected, |el| el.font_weight(FontWeight::MEDIUM));
    div().flex_1().min_w_0().child(kit::one_line(text, style))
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
        .border_1()
        .border_color(gpui::transparent_black())
        .when(selected, |el| {
            el.bg(rgb(theme.bg_selected))
                .text_color(rgb(theme.text_primary))
                .font_weight(FontWeight::MEDIUM)
        })
        .when(!selected, |el| el.text_color(rgb(theme.text_secondary)))
        .text_size(px(13.0))
        .cursor_pointer()
        .hover(|s| s.bg(rgb(theme.bg_surface_hover)))
        .focus(|s| {
            s.border_color(rgb(theme.accent))
                .shadow(vec![theme.focus_ring()])
        })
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

pub(crate) fn status_filters<T: 'static>(
    theme: &ThemePalette,
    lang: UiLang,
    groups: &ActivityGroups,
    selected: Option<StatusFilter>,
    column: bool,
    cx: &mut Context<T>,
    on: OnWorkspaceAction<T>,
) -> Div {
    let mut filters = div().flex().gap_1();
    filters = if column {
        filters.flex_col()
    } else {
        filters.flex_wrap()
    };
    for (filter, count) in groups.counts() {
        filters = filters.child(
            control(
                theme,
                format!("status-filter:{filter:?}"),
                selected == Some(filter),
            )
            .justify_between()
            .child(filter_label(lang, filter))
            .child(count_badge(theme, group_color(theme, filter), count))
            .on_click(cx.listener(move |this, _, window, cx| {
                on(this, WorkspaceAction::Filter(filter), window, cx);
            })),
        );
    }
    filters
}

pub(crate) fn count_badge(theme: &ThemePalette, color: u32, count: usize) -> Div {
    div()
        .flex_none()
        .px(px(6.0))
        .rounded_full()
        .bg(rgb(theme.bg_surface_hover))
        .text_size(px(11.0))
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
        .px_2()
        .py_1()
        .rounded(px(6.0))
        .border_1()
        .border_color(rgb(if selected {
            theme.border_control
        } else {
            theme.border_subtle
        }))
        .bg(rgb(if selected {
            theme.bg_selected
        } else {
            theme.bg_sidebar
        }))
        .when(selected, |el| el.font_weight(FontWeight::MEDIUM))
        .text_size(px(12.0))
        .cursor_pointer()
        .hover(|s| s.bg(rgb(theme.bg_surface_hover)))
        .focus(|s| {
            s.border_color(rgb(theme.accent))
                .shadow(vec![theme.focus_ring()])
        })
}

#[cfg(test)]
mod tests {
    use rocky_proto::pipe::Status;

    use super::*;
    use crate::ui::tooltip::CardTooltip;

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
            (DaemonTone::Ok, "rockyd connected \u{00b7} 2 active agents")
        );
        assert_eq!(
            daemon_summary(&Conn::Connected, 1, UiLang::En).tooltip,
            "rockyd connected \u{00b7} 1 active agent"
        );
        assert_eq!(
            daemon_summary(&Conn::Connected, 2, UiLang::Id).tooltip,
            "rockyd terhubung \u{00b7} 2 agen aktif"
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
            "Connecting to rockyd"
        );
        assert_eq!(
            daemon_summary(&Conn::Connecting, 0, UiLang::Id).tooltip,
            "Menghubungkan ke rockyd"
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
    fn filter_labels_and_colors_match_live_failed_done_groups() {
        assert_eq!(filter_label(UiLang::En, StatusFilter::All), "All");
        assert_eq!(filter_label(UiLang::Id, StatusFilter::All), "Semua");
        assert_eq!(filter_label(UiLang::En, StatusFilter::Live), "Live");
        assert_eq!(filter_label(UiLang::Id, StatusFilter::Live), "Berjalan");
        assert_eq!(filter_label(UiLang::En, StatusFilter::Failed), "Failed");
        assert_eq!(filter_label(UiLang::Id, StatusFilter::Failed), "Gagal");
        assert_eq!(filter_label(UiLang::En, StatusFilter::Done), "Done");
        assert_eq!(filter_label(UiLang::Id, StatusFilter::Done), "Selesai");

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
}
