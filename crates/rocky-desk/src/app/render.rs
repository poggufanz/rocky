//! Window composition for the workspace and its overlays.

use gpui::prelude::*;
use gpui::{
    AnyElement, Context, Div, FontWeight, IntoElement, KeyDownEvent, Render, SharedString, Window,
    div, px, rgb,
};

use rocky_proto::pipe::AgentStatus;

use super::{DeskView, now_ms};
use crate::card_detail_model::DetailState;
use crate::cards_model::{
    ActivityGroups, ActivityId, InspectorPlacement, harness_for, workspace_project,
};
use crate::cards_nav::{CardAction, WorkspaceKeyAction, WorkspaceKeyState, map_workspace_key};
use crate::clock;
use crate::flow_model::{remember_flow_project, workspace_projects};
use crate::i18n::{Msg, tr};
use crate::now_model::{GraceState, LiveDetail, live_detail};
use crate::settings_view::View;
use crate::setup_lines::setup_status_summary;
use crate::ui::block_diff::block_diff_view;
use crate::ui::card_detail::card_detail_view;
use crate::ui::cards_view::{Activity, ActivityNavigation, cards_section};
use crate::ui::consent::consent_screen;
use crate::ui::harness_modal::HarnessModal;
use crate::ui::inspector::{INSPECTOR_WIDTH, Selection, inspector, inspector_column, live_body};
use crate::ui::modal::card_modal;
use crate::ui::notices::setup_diagnostics;
use crate::ui::settings_kit as kit;
use crate::ui::setup_settings::removed_screen;
use crate::ui::sidebar::{SIDEBAR_WIDTH, Sidebar, WorkspaceAction, sidebar};
use crate::ui::theme::ThemePalette;
use crate::ui::title_bar::{Tab, title_bar};
use crate::view::is_active_status;

const COMPACT_BELOW: f32 = 640.0;
const PAGE_PADDING: f32 = 12.0;
const MAX_CENTER_WIDTH: f32 = 1200.0;

pub(super) fn workspace_content_width(width: f32, compact: bool, side_inspector: bool) -> f32 {
    (width
        - if compact { 0.0 } else { SIDEBAR_WIDTH }
        - if side_inspector { INSPECTOR_WIDTH } else { 0.0 }
        - 2.0 * PAGE_PADDING)
        .min(MAX_CENTER_WIDTH)
}

impl Render for DeskView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme_mode.palette();
        let lang = self.ctl.ui_lang;
        let now = now_ms();
        let view = self.ctl.view;
        let width = f32::from(window.viewport_size().width);
        let placement = InspectorPlacement::for_window(width, view == View::BlockDiff);
        let workspace = !matches!(view, View::Consent | View::Removed);
        let harness_open = view == View::Settings && self.harness_modal != HarnessModal::Closed;
        let card_overlay = placement == InspectorPlacement::Overlay
            && matches!(view, View::CardDetail | View::BlockDiff);
        let (body, activity) = match view {
            View::Consent => (
                consent_screen(
                    theme,
                    &self.consent,
                    lang,
                    cx.listener(|this, _, _, cx| {
                        this.consent.autostart = !this.consent.autostart;
                        cx.notify();
                    }),
                    cx.listener(|this, _, _, cx| this.agree_consent(cx)),
                    cx.listener(|this, _, _, cx| this.later_consent(cx)),
                    cx.listener(|this, _, _, cx| this.toggle_view(cx)),
                )
                .into_any_element(),
                None,
            ),
            View::Removed => (
                removed_screen(
                    theme,
                    lang,
                    &self.ctl.rocky_home.display().to_string(),
                    self.setup.removed_cleanup_errors(),
                    self.setup.notes(),
                    Self::finish_removed,
                    cx,
                )
                .into_any_element(),
                None,
            ),
            _ => self.workspace(width, placement, now, window, cx),
        };
        let page = div()
            .id("desk-page")
            .track_focus(&self.root_focus)
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .child(body);
        if card_overlay || harness_open {
            if !self.modal_focus.contains_focused(window, cx) {
                self.modal_focus.focus(window);
            }
        } else if window.focused(cx).is_none() || self.modal_focus.is_focused(window) {
            self.root_focus.focus(window);
        }

        let mut root = div()
            .relative()
            .flex()
            .flex_col()
            .size_full()
            .bg(rgb(theme.bg_canvas))
            .text_color(rgb(theme.text_primary))
            .on_key_down(cx.listener(move |this, ev: &KeyDownEvent, window, cx| {
                this.on_root_key(ev, activity.as_ref(), window, cx);
            }))
            .child(title_bar(theme, !workspace, window))
            // A focusable ancestor would claim mouse-down from the Windows caption area.
            .child(page);

        if card_overlay {
            root = root.child(self.card_overlay(theme, now, cx));
        } else if harness_open {
            root = root.child(self.harness_dialog(cx));
        }
        root
    }
}

