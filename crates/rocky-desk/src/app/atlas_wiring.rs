//! Star atlas state, actions, keys, and page composition on `DeskView`.

use gpui::prelude::*;
use gpui::{ClipboardItem, Context, Div, KeyDownEvent, SharedString, Window, div};
use rocky_proto::pipe::Status;

use super::{Controller, DeskView};
use crate::atlas_model::constellation::{constellation_for_turn, newest_session_turn, turn_exists};
use crate::atlas_model::detail::{StepDetail, default_step, neighbor, step_detail, turn_step};
use crate::atlas_model::sky::sky_chart_from;
use crate::atlas_model::{AtlasLayout, AtlasState, ProjectId, SkyWindow, StepRef, wanted_keys};
use crate::cards_model::{InspectorPlacement, workspace_project};
use crate::flow_model::{self, SessionTab, WorkspaceProject};
use crate::i18n::{CardMsg, card_text, workspace_text};
use crate::settings_view::View;
use crate::ui::atlas::AtlasAction;
use crate::ui::atlas::constellation_view::constellation_card;
use crate::ui::atlas::detail_view::detail_card;
use crate::ui::atlas::sky_view::{CARD_BORDER, CARD_PAD, sky_card};
use crate::ui::cards_view::CardAction;
use crate::ui::flow_view::{flow_section, recorded_timeline_section};
use crate::ui::settings_kit as kit;
use crate::ui::title_bar::Tab;
use crate::view::Model;

pub(super) fn sky_avail_width(content_width: f32) -> f32 {
    content_width - 2.0 * (CARD_PAD + CARD_BORDER)
}

pub(super) fn atlas_key_action(
    key: &str,
    placement: Option<InspectorPlacement>,
) -> Option<AtlasAction> {
    if placement == Some(InspectorPlacement::Overlay) {
        return None;
    }
    Some(match key {
        "1" => AtlasAction::SetLayout(AtlasLayout::Sky),
        "2" => AtlasAction::SetLayout(AtlasLayout::Constellation),
        "j" => AtlasAction::StepBy(true),
        "k" => AtlasAction::StepBy(false),
        _ => return None,
    })
}

/// The step to use when none is selected. While the Constellation shows a
/// pinned turn that still exists, that turn's step, or none when it has no
/// steps; never another turn's. Otherwise the project's default step.
fn fallback_step(state: &AtlasState, model: &Model) -> Option<StepRef> {
    if let Some((project, session)) = state.session.as_ref() {
        let key = &flow_model::session_agent(model, project, session)?.key;
        let pick = state
            .turn
            .as_ref()
            .filter(|(k, _)| state.layout == AtlasLayout::Constellation && k == key);
        let (_, start) = pick.cloned().or_else(|| newest_session_turn(model, key))?;
        return turn_step(model, key, start);
    }
    let project = state.project.as_ref()?;
    if state.layout == AtlasLayout::Constellation
        && let Some(pick) = state
            .turn
            .as_ref()
            .filter(|p| turn_exists(model, project, p))
    {
        return turn_step(model, &pick.0, pick.1);
    }
    default_step(model, project)
}

/// The selected step when it still exists, else the fallback step.
pub(super) fn resolve_detail(
    state: &AtlasState,
    model: &Model,
    home: Option<&str>,
) -> Option<StepDetail> {
    let picked = state
        .step
        .as_ref()
        .filter(|step| {
            state
                .session
                .as_ref()
                .is_none_or(|(_, session)| session == &step.key.session_id)
        })
        .and_then(|s| step_detail(model, s, home));
    picked.or_else(|| step_detail(model, &fallback_step(state, model)?, home))
}

/// The step key presses and arrow buttons move from.
fn current_step(state: &AtlasState, model: &Model) -> Option<StepRef> {
    let known = state
        .step
        .as_ref()
        .filter(|step| {
            state
                .session
                .as_ref()
                .is_none_or(|(_, session)| session == &step.key.session_id)
        })
        .filter(|s| step_detail(model, s, None).is_some());
    known.cloned().or_else(|| fallback_step(state, model))
}

