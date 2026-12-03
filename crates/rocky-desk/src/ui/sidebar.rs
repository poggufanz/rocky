//! Workspace navigation, project disclosure, and connection entry point.

use std::collections::BTreeSet;

use gpui::prelude::*;
use gpui::{Context, Div, FontWeight, SharedString, Stateful, Window, div, px, rgb};
use rocky_proto::pipe::Status;

use crate::atlas_model::ProjectId;
use crate::cards_model::{ActivityGroups, StatusFilter, TooltipLine};
use crate::clock::relative_time;
use crate::flow_model::{SessionTab, WorkspaceProject};
use crate::i18n::{Msg, SetupMsg, UiLang, tr, workspace_text};
use crate::theme_pref::ThemePreference;
use crate::ui::harness::{HarnessKind, harness_icon_with_theme};
use crate::ui::notices::setup_status_chip;
use crate::ui::theme::{StatusColors, ThemeMode, ThemePalette};
use crate::ui::title_bar::{Tab, brand, theme_toggle};
use crate::ui::tooltip::tooltip_view;
use crate::workspace_model::project_harness_preview;

pub(crate) const SIDEBAR_WIDTH: f32 = 240.0;

#[derive(Clone)]
pub(crate) enum WorkspaceAction {
    Navigate(Tab),
    Filter(StatusFilter),
    Project(Option<ProjectId>),
    Session(ProjectId, String),
    ToggleProject(ProjectId),
    ToggleProjects,
    ToggleEarlier,
    ToggleInspector,
    ToggleTheme,
    SetTheme(ThemePreference),
    Connections,
}

pub(crate) type OnWorkspaceAction<T> = fn(&mut T, WorkspaceAction, &mut Window, &mut Context<T>);

pub(crate) struct Sidebar<'a> {
    pub mode: ThemeMode,
    pub lang: UiLang,
    pub active: Tab,
    pub filter: StatusFilter,
    pub groups: &'a ActivityGroups,
    pub projects: &'a [WorkspaceProject],
    pub project: Option<&'a ProjectId>,
    pub session: Option<&'a str>,
    pub expanded: &'a BTreeSet<ProjectId>,
    pub compact: bool,
    pub show_projects: bool,
    pub connections: String,
    pub notices: usize,
    pub conn_error: bool,
    pub now_ms: u64,
}

pub(crate) fn sidebar<T: 'static>(
    data: Sidebar<'_>,
    cx: &mut Context<T>,
    on: OnWorkspaceAction<T>,
) -> Div {
    let theme = data.mode.palette();
    let settings = control(theme, "workspace-settings", data.active == Tab::Settings)
        .child(Tab::Settings.label(data.lang))
        .on_click(cx.listener(move |this, _, window, cx| {
            on(this, WorkspaceAction::Navigate(Tab::Settings), window, cx);
        }));

    let projects_label = workspace_text(data.lang, "Projects", "Proyek");
    let mut projects = div().flex().flex_col().gap(px(6.0));
    if data.compact {
        projects = projects.child(
            control(theme, "workspace-projects", data.show_projects)
                .justify_between()
                .child(projects_label)
                .child(if data.show_projects { "▾" } else { "▸" })
                .on_click(cx.listener(move |this, _, window, cx| {
                    on(this, WorkspaceAction::ToggleProjects, window, cx);
                })),
        );
    } else {
        projects = projects.child(heading(theme, projects_label));
    }
    if !data.compact || data.show_projects {
        projects = projects.child(
            control(
                theme,
                "workspace-all-projects",
                data.active != Tab::Settings && data.project.is_none(),
            )
            .child(workspace_text(data.lang, "All projects", "Semua proyek"))
            .on_click(cx.listener(move |this, _, window, cx| {
                on(this, WorkspaceAction::Project(None), window, cx);
            })),
        );
        for project in data.projects {
            projects = projects.child(project_card(&data, project, cx, on));
        }
    }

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
                .flex()
                .flex_none()
                .items_center()
                .justify_between()
                .px_3()
                .py_2()
                .child(brand(theme))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .child(settings)
                        .child(theme_toggle(
                            data.lang,
                            data.mode,
                            cx.listener(move |this, _, window, cx| {
                                on(this, WorkspaceAction::ToggleTheme, window, cx);
                            }),
                        )),
                ),
        )
        .child(
            div()
                .id("workspace-sidebar-scroll")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .p_2()
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_3()
                        .child(status_filters(
                            theme,
                            data.lang,
                            data.groups,
                            (data.active == Tab::Agents).then_some(data.filter),
                            !data.compact,
                            cx,
                            on,
                        ))
                        .child(projects),
                ),
        )
        .child(
            div()
                .flex()
                .flex_col()
                .flex_none()
                .gap_1()
                .border_t_1()
                .border_color(rgb(theme.border_subtle))
                .p_2()
                .when(!data.compact, |el| {
                    el.child(heading(
                        theme,
                        tr(data.lang, &Msg::Setup(SetupMsg::Connections)),
                    ))
                })
                .child(setup_status_chip(
                    theme,
                    data.lang,
                    data.connections,
                    data.notices,
                    data.conn_error,
                    cx.listener(move |this, _, window, cx| {
                        on(this, WorkspaceAction::Connections, window, cx);
                    }),
                )),
        )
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