impl DeskView {
    fn on_root_key(
        &mut self,
        ev: &KeyDownEvent,
        activity: Option<&ActivityNavigation>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let key = ev.keystroke.key.as_str();
        let m = ev.keystroke.modifiers;
        if key == "tab" {
            if m.shift {
                window.focus_prev();
            } else {
                window.focus_next();
            }
            cx.notify();
            return;
        }

        let slash = ev.keystroke.key_char.as_deref() == Some("/");
        let selected = self.selected_activity();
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
                harness_open: self.harness_modal != HarnessModal::Closed,
            },
        );
        match action {
            Some(WorkspaceKeyAction::Card(action)) => self.on_card_action(action, window, cx),
            Some(WorkspaceKeyAction::FocusActivity(row)) => {
                if let Some(activity) = activity {
                    activity.focus_and_reveal(row, &self.activity_scroll, window);
                    self.on_card_action(CardAction::open_activity(&activity.rows[row]), window, cx);
                }
            }
            Some(WorkspaceKeyAction::CloseHarness) => {
                self.show_harness_modal(HarnessModal::Closed, window, cx);
            }
            Some(WorkspaceKeyAction::LeaveSearch) => {
                self.root_focus.focus(window);
                cx.notify();
            }
            Some(WorkspaceKeyAction::ToggleTheme) => {
                self.on_workspace_action(WorkspaceAction::ToggleTheme, window, cx);
            }
            None => {
                if self.on_atlas_key(ev, window, cx) {
                    cx.stop_propagation();
                }
                return;
            }
        }
        cx.stop_propagation();
    }

    fn workspace(
        &mut self,
        width: f32,
        placement: InspectorPlacement,
        now: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> (AnyElement, Option<ActivityNavigation>) {
        let theme = self.theme_mode.palette();
        let lang = self.ctl.ui_lang;
        let tab = self.active_tab();
        let settings = tab == Tab::Settings;
        let side_inspector = placement == InspectorPlacement::Side && !settings;
        let compact = width < COMPACT_BELOW;
        let content_width = workspace_content_width(width, compact, side_inspector);
        let projects = workspace_projects(
            self.cards.history.items(),
            &self.ctl.model,
            &self.linger,
            now,
            lang,
        );
        let scope = if tab == Tab::Flow {
            if remember_flow_project(&mut self.flow_project, &projects) {
                self.atlas.step = None;
                self.atlas.turn = None;
                self.earlier_open = false;
                self.flow_hover = None;
            }
            self.flow_project.clone()
        } else {
            self.atlas.project.clone()
        };
        let project = projects.iter().find(|p| Some(&p.id) == scope.as_ref());
        let session = self
            .session_scope
            .as_deref()
            .filter(|_| scope == self.atlas.project);
        let groups = ActivityGroups::new(self.cards.activity(
            lang,
            (scope.as_ref(), session),
            self.ctl.model.agents(),
            &self.linger,
            now,
        ));
        let selected = self.selected_activity();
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

        let mut activity = None;
        let mut page = div().flex().flex_col().gap_3().w_full();
        if let Some(banner) = self.banner(cx) {
            page = page.child(banner);
        }
        page = if settings {
            page.child(self.settings_content(&warnings, connections.clone(), cx))
        } else {
            let (banners, _) = self.repo_banners(&[], cx);
            page = page.children(banners);
            if tab == Tab::Flow {
                page.child(self.flow_content(project, content_width, now, cx))
            } else {
                let list = self.cards.activity_list();
                let title = project
                    .and_then(|p| {
                        p.sessions
                            .iter()
                            .find(|s| Some(s.id.as_str()) == self.session_scope.as_deref())
                            .map(|s| s.title.clone())
                            .or_else(|| p.name.clone())
                    })
                    .or_else(|| {
                        scope
                            .as_ref()
                            .map(|id| crate::cards_model::last_path_segment(&id.0))
                    })
                    .filter(|title| !title.is_empty())
                    .unwrap_or_else(|| Tab::Agents.label(lang));
                let (section, navigation) = cards_section(
                    theme,
                    Activity {
                        lang,
                        title,
                        groups: &groups,
                        selected: selected.as_ref(),
                        filter: self.activity_filter,
                        search: &self.search,
                        search_focus: &self.search_focus,
                        loading: list.loading(),
                        empty: list.empty_msg_for(scope.as_ref()),
                        has_more: list.has_more(),
                        now_ms: now,
                    },
                    window,
                    cx,
                    Self::on_card_action,
                    Self::on_search_key,
                    Self::on_workspace_action,
                );
                activity = Some(navigation);
                page.child(section)
            }
        };
        let mut center = div()
            .id(SharedString::from(format!("workspace:{tab:?}")))
            .flex_1()
            .min_w_0()
            .min_h_0()
            .overflow_y_scroll()
            .p(px(PAGE_PADDING))
            .flex()
            .flex_col()
            .items_center()
            .child(
                page.flex_none()
                    .max_w(px(if settings { 880.0 } else { MAX_CENTER_WIDTH })),
            );
        if tab == Tab::Agents {
            center = center.track_scroll(&self.activity_scroll);
        }
        let side = sidebar(
            Sidebar {
                mode: self.theme_mode,
                lang,
                active: tab,
                filter: self.activity_filter,
                groups: &groups,
                projects: &projects,
                project: scope.as_ref(),
                session: if tab == Tab::Flow {
                    self.atlas.session.as_deref()
                } else {
                    self.session_scope.as_deref()
                },
                expanded: &self.expanded_projects,
                compact,
                show_projects: self.compact_projects_open,
                connections,
                now_ms: now,
            },
            cx,
            Self::on_workspace_action,
        );
        let mut shell = div().flex().flex_1().min_h_0().min_w_0().w_full();
        if compact {
            shell = shell.flex_col();
        }
        shell = shell.child(side).child(center);
        if side_inspector {
            let body = (self.ctl.view == View::CardDetail)
                .then(|| self.selected_inspector(theme, &groups, selected.as_ref(), now, cx));
            shell = shell.child(inspector_column(theme, lang, body));
        }
        (shell.into_any_element(), activity)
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
        let other_warnings: Vec<_> = warnings
            .iter()
            .filter(|msg| !rows.iter().any(|row| row.diagnostics.contains(msg)))
            .cloned()
            .collect();
        let mut page = div()
            .flex()
            .flex_col()
            .gap_3()
            .child(
                div()
                    .text_size(px(21.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(Tab::Settings.label(lang)),
            )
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

    fn selected_activity(&self) -> Option<ActivityId> {
        if !matches!(self.ctl.view, View::CardDetail | View::BlockDiff) {
            return None;
        }
        self.card_detail
            .as_ref()
            .map(|d| ActivityId::Card(d.card_id().into()))
            .or_else(|| {
                self.live_detail
                    .clone()
                    .map(|(project, key)| ActivityId::Live(project, key))
            })
    }

    pub(super) fn live_selection(&self, now: u64) -> Option<(&AgentStatus, Option<GraceState>)> {
        let (project, key) = self.live_detail.as_ref()?;
        self.linger
            .get(key, now)
            .filter(|(a, _)| workspace_project(a) == *project)
            .map(|(a, g)| (a, Some(g)))
            .or_else(|| {
                self.ctl
                    .model
                    .agents()
                    .get(key)
                    .filter(|a| is_active_status(a.status) && workspace_project(a) == *project)
                    .map(|a| (a, None))
            })
    }

    fn current_live_detail(&self, now: u64) -> Option<LiveDetail> {
        let (agent, grace) = self.live_selection(now)?;
        let model = &self.ctl.model;
        let timeline = model
            .agents()
            .get(&agent.key)
            .filter(|current| workspace_project(current) == workspace_project(agent))
            .and_then(|_| model.timeline(&agent.key))
            .unwrap_or_default();
        Some(live_detail(agent, timeline, self.ctl.ui_lang, grace))
    }

    fn selected_inspector(
        &self,
        theme: &'static ThemePalette,
        groups: &ActivityGroups,
        selected: Option<&ActivityId>,
        now: u64,
        cx: &mut Context<Self>,
    ) -> Div {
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
            },
            now,
            cx,
            Self::on_card_action,
        )
    }

    fn card_overlay(&self, theme: &ThemePalette, now: u64, cx: &mut Context<Self>) -> AnyElement {
        let lang = self.ctl.ui_lang;
        let key = self
            .selected_activity()
            .map(|id| format!("{id:?}"))
            .unwrap_or_default();
        let body = if self.ctl.view == View::BlockDiff {
            block_diff_view(
                theme,
                lang,
                self.card_detail.as_ref(),
                self.block_diff.as_ref(),
                cx,
                Self::on_card_action,
            )
            .into_any_element()
        } else if let Some(live) = self.current_live_detail(now) {
            div()
                .flex()
                .flex_col()
                .gap_2()
                .child(
                    div()
                        .text_lg()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(live.summary.title.clone()),
                )
                .child(live_body(theme, lang, &live))
                .into_any_element()
        } else {
            card_detail_view(
                theme,
                lang,
                self.card_detail.as_ref(),
                cx,
                Self::on_card_action,
            )
            .into_any_element()
        };
        card_modal(
            theme,
            lang,
            &key,
            body,
            &self.modal_focus,
            cx,
            Self::close_modal,
        )
        .into_any_element()
    }
}