/// Pins the turn of the selected step when that agent has its own chart.
fn pin_turn(state: &mut AtlasState, model: &Model) {
    let Some(step) = state.step.as_ref().filter(|s| {
        s.key.agent_id.is_empty()
            || state
                .session
                .as_ref()
                .and_then(|(project, session)| flow_model::session_agent(model, project, session))
                .is_some_and(|agent| agent.key == s.key)
    }) else {
        return;
    };
    if let Some(detail) = step_detail(model, step, None) {
        state.turn = Some((step.key.clone(), detail.turn_start_ms));
    }
}

/// Pure part of an atlas action: moves selection state, never touches the UI.
pub(super) fn apply_atlas_action(state: &mut AtlasState, model: &Model, action: &AtlasAction) {
    match action {
        AtlasAction::SelectProject(id) => {
            state.project = Some(id.clone());
            state.session = None;
            state.step = None;
            state.turn = None;
        }
        AtlasAction::SetLayout(layout) => {
            state.layout = *layout;
            if *layout == AtlasLayout::Constellation {
                pin_turn(state, model);
            }
        }
        AtlasAction::SetWindow(window) => state.window = *window,
        AtlasAction::SetLegend(open) => state.legend_open = *open,
        AtlasAction::SelectStep(step) => {
            state.step = Some(step.clone());
            if state.layout == AtlasLayout::Constellation {
                pin_turn(state, model);
            }
        }
        AtlasAction::ShowTurn(key, start_ms) => {
            state.turn = Some((key.clone(), *start_ms));
            state.step = turn_step(model, key, *start_ms);
        }
        AtlasAction::StepBy(forward) => {
            if let Some(next) =
                current_step(state, model).and_then(|s| neighbor(model, &s, *forward))
            {
                state.step = Some(next);
            }
        }
        AtlasAction::CopyStep => {}
    }
}

/// Picks the session the Timeline renders: the explicit/recent selection first,
/// falling back to the most recent `Earlier` session so the canvas is never blank
/// when a project only has sessions older than 10 minutes.
pub(super) fn resolve_timeline_session<'a>(
    tabs: &flow_model::SessionTabs<'a>,
) -> Option<(&'a SessionTab, bool)> {
    if let Some(session) = tabs.selected {
        Some((session, tabs.earlier.contains(&session)))
    } else {
        tabs.earlier.first().copied().map(|session| (session, true))
    }
}

impl Controller {
    /// Marks the project's sessions the map draws as wanted and asks for the
    /// timelines that are newly needed. Repeated calls ask only once. Working
    /// rows go through the 500 ms scheduler like active primaries.
    pub(super) fn sync_atlas_timelines(
        &mut self,
        project: &ProjectId,
        window: Option<SkyWindow>,
        now_ms: u64,
        session: Option<&str>,
    ) {
        let subagents = self.model.subagent_tree_enabled();
        let mut keys = wanted_keys(self.model.agents(), project, window, now_ms, subagents);
        if let Some(session) = session {
            if !subagents
                && let Some(agent) = flow_model::session_agent(&self.model, project, session)
            {
                keys.insert(agent.key.clone());
            }
            keys.extend(
                self.model
                    .agents()
                    .values()
                    .filter(|a| {
                        a.key.session_id == session
                            && (subagents || a.key.agent_id.is_empty())
                            && workspace_project(a) == *project
                    })
                    .map(|a| a.key.clone()),
            );
        }
        let added = self.model.set_wanted(keys);
        let active = self.model.active_timeline_keys();
        for key in added {
            if self.timeline_fetch.on_wanted(&key, &active, now_ms) {
                self.request_timeline(key);
            }
        }
    }
}

impl DeskView {
    pub(crate) fn on_atlas_action(
        &mut self,
        action: AtlasAction,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        apply_atlas_action(&mut self.atlas, &self.ctl.model, &action);
        if action == AtlasAction::CopyStep {
            if let Some(detail) =
                resolve_detail(&self.atlas, &self.ctl.model, self.home_dir.as_deref())
            {
                cx.write_to_clipboard(ClipboardItem::new_string(detail.text));
                self.atlas_copied_until = Some(super::now_ms().saturating_add(1_500));
            }
        } else {
            self.atlas_copied_until = None;
        }
        cx.notify();
    }