fn project_card<T: 'static>(
    data: &Sidebar<'_>,
    project: &WorkspaceProject,
    cx: &mut Context<T>,
    on: OnWorkspaceAction<T>,
) -> Div {
    let theme = data.mode.palette();
    let name = project
        .name
        .clone()
        .unwrap_or_else(|| tr(data.lang, &Msg::UnknownRepo));
    let is_project = data.active != Tab::Settings && data.project == Some(&project.id);
    let expanded = data.expanded.contains(&project.id);
    let initials: String = name
        .split(|c: char| !c.is_alphanumeric())
        .filter_map(|word| word.chars().next())
        .take(2)
        .flat_map(char::to_uppercase)
        .collect();
    let id = project.id.clone();
    let status_label = TooltipLine::text(tr(data.lang, &Msg::Status(project.status)));
    let status_badge = div()
        .id(SharedString::from(format!("project-status:{}", id.0)))
        .flex_none()
        .w(px(12.0))
        .text_center()
        .text_xs()
        .font_weight(FontWeight::BOLD)
        .text_color(rgb(theme.status_colors(project.status).fg))
        .tooltip(move |window, cx| tooltip_view(theme, vec![status_label.clone()], window, cx))
        .child(status_symbol(project.status));
    let header = control(
        theme,
        format!("project:{}", id.0),
        is_project && data.session.is_none(),
    )
    .child(
        div()
            .size(px(24.0))
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(6.0))
            .bg(rgb(theme.bg_selected))
            .text_size(px(10.0))
            .font_weight(FontWeight::SEMIBOLD)
            .child(initials),
    )
    .child(
        div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .child(div().flex_1().min_w_0().truncate().child(name))
                    .child(status_badge),
            )
            .child(quiet_time(theme, data.lang, data.now_ms, project.last_ms)),
    )
    .on_click(cx.listener(move |this, _, window, cx| {
        on(this, WorkspaceAction::Project(Some(id.clone())), window, cx);
    }));
    let mut card = div()
        .flex()
        .flex_col()
        .gap_1()
        .p_1()
        .rounded(px(8.0))
        .border_1()
        .border_color(rgb(theme.border_subtle))
        .bg(rgb(theme.bg_surface))
        .child(header);
    if !project.sessions.is_empty() {
        let preview = project_harness_preview(&project.sessions);
        let id = project.id.clone();
        let label = if expanded {
            workspace_text(data.lang, "Hide agents", "Sembunyikan agen")
        } else {
            workspace_text(data.lang, "Show agents", "Tampilkan agen")
        };
        let mut toggle = control(theme, format!("project-agents:{}", id.0), false)
            .rounded_full()
            .bg(rgb(theme.bg_surface_hover))
            .children(
                preview
                    .visible_icons
                    .iter()
                    .map(|kind| harness_icon_with_theme(theme, kind, px(15.0))),
            );
        if preview.overflow_count > 0 {
            toggle = toggle.child(
                div()
                    .px_1()
                    .rounded_full()
                    .bg(rgb(theme.bg_selected))
                    .text_xs()
                    .child(format!("+{}", preview.overflow_count)),
            );
        }
        toggle = toggle
            .child(
                div()
                    .text_color(rgb(theme.text_secondary))
                    .child(if expanded { "▾" } else { "▸" }),
            )
            .tooltip(move |window, cx| {
                tooltip_view(theme, vec![TooltipLine::text(label)], window, cx)
            })
            .on_click(cx.listener(move |this, _, window, cx| {
                on(this, WorkspaceAction::ToggleProject(id.clone()), window, cx);
            }));
        card = card.child(div().flex().pl_2().child(toggle));
    }
    if expanded {
        let mut sessions = div()
            .flex()
            .flex_col()
            .gap_1()
            .ml_2()
            .pl_1()
            .border_l_1()
            .border_color(rgb(theme.border_subtle));
        for session in &project.sessions {
            sessions = sessions.child(agent_row(data, project, session, cx, on));
        }
        card = card.child(sessions);
    }
    card
}

fn status_symbol(status: Status) -> &'static str {
    match status {
        Status::Working => "●",
        Status::NeedsYou => "!",
        Status::Failed => "×",
        Status::Done => "✓",
        Status::Idle | Status::Ended => "○",
    }
}

fn agent_row<T: 'static>(
    data: &Sidebar<'_>,
    project: &WorkspaceProject,
    session: &SessionTab,
    cx: &mut Context<T>,
    on: OnWorkspaceAction<T>,
) -> Stateful<Div> {
    let theme = data.mode.palette();
    let active = data.active != Tab::Settings
        && data.project == Some(&project.id)
        && data.session == Some(&session.id);
    let icon = status_symbol(session.status);
    let project = project.id.clone();
    let id = session.id.clone();
    control(theme, format!("project-session:{}:{id}", project.0), active)
        .child(
            div()
                .flex_none()
                .w(px(10.0))
                .text_center()
                .text_color(rgb(theme.status_colors(session.status).fg))
                .child(icon),
        )
        .child(harness_icon_with_theme(
            theme,
            &HarnessKind::from_id(session.harness.as_deref()),
            px(15.0),
        ))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .child(div().truncate().child(session.title.clone()))
                .child(quiet_time(theme, data.lang, data.now_ms, session.last_ms)),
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

fn quiet_time(theme: &ThemePalette, lang: UiLang, now: u64, at: u64) -> Div {
    div()
        .text_xs()
        .text_color(rgb(theme.text_secondary))
        .child(relative_time(lang, now, at))
}

fn heading(theme: &ThemePalette, label: impl IntoElement) -> Div {
    div()
        .px_2()
        .text_xs()
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(rgb(theme.text_secondary))
        .child(label)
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
    use super::*;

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
}