    pub(crate) fn on_legend_mouse_down(&mut self, was_open: bool) {
        self.legend_closing_click = was_open;
    }

    pub(crate) fn on_legend_click(
        &mut self,
        was_open: bool,
        is_mouse: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let closing = std::mem::take(&mut self.legend_closing_click);
        let target = if is_mouse && closing {
            false
        } else {
            !was_open
        };
        self.on_atlas_action(AtlasAction::SetLegend(target), window, cx);
    }

    /// Handle layout and step shortcuts for the visible Timeline.
    pub(super) fn on_atlas_key(
        &mut self,
        ev: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let m = ev.keystroke.modifiers;
        let plain = !(m.control || m.alt || m.platform || m.function);
        if !plain
            || !matches!(self.ctl.view, View::Agents | View::CardDetail)
            || self.search_focus.is_focused(window)
        {
            return false;
        }
        if self.active_tab() != Tab::Flow || self.atlas.session.is_none() {
            return false;
        }
        let width = f32::from(window.viewport_size().width);
        let placement = self
            .workspace_state
            .inspector_placement(width, self.ctl.view);
        let Some(action) = atlas_key_action(ev.keystroke.key.as_str(), placement) else {
            return false;
        };
        self.on_atlas_action(action, window, cx);
        true
    }

    pub(super) fn flow_timeline(
        &self,
        project: &ProjectId,
        session: &SessionTab,
        time: (u64, bool),
        content_width: f32,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let (now, earlier) = time;
        let model = &self.ctl.model;
        let agent = flow_model::session_agent(model, project, &session.id)?;
        let theme = self.theme_mode.palette();
        let lang = self.ctl.ui_lang;
        let title = session.title.as_str();
        let detail = resolve_detail(&self.atlas, model, self.home_dir.as_deref());
        let selected = detail.as_ref().map(|d| &d.step);
        let chart = match self.atlas.layout {
            AtlasLayout::Sky => {
                let anchor = if earlier {
                    session.last_step_ms.unwrap_or(session.last_ms)
                } else {
                    now
                };
                let chart = sky_chart_from(
                    model,
                    &self.cards.history,
                    [agent],
                    self.atlas.window,
                    anchor,
                    lang,
                );
                sky_card(
                    theme,
                    lang,
                    &chart,
                    title,
                    selected,
                    sky_avail_width(content_width),
                    cx,
                    Self::on_atlas_action,
                )
            }
            AtlasLayout::Constellation => {
                let raw_project = crate::atlas_model::project_id(&agent.repo);
                let turn = self
                    .atlas
                    .turn
                    .as_ref()
                    .filter(|pick| pick.0 == agent.key && turn_exists(model, &raw_project, pick))
                    .cloned()
                    .or_else(|| newest_session_turn(model, &agent.key));
                let view = turn.and_then(|pick| {
                    constellation_for_turn(
                        model,
                        &self.cards.history,
                        &pick,
                        self.home_dir.as_deref(),
                        lang,
                    )
                });
                constellation_card(
                    theme,
                    lang,
                    view.as_ref(),
                    selected,
                    now,
                    cx,
                    Self::on_atlas_action,
                )
            }
        };
        Some(
            div()
                .flex()
                .flex_col()
                .gap_2()
                .child(chart)
                .child(detail_card(
                    theme,
                    lang,
                    detail.as_ref(),
                    now,
                    content_width < 550.0,
                    self.atlas_copied_until.is_some_and(|until| now < until),
                    cx,
                    Self::on_atlas_action,
                )),
        )
    }

    pub(super) fn flow_content(
        &mut self,
        project: Option<&WorkspaceProject>,
        content_width: f32,
        now: u64,
        cx: &mut Context<Self>,
    ) -> Div {
        self.flow_content_into(
            div().flex().flex_col().gap_3(),
            project,
            content_width,
            now,
            cx,
        )
    }

    pub(super) fn flow_content_into<C: ParentElement>(
        &mut self,
        mut page: C,
        project: Option<&WorkspaceProject>,
        content_width: f32,
        now: u64,
        cx: &mut Context<Self>,
    ) -> C {
        let theme = self.theme_mode.palette();
        let lang = self.ctl.ui_lang;
        let chart_project = project.map(|p| p.id.clone());
        if self.atlas.project != chart_project {
            self.atlas.project = chart_project;
            self.atlas.step = None;
            self.atlas.turn = None;
            self.earlier_open = false;
            self.flow_hover = None;
        }
        if let Some(project) = project {
            let session = self
                .workspace_state
                .session
                .as_deref()
                .filter(|_| self.workspace_state.project.as_ref() == Some(&project.id));
            let tabs = flow_model::session_tabs(&project.sessions, session, now);
            let resolved = resolve_timeline_session(&tabs);
            let active_session = resolved.map(|(s, _)| s.id.as_str()).or(session);
            self.ctl.sync_atlas_timelines(
                &project.id,
                Some(self.atlas.window),
                now,
                active_session,
            );
            let selected = resolved.map(|(s, _)| (project.id.clone(), s.id.clone()));
            if self.atlas.session != selected {
                self.atlas.session = selected;
                self.atlas.step = None;
                self.atlas.turn = None;
                self.flow_hover = None;
            }
            if let Some((session, earlier)) = resolved {
                let chart =
                    self.flow_timeline(&project.id, session, (now, earlier), content_width, cx);
                let cards =
                    flow_model::session_cards(self.cards.history.items(), &project.id, &session.id);
                if let Some(chart) = chart {
                    page = page.child(chart.id("timeline-chart-panel"));
                } else if cards.is_empty() {
                    page = page.child(kit::note_line(
                        theme,
                        workspace_text(lang, "No steps recorded", "Langkah tidak tercatat").into(),
                    ));
                }
                if !cards.is_empty() {
                    let working: Vec<_> = self
                        .ctl
                        .model
                        .agents()
                        .values()
                        .filter(|a| {
                            a.status == Status::Working
                                && a.key.session_id == session.id
                                && workspace_project(a) == project.id
                        })
                        .map(|a| flow_model::LaneKey {
                            session_id: a.key.session_id.clone(),
                            agent_id: a.key.agent_id.clone(),
                        })
                        .collect();
                    let graph = flow_model::build_from(cards.iter().copied(), &working);
                    if !graph.is_empty() {
                        page = page.child(
                            flow_section(
                                theme,
                                lang,
                                &graph,
                                self.cards.history.loading()
                                    && !self.ctl.model.conn().is_inactive(),
                                None,
                                self.flow_hover,
                                cx,
                                Self::on_card_action,
                                Self::on_flow_hover,
                            )
                            .id("timeline-flow-panel"),
                        );
                    }
                    page = page.child(
                        recorded_timeline_section(
                            theme,
                            lang,
                            &flow_model::recorded_turns(&cards, lang),
                            cx,
                            Self::on_card_action,
                        )
                        .id("timeline-recorded-panel"),
                    );
                }
            } else {
                page = page.child(kit::note_line(
                    theme,
                    workspace_text(
                        lang,
                        "No sessions recorded yet.",
                        "Belum ada sesi tercatat.",
                    )
                    .into(),
                ));
            }
        } else {
            self.atlas.session = None;
            page = page.child(kit::note_line(
                theme,
                card_text(
                    lang,
                    &self.cards.history.empty_msg_for_conn(
                        self.workspace_state.project.as_ref(),
                        self.ctl.model.conn(),
                    ),
                ),
            ));
        }
        if self.cards.history.has_more() {
            page = page.child(div().flex().child(kit::button(
                theme,
                SharedString::from("flow-load-more"),
                card_text(lang, &CardMsg::LoadMore),
                kit::Weight::Normal,
                !self.cards.history.loading(),
                cx.listener(|this, _, window, cx| {
                    this.on_card_action(CardAction::LoadMore, window, cx)
                }),
            )));
        }
        page
    }
}
