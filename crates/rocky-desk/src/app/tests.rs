use rocky_proto::pipe::{AgentStatus, Health, Outcome, RepoInfo, TimelineEntry, TimelineKind};
use rocky_proto::settings::Settings;
use rocky_proto::translate::{TranslatePair, TranslateStatus};

use super::*;
use crate::cards_model::CardsModel;
use crate::requests::RequestKind;

fn test_controller() -> (Controller, Receiver<ClientMsg>) {
    let (out_tx, out_rx) = mpsc::channel();
    let (worker_tx, worker_rx) = mpsc::channel();
    let ctl = Controller {
        model: Model::new(),
        timeline_fetch: TimelineFetch::new(),
        notifier: Notifier::default(),
        inbox: None,
        outbox: Some(out_tx),
        worker_rx,
        worker_tx,
        state: ConnState::new(3, 300_000),
        cmd_id: 0,
        rocky_home: PathBuf::from("."),
        last_aggregate: Status::Idle,
        last_tooltip: Msg::NoAgents,
        ui_lang: UiLang::En,
        detected: UiLang::En,
        view: View::Agents,
        tray_start: false,
        autostart_on: None,
        autostart_failed: false,
    };
    (ctl, out_rx)
}

fn test_agent_with_id(
    session_id: &str,
    agent_id: &str,
    status: Status,
    last_event_ms: u64,
) -> AgentStatus {
    AgentStatus {
        key: AgentKey {
            session_id: session_id.to_string(),
            agent_id: agent_id.to_string(),
        },
        agent_type: (!agent_id.is_empty()).then(|| "Explore".to_string()),
        status,
        action: None,
        summary: None,
        description: None,
        failures: 0,
        last_event_ms,
        quiet_10m: false,
        repo: RepoInfo {
            root: Some("/repos/rocky".to_string()),
            main_root: None,
            name: "rocky".to_string(),
            branch: Some("main".to_string()),
        },
        prompt: None,
        harness: None,
    }
}

fn test_agent(session_id: &str, status: Status, last_event_ms: u64) -> AgentStatus {
    test_agent_with_id(session_id, "", status, last_event_ms)
}

fn apply_at(ctl: &mut Controller, msg: ServerMsg, now_ms: u64) {
    let copy = msg.clone();
    let legacy = ctl.model.apply(msg);
    for key in ctl.collect_timeline_requests(&copy, legacy, now_ms) {
        ctl.request_timeline(key);
    }
}

fn drain_timelines(rx: &Receiver<ClientMsg>) -> Vec<AgentKey> {
    let mut keys = Vec::new();
    while let Ok(msg) = rx.try_recv() {
        if let ClientMsg::Timeline { key, .. } = msg {
            keys.push(key);
        }
    }
    keys
}

fn working_snapshot(agents: Vec<AgentStatus>) -> ServerMsg {
    ServerMsg::Snapshot {
        agents,
        aggregate: Status::Working,
        health: Health::default(),
        settings: Settings::default(),
        repo_pending: Vec::new(),
        translate: rocky_proto::translate::TranslateStatus::default(),
        syntax: Default::default(),
        inbox: Default::default(),
        knowledge_revision: 0,
    }
}

#[test]
fn final_review_selected_child_timeline_is_requested_and_retained() {
    use crate::atlas_model::{ProjectId, SkyWindow};
    let (mut ctl, rx) = test_controller();
    let primary = test_agent("session", Status::Working, 900);
    let child = test_agent_with_id("session", "child", Status::Working, 950);
    let key = child.key.clone();
    apply_at(
        &mut ctl,
        working_snapshot(vec![primary.clone(), child]),
        1_000,
    );
    assert_eq!(drain_timelines(&rx), vec![primary.key]);
    assert!(ctl.model.timeline(&key).is_none());

    ctl.set_inspected_timeline(Some(key.clone()), 1_050);
    assert_eq!(drain_timelines(&rx), vec![key.clone()]);
    assert!(ctl.model.timeline(&key).is_none());
    apply_at(
        &mut ctl,
        ServerMsg::Timeline {
            id: 2,
            key: key.clone(),
            entries: vec![],
        },
        1_100,
    );
    assert_eq!(ctl.model.timeline(&key), Some([].as_slice()));
    let step = tool_step(1_125);
    apply_at(
        &mut ctl,
        ServerMsg::Timeline {
            id: 3,
            key: key.clone(),
            entries: vec![step.clone()],
        },
        1_150,
    );
    ctl.sync_atlas_timelines(
        &ProjectId("/other".into()),
        Some(SkyWindow::Min10),
        1_175,
        None,
    );
    assert_eq!(ctl.model.timeline(&key), Some([step].as_slice()));
    assert!(drain_timelines(&rx).is_empty());

    ctl.set_inspected_timeline(None, 1_200);
    assert!(ctl.model.timeline(&key).is_none());
}

#[test]
fn final_review_child_only_session_has_a_live_timeline_tab() {
    use crate::atlas_model::AtlasState;
    use crate::flow_model::{session_tabs, workspace_projects};
    let (mut ctl, _) = test_controller();
    let child = test_agent_with_id("child-session", "child", Status::Working, 950);
    let key = child.key.clone();
    ctl.model.apply(working_snapshot(vec![child]));
    ctl.model.apply(ServerMsg::Timeline {
        id: 1,
        key: key.clone(),
        entries: vec![tool_step(940)],
    });
    let projects = workspace_projects(
        &[],
        &ctl.model,
        &SessionLinger::default(),
        1_000,
        UiLang::En,
    );
    let [project] = projects.as_slice() else {
        panic!("expected the child's live project");
    };
    let tabs = session_tabs(&project.sessions, None, 1_000);
    let selected = tabs.selected.expect("child-only session has a live tab");
    assert_eq!(selected.id, "child-session");
    assert_eq!(selected.status, Status::Working);
    assert_eq!(selected.last_step_ms, Some(940));
    let state = AtlasState {
        session: Some((project.id.clone(), selected.id.clone())),
        ..AtlasState::default()
    };
    assert_eq!(
        atlas_wiring::resolve_detail(&state, &ctl.model, None)
            .unwrap()
            .step,
        step_at(&key, 940)
    );
    let turn = (key.clone(), 940);
    let raw_project = crate::atlas_model::project_id(&ctl.model.agents()[&key].repo);
    assert!(crate::atlas_model::constellation::turn_exists(
        &ctl.model,
        &raw_project,
        &turn
    ));
    let chart = crate::atlas_model::constellation::constellation_for_turn(
        &ctl.model,
        &CardsModel::new(),
        &turn,
        None,
        UiLang::En,
    )
    .unwrap();
    assert_eq!(chart.stars[0].step, step_at(&key, 940));
    assert!(chart.subs.is_empty());
}

#[test]
fn residual_review_sky_plots_a_child_only_sessions_step_once() {
    use crate::atlas_model::SkyWindow;
    use crate::atlas_model::sky::sky_chart_from;
    use crate::atlas_model::test_support::model_with;
    use crate::flow_model::session_agent;

    let child = test_agent_with_id("child-session", "child", Status::Working, 950);
    let key = child.key.clone();
    let project = crate::cards_model::workspace_project(&child);
    let model = model_with(vec![child], vec![(key.clone(), vec![tool_step(940)])], true);
    let agent = session_agent(&model, &project, &key.session_id).unwrap();
    let chart = sky_chart_from(
        &model,
        &CardsModel::new(),
        [agent],
        SkyWindow::Min10,
        1_000,
        UiLang::En,
    );
    let band = &chart.bands[0];
    assert_eq!(band.stars.len(), 1);
    assert_eq!(band.stars[0].step, step_at(&key, 940));
    assert!(band.subs.is_empty());
}

#[test]
fn residual_review_working_child_supplies_the_session_tab_and_timeline() {
    use crate::atlas_model::AtlasState;
    use crate::flow_model::{session_tabs, workspace_projects};

    let (mut ctl, rx) = test_controller();
    let idle = test_agent_with_id("child-session", "a-idle", Status::Idle, 980);
    let older = test_agent_with_id("child-session", "b-older", Status::Working, 900);
    let working = test_agent_with_id("child-session", "c-working", Status::Working, 950);
    let tied = test_agent_with_id("child-session", "d-tied", Status::NeedsYou, 950);
    let key = working.key.clone();
    apply_at(
        &mut ctl,
        working_snapshot(vec![idle, older, working, tied]),
        1_000,
    );
    ctl.model.apply(ServerMsg::Timeline {
        id: 1,
        key: key.clone(),
        entries: vec![tool_step(940)],
    });
    let projects = workspace_projects(
        &[],
        &ctl.model,
        &SessionLinger::default(),
        1_000,
        UiLang::En,
    );
    let project = &projects[0];
    let tabs = session_tabs(&project.sessions, None, 1_000);
    let [session] = project.sessions.as_slice() else {
        panic!("expected one tab for the session");
    };
    assert_eq!(session.status, Status::Working);
    assert_eq!(session.last_step_ms, Some(940));
    assert_eq!(drain_timelines(&rx), vec![key.clone()]);
    let selected = tabs.selected.unwrap();
    let state = AtlasState {
        session: Some((project.id.clone(), selected.id.clone())),
        ..AtlasState::default()
    };
    assert_eq!(
        atlas_wiring::resolve_detail(&state, &ctl.model, None)
            .unwrap()
            .step,
        step_at(&key, 940)
    );
}

fn upsert(agent: AgentStatus) -> ServerMsg {
    ServerMsg::Status {
        op: rocky_proto::pipe::StatusOp::Upsert,
        agent,
    }
}

#[test]
fn controller_requests_active_timeline_once_and_flushes_trailing_at_cooldown() {
    let (mut ctl, rx) = test_controller();
    let k1 = AgentKey {
        session_id: "S1".to_string(),
        agent_id: String::new(),
    };

    apply_at(
        &mut ctl,
        working_snapshot(vec![test_agent("S1", Status::Working, 900)]),
        1_000,
    );
    assert_eq!(drain_timelines(&rx), vec![k1.clone()]);

    // A cached reply must not trigger another request.
    apply_at(
        &mut ctl,
        ServerMsg::Timeline {
            id: 1,
            key: k1.clone(),
            entries: vec![TimelineEntry {
                ms: 950,
                kind: TimelineKind::Tool,
                tool_name: Some("Bash".to_string()),
                text: Some("cargo test".to_string()),
                outcome: Some(Outcome::Ok),
                dur_ms: Some(1_000),
            }],
        },
        1_050,
    );
    assert!(drain_timelines(&rx).is_empty());
    assert!(ctl.model.timeline(&k1).is_some());

    // An upsert inside the 500 ms cooldown is deferred, then flushed once by poll.
    apply_at(
        &mut ctl,
        upsert(test_agent("S1", Status::Working, 1_100)),
        1_100,
    );
    assert!(drain_timelines(&rx).is_empty());

    ctl.poll_timelines(1_499);
    assert!(drain_timelines(&rx).is_empty());

    ctl.poll_timelines(1_500);
    assert_eq!(drain_timelines(&rx), vec![k1.clone()]);

    ctl.poll_timelines(1_600);
    assert!(drain_timelines(&rx).is_empty());

    // Leaving active must not emit a dead request.
    apply_at(
        &mut ctl,
        upsert(test_agent("S1", Status::Done, 2_100)),
        2_100,
    );
    assert!(drain_timelines(&rx).is_empty());
}

#[test]
fn controller_wanted_working_subagent_upserts_share_the_cooldown() {
    let (mut ctl, rx) = test_controller();
    let k_main = AgentKey {
        session_id: "S1".to_string(),
        agent_id: String::new(),
    };
    let k_child = AgentKey {
        session_id: "S1".to_string(),
        agent_id: "sub-1".to_string(),
    };
    apply_at(
        &mut ctl,
        working_snapshot(vec![
            test_agent("S1", Status::Working, 900),
            test_agent_with_id("S1", "sub-1", Status::Idle, 950),
        ]),
        1_000,
    );
    assert_eq!(drain_timelines(&rx), vec![k_main]);
    ctl.model
        .set_wanted(std::collections::BTreeSet::from([k_child.clone()]));

    // The first Working upsert asks at once; the next one 100 ms later waits.
    apply_at(
        &mut ctl,
        upsert(test_agent_with_id("S1", "sub-1", Status::Working, 2_000)),
        2_000,
    );
    assert_eq!(drain_timelines(&rx), vec![k_child.clone()]);
    apply_at(
        &mut ctl,
        upsert(test_agent_with_id("S1", "sub-1", Status::Working, 2_100)),
        2_100,
    );
    assert!(drain_timelines(&rx).is_empty());

    ctl.poll_timelines(2_499);
    assert!(drain_timelines(&rx).is_empty());
    ctl.poll_timelines(2_500);
    assert_eq!(drain_timelines(&rx), vec![k_child]);
}

#[test]
fn controller_snapshot_asks_a_wanted_working_subagent_once() {
    let (mut ctl, rx) = test_controller();
    let k_main = AgentKey {
        session_id: "S1".to_string(),
        agent_id: String::new(),
    };
    let k_child = AgentKey {
        session_id: "S1".to_string(),
        agent_id: "sub-1".to_string(),
    };
    ctl.model
        .set_wanted(std::collections::BTreeSet::from([k_child.clone()]));
    apply_at(
        &mut ctl,
        working_snapshot(vec![
            test_agent("S1", Status::Working, 900),
            test_agent_with_id("S1", "sub-1", Status::Working, 950),
        ]),
        1_000,
    );
    let mut asked = drain_timelines(&rx);
    asked.sort();
    assert_eq!(asked, vec![k_main, k_child]);
}

#[test]
fn constellation_asks_for_the_timeline_of_a_session_idle_past_the_sky_window() {
    use crate::atlas_model::{AtlasLayout, AtlasState};
    let now = 10_000_000;
    let idle = test_agent("S1", Status::Idle, now - 20 * 60_000);
    let key = idle.key.clone();
    let mut asked = Vec::new();
    for layout in [AtlasLayout::Sky, AtlasLayout::Constellation] {
        let (mut ctl, rx) = test_controller();
        apply_at(&mut ctl, working_snapshot(vec![idle.clone()]), now);
        let state = AtlasState {
            layout,
            ..AtlasState::default()
        };
        ctl.sync_atlas_timelines(&atlas_project(), state.wanted_window(), now, None);
        asked.push(drain_timelines(&rx));
    }
    assert!(asked[0].is_empty(), "the Sky chart does not draw it");
    assert_eq!(asked[1], vec![key]);
}

fn atlas_project() -> crate::atlas_model::ProjectId {
    crate::atlas_model::ProjectId("/repos/rocky".to_string())
}

fn tool_step(ms: u64) -> TimelineEntry {
    TimelineEntry {
        ms,
        kind: TimelineKind::Tool,
        tool_name: Some("Edit".to_string()),
        text: Some("src/a.rs".to_string()),
        outcome: Some(Outcome::Ok),
        dur_ms: Some(10),
    }
}

fn step_at(key: &AgentKey, ms: u64) -> crate::atlas_model::StepRef {
    crate::atlas_model::StepRef {
        key: key.clone(),
        ms,
    }
}

#[test]
fn atlas_select_project_resets_step_and_turn() {
    use crate::atlas_model::{AtlasState, ProjectId};
    use crate::ui::atlas::AtlasAction;
    let (ctl, _rx) = test_controller();
    let key = AgentKey {
        session_id: "S1".to_string(),
        agent_id: String::new(),
    };
    let mut state = AtlasState {
        project: Some(atlas_project()),
        step: Some(step_at(&key, 100)),
        turn: Some((key.clone(), 50)),
        ..AtlasState::default()
    };
    let other = ProjectId("/repos/other".to_string());

    atlas_wiring::apply_atlas_action(
        &mut state,
        &ctl.model,
        &AtlasAction::SelectProject(other.clone()),
    );

    assert_eq!(state.project, Some(other));
    assert_eq!(state.step, None);
    assert_eq!(state.turn, None);
}

#[test]
fn atlas_step_by_moves_inside_the_turn() {
    use crate::atlas_model::AtlasState;
    use crate::atlas_model::test_support::model_with;
    use crate::ui::atlas::AtlasAction;
    let agent = test_agent("S1", Status::Idle, 1_000);
    let key = agent.key.clone();
    let model = model_with(
        vec![agent],
        vec![(
            key.clone(),
            vec![tool_step(100), tool_step(200), tool_step(300)],
        )],
        true,
    );
    let mut state = AtlasState {
        step: Some(step_at(&key, 200)),
        ..AtlasState::default()
    };

    atlas_wiring::apply_atlas_action(&mut state, &model, &AtlasAction::StepBy(true));
    assert_eq!(state.step, Some(step_at(&key, 300)));

    atlas_wiring::apply_atlas_action(&mut state, &model, &AtlasAction::StepBy(true));
    assert_eq!(state.step, Some(step_at(&key, 300)));
}

#[test]
fn atlas_shortcuts_are_blocked_only_by_the_inspector_overlay() {
    use crate::atlas_model::AtlasLayout;
    use crate::ui::atlas::AtlasAction;

    let mut workspace = WorkspaceState::default();
    workspace.set_inspector_open(true);
    for (key, action) in [
        ("1", AtlasAction::SetLayout(AtlasLayout::Sky)),
        ("2", AtlasAction::SetLayout(AtlasLayout::Constellation)),
        ("j", AtlasAction::StepBy(true)),
        ("k", AtlasAction::StepBy(false)),
    ] {
        let overlay = workspace.inspector_placement(1019.0, View::Agents);
        let side = workspace.inspector_placement(1020.0, View::Agents);
        assert_eq!(atlas_wiring::atlas_key_action(key, overlay), None, "{key}");
        assert_eq!(
            atlas_wiring::atlas_key_action(key, side),
            Some(action.clone())
        );
        assert_eq!(atlas_wiring::atlas_key_action(key, None), Some(action));
    }
}

#[test]
fn atlas_sync_requests_idle_session_timelines_once() {
    use crate::atlas_model::SkyWindow;
    let (mut ctl, rx) = test_controller();
    let agent = test_agent("S1", Status::Idle, 99_000);
    let key = agent.key.clone();
    apply_at(
        &mut ctl,
        ServerMsg::Snapshot {
            agents: vec![agent],
            aggregate: Status::Idle,
            health: Health::default(),
            settings: Settings::default(),
            repo_pending: Vec::new(),
            translate: rocky_proto::translate::TranslateStatus::default(),
            syntax: Default::default(),
            inbox: Default::default(),
            knowledge_revision: 0,
        },
        100_000,
    );
    drain_timelines(&rx);

    ctl.sync_atlas_timelines(&atlas_project(), Some(SkyWindow::Min10), 100_000, None);
    assert_eq!(drain_timelines(&rx), vec![key]);

    ctl.sync_atlas_timelines(&atlas_project(), Some(SkyWindow::Min10), 100_500, None);
    assert!(drain_timelines(&rx).is_empty());
}

#[test]
fn atlas_sync_before_connect_is_requested_by_the_next_snapshot() {
    use crate::atlas_model::SkyWindow;
    let (mut ctl, rx) = test_controller();
    let (late_tx, late_rx) = mpsc::channel();
    let agent = test_agent("S1", Status::Idle, 99_000);
    let key = agent.key.clone();
    let snapshot = ServerMsg::Snapshot {
        agents: vec![agent],
        aggregate: Status::Idle,
        health: Health::default(),
        settings: Settings::default(),
        repo_pending: Vec::new(),
        translate: rocky_proto::translate::TranslateStatus::default(),
        syntax: Default::default(),
        inbox: Default::default(),
        knowledge_revision: 0,
    };
    ctl.outbox = None;
    ctl.model.apply(snapshot.clone());
    ctl.sync_atlas_timelines(&atlas_project(), Some(SkyWindow::Min10), 100_000, None);
    assert!(drain_timelines(&rx).is_empty());

    ctl.outbox = Some(late_tx);
    apply_at(&mut ctl, snapshot, 100_500);

    assert_eq!(drain_timelines(&late_rx), vec![key]);
}

#[test]
fn sky_plot_fits_the_card_in_a_narrow_window() {
    use crate::ui::atlas::sky_view::{BAND_LABEL_W, plot_width};
    // At the 480 px minimum viewport: no sidebar column, 66 px rail/shell
    // chrome, 24 px page padding, and 30 px card insets leave 360 px.
    let avail = atlas_wiring::sky_avail_width(render::workspace_content_width(480.0, true, false));
    assert_eq!(avail, 360.0);
    assert!(plot_width(avail) + BAND_LABEL_W <= avail);
}

#[test]
fn sky_card_width_respects_the_sidebar_and_the_column_cap() {
    // Wide: 66 px rail/shell chrome, 220 px sidebar, and 414 px inspector slot (390 px card + 24 px inset).
    assert_eq!(
        atlas_wiring::sky_avail_width(render::workspace_content_width(1400.0, false, true)),
        1400.0 - 66.0 - 220.0 - 414.0 - 24.0 - 30.0
    );
    assert_eq!(
        atlas_wiring::sky_avail_width(render::workspace_content_width(2400.0, false, true)),
        1200.0 - 30.0
    );
}

#[test]
fn workspace_width_deducts_shell_chrome_from_viewport() {
    assert_eq!(
        render::workspace_content_width(480.0, true, false),
        480.0 - 66.0 - 24.0
    );
}

fn turn_start_entry(ms: u64) -> TimelineEntry {
    TimelineEntry {
        ms,
        kind: TimelineKind::TurnStart,
        tool_name: None,
        text: None,
        outcome: None,
        dur_ms: None,
    }
}

/// Two turns of one idle session: steps 110 and 120, then 210 and 220.
fn two_turn_model() -> (Model, AgentKey) {
    use crate::atlas_model::test_support::model_with;
    let agent = test_agent("S1", Status::Idle, 1_000);
    let key = agent.key.clone();
    let entries = vec![
        turn_start_entry(100),
        tool_step(110),
        tool_step(120),
        turn_start_entry(200),
        tool_step(210),
        tool_step(220),
    ];
    (
        model_with(vec![agent], vec![(key.clone(), entries)], true),
        key,
    )
}

#[test]
fn atlas_show_turn_selects_a_step_of_that_turn_for_detail_and_keys() {
    use crate::atlas_model::AtlasState;
    use crate::ui::atlas::AtlasAction;
    let (model, key) = two_turn_model();
    let mut state = AtlasState {
        project: Some(atlas_project()),
        step: Some(step_at(&key, 220)),
        turn: Some((key.clone(), 200)),
        ..AtlasState::default()
    };

    atlas_wiring::apply_atlas_action(&mut state, &model, &AtlasAction::ShowTurn(key.clone(), 100));
    assert_eq!(state.step, Some(step_at(&key, 120)));
    assert_eq!(state.turn, Some((key.clone(), 100)));

    atlas_wiring::apply_atlas_action(&mut state, &model, &AtlasAction::StepBy(false));
    assert_eq!(state.step, Some(step_at(&key, 110)));
}

#[test]
fn atlas_switching_to_constellation_pins_the_selected_steps_turn() {
    use crate::atlas_model::{AtlasLayout, AtlasState};
    use crate::ui::atlas::AtlasAction;
    let (model, key) = two_turn_model();
    let mut state = AtlasState {
        project: Some(atlas_project()),
        step: Some(step_at(&key, 110)),
        ..AtlasState::default()
    };

    atlas_wiring::apply_atlas_action(
        &mut state,
        &model,
        &AtlasAction::SetLayout(AtlasLayout::Constellation),
    );
    assert_eq!(state.turn, Some((key, 100)));
}

#[test]
fn atlas_selecting_a_subagent_star_keeps_the_primary_turn() {
    use crate::atlas_model::test_support::model_with;
    use crate::atlas_model::{AtlasLayout, AtlasState};
    use crate::ui::atlas::AtlasAction;
    let parent = test_agent("S1", Status::Idle, 1_000);
    let child = test_agent_with_id("S1", "sub-1", Status::Idle, 1_000);
    let (pk, ck) = (parent.key.clone(), child.key.clone());
    let model = model_with(
        vec![parent, child],
        vec![
            (pk.clone(), vec![turn_start_entry(100), tool_step(110)]),
            (ck.clone(), vec![tool_step(115)]),
        ],
        true,
    );
    let mut state = AtlasState {
        project: Some(atlas_project()),
        layout: AtlasLayout::Constellation,
        turn: Some((pk.clone(), 100)),
        ..AtlasState::default()
    };

    atlas_wiring::apply_atlas_action(
        &mut state,
        &model,
        &AtlasAction::SelectStep(step_at(&ck, 115)),
    );
    assert_eq!(state.step, Some(step_at(&ck, 115)));
    assert_eq!(state.turn, Some((pk, 100)));
}

#[test]
fn atlas_show_turn_without_steps_shows_no_detail_and_keys_do_nothing() {
    use crate::atlas_model::test_support::model_with;
    use crate::atlas_model::{AtlasLayout, AtlasState};
    use crate::ui::atlas::AtlasAction;
    let agent = test_agent("S1", Status::Idle, 1_000);
    let key = agent.key.clone();
    let entries = vec![turn_start_entry(100), turn_start_entry(200), tool_step(210)];
    let model = model_with(vec![agent], vec![(key.clone(), entries)], true);
    let mut state = AtlasState {
        project: Some(atlas_project()),
        layout: AtlasLayout::Constellation,
        step: Some(step_at(&key, 210)),
        turn: Some((key.clone(), 200)),
        ..AtlasState::default()
    };

    atlas_wiring::apply_atlas_action(&mut state, &model, &AtlasAction::ShowTurn(key.clone(), 100));
    assert_eq!(state.step, None);
    assert!(atlas_wiring::resolve_detail(&state, &model, None).is_none());

    atlas_wiring::apply_atlas_action(&mut state, &model, &AtlasAction::StepBy(true));
    atlas_wiring::apply_atlas_action(&mut state, &model, &AtlasAction::StepBy(false));
    assert_eq!(state.step, None);
}

#[test]
fn legend_open_is_set_not_toggled_and_survives_layout_change() {
    use crate::atlas_model::{AtlasLayout, AtlasState};
    use crate::ui::atlas::AtlasAction;

    let (ctl, _rx) = test_controller();
    let mut s = AtlasState::default();
    atlas_wiring::apply_atlas_action(&mut s, &ctl.model, &AtlasAction::SetLegend(true));
    atlas_wiring::apply_atlas_action(
        &mut s,
        &ctl.model,
        &AtlasAction::SetLayout(AtlasLayout::Constellation),
    );
    assert!(s.legend_open);
    atlas_wiring::apply_atlas_action(&mut s, &ctl.model, &AtlasAction::SetLegend(false));
    atlas_wiring::apply_atlas_action(&mut s, &ctl.model, &AtlasAction::SetLegend(false));
    assert!(!s.legend_open);
}

fn translate_snapshot(on: bool, ready: Vec<TranslatePair>) -> ServerMsg {
    ServerMsg::Snapshot {
        agents: Vec::new(),
        aggregate: Status::Idle,
        health: Health::default(),
        settings: Settings {
            translate_quotes: on,
            ..Settings::default()
        },
        repo_pending: Vec::new(),
        translate: TranslateStatus {
            ready,
            ..TranslateStatus::default()
        },
        syntax: Default::default(),
        inbox: Default::default(),
        knowledge_revision: 0,
    }
}

fn connected_with(msg: ServerMsg) -> (Controller, Receiver<ClientMsg>) {
    let (mut ctl, rx) = test_controller();
    ctl.set_conn(Conn::Connected);
    ctl.model.apply(msg);
    (ctl, rx)
}

fn drain(rx: &Receiver<ClientMsg>) -> Vec<ClientMsg> {
    rx.try_iter().collect()
}

#[test]
fn translate_toggle_on_with_model_ready_sends_only_the_setting() {
    let (mut ctl, rx) = connected_with(translate_snapshot(false, vec![TranslatePair::IdEn]));
    let mut flow = TranslateFlow::default();
    let mut requests = Requests::default();

    ctl.translate_act(&mut flow, &mut requests, TranslateAction::Toggle, "offline");

    let sent = drain(&rx);
    assert_eq!(sent.len(), 1, "{sent:?}");
    assert!(matches!(&sent[0], ClientMsg::Set { name, value, .. }
        if name == "translate_quotes" && value == &serde_json::json!(true)));
    assert_eq!(flow.asking(), None);
}

#[test]
fn translate_confirm_turns_on_and_installs_the_pair() {
    let (mut ctl, rx) = connected_with(translate_snapshot(false, Vec::new()));
    let mut flow = TranslateFlow::default();
    let mut requests = Requests::default();

    ctl.translate_act(&mut flow, &mut requests, TranslateAction::Toggle, "offline");
    assert!(drain(&rx).is_empty(), "asking sends nothing");
    assert_eq!(flow.asking(), Some(TranslatePair::IdEn));

    ctl.translate_act(
        &mut flow,
        &mut requests,
        TranslateAction::Confirm,
        "offline",
    );
    let sent = drain(&rx);
    assert!(matches!(&sent[0], ClientMsg::Set { name, .. } if name == "translate_quotes"));
    assert!(matches!(
        &sent[1],
        ClientMsg::TranslateInstall {
            pair: TranslatePair::IdEn,
            ..
        }
    ));
    assert!(requests.pending(&RequestKind::TranslateInstall(TranslatePair::IdEn)));

    // A second remove while the first is in flight sends nothing and shows no error.
    ctl.translate_act(&mut flow, &mut requests, TranslateAction::Remove, "offline");
    assert!(flow.asking_remove());
    ctl.translate_act(
        &mut flow,
        &mut requests,
        TranslateAction::ConfirmRemove,
        "offline",
    );
    ctl.translate_act(&mut flow, &mut requests, TranslateAction::Remove, "offline");
    ctl.translate_act(
        &mut flow,
        &mut requests,
        TranslateAction::ConfirmRemove,
        "offline",
    );
    let removes = drain(&rx)
        .into_iter()
        .filter(|m| matches!(m, ClientMsg::TranslateRemove { .. }))
        .count();
    assert_eq!(removes, 1);
    assert_eq!(flow.error(), None);
}

#[test]
fn translate_request_while_disconnected_shows_the_reason() {
    let (mut ctl, _rx) = connected_with(translate_snapshot(true, vec![TranslatePair::IdEn]));
    ctl.outbox = None;
    let mut flow = TranslateFlow::default();
    let mut requests = Requests::default();

    ctl.translate_act(&mut flow, &mut requests, TranslateAction::Remove, "offline");
    ctl.translate_act(
        &mut flow,
        &mut requests,
        TranslateAction::ConfirmRemove,
        "offline",
    );
    assert_eq!(
        flow.error(),
        Some(&crate::translate_model::TranslateError::Other(
            "offline".into()
        ))
    );
}

#[test]
fn translate_act_does_nothing_until_settings_are_editable() {
    let (mut ctl, rx) = test_controller();
    let mut flow = TranslateFlow::default();
    let mut requests = Requests::default();

    ctl.translate_act(&mut flow, &mut requests, TranslateAction::Toggle, "offline");
    assert!(drain(&rx).is_empty());
    assert_eq!(flow.asking(), None);
}

#[test]
fn translate_target_change_refetches_cards_and_the_open_card_once() {
    let (mut ctl, rx) = connected_with(translate_snapshot(true, vec![TranslatePair::IdEn]));
    let mut last = None;
    let mut cards = CardsModel::new();
    let (mut detail, _) = DetailModel::open("card-1".into(), 1, None);

    assert!(ctl.sync_translate_target(&mut last, &mut cards, Some(&mut detail)));
    assert_eq!(last, Some(QuoteLang::En));
    let sent = drain(&rx);
    assert_eq!(sent.len(), 2, "{sent:?}");
    assert!(matches!(
        &sent[1],
        ClientMsg::CardDetail { card_id, translate_to: Some(QuoteLang::En), .. } if card_id == "card-1"
    ));

    // Same target again: nothing is sent.
    assert!(!ctl.sync_translate_target(&mut last, &mut cards, Some(&mut detail)));
    assert!(drain(&rx).is_empty());

    // Turning translation off drops the target and refetches without it.
    ctl.model
        .apply(translate_snapshot(false, vec![TranslatePair::IdEn]));
    assert!(ctl.sync_translate_target(&mut last, &mut cards, None));
    assert_eq!(last, None);
    assert_eq!(drain(&rx).len(), 1);
}

#[test]
fn theme_pref_persists_and_ignores_os_changes_once_explicit() {
    let dir = tempfile::TempDir::new().unwrap();
    let path = dir.path().join("desk").join("theme");
    let log_path = dir.path().join("desk").join("rocky-desk.log");
    let mut log = LogOnce::new(log_path.clone());
    let mut pref = ThemePreference::Auto;
    let mut os = ThemeMode::Dark;
    let mut mode = theme_pref::resolve(pref, os);

    // Auto follows OS flips.
    apply_os_appearance(pref, &mut os, &mut mode, WindowAppearance::Light);
    assert_eq!((os, mode), (ThemeMode::Light, ThemeMode::Light));

    // ToggleTheme turns the active Light into an explicit Dark choice and saves it.
    let toggled = theme_pref::explicit(mode.toggle());
    apply_theme_pref(&mut pref, os, &mut mode, toggled, &path, &mut log);
    assert_eq!((pref, mode), (ThemePreference::Dark, ThemeMode::Dark));
    assert_eq!(theme_pref::load(&path), ThemePreference::Dark);

    // Explicit choice ignores further OS flips.
    apply_os_appearance(pref, &mut os, &mut mode, WindowAppearance::VibrantLight);
    assert_eq!((os, mode), (ThemeMode::Light, ThemeMode::Dark));
    apply_theme_pref(
        &mut pref,
        os,
        &mut mode,
        ThemePreference::Light,
        &path,
        &mut log,
    );
    apply_os_appearance(pref, &mut os, &mut mode, WindowAppearance::VibrantDark);
    assert_eq!((os, mode), (ThemeMode::Dark, ThemeMode::Light));

    // Selecting Auto in Settings resumes following the current OS appearance.
    apply_theme_pref(
        &mut pref,
        os,
        &mut mode,
        ThemePreference::Auto,
        &path,
        &mut log,
    );
    assert_eq!((pref, mode), (ThemePreference::Auto, ThemeMode::Dark));
    assert_eq!(theme_pref::load(&path), ThemePreference::Auto);
    assert!(!log_path.exists());
}

#[test]
fn theme_pref_keeps_in_memory_choice_and_logs_once_when_save_fails() {
    let dir = tempfile::TempDir::new().unwrap();
    let blocker = dir.path().join("file");
    std::fs::write(&blocker, "").unwrap();
    let unwritable = blocker.join("theme");
    let log_path = dir.path().join("rocky-desk.log");
    let mut log = LogOnce::new(log_path.clone());
    let mut pref = ThemePreference::Auto;
    let os = ThemeMode::Dark;
    let mut mode = ThemeMode::Dark;

    apply_theme_pref(
        &mut pref,
        os,
        &mut mode,
        ThemePreference::Light,
        &unwritable,
        &mut log,
    );
    assert_eq!((pref, mode), (ThemePreference::Light, ThemeMode::Light));

    // A second failed save still updates memory and does not duplicate the log line.
    apply_theme_pref(
        &mut pref,
        os,
        &mut mode,
        ThemePreference::Dark,
        &unwritable,
        &mut log,
    );
    assert_eq!((pref, mode), (ThemePreference::Dark, ThemeMode::Dark));

    let log_text = std::fs::read_to_string(&log_path).unwrap();
    let lines: Vec<&str> = log_text.lines().collect();
    assert_eq!(lines.len(), 1, "{log_text}");
    assert!(lines[0].starts_with("theme_save: "), "{log_text}");
}

static HEADLESS_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn build_test_desk_view(dir: &tempfile::TempDir, cx: &mut gpui::App) -> DeskView {
    let (ctl, _rx) = test_controller();
    let (click_tx, clicks) = mpsc::channel();
    DeskView {
        ctl,
        window: None,
        tray: None,
        log: LogOnce::new(dir.path().join("rocky-desk.log")),
        notices: OsNotices::new(dir.path()),
        click_tx,
        clicks,
        show_requested: false,
        notices_ready: false,
        notified: NotifiedStore::default(),
        notified_path: dir.path().join("notified.json"),
        requests: Requests::default(),
        onboarding: OnboardingModel::default(),
        setup: SetupSettings::default(),
        translate: TranslateFlow::default(),
        last_target: None,
        cards: Default::default(),
        attention: InboxModel::new(),
        knowledge: KnowledgeModel::default(),
        knowledge_search_focus: window::search_focus_handle(cx),
        knowledge_sidebar_scroll: Default::default(),
        knowledge_list_scroll: Default::default(),
        desk_config: DeskConfigModel::default(),
        settings_field_focus: SettingsFieldFocus::new(cx),
        pulse_cache: Default::default(),
        projects_cache: Default::default(),
        activity_cache: Default::default(),
        linger: Default::default(),
        syntax_notes: SyntaxNoteModel::new(),
        syntax_glossary: SyntaxGlossaryModel::new(),
        card_detail: None,
        live_detail: None,
        block_diff: None,
        search: SearchInput::default(),
        search_debounce: Debounce::default(),
        search_focus: window::search_focus_handle(cx),
        activity_scroll: Default::default(),
        sidebar_scroll: Default::default(),
        timeline_scroll: Default::default(),
        onboarding_scroll: Default::default(),
        last_onboarding_nav: None,
        last_timeline_nav: None,
        last_legend_hooks: None,
        workspace_state: Default::default(),
        flow_project: None,
        activity_filter: Default::default(),
        sidebar_open: true,
        compact_projects_open: false,
        earlier_open: false,
        harness_modal: Default::default(),
        last_clock_minute: 0,
        last_slow_tick_ms: 0,
        display_now_ms: 0,
        detail_revision: 0,
        syntax_revision: 0,
        last_render_width: 1120.0,
        last_render_height: 720.0,
        last_motion_live: true,
        last_maximized: false,
        last_caption_mode: if cfg!(windows) {
            CaptionMode::Windows
        } else {
            CaptionMode::Native
        },
        last_tiling: Tiling::default(),
        last_window_controls: WindowControls::default(),
        diff_list: default_diff_list_state(),
        diff_list_key: None,
        subviews: None,
        tooltip_overlay: None,
        last_overlay_blocking_tooltips: false,
        theme_pref: ThemePreference::Auto,
        os_theme: ThemeMode::Dark,
        theme_mode: ThemeMode::Dark,
        theme_path: dir.path().join("theme"),
        flow_hover: None,
        atlas: Default::default(),
        last_viewport_size: None,
        viewport_override: None,
        caption_override: None,
        legend_anchor_bounds: Default::default(),
        legend_closing_click: false,
        help_popover_open: false,
        help_shortcuts_open: false,
        help_closing_click: false,
        upgrade_banner_dismissed: false,
        atlas_copied_until: None,
        removed_copied_until: None,
        modal_focus: cx.focus_handle().tab_stop(false),
        root_focus: cx.focus_handle().tab_index(-1).tab_stop(false),
        keyboard_nav: false,
        window_visible: true,
        removed_quit_at: None,
        home_dir: None,
        menu_stale: false,
        #[cfg(not(windows))]
        user_shown: false,
    }
}

fn with_test_desk_view(f: impl FnOnce(&mut DeskView) + 'static) {
    let _guard = HEADLESS_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let done = std::rc::Rc::new(std::cell::Cell::new(false));
    let done_inner = std::rc::Rc::clone(&done);
    let quit_ran = std::rc::Rc::new(std::cell::Cell::new(false));
    let quit_flag = std::rc::Rc::clone(&quit_ran);
    let quit_check = std::rc::Rc::clone(&quit_ran);
    let mut f = Some(f);
    gpui::Application::headless().run(move |cx| {
        let dir = tempfile::TempDir::new().unwrap();
        let mut desk = build_test_desk_view(&dir, cx);
        if let Some(f) = f.take() {
            f(&mut desk);
        }
        done_inner.set(true);
        // Schedule quit on the foreground executor so it runs from inside the active
        // event loop; on Linux, GPUI runs this startup callback before entering calloop,
        // which resets its stop flag on entry.
        cx.spawn(async move |cx| {
            let _ = cx.update(|cx| {
                quit_flag.set(true);
                cx.quit();
            });
        })
        .detach();
        assert!(
            !quit_check.get(),
            "quit task must execute from the running event loop, not synchronously at startup"
        );
    });
    assert!(done.get(), "headless GPUI app did not run callback");
    assert!(
        quit_ran.get(),
        "headless GPUI app did not quit from the running event loop"
    );
}

fn with_test_desk_window(
    f: impl FnOnce(&mut DeskView, &mut gpui::Window, &mut gpui::Context<DeskView>) + 'static,
) {
    use gpui::AppContext;

    let _guard = HEADLESS_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let done = std::rc::Rc::new(std::cell::Cell::new(false));
    let done_inner = std::rc::Rc::clone(&done);
    let quit_ran = std::rc::Rc::new(std::cell::Cell::new(false));
    let quit_flag = std::rc::Rc::clone(&quit_ran);
    let quit_check = std::rc::Rc::clone(&quit_ran);
    let mut f = Some(f);
    gpui::Application::headless()
        .with_assets(crate::assets::DeskAssets)
        .run(move |cx| {
            let dir = tempfile::TempDir::new().unwrap();
            let options = gpui::WindowOptions {
                show: false,
                focus: false,
                ..Default::default()
            };
            let handle = cx
                .open_window(options, |_window, cx| {
                    cx.new(|cx| build_test_desk_view(&dir, cx))
                })
                .unwrap();
            if let Some(f) = f.take() {
                handle
                    .update(cx, |desk, window, cx| f(desk, window, cx))
                    .unwrap();
            }
            done_inner.set(true);
            cx.spawn(async move |cx| {
                let _ = cx.update(|cx| {
                    quit_flag.set(true);
                    cx.quit();
                });
            })
            .detach();
            assert!(
                !quit_check.get(),
                "quit task must execute from the running event loop, not synchronously at startup"
            );
        });
    assert!(done.get(), "headless GPUI window did not run callback");
    assert!(
        quit_ran.get(),
        "headless GPUI window did not quit from the running event loop"
    );
}

#[test]
fn search_focus_handle_is_a_tab_stop() {
    with_test_desk_view(|desk| {
        assert!(desk.search_focus.tab_stop);
        assert_eq!(desk.search_focus.tab_index, 0);
    });
}

#[test]
fn focus_search_scrolls_feed_only_when_controls_live_in_feed() {
    use cards_wiring::FocusSearchEffect;

    with_test_desk_view(|desk| {
        let saved = gpui::point(gpui::px(0.0), gpui::px(-180.0));

        // Wide window (controls pinned in subbar): preserve feed scroll offset.
        desk.activity_scroll.set_offset(saved);
        let mut closed = false;
        let mut focused = false;
        desk.handle_focus_search(1120.0, |_, effect| match effect {
            FocusSearchEffect::CloseOverlay => closed = true,
            FocusSearchEffect::FocusInput => focused = true,
        });
        assert!(!closed);
        assert!(focused);
        assert_eq!(desk.activity_scroll.offset(), saved);

        // Narrow window (480 px, controls inside feed): scroll feed to top so search is visible.
        desk.activity_scroll.set_offset(saved);
        closed = false;
        focused = false;
        desk.handle_focus_search(480.0, |_, effect| match effect {
            FocusSearchEffect::CloseOverlay => closed = true,
            FocusSearchEffect::FocusInput => focused = true,
        });
        assert!(!closed);
        assert!(focused);
        assert_eq!(desk.activity_scroll.offset(), Default::default());

        // 1020 px with side inspector open (canvas < 760, controls inside feed): keep side inspector, scroll to top.
        desk.ctl.view = View::CardDetail;
        desk.workspace_state.set_inspector_open(true);
        desk.activity_scroll.set_offset(saved);
        closed = false;
        focused = false;
        desk.handle_focus_search(1020.0, |_, effect| match effect {
            FocusSearchEffect::CloseOverlay => closed = true,
            FocusSearchEffect::FocusInput => focused = true,
        });
        assert!(!closed);
        assert!(focused);
        assert_eq!(desk.activity_scroll.offset(), Default::default());

        // Overlay inspector at 800 px with sidebar open (controls inside feed): close overlay and scroll to top.
        desk.ctl.view = View::CardDetail;
        desk.workspace_state.set_inspector_open(true);
        desk.activity_scroll.set_offset(saved);
        closed = false;
        focused = false;
        desk.handle_focus_search(800.0, |this, effect| match effect {
            FocusSearchEffect::CloseOverlay => {
                closed = true;
                this.workspace_state.set_inspector_open(false);
                this.ctl.view = View::Agents;
            }
            FocusSearchEffect::FocusInput => focused = true,
        });
        assert!(closed);
        assert!(focused);
        assert_eq!(desk.activity_scroll.offset(), Default::default());

        // Overlay inspector at 1019 px with sidebar closed (canvas 953 >= 760, controls in subbar):
        // close overlay and preserve feed scroll offset.
        desk.sidebar_open = false;
        desk.ctl.view = View::CardDetail;
        desk.workspace_state.set_inspector_open(true);
        desk.activity_scroll.set_offset(saved);
        closed = false;
        focused = false;
        desk.handle_focus_search(1019.0, |this, effect| match effect {
            FocusSearchEffect::CloseOverlay => {
                closed = true;
                this.workspace_state.set_inspector_open(false);
                this.ctl.view = View::Agents;
            }
            FocusSearchEffect::FocusInput => focused = true,
        });
        assert!(closed);
        assert!(focused);
        assert_eq!(desk.activity_scroll.offset(), saved);
    });
}

#[test]
fn tab_navigation_to_search_scrolls_feed_only_when_controls_live_in_feed() {
    use render::TabStep;

    with_test_desk_view(|desk| {
        let saved = gpui::point(gpui::px(0.0), gpui::px(-180.0));

        // Narrow window (480 px, controls inside feed): Tab/Shift+Tab onto search scrolls to top.
        desk.activity_scroll.set_offset(saved);
        desk.handle_tab_navigation(480.0, false, |_, step| {
            assert_eq!(step, TabStep::Workspace);
            true
        });
        assert_eq!(desk.activity_scroll.offset(), Default::default());

        // Narrow window (480 px): Tab onto a non-search control keeps the feed offset.
        desk.activity_scroll.set_offset(saved);
        desk.handle_tab_navigation(480.0, false, |_, step| {
            assert_eq!(step, TabStep::Workspace);
            false
        });
        assert_eq!(desk.activity_scroll.offset(), saved);

        // 1020 px with side inspector open (controls inside feed): Tab onto search scrolls to top.
        desk.ctl.view = View::CardDetail;
        desk.workspace_state.set_inspector_open(true);
        desk.activity_scroll.set_offset(saved);
        desk.handle_tab_navigation(1020.0, false, |_, step| {
            assert_eq!(step, TabStep::Workspace);
            true
        });
        assert_eq!(desk.activity_scroll.offset(), Default::default());

        // Wide window (1120 px, inspector closed, controls in subbar): Tab onto search preserves offset.
        desk.ctl.view = View::Agents;
        desk.workspace_state.set_inspector_open(false);
        desk.activity_scroll.set_offset(saved);
        desk.handle_tab_navigation(1120.0, false, |_, step| {
            assert_eq!(step, TabStep::Workspace);
            true
        });
        assert_eq!(desk.activity_scroll.offset(), saved);

        // Modal open: Tab stays inside modal and leaves feed offset untouched.
        desk.activity_scroll.set_offset(saved);
        let mut stepped_modal = false;
        desk.handle_tab_navigation(480.0, true, |_, step| {
            assert_eq!(step, TabStep::Modal);
            stepped_modal = true;
            false
        });
        assert!(stepped_modal);
        assert_eq!(desk.activity_scroll.offset(), saved);
    });
}

// GPUI 0.2.2's Linux headless backend rejects `open_window` (no windows); Windows CI covers this test.
#[test]
#[cfg_attr(
    target_os = "linux",
    ignore = "GPUI 0.2.2 Linux headless backend has no windows; covered by Windows CI"
)]
fn overlay_keeps_close_and_back_behavior_while_side_uses_evidence_card() {
    use crate::cards_model::{ActivityId, InspectorPlacement};

    with_test_desk_window(|desk, window, cx| {
        // Open a card and then open its block diff through DeskView's real handlers.
        desk.on_card_action(CardAction::OpenDetail("c1".into()), window, cx);
        desk.on_card_action(CardAction::OpenDiff(1), window, cx);
        assert_eq!(desk.ctl.view, View::BlockDiff);
        assert_eq!(
            desk.selected_activity(0),
            Some(ActivityId::Card("c1".into()))
        );
        assert!(desk.block_diff.is_some());
        assert_eq!(
            desk.workspace_state
                .inspector_placement(1019.0, desk.ctl.view),
            Some(InspectorPlacement::Overlay)
        );
        assert_eq!(
            desk.workspace_state
                .inspector_placement(1020.0, desk.ctl.view),
            Some(InspectorPlacement::Overlay)
        );

        // First close_modal from BlockDiff steps back to CardDetail, preserving selection.
        desk.close_modal(window, cx);
        assert_eq!(desk.ctl.view, View::CardDetail);
        assert_eq!(
            desk.selected_activity(0),
            Some(ActivityId::Card("c1".into()))
        );
        assert!(desk.block_diff.is_none());
        assert_eq!(
            desk.workspace_state
                .inspector_placement(1019.0, desk.ctl.view),
            Some(InspectorPlacement::Overlay)
        );
        assert_eq!(
            desk.workspace_state
                .inspector_placement(1020.0, desk.ctl.view),
            Some(InspectorPlacement::Side)
        );

        // Second close_modal from CardDetail closes the overlay/side placement while keeping selection.
        desk.close_modal(window, cx);
        assert_eq!(desk.ctl.view, View::CardDetail);
        assert_eq!(
            desk.selected_activity(0),
            Some(ActivityId::Card("c1".into()))
        );
        assert!(desk.card_detail.is_some());
        assert_eq!(
            desk.workspace_state
                .inspector_placement(1019.0, desk.ctl.view),
            None
        );
        assert_eq!(
            desk.workspace_state
                .inspector_placement(1020.0, desk.ctl.view),
            None
        );
    });
}

#[test]
fn open_onboarding_resets_scroll_offset_after_reopen() {
    use crate::ui::onboarding::OnboardingAction;
    use gpui::AppContext;

    let _guard = HEADLESS_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let done = std::rc::Rc::new(std::cell::Cell::new(false));
    let done_inner = std::rc::Rc::clone(&done);
    gpui::Application::headless().run(move |cx| {
        let dir = tempfile::TempDir::new().unwrap();
        let entity = cx.new(|cx| build_test_desk_view(&dir, cx));
        entity.update(cx, |desk, cx| {
            desk.open_onboarding_fresh(cx);
            assert_eq!(desk.ctl.view, View::Onboarding);

            // Scroll the editorial panel down, then dismiss via Later.
            let scrolled = gpui::point(gpui::px(0.0), gpui::px(-180.0));
            desk.onboarding_scroll.set_offset(scrolled);
            assert_eq!(desk.onboarding_scroll.offset(), scrolled);
            desk.on_onboarding_action(OnboardingAction::Later, cx);
            assert_eq!(desk.ctl.view, View::Agents);

            // Reopening onboarding from Settings resets the editorial scroll offset to zero.
            desk.open_onboarding_fresh(cx);
            assert_eq!(desk.ctl.view, View::Onboarding);
            assert_eq!(desk.onboarding_scroll.offset(), Default::default());
        });
        done_inner.set(true);
        cx.spawn(async move |cx| {
            let _ = cx.update(|cx| cx.quit());
        })
        .detach();
    });
    assert!(done.get());
}

// GPUI 0.2.2's Linux headless backend rejects `open_window` (no windows); Windows CI covers this test.
#[test]
#[cfg_attr(
    target_os = "linux",
    ignore = "GPUI 0.2.2 Linux headless backend has no windows; covered by Windows CI"
)]
fn onboarding_rendered_buttons_dispatch_distinct_outcomes_on_click() {
    use crate::onboarding_view::{OnboardingStep, PlanFailure, Stage, TourTab};
    use crate::requests::{Outcome, RequestKind};
    use gpui::{
        AnyWindowHandle, AppContext, Bounds, ClickEvent, Modifiers, MouseButton, MouseClickEvent,
        MouseDownEvent, MouseUpEvent, WindowBounds, WindowOptions, px, size,
    };
    use rocky_proto::pipe::{
        ClientMsg, CmdName, ConsentState, LegacyHook, SetupAction, SetupTarget, TargetState,
    };
    use rocky_proto::settings::CURRENT_ONBOARDING_VERSION;
    use std::sync::mpsc;

    fn run_fresh_click(
        setup: impl FnOnce(&mut DeskView) + 'static,
        control_key: &'static str,
        verify: impl FnOnce(&DeskView, Vec<ClientMsg>) + 'static,
    ) {
        let _guard = HEADLESS_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let done = std::rc::Rc::new(std::cell::Cell::new(false));
        let done_inner = std::rc::Rc::clone(&done);
        let mut setup = Some(setup);
        let mut verify = Some(verify);
        gpui::Application::headless()
            .with_assets(crate::assets::DeskAssets)
            .run(move |cx| {
                let dir = tempfile::TempDir::new().unwrap();
                let (tx, rx) = mpsc::channel::<ClientMsg>();
                let options = WindowOptions {
                    show: false,
                    focus: false,
                    window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                        None,
                        size(px(1120.), px(720.)),
                        cx,
                    ))),
                    ..Default::default()
                };
                let handle = cx
                    .open_window(options, |_window, cx| {
                        cx.new(|cx| {
                            let mut desk = build_test_desk_view(&dir, cx);
                            desk.ctl.outbox = Some(tx);
                            desk.ctl.view = View::Onboarding;
                            if let Some(setup) = setup.take() {
                                setup(&mut desk);
                            }
                            desk
                        })
                    })
                    .unwrap();
                let any_window: AnyWindowHandle = handle.into();
                any_window
                    .update(cx, |_, window, cx| {
                        window.draw(cx).clear();
                    })
                    .unwrap();
                let (button_bounds, click_handler) = handle
                    .read_with(cx, |desk, _| {
                        let nav = desk
                            .last_onboarding_nav
                            .as_ref()
                            .expect("onboarding view should record navigation bounds");
                        let bounds = nav
                            .bounds_of(control_key)
                            .unwrap_or_else(|| panic!("missing rendered bounds for {control_key}"));
                        let handler = nav.click_handler_of(control_key).unwrap_or_else(|| {
                            panic!("missing rendered click handler for {control_key}")
                        });
                        (bounds, handler)
                    })
                    .unwrap();
                assert!(
                    f32::from(button_bounds.size.height) >= 24.0,
                    "rendered hit height too small for {control_key}: {button_bounds:?}"
                );
                let pos = button_bounds.center();
                let click = ClickEvent::Mouse(MouseClickEvent {
                    down: MouseDownEvent {
                        button: MouseButton::Left,
                        position: pos,
                        modifiers: Modifiers::default(),
                        click_count: 1,
                        first_mouse: false,
                    },
                    up: MouseUpEvent {
                        button: MouseButton::Left,
                        position: pos,
                        modifiers: Modifiers::default(),
                        click_count: 1,
                    },
                });
                any_window
                    .update(cx, |_, window, cx| {
                        click_handler(&click, window, cx);
                    })
                    .unwrap();
                let sent: Vec<ClientMsg> = rx.try_iter().collect();
                handle
                    .read_with(cx, |desk, _| {
                        if let Some(verify) = verify.take() {
                            verify(desk, sent);
                        }
                    })
                    .unwrap();
                done_inner.set(true);
                cx.spawn(async move |cx| {
                    let _ = cx.update(|cx| cx.quit());
                })
                .detach();
            });
        assert!(
            done.get(),
            "headless GPUI click scenario for {control_key} did not finish"
        );
    }

    let sample_target = |state| SetupTarget {
        harness: "claude-code".into(),
        kind: "hooks".into(),
        path: "/home/user/.claude/settings.json".into(),
        state,
        detail: None,
    };

    // 1. Fresh state: clicking autostart toggles autostart without answering or sending Approve/Later.
    run_fresh_click(
        move |desk| {
            desk.onboarding.open_fresh(View::Agents);
            desk.onboarding
                .on_plan(&[sample_target(TargetState::Missing)], &[], true, None, &[]);
            assert!(desk.onboarding.autostart);
        },
        "onboarding-focus:onboarding-autostart",
        |desk, sent| {
            assert!(!desk.onboarding.autostart);
            assert_eq!(desk.onboarding.stage, Stage::Ready);
            assert_eq!(desk.ctl.view, View::Onboarding);
            assert!(!desk.onboarding.answered());
            assert!(sent.is_empty());
        },
    );

    // 2. Fresh state: clicking Install & Verify starts applying and sends ConsentApprove.
    run_fresh_click(
        move |desk| {
            desk.onboarding.open_fresh(View::Agents);
            desk.onboarding.autostart = false;
            desk.onboarding
                .on_plan(&[sample_target(TargetState::Missing)], &[], true, None, &[]);
        },
        "onboarding-focus:onboarding-install-verify",
        |desk, sent| {
            assert_eq!(desk.onboarding.stage, Stage::Applying);
            assert_eq!(desk.ctl.view, View::Onboarding);
            assert!(!desk.onboarding.answered());
            assert!(sent.iter().any(|m| matches!(
                m,
                ClientMsg::Setup {
                    action: SetupAction::ConsentApprove,
                    ..
                }
            )));
            assert!(!sent.iter().any(|m| matches!(
                m,
                ClientMsg::Setup {
                    action: SetupAction::ConsentLater,
                    ..
                }
            )));
        },
    );

    // 3. Fresh state: clicking Later dismisses onboarding without approving.
    run_fresh_click(
        move |desk| {
            desk.onboarding.open_fresh(View::Agents);
            desk.onboarding
                .on_plan(&[sample_target(TargetState::Missing)], &[], true, None, &[]);
        },
        "onboarding-focus:onboarding-later",
        |desk, sent| {
            assert_eq!(desk.ctl.view, View::Agents);
            assert_eq!(desk.onboarding.stage, Stage::Ready);
            assert_eq!(desk.onboarding.consent(), ConsentState::None);
            assert!(sent.iter().any(|m| matches!(
                m,
                ClientMsg::Setup {
                    action: SetupAction::ConsentLater,
                    ..
                }
            )));
            assert!(!sent.iter().any(|m| matches!(
                m,
                ClientMsg::Setup {
                    action: SetupAction::ConsentApprove,
                    ..
                }
            )));
        },
    );

    // 4. Fresh Verify step: clicking Go to Workspace persists onboarding_version and closes.
    run_fresh_click(
        move |desk| {
            desk.onboarding.open_fresh(View::Agents);
            desk.onboarding.autostart = false;
            desk.onboarding
                .on_plan(&[sample_target(TargetState::Missing)], &[], true, None, &[]);
            desk.onboarding.begin_agree(&mut || Ok(()));
            desk.onboarding.route(
                RequestKind::Approve,
                Outcome::Done {
                    ok: true,
                    error: None,
                    cleanup_errors: 0,
                    notes: Vec::new(),
                },
                "late",
            );
            desk.onboarding
                .on_plan(&[sample_target(TargetState::Ok)], &[], true, None, &[]);
            assert_eq!(desk.onboarding.step, OnboardingStep::Verify);
        },
        "onboarding-focus:onboarding-go-workspace",
        |desk, sent| {
            assert_eq!(desk.ctl.view, View::Agents);
            assert!(sent.iter().any(|m| matches!(
                m,
                ClientMsg::Set { name, value, .. }
                    if name == "onboarding_version" && *value == serde_json::json!(CURRENT_ONBOARDING_VERSION)
            )));
        },
    );

    // 5. Fresh TimedOut plan failure: clicking Retry clears TimedOut and requests Plan.
    run_fresh_click(
        move |desk| {
            desk.onboarding.open_fresh(View::Agents);
            desk.onboarding
                .route(RequestKind::Plan, Outcome::Expired, "late");
            assert_eq!(desk.onboarding.plan_failure, Some(PlanFailure::TimedOut));
        },
        "onboarding-focus:onboarding-retry-plan",
        |desk, sent| {
            assert_eq!(desk.onboarding.plan_failure, None);
            assert_eq!(desk.onboarding.stage, Stage::Loading);
            assert_eq!(desk.ctl.view, View::Onboarding);
            assert!(sent.iter().any(|m| matches!(
                m,
                ClientMsg::Setup {
                    action: SetupAction::Plan,
                    ..
                }
            )));
            assert!(!sent.iter().any(|m| matches!(
                m,
                ClientMsg::Cmd {
                    name: CmdName::Stop,
                    ..
                }
            )));
        },
    );

    // 6. Upgrade mode: clicking Update & Verify sends SetupAction::Apply (not ConsentApprove).
    run_fresh_click(
        move |desk| {
            desk.onboarding.open_upgrade(0, View::Agents);
            desk.onboarding.on_plan(
                &[sample_target(TargetState::Stale)],
                &[],
                true,
                None,
                &[LegacyHook {
                    kind: "claude_code_agent_event".into(),
                    path: "C:/Users/me/.claude/settings.json".into(),
                }],
            );
        },
        "onboarding-focus:onboarding-update-verify",
        |desk, sent| {
            assert_eq!(desk.onboarding.stage, Stage::Applying);
            assert_eq!(desk.ctl.view, View::Onboarding);
            assert!(sent.iter().any(|m| matches!(
                m,
                ClientMsg::Setup {
                    action: SetupAction::Apply,
                    ..
                }
            )));
        },
    );

    // 7. Tour tab clicks freely switch tabs without linear locking.
    run_fresh_click(
        move |desk| {
            desk.onboarding
                .open_reopen(OnboardingStep::Tour, 1, View::Agents);
            desk.onboarding.on_plan(&[], &[], true, None, &[]);
        },
        "onboarding-focus:tour-tab-syntax",
        |desk, sent| {
            assert_eq!(desk.onboarding.tour_tab, TourTab::LiveSyntaxNotes);
            assert_eq!(desk.ctl.view, View::Onboarding);
            assert!(sent.is_empty());
        },
    );
}

#[test]
#[cfg_attr(
    target_os = "linux",
    ignore = "GPUI 0.2.2 Linux headless backend has no windows; covered by Windows CI"
)]
fn onboarding_version_mismatch_and_native_chrome_render_cleanly() {
    use crate::i18n::{SetupMsg, UiLang};
    use crate::onboarding_view::{CheckStatus, OnboardingStep, PlanFailure};
    use crate::ui::onboarding::OnboardingAction;
    use crate::ui::theme::ThemeMode;
    use gpui::{AnyWindowHandle, AppContext, Bounds, WindowBounds, WindowOptions, px, size};
    use rocky_proto::pipe::PROTOCOL_VERSION;

    let _guard = HEADLESS_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let done = std::rc::Rc::new(std::cell::Cell::new(false));
    let done_inner = std::rc::Rc::clone(&done);
    gpui::Application::headless()
        .with_assets(crate::assets::DeskAssets)
        .run(move |cx| {
            let dir = tempfile::TempDir::new().unwrap();
            let options = WindowOptions {
                show: false,
                focus: false,
                window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                    None,
                    size(px(1120.), px(720.)),
                    cx,
                ))),
                ..Default::default()
            };
            let handle = cx
                .open_window(options, |_window, cx| {
                    cx.new(|cx| {
                        let mut desk = build_test_desk_view(&dir, cx);
                        // Simulate native OS title bar (macOS / Linux Decorations::Server): Onboarding must omit the outer strip.
                        desk.caption_override = Some((CaptionMode::Native, Decorations::Server));
                        desk.ctl.view = View::Onboarding;
                        desk.ctl.model.set_conn(Conn::VersionMismatch);
                        desk.onboarding
                            .open_reopen(OnboardingStep::Verify, 1, View::Agents);
                        desk.onboarding.plan_not_sent(false);
                        desk
                    })
                })
                .unwrap();

            let any_window: AnyWindowHandle = handle.into();
            // Draw in both EN and ID and at split (1120 px) & narrow (640 px) widths under native chrome.
            for (lang, width) in [(UiLang::En, 1120.0), (UiLang::Id, 640.0)] {
                handle
                    .update(cx, |desk, _window, cx| {
                        desk.ctl.ui_lang = lang;
                        desk.viewport_override = Some((width, 720.0));
                        assert_eq!(
                            desk.onboarding.plan_failure,
                            Some(PlanFailure::NotConnected)
                        );
                        let rows = desk.onboarding_checklist();
                        assert_eq!(rows[0].status, CheckStatus::Failed);
                        assert_eq!(
                            rows[0].detail,
                            SetupMsg::OnboardingDaemonVersionMismatch {
                                expected: PROTOCOL_VERSION,
                            }
                        );
                        cx.notify();
                    })
                    .unwrap();
                any_window
                    .update(cx, |_, window, cx| {
                        window.draw(cx).clear();
                    })
                    .unwrap();
            }

            // Under native chrome (`custom_caption == false`), Onboarding never renders the outer TitleBarView.
            let title_bar = handle
                .read_with(cx, |desk, _| {
                    desk.subviews
                        .as_ref()
                        .expect("subviews created")
                        .title_bar
                        .clone()
                })
                .unwrap();
            assert_eq!(
                title_bar.read(cx).renders,
                0,
                "native-titlebar Onboarding must not render the redundant outer title bar"
            );

            // ToggleTheme action remains wired and updates theme_mode.
            handle
                .update(cx, |desk, _window, cx| {
                    let initial_mode = desk.theme_mode;
                    desk.on_onboarding_action(OnboardingAction::ToggleTheme, cx);
                    assert_eq!(desk.theme_mode, initial_mode.toggle());
                    assert_ne!(desk.theme_mode, ThemeMode::Dark);
                    // Switching to custom caption (Windows) renders the outer title bar on Onboarding.
                    desk.caption_override = Some((CaptionMode::Windows, Decorations::Server));
                    cx.notify();
                })
                .unwrap();
            any_window
                .update(cx, |_, window, cx| {
                    window.draw(cx).clear();
                })
                .unwrap();
            assert_eq!(
                title_bar.read(cx).renders,
                1,
                "custom-caption Onboarding (Windows) must still render the outer title bar"
            );

            done_inner.set(true);
            cx.spawn(async move |cx| {
                let _ = cx.update(|cx| cx.quit());
            })
            .detach();
        });
    assert!(done.get());
}

#[test]
fn upgrade_later_persists_dismissed_version_and_shows_dismissible_activity_banner() {
    use crate::ui::onboarding::OnboardingAction;
    use gpui::AppContext;
    use rocky_proto::pipe::{ConsentState, SetupHealth};
    use rocky_proto::settings::CURRENT_ONBOARDING_VERSION;

    let _guard = HEADLESS_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let done = std::rc::Rc::new(std::cell::Cell::new(false));
    let done_inner = std::rc::Rc::clone(&done);
    gpui::Application::headless().run(move |cx| {
        let dir = tempfile::TempDir::new().unwrap();
        let (tx, rx) = mpsc::channel::<ClientMsg>();
        let entity = cx.new(|cx| {
            let mut desk = build_test_desk_view(&dir, cx);
            desk.ctl.outbox = Some(tx);
            desk.ctl.model.set_conn(Conn::Connected);
            let health = Health {
                setup: SetupHealth {
                    consent_state: ConsentState::Approved,
                    cli_found: true,
                    propose_rule_enabled: true,
                    ..SetupHealth::default()
                },
                ..Health::default()
            };
            desk.ctl.model.apply(ServerMsg::Snapshot {
                agents: Vec::new(),
                aggregate: Status::Idle,
                health,
                settings: Settings::default(),
                repo_pending: Vec::new(),
                translate: TranslateStatus::default(),
                syntax: Default::default(),
                inbox: Default::default(),
                knowledge_revision: 0,
            });
            desk
        });
        entity.update(cx, |desk, cx| {
            desk.open_onboarding_upgrade(cx);
            assert_eq!(desk.ctl.view, View::Onboarding);
            desk.onboarding.on_plan(&[], &[], true, None, &[]);
            desk.on_onboarding_action(OnboardingAction::Later, cx);
            assert_eq!(desk.ctl.view, View::Agents);

            let sent: Vec<ClientMsg> = rx.try_iter().collect();
            assert!(sent.iter().any(|m| matches!(
                m,
                ClientMsg::Set { name, value, .. }
                    if name == "onboarding_dismissed_version"
                        && *value == serde_json::json!(CURRENT_ONBOARDING_VERSION)
            )));

            // Apply the Settings broadcast back and verify Activity upgrade banner appears.
            desk.ctl.model.apply(ServerMsg::Settings {
                settings: Settings {
                    onboarding_version: 0,
                    onboarding_dismissed_version: CURRENT_ONBOARDING_VERSION,
                    ..Settings::default()
                },
            });
            assert!(desk.has_activity_banners());
            assert!(desk.upgrade_banner_visible());

            // Session dismissal hides the banner cleanly.
            desk.upgrade_banner_dismissed = true;
            assert!(!desk.upgrade_banner_visible());
        });
        done_inner.set(true);
        cx.spawn(async move |cx| {
            let _ = cx.update(|cx| cx.quit());
        })
        .detach();
    });
    assert!(done.get());
}

#[test]
fn settings_propose_rule_action_respects_env_override_and_sends_setup_action() {
    use crate::ui::setup_settings::SettingsAction;
    use gpui::AppContext;
    use rocky_proto::pipe::{ConsentState, SetupAction, SetupHealth};

    let _guard = HEADLESS_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let done = std::rc::Rc::new(std::cell::Cell::new(false));
    let done_inner = std::rc::Rc::clone(&done);
    gpui::Application::headless().run(move |cx| {
        let dir = tempfile::TempDir::new().unwrap();
        let (tx, rx) = mpsc::channel::<ClientMsg>();
        let entity = cx.new(|cx| {
            let mut desk = build_test_desk_view(&dir, cx);
            desk.ctl.outbox = Some(tx);
            desk.ctl.model.set_conn(Conn::Connected);
            let health = Health {
                setup: SetupHealth {
                    consent_state: ConsentState::Approved,
                    propose_rule_enabled: false,
                    propose_rule_env_override: Some(false),
                    ..SetupHealth::default()
                },
                ..Health::default()
            };
            desk.ctl.model.apply(ServerMsg::Health { health });
            desk
        });
        entity.update(cx, |desk, cx| {
            // Locked by env override -> clicking does NOT send SetupAction::ProposeRule.
            desk.handle_setup_action(SettingsAction::ProposeRule { enabled: true }, cx);
            assert!(rx.try_iter().next().is_none());

            // Unlocked -> sends SetupAction::ProposeRule { enabled: false }.
            let health = Health {
                setup: SetupHealth {
                    consent_state: ConsentState::Approved,
                    propose_rule_enabled: true,
                    propose_rule_env_override: None,
                    ..SetupHealth::default()
                },
                ..Health::default()
            };
            desk.ctl.model.apply(ServerMsg::Health { health });
            desk.handle_setup_action(SettingsAction::ProposeRule { enabled: false }, cx);
            let sent: Vec<ClientMsg> = rx.try_iter().collect();
            assert!(sent.iter().any(|m| matches!(
                m,
                ClientMsg::Setup {
                    action: SetupAction::ProposeRule { enabled: false },
                    ..
                }
            )));

            // Setup Check & Guide opens Reopen mode non-destructively.
            desk.ctl.view = View::Settings;
            desk.handle_setup_action(SettingsAction::OpenSetupGuide, cx);
            assert_eq!(desk.ctl.view, View::Onboarding);
            assert_eq!(
                desk.onboarding.mode,
                crate::onboarding_view::OnboardingMode::Reopen
            );
            desk.close_reopen_onboarding(cx);
            assert_eq!(desk.ctl.view, View::Settings);
        });
        done_inner.set(true);
        cx.spawn(async move |cx| {
            let _ = cx.update(|cx| cx.quit());
        })
        .detach();
    });
    assert!(done.get());
}

#[test]
#[cfg_attr(
    target_os = "linux",
    ignore = "GPUI 0.2.2 Linux headless backend has no windows; covered by Windows CI"
)]
fn help_popover_and_reopen_onboarding_dismiss_cleanly_on_escape() {
    use super::render::WorkspaceNav;
    use crate::onboarding_view::{OnboardingMode, OnboardingStep};
    use crate::ui::rail::HelpPopoverAction;
    use gpui::{
        AnyWindowHandle, AppContext, Application, Bounds, KeyDownEvent, Keystroke, WindowBounds,
        WindowOptions, px, size,
    };

    let _guard = HEADLESS_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let done = std::rc::Rc::new(std::cell::Cell::new(false));
    let done_inner = std::rc::Rc::clone(&done);
    Application::headless()
        .with_assets(crate::assets::DeskAssets)
        .run(move |cx| {
            let dir = tempfile::TempDir::new().unwrap();
            let (tx, rx) = mpsc::channel::<ClientMsg>();
            let handle = cx
                .open_window(
                    WindowOptions {
                        show: false,
                        focus: false,
                        window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                            None,
                            size(px(1120.0), px(720.0)),
                            cx,
                        ))),
                        ..Default::default()
                    },
                    |_window, cx| {
                        cx.new(|cx| {
                            let mut desk = build_test_desk_view(&dir, cx);
                            desk.ctl.outbox = Some(tx);
                            desk.viewport_override = Some((1120.0, 720.0));
                            desk
                        })
                    },
                )
                .unwrap();

            let any_window: AnyWindowHandle = handle.into();
            let draw = |cx: &mut gpui::App| {
                any_window
                    .update(cx, |_, window, cx| {
                        window.draw(cx).clear();
                    })
                    .unwrap();
            };
            let send_esc = |cx: &mut gpui::App| {
                let ev = KeyDownEvent {
                    keystroke: Keystroke::parse("escape").unwrap(),
                    is_held: false,
                };
                handle
                    .update(cx, |desk, window, cx| {
                        let nav = WorkspaceNav::default();
                        desk.on_root_key_at_width(&ev, &nav, 1120.0, window, cx);
                    })
                    .unwrap();
                draw(cx);
            };

            draw(cx);
            // Open Help popover -> toggle shortcuts -> Esc closes Help popover.
            handle
                .update(cx, |desk, window, cx| {
                    desk.on_workspace_action(
                        WorkspaceAction::HelpClick { is_mouse: false },
                        window,
                        cx,
                    );
                    assert!(desk.help_popover_open);
                    desk.on_help_action(HelpPopoverAction::ToggleShortcuts, window, cx);
                    assert!(desk.help_shortcuts_open);
                })
                .unwrap();
            draw(cx);
            send_esc(cx);
            handle
                .read_with(cx, |desk, _| {
                    assert!(!desk.help_popover_open);
                    assert!(!desk.help_shortcuts_open);
                })
                .unwrap();

            // Open What's New from Help popover -> Reopen mode -> Esc closes without Set(onboarding_version).
            handle
                .update(cx, |desk, window, cx| {
                    desk.on_help_action(HelpPopoverAction::OpenWhatsNew, window, cx);
                    assert_eq!(desk.ctl.view, View::Onboarding);
                    assert_eq!(desk.onboarding.mode, OnboardingMode::Reopen);
                    assert_eq!(desk.onboarding.step, OnboardingStep::WhatsNew);
                })
                .unwrap();
            draw(cx);
            send_esc(cx);
            handle
                .read_with(cx, |desk, _| {
                    assert_eq!(desk.ctl.view, View::Agents);
                })
                .unwrap();
            let sent: Vec<ClientMsg> = rx.try_iter().collect();
            assert!(
                !sent.iter().any(|m| matches!(m, ClientMsg::Set { .. })),
                "Reopen mode must never mutate settings: {sent:?}"
            );

            done_inner.set(true);
            cx.spawn(async move |cx| {
                let _ = cx.update(|cx| cx.quit());
            })
            .detach();
        });
    assert!(done.get());
}

// GPUI 0.2.2's Linux headless backend rejects `open_window` (no windows); Windows CI covers this test.
#[test]
#[cfg_attr(
    target_os = "linux",
    ignore = "GPUI 0.2.2 Linux headless backend has no windows; covered by Windows CI"
)]
fn timeline_preserves_session_selection_and_both_panels_across_repositories() {
    use crate::atlas_model::ProjectId;
    use crate::flow_model::{self, is_shared_hotspot, workspace_projects};
    use crate::ui::sidebar::{session_focus_id, timeline_project_for_scope};
    use rocky_proto::cards::{
        Block, BlockVia, Card, CardStatus, Coverage, CoverageState, Importance,
    };

    fn make_agent(repo_root: &str, repo_name: &str, session: &str, ms: u64) -> AgentStatus {
        let mut a = test_agent(session, Status::Working, ms);
        a.repo.root = Some(repo_root.into());
        a.repo.main_root = Some(repo_root.into());
        a.repo.name = repo_name.into();
        a
    }

    fn make_card(
        card_id: &str,
        repo_root: &str,
        session: &str,
        agent_id: &str,
        path: &str,
        ms: u64,
    ) -> Card {
        Card {
            v: 1,
            card_id: card_id.into(),
            rev: 1,
            repo_id: repo_root.into(),
            root: repo_root.into(),
            main_root: Some(repo_root.into()),
            branch: Some("main".into()),
            session_id: session.into(),
            agent_id: agent_id.into(),
            agent_type: if agent_id.is_empty() {
                String::new()
            } else {
                "worker".into()
            },
            parent_card_id: None,
            started_ms: ms,
            ended_ms: Some(ms + 100),
            status: CardStatus::Done,
            prompt: "Update shared module".into(),
            prompt_truncated: false,
            importance: Importance::None,
            blocks: vec![Block {
                seq: 1,
                path: path.into(),
                symbol: None,
                labels: Vec::new(),
                importance: Importance::None,
                via: BlockVia::Edit,
                tool_use_ids: Vec::new(),
                bash: None,
                before: None,
                after: None,
                recorded: true,
                line: None,
                added: Some(2),
                removed: Some(1),
                quote: None,
            }],
            more_count: 0,
            flow: Vec::new(),
            flow_more: 0,
            outside_count: 0,
            coverage: Coverage {
                state: CoverageState::Full,
                reasons: Vec::new(),
            },
            reads: Vec::new(),
            reads_more: 0,
            sequence: None,
            cwd: None,
        }
    }

    with_test_desk_window(|desk, window, cx| {
        let repo_a = ProjectId("/repos/alpha".into());
        let repo_b = ProjectId("/repos/beta".into());
        let agent_a = make_agent(&repo_a.0, "alpha", "s-shared", 1_500);
        let agent_b1 = make_agent(&repo_b.0, "beta", "s-shared", 1_600);
        let agent_b2 = make_agent(&repo_b.0, "beta", "s-beta-2", 1_900);
        let key_b2 = agent_b2.key.clone();

        // Cross-repository session focus IDs remain distinct even for identical session IDs.
        assert_ne!(
            session_focus_id(&repo_a.0, "s-shared"),
            session_focus_id(&repo_b.0, "s-shared")
        );

        desk.ctl.model.apply(ServerMsg::Snapshot {
            agents: vec![agent_a, agent_b1, agent_b2],
            aggregate: Status::Working,
            health: Health::default(),
            settings: Settings::default(),
            repo_pending: Vec::new(),
            translate: TranslateStatus::default(),
            syntax: Default::default(),
            inbox: Default::default(),
            knowledge_revision: 0,
        });
        desk.ctl.model.apply(ServerMsg::Timeline {
            id: 1,
            key: key_b2,
            entries: vec![turn_start_entry(1_800), tool_step(1_850), tool_step(1_880)],
        });
        desk.cards.history.on_push(make_card(
            "c-a1",
            &repo_a.0,
            "s-shared",
            "",
            "src/alpha.rs",
            1_500,
        ));
        desk.cards.history.on_push(make_card(
            "c-b2-main",
            &repo_b.0,
            "s-beta-2",
            "",
            "src/shared.rs",
            1_820,
        ));
        desk.cards.history.on_push(make_card(
            "c-b2-sub",
            &repo_b.0,
            "s-beta-2",
            "sub-1",
            "src/shared.rs",
            1_860,
        ));

        #[derive(Default)]
        struct RecordedPage {
            child_ids: Vec<Option<gpui::ElementId>>,
        }

        impl gpui::ParentElement for RecordedPage {
            fn extend(&mut self, elements: impl IntoIterator<Item = gpui::AnyElement>) {
                for mut el in elements {
                    let id = el
                        .downcast_mut::<gpui::Stateful<gpui::Div>>()
                        .and_then(|d| gpui::Element::id(d));
                    self.child_ids.push(id);
                }
            }
        }

        // Navigate to Timeline and switch across repositories that share a session ID via real handlers.
        desk.on_workspace_action(WorkspaceAction::Navigate(Tab::Flow), window, cx);
        desk.on_workspace_action(
            WorkspaceAction::Session(repo_a.clone(), "s-shared".into()),
            window,
            cx,
        );
        let projects = workspace_projects(
            desk.cards.history.items(),
            &desk.ctl.model,
            &desk.linger,
            2_000,
            UiLang::En,
        );
        let active_a = timeline_project_for_scope(
            &projects,
            desk.workspace_state.project.as_ref(),
            &mut desk.flow_project,
        )
        .expect("repo_a selected on Timeline");
        let _ = desk.flow_content(Some(active_a), 800.0, 2_000, cx);
        assert_eq!(
            desk.atlas.session,
            Some((repo_a.clone(), "s-shared".into()))
        );

        desk.on_workspace_action(
            WorkspaceAction::Session(repo_b.clone(), "s-shared".into()),
            window,
            cx,
        );
        let active_b_shared = timeline_project_for_scope(
            &projects,
            desk.workspace_state.project.as_ref(),
            &mut desk.flow_project,
        )
        .expect("repo_b selected on Timeline");
        let _ = desk.flow_content(Some(active_b_shared), 800.0, 2_000, cx);
        assert_eq!(
            desk.atlas.session,
            Some((repo_b.clone(), "s-shared".into()))
        );

        // Select a second session in repo_b and confirm selection survives tab switches.
        desk.on_workspace_action(
            WorkspaceAction::Session(repo_b.clone(), "s-beta-2".into()),
            window,
            cx,
        );
        desk.on_workspace_action(WorkspaceAction::Navigate(Tab::Agents), window, cx);
        desk.on_workspace_action(WorkspaceAction::Navigate(Tab::Flow), window, cx);
        assert_eq!(desk.active_tab(), Tab::Flow);
        assert_eq!(desk.workspace_state.project.as_ref(), Some(&repo_b));
        assert_eq!(desk.workspace_state.session.as_deref(), Some("s-beta-2"));

        let active = timeline_project_for_scope(
            &projects,
            desk.workspace_state.project.as_ref(),
            &mut desk.flow_project,
        )
        .expect("selected repository on Timeline");
        assert_eq!(active.id, repo_b);

        // Assert both panels actually appear on the page emitted by `flow_content` (via `flow_content_into`).
        let page = desk.flow_content_into(RecordedPage::default(), Some(active), 800.0, 2_000, cx);
        assert_eq!(
            desk.atlas.session,
            Some((repo_b.clone(), "s-beta-2".into()))
        );
        assert!(
            page.child_ids
                .contains(&Some(gpui::ElementId::Name("timeline-chart-panel".into()))),
            "flow_content page must contain the top timeline chart panel: {:?}",
            page.child_ids
        );
        assert!(
            page.child_ids
                .contains(&Some(gpui::ElementId::Name("timeline-flow-panel".into()))),
            "flow_content page must contain the bottom flow panel: {:?}",
            page.child_ids
        );
        assert!(
            page.child_ids.contains(&Some(gpui::ElementId::Name(
                "timeline-recorded-panel".into()
            ))),
            "flow_content page must contain the recorded timeline panel: {:?}",
            page.child_ids
        );

        let tabs = flow_model::session_tabs(&active.sessions, Some("s-beta-2"), 2_000);
        let selected_tab = tabs.selected.expect("selected session tab");
        assert_eq!(
            crate::ui::atlas::timeline_session_pill_text(UiLang::En, active, Some(selected_tab)),
            "beta \u{00b7} s-beta-2"
        );
        let cards = flow_model::session_cards(desk.cards.history.items(), &active.id, "s-beta-2");
        let graph = flow_model::build_from(cards.iter().copied(), &[]);
        assert!(
            graph.files.iter().any(is_shared_hotspot),
            "shared hotspot file must be detected in the bottom flow panel"
        );

        // Layout and step shortcuts (`1`/`2`/`j`/`k`) dispatch through `on_root_key_at_width`
        // and actually move the selected step across the two steps (1_850 and 1_880).
        let key_ev = |key: &str| gpui::KeyDownEvent {
            keystroke: gpui::Keystroke::parse(key).expect("valid keystroke"),
            is_held: false,
        };
        let nav = render::WorkspaceNav::default();
        desk.on_root_key_at_width(&key_ev("2"), &nav, 1120.0, window, cx);
        assert_eq!(
            desk.atlas.layout,
            crate::atlas_model::AtlasLayout::Constellation
        );
        desk.on_root_key_at_width(&key_ev("1"), &nav, 1120.0, window, cx);
        assert_eq!(desk.atlas.layout, crate::atlas_model::AtlasLayout::Sky);

        // Default fallback step is the latest step (1_880); `k` steps back to 1_850, `j` steps forward to 1_880.
        assert_eq!(desk.atlas.step, None);
        desk.on_root_key_at_width(&key_ev("k"), &nav, 1120.0, window, cx);
        assert_eq!(desk.atlas.step.as_ref().map(|s| s.ms), Some(1_850));
        desk.on_root_key_at_width(&key_ev("j"), &nav, 1120.0, window, cx);
        assert_eq!(desk.atlas.step.as_ref().map(|s| s.ms), Some(1_880));
        desk.on_root_key_at_width(&key_ev("k"), &nav, 1120.0, window, cx);
        assert_eq!(desk.atlas.step.as_ref().map(|s| s.ms), Some(1_850));
    });
}

// GPUI 0.2.2's Linux headless backend rejects `open_window` (no windows); Windows CI covers this test.
#[test]
#[cfg_attr(
    target_os = "linux",
    ignore = "GPUI 0.2.2 Linux headless backend has no windows; covered by Windows CI"
)]
fn legend_close_actions_are_idempotent_and_navigate_clears_legend() {
    use gpui::{
        AppContext, ClickEvent, Modifiers, MouseButton, MouseClickEvent, MouseDownEvent,
        MouseUpEvent, point, px,
    };

    use crate::atlas_model::AtlasLayout;
    use crate::ui::atlas::AtlasAction;
    use crate::ui::harness_modal::HarnessModal;

    let _guard = HEADLESS_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let done = std::rc::Rc::new(std::cell::Cell::new(false));
    let done_inner = std::rc::Rc::clone(&done);
    fn mouse_down_ev() -> MouseDownEvent {
        MouseDownEvent {
            button: MouseButton::Left,
            position: point(px(10.0), px(10.0)),
            modifiers: Modifiers::default(),
            click_count: 1,
            first_mouse: false,
        }
    }
    fn mouse_click_ev() -> ClickEvent {
        ClickEvent::Mouse(MouseClickEvent {
            down: mouse_down_ev(),
            up: MouseUpEvent {
                button: MouseButton::Left,
                position: point(px(10.0), px(10.0)),
                modifiers: Modifiers::default(),
                click_count: 1,
            },
        })
    }
    let esc = || gpui::KeyDownEvent {
        keystroke: gpui::Keystroke::parse("escape").expect("escape keystroke"),
        is_held: false,
    };

    gpui::Application::headless()
        .with_assets(crate::assets::DeskAssets)
        .run(move |cx| {
            let dir = tempfile::TempDir::new().unwrap();
            let options = gpui::WindowOptions {
                show: false,
                focus: false,
                ..Default::default()
            };
            let handle = cx
                .open_window(options, |_window, cx| {
                    cx.new(|cx| build_test_desk_view(&dir, cx))
                })
                .unwrap();
            let any_window: gpui::AnyWindowHandle = handle.into();
            let draw = |cx: &mut gpui::App| {
                any_window
                    .update(cx, |_, window, cx| {
                        window.draw(cx).clear();
                    })
                    .unwrap();
            };

            // Navigate to Timeline and render the real tree so `?` bindings are captured.
            handle
                .update(cx, |desk, window, cx| {
                    desk.on_workspace_action(WorkspaceAction::Navigate(Tab::Flow), window, cx);
                    assert_eq!(desk.active_tab(), Tab::Flow);
                    assert!(!desk.atlas.legend_open);
                })
                .unwrap();
            draw(cx);

            let (open_down, open_click) = handle
                .read_with(cx, |desk, _| {
                    let hooks = desk
                        .last_legend_hooks
                        .as_ref()
                        .expect("Timeline render must capture legend hooks");
                    assert!(!hooks.popover_rendered.get());
                    assert!(hooks.popover_mouse_down_out.borrow().is_none());
                    (
                        hooks
                            .toggle_mouse_down
                            .borrow()
                            .clone()
                            .expect("toggle mouse_down"),
                        hooks.toggle_click.borrow().clone().expect("toggle click"),
                    )
                })
                .unwrap();

            // Open legend via the rendered `?` button's real mouse-down + click closures.
            any_window
                .update(cx, |_, window, cx| {
                    open_down(&mouse_down_ev(), window, cx);
                    open_click(&mouse_click_ev(), window, cx);
                })
                .unwrap();
            draw(cx);

            let (close_out, close_down) = handle
                .read_with(cx, |desk, _| {
                    assert!(desk.atlas.legend_open);
                    let hooks = desk
                        .last_legend_hooks
                        .as_ref()
                        .expect("legend hooks after open");
                    assert!(hooks.popover_rendered.get());
                    (
                        hooks
                            .popover_mouse_down_out
                            .borrow()
                            .clone()
                            .expect("rendered popover must bind on_mouse_down_out"),
                        hooks
                            .toggle_mouse_down
                            .borrow()
                            .clone()
                            .expect("toggle mouse_down"),
                    )
                })
                .unwrap();

            // Clicking `?` while open when outside-click closes and GPUI repaints before mouse-up stays closed.
            any_window
                .update(cx, |_, window, cx| {
                    close_out(&mouse_down_ev(), window, cx);
                    close_down(&mouse_down_ev(), window, cx);
                })
                .unwrap();
            draw(cx);
            let repainted_click = handle
                .read_with(cx, |desk, _| {
                    assert!(!desk.atlas.legend_open);
                    let hooks = desk
                        .last_legend_hooks
                        .as_ref()
                        .expect("legend hooks after mid-click repaint");
                    assert!(!hooks.popover_rendered.get());
                    hooks
                        .toggle_click
                        .borrow()
                        .clone()
                        .expect("re-rendered toggle click")
                })
                .unwrap();
            any_window
                .update(cx, |_, window, cx| {
                    repainted_click(&mouse_click_ev(), window, cx);
                })
                .unwrap();
            handle
                .read_with(cx, |desk, _| {
                    assert!(
                        !desk.atlas.legend_open,
                        "mouse-up after mid-click repaint must not reopen the legend"
                    );
                })
                .unwrap();

            // Reopen, then fire the rendered popover's real `on_mouse_down_out` twice -> idempotent close.
            draw(cx);
            let (reopen_down, reopen_click) = handle
                .read_with(cx, |desk, _| {
                    let hooks = desk.last_legend_hooks.as_ref().unwrap();
                    (
                        hooks.toggle_mouse_down.borrow().clone().unwrap(),
                        hooks.toggle_click.borrow().clone().unwrap(),
                    )
                })
                .unwrap();
            any_window
                .update(cx, |_, window, cx| {
                    reopen_down(&mouse_down_ev(), window, cx);
                    reopen_click(&mouse_click_ev(), window, cx);
                })
                .unwrap();
            draw(cx);
            let real_outside_click = handle
                .read_with(cx, |desk, _| {
                    assert!(desk.atlas.legend_open);
                    desk.last_legend_hooks
                        .as_ref()
                        .unwrap()
                        .popover_mouse_down_out
                        .borrow()
                        .clone()
                        .expect("popover outside-click handler")
                })
                .unwrap();
            any_window
                .update(cx, |_, window, cx| {
                    real_outside_click(&mouse_down_ev(), window, cx);
                    real_outside_click(&mouse_down_ev(), window, cx);
                })
                .unwrap();
            draw(cx);
            handle
                .read_with(cx, |desk, _| {
                    assert!(!desk.atlas.legend_open);
                    assert!(
                        !desk
                            .last_legend_hooks
                            .as_ref()
                            .unwrap()
                            .popover_rendered
                            .get()
                    );
                })
                .unwrap();

            // Layout survival, Navigate clearing, keyboard toggle, and real Escape precedence.
            handle
                .update(cx, |desk, window, cx| {
                    let nav = render::WorkspaceNav::default();

                    desk.on_atlas_action(AtlasAction::SetLegend(true), window, cx);
                    desk.on_atlas_action(
                        AtlasAction::SetLayout(AtlasLayout::Constellation),
                        window,
                        cx,
                    );
                    assert!(desk.atlas.legend_open);
                    desk.on_workspace_action(WorkspaceAction::Navigate(Tab::Agents), window, cx);
                    assert!(!desk.atlas.legend_open);

                    desk.on_workspace_action(WorkspaceAction::Navigate(Tab::Flow), window, cx);
                    desk.on_atlas_action(AtlasAction::SetLegend(true), window, cx);
                    assert!(desk.atlas.legend_open);
                    desk.on_workspace_action(WorkspaceAction::Navigate(Tab::Settings), window, cx);
                    assert!(!desk.atlas.legend_open);

                    // Keyboard toggle works even if an earlier mouse-down was abandoned.
                    desk.on_workspace_action(WorkspaceAction::Navigate(Tab::Flow), window, cx);
                    desk.on_legend_mouse_down(true);
                    desk.on_legend_click(false, false, window, cx);
                    assert!(desk.atlas.legend_open);
                    desk.on_legend_click(true, false, window, cx);
                    assert!(!desk.atlas.legend_open);

                    // Real Escape handler respects precedence at wide width (Side inspector):
                    // BlockDiff -> CloseLegend -> BackFromDetail, idempotently.
                    desk.ctl.view = View::BlockDiff;
                    desk.workspace_state.set_inspector_open(true);
                    desk.on_atlas_action(AtlasAction::SetLegend(true), window, cx);
                    desk.on_root_key_at_width(&esc(), &nav, 1120.0, window, cx);
                    assert_eq!(desk.ctl.view, View::CardDetail);
                    assert!(desk.atlas.legend_open);
                    assert!(desk.workspace_state.inspector_open);

                    desk.on_root_key_at_width(&esc(), &nav, 1120.0, window, cx);
                    assert!(!desk.atlas.legend_open);
                    assert_eq!(desk.ctl.view, View::CardDetail);
                    assert!(desk.workspace_state.inspector_open);

                    desk.on_root_key_at_width(&esc(), &nav, 1120.0, window, cx);
                    assert_eq!(desk.ctl.view, View::CardDetail);
                    assert!(!desk.workspace_state.inspector_open);

                    // Extra Escape is an idempotent no-op.
                    desk.on_root_key_at_width(&esc(), &nav, 1120.0, window, cx);
                    assert_eq!(desk.ctl.view, View::CardDetail);
                    assert!(!desk.atlas.legend_open);
                    assert!(!desk.workspace_state.inspector_open);

                    // CloseLegend beats LeaveSearch when both are active.
                    desk.ctl.view = View::Agents;
                    desk.search_focus.focus(window);
                    desk.on_atlas_action(AtlasAction::SetLegend(true), window, cx);
                    desk.on_root_key_at_width(&esc(), &nav, 1120.0, window, cx);
                    assert!(!desk.atlas.legend_open);
                    assert!(desk.search_focus.is_focused(window));
                    desk.on_root_key_at_width(&esc(), &nav, 1120.0, window, cx);
                    assert!(!desk.search_focus.is_focused(window));

                    // Connections opens over the active view without navigating to Settings,
                    // keeps top Escape precedence, and is idempotent on repeat Escape.
                    desk.workspace_state.set_inspector_open(true);
                    desk.on_workspace_action(WorkspaceAction::Connections, window, cx);
                    assert_eq!(desk.ctl.view, View::Agents);
                    assert_eq!(desk.harness_modal, HarnessModal::Picker);
                    assert!(desk.workspace_state.inspector_open);
                    desk.on_root_key_at_width(&esc(), &nav, 1120.0, window, cx);
                    assert_eq!(desk.ctl.view, View::Agents);
                    assert_eq!(desk.harness_modal, HarnessModal::Closed);
                    assert!(desk.workspace_state.inspector_open);
                    desk.on_root_key_at_width(&esc(), &nav, 1120.0, window, cx);
                    assert_eq!(desk.harness_modal, HarnessModal::Closed);
                    assert!(!desk.workspace_state.inspector_open);
                })
                .unwrap();

            done_inner.set(true);
            cx.spawn(async move |cx| {
                let _ = cx.update(|cx| cx.quit());
            })
            .detach();
        });
    assert!(done.get(), "headless GPUI legend scenario did not finish");
}

// GPUI 0.2.2's Linux headless backend rejects `open_window` (no windows); Windows CI covers this test.
#[test]
#[cfg_attr(
    target_os = "linux",
    ignore = "GPUI 0.2.2 Linux headless backend has no windows; covered by Windows CI"
)]
fn legend_hides_while_diff_modal_is_open_and_returns_after_back() {
    use gpui::AppContext;
    use rocky_proto::cards::{
        Block, BlockVia, Card, CardStatus, Coverage, CoverageState, Importance,
    };

    use crate::ui::atlas::AtlasAction;

    let _guard = HEADLESS_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let done = std::rc::Rc::new(std::cell::Cell::new(false));
    let done_inner = std::rc::Rc::clone(&done);
    let key_ev = |key: &str| gpui::KeyDownEvent {
        keystroke: gpui::Keystroke::parse(key).expect("valid keystroke"),
        is_held: false,
    };

    gpui::Application::headless()
        .with_assets(crate::assets::DeskAssets)
        .run(move |cx| {
            let dir = tempfile::TempDir::new().unwrap();
            let options = gpui::WindowOptions {
                show: false,
                focus: false,
                ..Default::default()
            };
            let handle = cx
                .open_window(options, |_window, cx| {
                    cx.new(|cx| build_test_desk_view(&dir, cx))
                })
                .unwrap();
            let any_window: gpui::AnyWindowHandle = handle.into();

            handle
                .update(cx, |desk, window, cx| {
                    desk.on_workspace_action(WorkspaceAction::Navigate(Tab::Flow), window, cx);
                    desk.on_card_action(CardAction::OpenDetail("c-diff".into()), window, cx);
                    let detail = desk.card_detail.as_mut().expect("card detail opened");
                    let req_id = detail.pending_id().expect("pending detail request");
                    detail.on_detail(
                        req_id,
                        Card {
                            v: 1,
                            card_id: "c-diff".into(),
                            rev: 1,
                            repo_id: "/repos/rocky".into(),
                            root: "/repos/rocky".into(),
                            main_root: Some("/repos/rocky".into()),
                            branch: Some("main".into()),
                            session_id: "s1".into(),
                            agent_id: String::new(),
                            agent_type: String::new(),
                            parent_card_id: None,
                            started_ms: 1_000,
                            ended_ms: Some(1_100),
                            status: CardStatus::Done,
                            prompt: "Edit module".into(),
                            prompt_truncated: false,
                            importance: Importance::None,
                            blocks: vec![Block {
                                seq: 1,
                                path: "src/lib.rs".into(),
                                symbol: None,
                                labels: Vec::new(),
                                importance: Importance::None,
                                via: BlockVia::Edit,
                                tool_use_ids: Vec::new(),
                                bash: None,
                                before: Some("old".into()),
                                after: Some("new".into()),
                                recorded: true,
                                line: Some(1),
                                added: Some(1),
                                removed: Some(1),
                                quote: None,
                            }],
                            more_count: 0,
                            flow: Vec::new(),
                            flow_more: 0,
                            outside_count: 0,
                            coverage: Coverage {
                                state: CoverageState::Full,
                                reasons: Vec::new(),
                            },
                            reads: Vec::new(),
                            reads_more: 0,
                            sequence: None,
                            cwd: None,
                        },
                        Vec::new(),
                        Vec::new(),
                        Vec::new(),
                        UiLang::En,
                    );

                    // Open `?` while the diff-capable card is selected on Timeline.
                    desk.on_atlas_action(AtlasAction::SetLegend(true), window, cx);
                    assert!(desk.atlas.legend_open);
                    assert!(desk.legend_popover_visible(1120.0));

                    // Press `d` -> BlockDiff opens, legend_open is preserved, popover stops rendering.
                    let nav = render::WorkspaceNav::default();
                    desk.on_root_key_at_width(&key_ev("d"), &nav, 1120.0, window, cx);
                    assert_eq!(desk.ctl.view, View::BlockDiff);
                    assert!(desk.atlas.legend_open);
                    assert!(!desk.legend_popover_visible(1120.0));
                })
                .unwrap();
            any_window
                .update(cx, |_, window, cx| {
                    window.draw(cx).clear();
                })
                .unwrap();
            handle
                .read_with(cx, |desk, _| {
                    let hooks = desk
                        .last_legend_hooks
                        .as_ref()
                        .expect("Timeline hooks present behind BlockDiff");
                    assert!(
                        !hooks.popover_rendered.get(),
                        "deferred legend must not paint over the diff modal"
                    );
                })
                .unwrap();

            // Back from Diff restores the legend without reopening it manually.
            handle
                .update(cx, |desk, window, cx| {
                    let nav = render::WorkspaceNav::default();
                    desk.on_root_key_at_width(&key_ev("escape"), &nav, 1120.0, window, cx);
                    assert_eq!(desk.ctl.view, View::CardDetail);
                    assert!(desk.atlas.legend_open);
                    assert!(desk.legend_popover_visible(1120.0));
                })
                .unwrap();

            done_inner.set(true);
            cx.spawn(async move |cx| {
                let _ = cx.update(|cx| cx.quit());
            })
            .detach();
        });
    assert!(done.get(), "headless GPUI diff/legend test did not finish");
}

#[test]
fn timeline_legend_fits_480x420_with_populated_stacked_sidebar() {
    use gpui::{Bounds, point, px, size};

    use crate::ui::atlas::{LEGEND_BTN_SIZE, LEGEND_EDGE_MARGIN, LEGEND_GAP};
    use crate::ui::sidebar::{SidebarPlacement, sidebar_placement};
    use crate::ui::subbar::SUBBAR_H;
    use crate::ui::title_bar::TITLE_BAR_H;

    let min_w = window::WINDOW_MIN_W;
    let min_h = window::WINDOW_MIN_H;
    assert_eq!(
        sidebar_placement(Tab::Flow, min_w, true),
        Some(SidebarPlacement::Stacked)
    );
    let stacked_cap = render::stacked_sidebar_max_height(min_h, false);
    assert!(stacked_cap > 150.0);

    with_test_desk_view(move |desk| {
        // Populated stacked Timeline sidebar at cap -> flips upward and stays inside the 480x420 shell.
        desk.compact_projects_open = true;
        let layout = desk.timeline_legend_layout(min_h, true);
        assert!(
            layout.open_upward,
            "populated stacked sidebar at 480x420 must flip legend upward: {layout:?}"
        );
        let bounds_top = TITLE_BAR_H + 1.0;
        let anchor_top = bounds_top + stacked_cap + (SUBBAR_H - LEGEND_BTN_SIZE) / 2.0;
        assert!(
            anchor_top - LEGEND_GAP - layout.max_height >= bounds_top + LEGEND_EDGE_MARGIN - 0.01
        );
        assert!(layout.max_height > 150.0);

        // Measured `?` bounds from a painted populated stacked sidebar produce the same upward fit.
        desk.legend_anchor_bounds.set(Some(Bounds::new(
            point(px(340.0), px(anchor_top)),
            size(px(LEGEND_BTN_SIZE), px(LEGEND_BTN_SIZE)),
        )));
        let measured_populated = desk.timeline_legend_layout(min_h, true);
        assert!(measured_populated.open_upward);
        assert!((measured_populated.max_height - layout.max_height).abs() < 0.01);

        // Measured `?` bounds when stacked sidebar is collapsed (~68 px) open downward and stay inside bottom.
        let collapsed_top = bounds_top + 68.0 + (SUBBAR_H - LEGEND_BTN_SIZE) / 2.0;
        desk.legend_anchor_bounds.set(Some(Bounds::new(
            point(px(340.0), px(collapsed_top)),
            size(px(LEGEND_BTN_SIZE), px(LEGEND_BTN_SIZE)),
        )));
        let measured_collapsed = desk.timeline_legend_layout(min_h, true);
        assert!(!measured_collapsed.open_upward);
        let bounds_bottom = min_h - 10.0 - 1.0;
        assert!(
            collapsed_top + LEGEND_BTN_SIZE + LEGEND_GAP + measured_collapsed.max_height
                <= bounds_bottom - LEGEND_EDGE_MARGIN + 0.01
        );
    });
}

// GPUI 0.2.2's Linux headless backend rejects `open_window` (no windows); Windows CI covers this test.
#[test]
#[cfg_attr(
    target_os = "linux",
    ignore = "GPUI 0.2.2 Linux headless backend has no windows; covered by Windows CI"
)]
fn legend_closes_and_clears_anchor_when_window_resizes_from_stacked_to_docked() {
    use gpui::AppContext;

    use crate::ui::atlas::AtlasAction;
    use crate::ui::sidebar::{SidebarPlacement, sidebar_placement};

    let _guard = HEADLESS_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let done = std::rc::Rc::new(std::cell::Cell::new(false));
    let done_inner = std::rc::Rc::clone(&done);

    gpui::Application::headless()
        .with_assets(crate::assets::DeskAssets)
        .run(move |cx| {
            let dir = tempfile::TempDir::new().unwrap();
            let options = gpui::WindowOptions {
                show: false,
                focus: false,
                ..Default::default()
            };
            let handle = cx
                .open_window(options, |_window, cx| {
                    cx.new(|cx| build_test_desk_view(&dir, cx))
                })
                .unwrap();
            let any_window: gpui::AnyWindowHandle = handle.into();
            let draw = |cx: &mut gpui::App| {
                any_window
                    .update(cx, |_, window, cx| {
                        window.draw(cx).clear();
                    })
                    .unwrap();
            };

            // Populate enough repositories/sessions that the stacked sidebar reaches its cap at 480x420.
            handle
                .update(cx, |desk, window, cx| {
                    let agents: Vec<_> = (0..8)
                        .map(|i| {
                            let mut a = test_agent(&format!("s-{i}"), Status::Working, 2_000 - i);
                            let root = format!("/repos/proj-{i}");
                            a.repo.root = Some(root.clone());
                            a.repo.main_root = Some(root);
                            a.repo.name = format!("proj-{i}");
                            a
                        })
                        .collect();
                    desk.ctl.model.apply(ServerMsg::Snapshot {
                        agents,
                        aggregate: Status::Working,
                        health: Health::default(),
                        settings: Settings::default(),
                        repo_pending: Vec::new(),
                        translate: TranslateStatus::default(),
                        syntax: Default::default(),
                        inbox: Default::default(),
                        knowledge_revision: 0,
                    });
                    desk.viewport_override = Some((480.0, 420.0));
                    desk.on_workspace_action(WorkspaceAction::Navigate(Tab::Flow), window, cx);
                    desk.compact_projects_open = true;
                    assert_eq!(
                        sidebar_placement(Tab::Flow, 480.0, desk.sidebar_open),
                        Some(SidebarPlacement::Stacked)
                    );
                })
                .unwrap();

            // Paint the 480x420 stacked layout first so `last_viewport_size` and `?` bounds settle,
            // then open the legend and paint once.
            draw(cx);
            handle
                .update(cx, |desk, window, cx| {
                    desk.on_atlas_action(AtlasAction::SetLegend(true), window, cx);
                })
                .unwrap();
            draw(cx);
            let stacked_anchor = handle
                .read_with(cx, |desk, _| {
                    assert!(desk.atlas.legend_open);
                    let hooks = desk
                        .last_legend_hooks
                        .as_ref()
                        .expect("stacked render captures legend hooks");
                    assert!(hooks.popover_rendered.get());
                    assert!(
                        hooks
                            .popover_layout
                            .get()
                            .expect("stacked popover layout")
                            .open_upward
                    );
                    let anchor = desk
                        .legend_anchor_bounds
                        .get()
                        .expect("prepaint measures ? anchor bounds");
                    assert!(
                        f32::from(anchor.top()) > 150.0,
                        "stacked ? button should sit below the populated stacked sidebar: {anchor:?}"
                    );
                    anchor
                })
                .unwrap();

            // Resize to 760x420 (docked sidebar) and render once: legend closes and no popover mounts.
            handle
                .update(cx, |desk, _, _| {
                    assert_eq!(
                        sidebar_placement(Tab::Flow, 760.0, desk.sidebar_open),
                        Some(SidebarPlacement::Docked)
                    );
                    desk.viewport_override = Some((760.0, 420.0));
                })
                .unwrap();
            draw(cx);
            handle
                .read_with(cx, |desk, _| {
                    assert!(
                        !desk.atlas.legend_open,
                        "window resize must close the open legend"
                    );
                    let hooks = desk
                        .last_legend_hooks
                        .as_ref()
                        .expect("resized render captures legend hooks");
                    assert!(
                        !hooks.popover_rendered.get(),
                        "no legend popover may mount on the resize frame"
                    );
                    let new_anchor = desk
                        .legend_anchor_bounds
                        .get()
                        .expect("prepaint measures docked ? anchor");
                    assert!(
                        new_anchor.top() < stacked_anchor.top(),
                        "docked ? anchor must replace stale stacked anchor: old={stacked_anchor:?}, new={new_anchor:?}"
                    );
                })
                .unwrap();

            // Reopening at the stable 760x420 size keeps the legend open and opens downward.
            handle
                .update(cx, |desk, window, cx| {
                    desk.on_atlas_action(AtlasAction::SetLegend(true), window, cx);
                })
                .unwrap();
            draw(cx);
            handle
                .read_with(cx, |desk, _| {
                    assert!(desk.atlas.legend_open);
                    let hooks = desk.last_legend_hooks.as_ref().unwrap();
                    assert!(hooks.popover_rendered.get());
                    assert!(
                        !hooks
                            .popover_layout
                            .get()
                            .expect("docked popover layout")
                            .open_upward
                    );
                })
                .unwrap();

            done_inner.set(true);
            cx.spawn(async move |cx| {
                let _ = cx.update(|cx| cx.quit());
            })
            .detach();
        });
    assert!(
        done.get(),
        "headless GPUI legend resize test did not finish"
    );
}

// GPUI 0.2.2's Linux headless backend rejects `open_window` (no windows); Windows CI covers this test.
#[test]
#[cfg_attr(
    target_os = "linux",
    ignore = "GPUI 0.2.2 Linux headless backend has no windows; covered by Windows CI"
)]
fn timeline_tab_navigation_tracks_and_reveals_narrow_controls() {
    use gpui::{AppContext, KeyDownEvent, Keystroke, point, px};
    use rocky_proto::cards::{
        Block, BlockVia, Card, CardStatus, Coverage, CoverageState, Importance,
    };

    let _guard = HEADLESS_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let done = std::rc::Rc::new(std::cell::Cell::new(false));
    let done_inner = std::rc::Rc::clone(&done);

    gpui::Application::headless()
        .with_assets(crate::assets::DeskAssets)
        .run(move |cx| {
            let dir = tempfile::TempDir::new().unwrap();
            let options = gpui::WindowOptions {
                show: false,
                focus: false,
                ..Default::default()
            };
            let handle = cx
                .open_window(options, |_window, cx| {
                    cx.new(|cx| build_test_desk_view(&dir, cx))
                })
                .unwrap();
            let any_window: gpui::AnyWindowHandle = handle.into();

            handle
                .update(cx, |desk, window, cx| {
                    desk.viewport_override = Some((480.0, 420.0));
                    // Populate Timeline with a session, steps, and recorded cards so the scroller overflows.
                    let mut agent = test_agent("s1", Status::Working, 2_000);
                    agent.repo.root = Some("/repos/rocky".into());
                    agent.repo.main_root = Some("/repos/rocky".into());
                    agent.repo.name = "rocky".into();
                    let key = agent.key.clone();
                    desk.ctl.model.apply(ServerMsg::Snapshot {
                        agents: vec![agent],
                        aggregate: Status::Working,
                        health: Health::default(),
                        settings: Settings::default(),
                        repo_pending: Vec::new(),
                        translate: TranslateStatus::default(),
                        syntax: Default::default(),
                        inbox: Default::default(),
                        knowledge_revision: 0,
                    });
                    desk.ctl.model.apply(ServerMsg::Timeline {
                        id: 1,
                        key,
                        entries: vec![
                            turn_start_entry(1_800),
                            tool_step(1_850),
                            tool_step(1_880),
                        ],
                    });
                    for idx in 0..8 {
                        desk.cards.history.on_push(Card {
                            v: 1,
                            card_id: format!("c-{idx}"),
                            rev: 1,
                            repo_id: "/repos/rocky".into(),
                            root: "/repos/rocky".into(),
                            main_root: Some("/repos/rocky".into()),
                            branch: Some("main".into()),
                            session_id: "s1".into(),
                            agent_id: String::new(),
                            agent_type: String::new(),
                            parent_card_id: None,
                            started_ms: 1_500 + idx * 10,
                            ended_ms: Some(1_505 + idx * 10),
                            status: CardStatus::Done,
                            prompt: format!("Edit file {idx}"),
                            prompt_truncated: false,
                            importance: Importance::None,
                            blocks: vec![Block {
                                seq: 1,
                                path: format!("src/file_{idx}.rs"),
                                symbol: None,
                                labels: Vec::new(),
                                importance: Importance::None,
                                via: BlockVia::Edit,
                                tool_use_ids: Vec::new(),
                                bash: None,
                                before: None,
                                after: None,
                                recorded: true,
                                line: None,
                                added: Some(1),
                                removed: Some(0),
                                quote: None,
                            }],
                            more_count: 0,
                            flow: Vec::new(),
                            flow_more: 0,
                            outside_count: 0,
                            coverage: Coverage {
                                state: CoverageState::Full,
                                reasons: Vec::new(),
                            },
                            reads: Vec::new(),
                            reads_more: 0,
                            sequence: None,
                            cwd: None,
                        });
                    }
                    desk.on_workspace_action(WorkspaceAction::Navigate(Tab::Flow), window, cx);
                })
                .unwrap();
            any_window
                .update(cx, |_, window, cx| {
                    window.draw(cx).clear();
                })
                .unwrap();

            handle
                .update(cx, |desk, window, cx| {
                    let nav = desk
                        .last_timeline_nav
                        .clone()
                        .expect("narrow Timeline render must produce TimelineNavigation");
                    let expected_keys = [
                        "timeline-focus:atlas-window-10",
                        "timeline-focus:atlas-window-30",
                        "timeline-focus:atlas-window-120",
                        "timeline-focus:atlas-layout-1",
                        "timeline-focus:atlas-layout-2",
                    ];
                    let got: Vec<&str> = nav.registered_keys().iter().map(|k| k.as_ref()).collect();
                    assert_eq!(got, expected_keys);
                    for key in expected_keys {
                        assert!(
                            nav.bounds_of(key).is_some(),
                            "expected rendered bounds for {key}"
                        );
                    }

                    let viewport = desk.timeline_scroll.bounds();
                    let max_scroll = f32::from(desk.timeline_scroll.max_offset().height);
                    assert!(
                        f32::from(viewport.size.height) > 40.0,
                        "Timeline scroller viewport must have positive height: {viewport:?}"
                    );
                    assert!(
                        max_scroll > 80.0,
                        "Timeline scroller must overflow so controls can scroll off-screen: max_scroll={max_scroll}"
                    );

                    let ws_nav = render::WorkspaceNav {
                        timeline: Some(nav.clone()),
                        ..Default::default()
                    };
                    let tab = KeyDownEvent {
                        keystroke: Keystroke::parse("tab").unwrap(),
                        is_held: false,
                    };
                    let shift_tab = KeyDownEvent {
                        keystroke: Keystroke::parse("shift-tab").unwrap(),
                        is_held: false,
                    };
                    let focus_win_10 = nav
                        .focus_handle_of("timeline-focus:atlas-window-10")
                        .expect("10m focus handle")
                        .clone();
                    let focus_win_30 = nav
                        .focus_handle_of("timeline-focus:atlas-window-30")
                        .expect("30m focus handle")
                        .clone();
                    let bounds_10 = nav.bounds_of("timeline-focus:atlas-window-10").unwrap();
                    let bounds_30 = nav.bounds_of("timeline-focus:atlas-window-30").unwrap();

                    // Scroll controls completely off-screen above the viewport, focus 10m, then press Tab.
                    let offscreen_y = -max_scroll;
                    desk.timeline_scroll
                        .set_offset(point(px(0.0), px(offscreen_y)));
                    focus_win_10.focus(window);
                    assert!(
                        f32::from(bounds_30.bottom()) + offscreen_y < f32::from(viewport.top()),
                        "30m segment must start off-screen above viewport before Tab"
                    );

                    desk.on_root_key_at_width(&tab, &ws_nav, 480.0, window, cx);
                    assert!(
                        focus_win_30.is_focused(window),
                        "Tab from 10m must focus 30m"
                    );
                    let after_tab_y = f32::from(desk.timeline_scroll.offset().y);
                    assert!(
                        after_tab_y > offscreen_y,
                        "Tab must scroll Timeline scroller up to reveal 30m: before={offscreen_y}, after={after_tab_y}"
                    );
                    assert!(
                        f32::from(bounds_30.top()) + after_tab_y >= f32::from(viewport.top()) - 0.5
                            && f32::from(bounds_30.bottom()) + after_tab_y
                                <= f32::from(viewport.bottom()) + 0.5,
                        "focused 30m segment must sit inside viewport after Tab: bounds={bounds_30:?}, offset={after_tab_y}, viewport={viewport:?}"
                    );

                    // Scroll off-screen again while 30m is focused, then press Shift+Tab back to 10m.
                    desk.timeline_scroll
                        .set_offset(point(px(0.0), px(offscreen_y)));
                    assert!(
                        f32::from(bounds_10.bottom()) + offscreen_y < f32::from(viewport.top()),
                        "10m segment must start off-screen above viewport before Shift+Tab"
                    );

                    desk.on_root_key_at_width(&shift_tab, &ws_nav, 480.0, window, cx);
                    assert!(
                        focus_win_10.is_focused(window),
                        "Shift+Tab from 30m must focus 10m"
                    );
                    let after_shift_tab_y = f32::from(desk.timeline_scroll.offset().y);
                    assert!(
                        after_shift_tab_y > offscreen_y,
                        "Shift+Tab must scroll Timeline scroller up to reveal 10m: before={offscreen_y}, after={after_shift_tab_y}"
                    );
                    assert!(
                        f32::from(bounds_10.top()) + after_shift_tab_y
                            >= f32::from(viewport.top()) - 0.5
                            && f32::from(bounds_10.bottom()) + after_shift_tab_y
                                <= f32::from(viewport.bottom()) + 0.5,
                        "focused 10m segment must sit inside viewport after Shift+Tab: bounds={bounds_10:?}, offset={after_shift_tab_y}, viewport={viewport:?}"
                    );
                })
                .unwrap();

            done_inner.set(true);
            cx.spawn(async move |cx| {
                let _ = cx.update(|cx| cx.quit());
            })
            .detach();
        });
    assert!(
        done.get(),
        "headless GPUI narrow Timeline Tab reveal test did not finish"
    );
}

#[test]
#[cfg_attr(
    target_os = "linux",
    ignore = "GPUI 0.2.2 Linux headless backend has no windows; covered by Windows CI"
)]
fn keyboard_nav_flag_enables_on_tab_and_clears_on_mouse_down() {
    use gpui::AppContext as _;
    let _guard = HEADLESS_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::TempDir::new().unwrap();
    let done = std::rc::Rc::new(std::cell::Cell::new(false));
    let done_inner = std::rc::Rc::clone(&done);
    gpui::Application::headless()
        .with_assets(crate::assets::DeskAssets)
        .run(move |cx| {
            let win = cx
                .open_window(gpui::WindowOptions::default(), |_, cx| {
                    cx.new(|cx| build_test_desk_view(&dir, cx))
                })
                .unwrap();
            win.update(cx, |desk, window, cx| {
                assert!(!desk.keyboard_nav);
                let tab = gpui::KeyDownEvent {
                    keystroke: gpui::Keystroke::parse("tab").unwrap(),
                    is_held: false,
                };
                desk.on_root_key_at_width(
                    &tab,
                    &super::render::WorkspaceNav::default(),
                    1120.0,
                    window,
                    cx,
                );
                assert!(desk.keyboard_nav, "Tab must enable keyboard_nav");
                desk.on_pointer_down(cx);
                assert!(
                    !desk.keyboard_nav,
                    "Pointer down must clear keyboard_nav so mouse clicks do not leave focus rings"
                );
            })
            .unwrap();
            done_inner.set(true);
            cx.spawn(async move |cx| {
                let _ = cx.update(|cx| cx.quit());
            })
            .detach();
        });
    assert!(done.get(), "headless keyboard_nav test did not finish");
}

#[test]
fn timeline_falls_back_to_latest_earlier_session_and_honors_active_sky_window() {
    use crate::atlas_model::{ProjectId, SkyWindow};
    use crate::flow_model::{SessionTab, session_tabs};

    let now = 3_600_000_u64;
    let sessions = vec![
        SessionTab {
            id: "s-older".into(),
            title: "Older session".into(),
            harness: Some("codex".into()),
            status: Status::Done,
            last_ms: now - 1_800_000, // 30m ago (outside 10m recent bucket, inside 2h)
            last_step_ms: Some(now - 1_800_000),
        },
        SessionTab {
            id: "s-oldest".into(),
            title: "Oldest session".into(),
            harness: Some("claude".into()),
            status: Status::Done,
            last_ms: now - 3_000_000,
            last_step_ms: Some(now - 3_000_000),
        },
    ];
    let tabs = session_tabs(&sessions, None, now);
    assert!(tabs.selected.is_none());
    let (resolved, earlier) = super::atlas_wiring::resolve_timeline_session(&tabs)
        .expect("timeline must fall back to the newest Earlier session when recent is empty");
    assert_eq!(resolved.id, "s-older");
    assert!(earlier);

    // Syncing timelines with the user's selected 2h window requests an idle session 30m old,
    // whereas Min10 alone would skip it unless explicitly selected.
    let (mut ctl, rx) = test_controller();
    let project = ProjectId("/repos/rocky".into());
    ctl.model.apply(working_snapshot(vec![test_agent(
        "s-older",
        Status::Idle,
        now - 1_800_000,
    )]));
    ctl.sync_atlas_timelines(&project, Some(SkyWindow::Hours2), now, None);
    let keys = drain_timelines(&rx);
    assert!(
        keys.iter().any(|key| key.session_id == "s-older"),
        "expected 2h window sync to request 30m-old session timeline, got {keys:?}"
    );
}

#[test]
#[cfg_attr(
    target_os = "linux",
    ignore = "GPUI 0.2.2 Linux headless backend has no windows; covered by Windows CI"
)]
fn slow_tick_notifies_only_when_visible_and_relative_age_changes() {
    use rocky_proto::cards::{Card, CardStatus, Coverage, CoverageState, Importance};

    with_test_desk_window(|desk, _window, cx| {
        let base = 10_000_000u64;
        desk.last_slow_tick_ms = base;
        let req_id = match desk.cards.history.request_first_page(1) {
            ClientMsg::Cards { id, .. } => id,
            _ => unreachable!(),
        };
        let card = Card {
            v: 1,
            card_id: "c-age".into(),
            rev: 1,
            repo_id: "r".into(),
            session_id: "s-age".into(),
            agent_id: String::new(),
            agent_type: String::new(),
            parent_card_id: None,
            root: "/repos/rocky".into(),
            main_root: None,
            branch: None,
            status: CardStatus::Done,
            started_ms: base - 10_000,
            ended_ms: Some(base - 10_000),
            prompt: "Age test".into(),
            prompt_truncated: false,
            importance: Importance::None,
            blocks: Vec::new(),
            more_count: 0,
            reads: Vec::new(),
            reads_more: 0,
            flow: Vec::new(),
            flow_more: 0,
            outside_count: 0,
            coverage: Coverage {
                state: CoverageState::Full,
                reasons: Vec::new(),
            },
            sequence: None,
            cwd: None,
        };
        desk.cards
            .history
            .on_cards(req_id, vec![card], None, vec![]);

        // Hidden window never notifies.
        assert!(!desk.on_slow_tick(false, base + 65_000, cx));

        // 5 seconds later: card is 15s old (still "Just now") and in the same 5m pulse bucket.
        assert!(!desk.on_slow_tick(true, base + 5_000, cx));

        // Settings tab has no relative age text -> never notifies even after 2 minutes.
        desk.ctl.view = View::Settings;
        assert!(!desk.on_slow_tick(true, base + 120_000, cx));

        // Back on Activity: crossing 60s ("Just now" -> "1m ago") notifies once.
        desk.ctl.view = View::Agents;
        assert!(desk.on_slow_tick(true, base + 55_000, cx));
        // Another 5 seconds later (70s old -> still "1m ago") does not notify again.
        assert!(!desk.on_slow_tick(true, base + 60_000, cx));
    });
}

#[test]
#[cfg_attr(
    target_os = "linux",
    ignore = "GPUI 0.2.2 Linux headless backend has no windows; covered by Windows CI"
)]
fn subviews_isolate_activity_scroll_hover_and_virtualize_100_cards() {
    use gpui::{AnyWindowHandle, AppContext, Bounds, WindowBounds, WindowOptions, px, size};
    use rocky_proto::cards::{Card, CardStatus, Coverage, CoverageState, Importance};

    let _guard = HEADLESS_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let done = std::rc::Rc::new(std::cell::Cell::new(false));
    let done_inner = std::rc::Rc::clone(&done);
    gpui::Application::headless()
        .with_assets(crate::assets::DeskAssets)
        .run(move |cx| {
            let dir = tempfile::TempDir::new().unwrap();
            let options = WindowOptions {
                show: false,
                focus: false,
                window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                    None,
                    size(px(1120.), px(720.)),
                    cx,
                ))),
                ..Default::default()
            };
            let handle = cx
                .open_window(options, |_window, cx| {
                    cx.new(|cx| {
                        let mut desk = build_test_desk_view(&dir, cx);
                        desk.viewport_override = Some((1120.0, 720.0));
                        desk.workspace_state.set_inspector_open(true);
                        let req_id = match desk.cards.history.request_first_page(1) {
                            ClientMsg::Cards { id, .. } => id,
                            _ => unreachable!(),
                        };
                        let now = super::now_ms();
                        let cards: Vec<Card> = (0..100)
                            .map(|i| Card {
                                v: 1,
                                card_id: format!("c-{i:03}"),
                                rev: 1,
                                repo_id: "r".into(),
                                session_id: format!("s-{}", i % 10),
                                agent_id: String::new(),
                                agent_type: String::new(),
                                parent_card_id: None,
                                root: format!("/repos/repo-{}", i % 3),
                                main_root: None,
                                branch: Some("main".into()),
                                status: if i % 10 == 0 {
                                    CardStatus::Failed
                                } else {
                                    CardStatus::Done
                                },
                                started_ms: now.saturating_sub((i as u64 + 1) * 10_000),
                                ended_ms: Some(now.saturating_sub((i as u64 + 1) * 10_000)),
                                prompt: format!("Activity item {i}"),
                                prompt_truncated: false,
                                importance: Importance::None,
                                blocks: Vec::new(),
                                more_count: 0,
                                reads: Vec::new(),
                                reads_more: 0,
                                flow: Vec::new(),
                                flow_more: 0,
                                outside_count: 0,
                                coverage: Coverage {
                                    state: CoverageState::Full,
                                    reasons: Vec::new(),
                                },
                                sequence: None,
                                cwd: None,
                            })
                            .collect();
                        desk.cards
                            .history
                            .on_cards(req_id, cards, Some("next".into()), vec![]);
                        desk
                    })
                })
                .unwrap();

            let any_window: AnyWindowHandle = handle.into();
            // Frame 1: initial draw renders every subview once, virtualizing the 100-card feed.
            any_window
                .update(cx, |_, window, cx| {
                    window.draw(cx).clear();
                })
                .unwrap();

            let (title_bar, rail, sidebar, subbar, pulse_bar, activity_feed, inspector, feed_list) =
                handle
                    .read_with(cx, |desk, _| {
                        let sub = desk.subviews.as_ref().expect("subviews created");
                        (
                            sub.title_bar.clone(),
                            sub.rail.clone(),
                            sub.sidebar.clone(),
                            sub.subbar.clone(),
                            sub.pulse_bar.clone(),
                            sub.activity_feed.clone(),
                            sub.inspector.clone(),
                            sub.activity_list_state.clone(),
                        )
                    })
                    .unwrap();

            let counts = |cx: &gpui::App| {
                (
                    title_bar.read(cx).renders,
                    rail.read(cx).renders,
                    sidebar.read(cx).renders,
                    subbar.read(cx).renders,
                    pulse_bar.read(cx).renders,
                    activity_feed.read(cx).renders,
                    inspector.read(cx).renders,
                )
            };
            let first = counts(cx);
            assert_eq!(first, (1, 1, 1, 1, 1, 1, 1));
            let rendered_items = activity_feed.read(cx).last_rendered_item_count.get();
            assert!(
                rendered_items > 0 && rendered_items < 35,
                "expected O(visible) virtualization for 100 cards, rendered {rendered_items} items"
            );

            // Frame 2: simulate scroll/hover inside ActivityFeedView (only activity_feed notified).
            activity_feed.update(cx, |_, cx| cx.notify());
            any_window
                .update(cx, |_, window, cx| {
                    window.draw(cx).clear();
                })
                .unwrap();
            let after_scroll_hover = counts(cx);
            assert_eq!(
                after_scroll_hover,
                (1, 1, 1, 1, 1, 2, 1),
                "scroll/hover in ActivityFeedView must NOT re-render sibling cached views"
            );
            let rendered_items_2 = activity_feed.read(cx).last_rendered_item_count.get();
            assert!(
                rendered_items_2 > 0 && rendered_items_2 < 35,
                "virtualization must remain O(visible) on scroll/hover, rendered {rendered_items_2}"
            );

            // Frame 3: selecting a card updates ActivityFeedView + InspectorView immediately,
            // while TitleBar, Rail, Sidebar, Subbar, and PulseBar stay cached.
            handle
                .update(cx, |desk, window, cx| {
                    desk.on_card_action(CardAction::OpenDetail("c-005".into()), window, cx);
                })
                .unwrap();
            any_window
                .update(cx, |_, window, cx| {
                    window.draw(cx).clear();
                })
                .unwrap();
            let after_select = counts(cx);
            assert_eq!(after_select.0, 1, "TitleBar stays cached on card select");
            assert_eq!(after_select.1, 1, "Rail stays cached on card select");
            assert_eq!(after_select.2, 1, "Sidebar stays cached on card select");
            assert_eq!(after_select.4, 1, "PulseBar stays cached on card select");
            assert_eq!(
                after_select.5, 3,
                "ActivityFeedView re-renders for selection"
            );
            assert_eq!(
                after_select.6, 2,
                "InspectorView re-renders for selected card"
            );

            // Keyboard reveal of an off-screen card scrolls ListState past item 0.
            handle
                .update(cx, |desk, window, cx| {
                    let nav = desk
                        .subviews
                        .as_ref()
                        .unwrap()
                        .activity_nav
                        .borrow()
                        .clone();
                    assert_eq!(nav.rows.len(), 100);
                    nav.focus_and_reveal(80, &desk.activity_scroll, window, cx);
                })
                .unwrap();
            assert!(
                feed_list.logical_scroll_top().item_ix > 0,
                "scroll_to_reveal_item must advance virtual list to reveal row 80"
            );

            // Frame 4: switching filter updates SubbarView and ActivityFeedView cleanly.
            handle
                .update(cx, |desk, window, cx| {
                    desk.on_workspace_action(
                        WorkspaceAction::Filter(StatusFilter::Failed),
                        window,
                        cx,
                    );
                })
                .unwrap();
            any_window
                .update(cx, |_, window, cx| {
                    window.draw(cx).clear();
                })
                .unwrap();
            let after_filter = counts(cx);
            assert!(
                after_filter.3 > after_select.3,
                "SubbarView updates on filter"
            );
            assert!(
                after_filter.5 > after_select.5,
                "ActivityFeedView updates on filter"
            );
            let filtered_rows = handle
                .read_with(cx, |desk, _| {
                    desk.subviews
                        .as_ref()
                        .unwrap()
                        .activity_nav
                        .borrow()
                        .rows
                        .len()
                })
                .unwrap();
            assert_eq!(filtered_rows, 10, "10 of 100 cards are Failed");

            done_inner.set(true);
            cx.spawn(async move |cx| {
                let _ = cx.update(|cx| cx.quit());
            })
            .detach();
        });
    assert!(done.get());
}

#[test]
#[cfg_attr(
    target_os = "linux",
    ignore = "GPUI 0.2.2 Linux headless backend has no windows; covered by Windows CI"
)]
fn earlier_virtual_list_supports_full_keyboard_navigation_and_activation() {
    use super::render::WorkspaceNav;
    use gpui::{
        AnyWindowHandle, AppContext, Application, Bounds, KeyDownEvent, Keystroke, WindowBounds,
        WindowOptions, px, size,
    };
    use rocky_proto::cards::{Card, CardStatus, Coverage, CoverageState, Importance};

    let _guard = HEADLESS_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let done = std::rc::Rc::new(std::cell::Cell::new(false));
    let done_inner = std::rc::Rc::clone(&done);
    Application::headless()
        .with_assets(crate::assets::DeskAssets)
        .run(move |cx| {
            let dir = tempfile::TempDir::new().unwrap();
            let now = super::now_ms();
            let old_base = now.saturating_sub(2 * 60 * 60 * 1000);
            let handle = cx
                .open_window(
                    WindowOptions {
                        show: false,
                        focus: false,
                        window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                            None,
                            size(px(1100.0), px(720.0)),
                            cx,
                        ))),
                        ..Default::default()
                    },
                    |window, cx| {
                        cx.new(|cx| {
                            let mut desk = build_test_desk_view(&dir, cx);
                            desk.viewport_override = Some((1100.0, 720.0));
                            let req_id = match desk.cards.history.request_first_page(1) {
                                ClientMsg::Cards { id, .. } => id,
                                _ => unreachable!(),
                            };
                            let cards: Vec<Card> = (0..18)
                                .map(|i| Card {
                                    v: 1,
                                    card_id: format!("old-{i:02}"),
                                    rev: 1,
                                    repo_id: "r".into(),
                                    session_id: format!("earlier-{i:02}"),
                                    agent_id: String::new(),
                                    agent_type: "claude-code".into(),
                                    parent_card_id: None,
                                    root: "/repos/rocky".into(),
                                    main_root: None,
                                    branch: Some("main".into()),
                                    status: CardStatus::Done,
                                    started_ms: old_base.saturating_sub(i as u64 * 60_000),
                                    ended_ms: Some(old_base.saturating_sub(i as u64 * 60_000)),
                                    prompt: format!("Earlier session {i:02}"),
                                    prompt_truncated: false,
                                    importance: Importance::None,
                                    blocks: Vec::new(),
                                    more_count: 0,
                                    reads: Vec::new(),
                                    reads_more: 0,
                                    flow: Vec::new(),
                                    flow_more: 0,
                                    outside_count: 0,
                                    coverage: Coverage {
                                        state: CoverageState::Full,
                                        reasons: Vec::new(),
                                    },
                                    sequence: None,
                                    cwd: None,
                                })
                                .collect();
                            desk.cards.history.on_cards(req_id, cards, None, vec![]);
                            desk.select_tab(Tab::Flow, window, cx);
                            desk
                        })
                    },
                )
                .unwrap();

            let any_window: AnyWindowHandle = handle.into();
            let draw = |cx: &mut gpui::App| {
                any_window
                    .update(cx, |_, window, cx| {
                        window.draw(cx).clear();
                    })
                    .unwrap();
            };
            // Frame 1 initializes Timeline's active project; then toggle Earlier open like a user.
            draw(cx);
            handle
                .update(cx, |desk, window, cx| {
                    desk.on_workspace_action(WorkspaceAction::ToggleEarlier, window, cx);
                })
                .unwrap();
            draw(cx);

            let (toggle_focus, earlier_handles) = handle
                .read_with(cx, |desk, _| {
                    let nav = desk
                        .subviews
                        .as_ref()
                        .expect("subviews")
                        .sidebar_nav
                        .borrow()
                        .clone()
                        .expect("sidebar nav");
                    let toggle = nav
                        .focus_handle_of("sidebar-focus:flow-earlier-toggle")
                        .expect("toggle handle")
                        .clone();
                    let handles = nav.earlier_focus_handles().to_vec();
                    (toggle, handles)
                })
                .unwrap();
            assert_eq!(
                earlier_handles.len(),
                18,
                "all 18 Earlier sessions must have focus handles"
            );

            let send_key = |key: &str, shift: bool, cx: &mut gpui::App| {
                let mut stroke = Keystroke::parse(key).unwrap();
                stroke.modifiers.shift = shift;
                let ev = KeyDownEvent {
                    keystroke: stroke,
                    is_held: false,
                };
                handle
                    .update(cx, |desk, window, cx| {
                        let nav = WorkspaceNav::default();
                        desk.on_root_key_at_width(&ev, &nav, 1100.0, window, cx);
                    })
                    .unwrap();
                draw(cx);
            };

            // Focus toggle, then Tab through every single Earlier session (including off-screen 10..18).
            any_window
                .update(cx, |_, window, _| toggle_focus.focus(window))
                .unwrap();
            draw(cx);

            for (expected, earlier_handle) in earlier_handles.iter().enumerate() {
                send_key("tab", false, cx);
                let focused = any_window
                    .update(cx, |_, window, _| earlier_handle.is_focused(window))
                    .unwrap();
                assert!(
                    focused,
                    "Tab step {expected} must focus Earlier session {expected}"
                );
            }

            // ArrowUp steps backward inside the virtual list; Home jumps to first; Shift+Tab returns to toggle.
            send_key("up", false, cx);
            let prev_focused = any_window
                .update(cx, |_, window, _| earlier_handles[16].is_focused(window))
                .unwrap();
            assert!(prev_focused, "ArrowUp must focus Earlier[16]");

            send_key("home", false, cx);
            let first_focused = any_window
                .update(cx, |_, window, _| earlier_handles[0].is_focused(window))
                .unwrap();
            assert!(first_focused, "Home must focus the first Earlier session");

            send_key("tab", true, cx);
            let toggle_focused = any_window
                .update(cx, |_, window, _| toggle_focus.is_focused(window))
                .unwrap();
            assert!(
                toggle_focused,
                "Shift+Tab from Earlier[0] must return to toggle"
            );

            // Re-enter via Tab, jump to End (off-screen Earlier[17]), and activate via Enter.
            send_key("tab", false, cx);
            send_key("end", false, cx);
            let last_focused = any_window
                .update(cx, |_, window, _| earlier_handles[17].is_focused(window))
                .unwrap();
            assert!(last_focused, "End must focus the last Earlier session");

            // Backwards Tab landing on an earlier rendered row redirects to the true final session.
            any_window
                .update(cx, |_, window, _| earlier_handles[3].focus(window))
                .unwrap();
            handle
                .update(cx, |desk, window, _| {
                    let nav = desk
                        .subviews
                        .as_ref()
                        .unwrap()
                        .sidebar_nav
                        .borrow()
                        .clone()
                        .unwrap();
                    assert!(nav.reveal_focused_after_tab(true, &desk.sidebar_scroll, window));
                    assert!(earlier_handles[17].is_focused(window));
                })
                .unwrap();

            send_key("enter", false, cx);
            let selected_session = handle
                .read_with(cx, |desk, _| desk.workspace_state.session.clone())
                .unwrap();
            assert_eq!(
                selected_session.as_deref(),
                Some("earlier-17"),
                "Enter on the focused off-screen Earlier session must select it"
            );

            done_inner.set(true);
            cx.spawn(async move |cx| {
                let _ = cx.update(|cx| cx.quit());
            })
            .detach();
        });
    assert!(done.get());
}

#[test]
#[cfg_attr(
    target_os = "linux",
    ignore = "GPUI 0.2.2 Linux headless backend has no windows; covered by Windows CI"
)]
fn desk_view_inbox_two_lane_dock_focus_mode_inspector_and_wire_actions() {
    use gpui::{
        AnyWindowHandle, AppContext, Application, Bounds, WindowBounds, WindowOptions, px, size,
    };
    use rocky_proto::inbox::{
        InboxAction, InboxLane, InboxSummary, RiskyChangeItem, RiskyChangeLane, RiskySeverity,
        RuleTriageItem, RuleTriageKind, RuleTriageLane,
    };

    use crate::inbox_model::{InboxUiAction, SNOOZE_4H_MS, SNOOZE_24H_MS};

    let _guard = HEADLESS_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let done = std::rc::Rc::new(std::cell::Cell::new(false));
    let done_inner = std::rc::Rc::clone(&done);

    Application::headless()
        .with_assets(crate::assets::DeskAssets)
        .run(move |cx| {
            let dir = tempfile::TempDir::new().unwrap();
            let (out_tx, out_rx) = mpsc::channel::<ClientMsg>();
            let (in_tx, in_rx) = mpsc::channel::<Option<ServerMsg>>();

            let handle = cx
                .open_window(
                    WindowOptions {
                        show: false,
                        focus: false,
                        window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                            None,
                            size(px(1120.0), px(720.0)),
                            cx,
                        ))),
                        ..Default::default()
                    },
                    |_window, cx| {
                        cx.new(|cx| {
                            let mut desk = build_test_desk_view(&dir, cx);
                            desk.viewport_override = Some((1120.0, 720.0));
                            desk.ctl.outbox = Some(out_tx.clone());
                            desk.ctl.inbox = Some(in_rx);
                            desk.ctl.set_conn(Conn::Connected);
                            desk
                        })
                    },
                )
                .unwrap();

            let any_window: AnyWindowHandle = handle.into();
            let draw = |cx: &mut gpui::App| {
                any_window
                    .update(cx, |_, window, cx| {
                        window.draw(cx).clear();
                    })
                    .unwrap();
            };
            let pump = |cx: &mut gpui::App| {
                handle
                    .update(cx, |desk, _, cx| {
                        desk.on_inbox(
                            cx,
                            true,
                            WindowSurface {
                                visible: true,
                                width: 1120.0,
                            },
                        );
                    })
                    .unwrap();
            };

            // 1. Snapshot with 0 inbox items auto-hides dock; sidebar registers Inbox shortcut above All repositories.
            in_tx
                .send(Some(ServerMsg::Snapshot {
                    agents: Vec::new(),
                    aggregate: Status::Idle,
                    health: Health::default(),
                    settings: Settings::default(),
                    repo_pending: Vec::new(),
                    translate: TranslateStatus::default(),
                    syntax: Default::default(),
                    inbox: InboxSummary::default(),
                    knowledge_revision: 0,
                }))
                .unwrap();
            pump(cx);
            draw(cx);

            let (dock_visible, sidebar_keys) = handle
                .read_with(cx, |desk, _| {
                    let nav = desk
                        .subviews
                        .as_ref()
                        .unwrap()
                        .sidebar_nav
                        .borrow()
                        .clone()
                        .unwrap();
                    (
                        desk.attention.dock_visible(),
                        nav.registered_keys()
                            .iter()
                            .map(|k| k.to_string())
                            .collect::<Vec<_>>(),
                    )
                })
                .unwrap();
            assert!(!dock_visible, "dock must auto-hide at 0 items");
            let inbox_pos = sidebar_keys
                .iter()
                .position(|k| k == "sidebar-focus:workspace-inbox-focus")
                .expect("inbox shortcut registered");
            let all_pos = sidebar_keys
                .iter()
                .position(|k| k == "sidebar-focus:workspace-all-projects")
                .expect("all repositories registered");
            assert!(
                inbox_pos < all_pos,
                "Needs attention shortcut must appear above All repositories"
            );

            // Drain initial Snapshot queries (Cards + InboxQuery).
            let mut initial_query_id = None;
            while let Ok(msg) = out_rx.try_recv() {
                if let ClientMsg::InboxQuery {
                    id,
                    repo_key,
                    include_snoozed,
                } = msg
                {
                    assert!(repo_key.is_none());
                    assert!(!include_snoozed);
                    initial_query_id = Some(id);
                }
            }
            assert!(
                initial_query_id.is_some(),
                "Snapshot must trigger InboxQuery"
            );

            // 2. InboxUpdated revision bump triggers refresh; InboxSnapshot populates both lanes.
            in_tx
                .send(Some(ServerMsg::InboxUpdated {
                    summary: InboxSummary {
                        revision: 2,
                        risky_count: 1,
                        triage_count: 2,
                    },
                }))
                .unwrap();
            pump(cx);
            let mut refresh_id = None;
            while let Ok(msg) = out_rx.try_recv() {
                if let ClientMsg::InboxQuery { id, .. } = msg {
                    refresh_id = Some(id);
                }
            }
            let refresh_id = refresh_id.expect("InboxUpdated must trigger InboxQuery");

            in_tx
                .send(Some(ServerMsg::InboxSnapshot {
                    id: refresh_id,
                    revision: 2,
                    risky_changes: RiskyChangeLane {
                        cap: 3,
                        items: vec![RiskyChangeItem {
                            id: "risky:c1".into(),
                            repo_key: "/repo-a".into(),
                            repo_name: "repo-a".into(),
                            session_id: "s1".into(),
                            card_id: "c1".into(),
                            title: "Drop fallback error handler".into(),
                            reason_code: "error_handling_removed".into(),
                            reason_summary: "Removed error handling in src/auth.ts.".into(),
                            severity: RiskySeverity::High,
                            affected_paths: vec!["src/auth.ts".into()],
                            created_ms: 1_000,
                            snoozed_until_ms: None,
                            available_actions: vec![
                                InboxAction::Acknowledge,
                                InboxAction::Snooze,
                                InboxAction::NotUseful,
                            ],
                        }],
                        overflow_count: 0,
                        snoozed_count: 1,
                    },
                    rule_triage: RuleTriageLane {
                        cap: 2,
                        items: vec![
                            RuleTriageItem {
                                id: "triage:r1".into(),
                                rule_id: "r1".into(),
                                repo_key: "/repo-a".into(),
                                repo_name: "repo-a".into(),
                                kind: RuleTriageKind::Proposal,
                                tier: "test-anchored".into(),
                                anchor_status: "fresh".into(),
                                statement: "Validate auth tokens before mutating state.".into(),
                                files: vec!["src/auth.ts".into()],
                                created_ms: 2_000,
                                snoozed_until_ms: None,
                                available_actions: vec![
                                    InboxAction::Accept,
                                    InboxAction::Promote,
                                    InboxAction::Retire,
                                    InboxAction::Snooze,
                                    InboxAction::NotUseful,
                                ],
                            },
                            RuleTriageItem {
                                id: "triage:r2".into(),
                                rule_id: "r2".into(),
                                repo_key: "/repo-a".into(),
                                repo_name: "repo-a".into(),
                                kind: RuleTriageKind::Stale,
                                tier: "confirmed".into(),
                                anchor_status: "drifted".into(),
                                statement: "Legacy cache key invariant.".into(),
                                files: vec!["src/cache.ts".into()],
                                created_ms: 1_500,
                                snoozed_until_ms: None,
                                available_actions: vec![
                                    InboxAction::Retire,
                                    InboxAction::Snooze,
                                    InboxAction::NotUseful,
                                ],
                            },
                        ],
                        overflow_count: 3,
                        snoozed_count: 0,
                        batchable: true,
                    },
                }))
                .unwrap();
            pump(cx);
            draw(cx);

            // Render also at narrow viewport (< 760px canvas) to exercise stacked two-lane layout.
            handle
                .update(cx, |desk, _, _| {
                    desk.viewport_override = Some((640.0, 560.0));
                })
                .unwrap();
            draw(cx);
            handle
                .update(cx, |desk, _, _| {
                    desk.viewport_override = Some((1120.0, 720.0));
                })
                .unwrap();
            draw(cx);

            // 3. Collapse and expand dock.
            handle
                .update(cx, |desk, window, cx| {
                    desk.on_inbox_action(InboxUiAction::ToggleCollapsed, window, cx);
                })
                .unwrap();
            draw(cx);
            assert!(
                handle
                    .read_with(cx, |desk, _| desk.attention.collapsed())
                    .unwrap()
            );

            // 4. Enter focus mode from sidebar shortcut -> expands dock & supports include_snoozed toggle.
            handle
                .update(cx, |desk, window, cx| {
                    desk.on_workspace_action(WorkspaceAction::InboxFocus, window, cx);
                })
                .unwrap();
            draw(cx);
            while out_rx.try_recv().is_ok() {}
            handle
                .update(cx, |desk, window, cx| {
                    desk.on_inbox_action(InboxUiAction::ToggleIncludeSnoozed, window, cx);
                })
                .unwrap();
            draw(cx);
            let snooze_query = out_rx.try_recv().expect("include_snoozed query");
            assert!(matches!(
                snooze_query,
                ClientMsg::InboxQuery {
                    include_snoozed: true,
                    repo_key: None,
                    ..
                }
            ));

            // 5. Select Lane 1 risky item -> opens Change Card detail in Right Inspector & emits CardDetail.
            handle
                .update(cx, |desk, window, cx| {
                    desk.on_inbox_action(
                        InboxUiAction::SelectRisky {
                            item_id: "risky:c1".into(),
                            card_id: "c1".into(),
                        },
                        window,
                        cx,
                    );
                })
                .unwrap();
            draw(cx);
            let card_msg = out_rx.try_recv().expect("CardDetail request");
            assert!(matches!(
                card_msg,
                ClientMsg::CardDetail { ref card_id, .. } if card_id == "c1"
            ));
            assert!(
                handle
                    .read_with(cx, |desk, _| desk.workspace_state.inspector_open)
                    .unwrap()
            );

            // Snooze 4h on Lane 1 sends InboxAct with 14_400_000 ms.
            handle
                .update(cx, |desk, window, cx| {
                    desk.on_inbox_action(
                        InboxUiAction::ActSingle {
                            item_id: "risky:c1".into(),
                            lane: InboxLane::RiskyChange,
                            action: InboxAction::Snooze,
                            snooze_ms: Some(SNOOZE_4H_MS),
                            repo_key: Some("/repo-a".into()),
                        },
                        window,
                        cx,
                    );
                })
                .unwrap();
            let act4 = out_rx.try_recv().expect("Snooze 4h act");
            assert!(matches!(
                act4,
                ClientMsg::InboxAct {
                    lane: InboxLane::RiskyChange,
                    action: InboxAction::Snooze,
                    snooze_ms: Some(SNOOZE_4H_MS),
                    ..
                }
            ));

            // 6. Select Lane 2 rule triage item -> opens Rule Triage inspector & sends Snooze 24h + batch Retire.
            handle
                .update(cx, |desk, window, cx| {
                    desk.on_inbox_action(
                        InboxUiAction::SelectTriage {
                            item_id: "triage:r1".into(),
                        },
                        window,
                        cx,
                    );
                })
                .unwrap();
            draw(cx);
            assert!(
                handle
                    .read_with(cx, |desk, _| desk
                        .attention
                        .selected_triage_item()
                        .is_some())
                    .unwrap()
            );

            handle
                .update(cx, |desk, window, cx| {
                    desk.on_inbox_action(
                        InboxUiAction::ActSingle {
                            item_id: "triage:r1".into(),
                            lane: InboxLane::RuleTriage,
                            action: InboxAction::Snooze,
                            snooze_ms: Some(SNOOZE_24H_MS),
                            repo_key: Some("/repo-a".into()),
                        },
                        window,
                        cx,
                    );
                })
                .unwrap();
            let act24 = out_rx.try_recv().expect("Snooze 24h act");
            assert!(matches!(
                act24,
                ClientMsg::InboxAct {
                    lane: InboxLane::RuleTriage,
                    action: InboxAction::Snooze,
                    snooze_ms: Some(SNOOZE_24H_MS),
                    ..
                }
            ));

            handle
                .update(cx, |desk, window, cx| {
                    desk.on_inbox_action(InboxUiAction::SelectAllTriage, window, cx);
                    desk.on_inbox_action(
                        InboxUiAction::BatchAct {
                            action: InboxAction::Retire,
                        },
                        window,
                        cx,
                    );
                })
                .unwrap();
            let batch_msg = out_rx.try_recv().expect("BatchAct retire");
            assert!(matches!(
                batch_msg,
                ClientMsg::InboxBatchAct {
                    action: InboxAction::Retire,
                    ref item_ids,
                    ..
                } if item_ids.len() == 2
            ));

            done_inner.set(true);
            cx.spawn(async move |cx| {
                let _ = cx.update(|cx| cx.quit());
            })
            .detach();
        });
    assert!(done.get());
}

#[test]
fn desk_window_options_requests_linux_client_decorations_and_preserves_windows_macos() {
    use gpui::{Bounds, WindowDecorations, point, px, size};

    let bounds = Bounds::new(point(px(0.0), px(0.0)), size(px(1120.0), px(720.0)));

    // Linux: requests client-side decorations with a transparent titlebar.
    let linux = super::window::desk_window_options(false, bounds, false, true);
    assert_eq!(linux.window_decorations, Some(WindowDecorations::Client));
    let linux_tb = linux.titlebar.expect("linux titlebar options");
    assert!(linux_tb.appears_transparent);
    assert_eq!(
        linux_tb.title.as_ref().map(|t| t.as_ref()),
        Some(crate::ui::title_bar::BRAND_WORDMARK)
    );
    assert!(linux.is_resizable);
    assert!(linux.show);

    // Windows: keeps Win32 custom caption (transparent titlebar, default decorations).
    let windows = super::window::desk_window_options(false, bounds, true, false);
    assert_eq!(windows.window_decorations, None);
    let win_tb = windows.titlebar.expect("windows titlebar options");
    assert!(win_tb.appears_transparent);
    assert!(windows.show);
    let windows_tray = super::window::desk_window_options(true, bounds, true, false);
    assert!(!windows_tray.show);

    // macOS: preserves native titlebar (`appears_transparent = false`, no CSD request).
    let macos = super::window::desk_window_options(false, bounds, false, false);
    assert_eq!(macos.window_decorations, None);
    let mac_tb = macos.titlebar.expect("macos titlebar options");
    assert!(!mac_tb.appears_transparent);
}

#[test]
fn linux_client_vs_server_onboarding_theme_toggle_placement_has_no_duplicate() {
    use crate::ui::onboarding::{
        OnboardingThemeTogglePlacement, onboarding_theme_toggle_placement,
    };
    use crate::ui::title_bar::{CaptionMode, show_title_bar};

    // No duplicate theme toggle when Linux client titlebar is shown.
    assert!(show_title_bar(
        false,
        CaptionMode::LinuxClient.has_custom_caption()
    ));
    assert_eq!(
        onboarding_theme_toggle_placement(true, true),
        OnboardingThemeTogglePlacement::TitleBar
    );
    assert_eq!(
        onboarding_theme_toggle_placement(true, false),
        OnboardingThemeTogglePlacement::TitleBar
    );
    // Embedded toggle when Linux server decorations (or macOS native titlebar) are active.
    assert!(!show_title_bar(
        false,
        CaptionMode::Native.has_custom_caption()
    ));
    assert_eq!(
        onboarding_theme_toggle_placement(false, true),
        OnboardingThemeTogglePlacement::PreviewCorner
    );
    assert_eq!(
        onboarding_theme_toggle_placement(false, false),
        OnboardingThemeTogglePlacement::HeaderInline
    );
}

#[test]
#[cfg_attr(
    target_os = "linux",
    ignore = "GPUI 0.2.2 Linux headless backend has no windows; covered by Windows CI"
)]
fn linux_client_vs_server_decorations_and_onboarding_theme_toggle_render_cleanly() {
    use crate::ui::title_bar::CaptionMode;
    use gpui::{
        AnyWindowHandle, AppContext, Bounds, Decorations, Tiling, WindowBounds, WindowOptions, px,
        size,
    };

    let _guard = HEADLESS_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let done = std::rc::Rc::new(std::cell::Cell::new(false));
    let done_inner = std::rc::Rc::clone(&done);
    gpui::Application::headless()
        .with_assets(crate::assets::DeskAssets)
        .run(move |cx| {
            let dir = tempfile::TempDir::new().unwrap();
            let options = WindowOptions {
                show: false,
                focus: false,
                window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                    None,
                    size(px(1120.), px(720.)),
                    cx,
                ))),
                ..Default::default()
            };
            let handle = cx
                .open_window(options, |_window, cx| {
                    cx.new(|cx| {
                        let mut desk = build_test_desk_view(&dir, cx);
                        desk.ctl.view = View::Onboarding;
                        desk.caption_override = Some((
                            CaptionMode::LinuxClient,
                            Decorations::Client {
                                tiling: Tiling::default(),
                            },
                        ));
                        desk
                    })
                })
                .unwrap();
            let any_window: AnyWindowHandle = handle.into();

            // 1. Linux CSD floating on Onboarding (Dark & Light): renders outer TitleBarView.
            for mode in [ThemeMode::Dark, ThemeMode::Light] {
                handle
                    .update(cx, |desk, _window, cx| {
                        desk.theme_mode = mode;
                        cx.notify();
                    })
                    .unwrap();
                any_window
                    .update(cx, |_, window, cx| {
                        window.draw(cx).clear();
                    })
                    .unwrap();
            }
            let title_bar = handle
                .read_with(cx, |desk, _| {
                    desk.subviews
                        .as_ref()
                        .expect("subviews created")
                        .title_bar
                        .clone()
                })
                .unwrap();
            let renders_after_csd_onboarding = title_bar.read(cx).renders;
            assert_eq!(
                renders_after_csd_onboarding, 2,
                "Linux CSD Onboarding must render TitleBarView in both Dark and Light themes"
            );

            // 2. Linux CSD tiled/maximized on Workspace: re-renders TitleBarView cleanly.
            handle
                .update(cx, |desk, _window, cx| {
                    desk.ctl.view = View::Agents;
                    desk.caption_override = Some((
                        CaptionMode::LinuxClient,
                        Decorations::Client {
                            tiling: Tiling::tiled(),
                        },
                    ));
                    cx.notify();
                })
                .unwrap();
            any_window
                .update(cx, |_, window, cx| {
                    window.draw(cx).clear();
                })
                .unwrap();
            let renders_after_csd_workspace = title_bar.read(cx).renders;
            assert_eq!(
                renders_after_csd_workspace,
                renders_after_csd_onboarding + 1,
                "Linux CSD Workspace must update TitleBarView when tiling/view changes"
            );

            // 3. Runtime fallback to Decorations::Server on Onboarding: omits TitleBarView.
            handle
                .update(cx, |desk, _window, cx| {
                    desk.ctl.view = View::Onboarding;
                    desk.caption_override = Some((CaptionMode::Native, Decorations::Server));
                    cx.notify();
                })
                .unwrap();
            any_window
                .update(cx, |_, window, cx| {
                    window.draw(cx).clear();
                })
                .unwrap();
            assert_eq!(
                title_bar.read(cx).renders,
                renders_after_csd_workspace,
                "Linux Decorations::Server fallback must hide TitleBarView on Onboarding"
            );

            // 4. Windows custom caption remains preserved on Onboarding.
            handle
                .update(cx, |desk, _window, cx| {
                    desk.caption_override = Some((CaptionMode::Windows, Decorations::Server));
                    cx.notify();
                })
                .unwrap();
            any_window
                .update(cx, |_, window, cx| {
                    window.draw(cx).clear();
                })
                .unwrap();
            assert_eq!(
                title_bar.read(cx).renders,
                renders_after_csd_workspace + 1,
                "Windows custom caption must still render TitleBarView on Onboarding"
            );

            done_inner.set(true);
            cx.spawn(async move |cx| {
                let _ = cx.update(|cx| cx.quit());
            })
            .detach();
        });
    assert!(done.get());
}

#[cfg(target_os = "windows")]
#[test]
fn desk_view_knowledge_explorer_categories_filters_pagination_inspector_and_refresh() {
    use gpui::{AnyWindowHandle, AppContext, WindowBounds, WindowOptions, size};
    use rocky_proto::knowledge::{
        KnowledgeAction, KnowledgeCitation, KnowledgeDetail, KnowledgeItem, KnowledgeKind,
        KnowledgeStatusFilter,
    };

    use crate::knowledge_model::KnowledgeUiAction;

    let _guard = HEADLESS_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir().unwrap();
    let done = Rc::new(Cell::new(false));
    let done_inner = Rc::clone(&done);

    gpui::Application::new()
        .with_assets(crate::assets::DeskAssets)
        .run(move |cx: &mut gpui::App| {
            let (out_tx, out_rx) = mpsc::channel();
            let (in_tx, in_rx) = mpsc::channel();
            let options = WindowOptions {
                show: false,
                focus: false,
                window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                    None,
                    size(px(1120.), px(720.)),
                    cx,
                ))),
                ..Default::default()
            };
            let handle = cx
                .open_window(options, |_window, cx| {
                    cx.new(|cx| {
                        let mut desk = build_test_desk_view(&dir, cx);
                        desk.ctl.outbox = Some(out_tx);
                        desk.ctl.inbox = Some(in_rx);
                        desk.ctl.view = View::Agents;
                        desk
                    })
                })
                .unwrap();
            let any_window: AnyWindowHandle = handle.into();

            // 1. Navigate to Tab::Knowledge -> sends initial KnowledgeQuery for Rules.
            handle
                .update(cx, |desk, window, cx| {
                    desk.on_workspace_action(WorkspaceAction::Navigate(Tab::Knowledge), window, cx);
                })
                .unwrap();
            let q1 = out_rx.try_recv().expect("initial KnowledgeQuery");
            let q1_id = match q1 {
                ClientMsg::KnowledgeQuery {
                    id,
                    kind: KnowledgeKind::Rules,
                    status: KnowledgeStatusFilter::All,
                    cursor: None,
                    ..
                } => id,
                other => panic!("expected KnowledgeQuery, got {other:?}"),
            };

            // 2. Feed page 1 with next_cursor and render in wide/narrow + Dark/Light + EN/ID.
            in_tx
                .send(Some(ServerMsg::KnowledgeList {
                    id: q1_id,
                    kind: KnowledgeKind::Rules,
                    items: vec![
                        KnowledgeItem {
                            id: "rule-1".into(),
                            kind: KnowledgeKind::Rules,
                            repo_key: "/repo/a".into(),
                            repo_name: "rocky".into(),
                            title: "Never log secrets".into(),
                            excerpt: "Redact write-only keys from debug logs.".into(),
                            status: "needs_review".into(),
                            tier: Some("proposal".into()),
                            files: vec!["crates/rocky-proto/src/config.rs".into()],
                            created_ms: 1_000,
                            updated_ms: None,
                            attempt_meta: None,
                        },
                        KnowledgeItem {
                            id: "rule-2".into(),
                            kind: KnowledgeKind::Rules,
                            repo_key: "/repo/a".into(),
                            repo_name: "rocky".into(),
                            title: "Keep pipe frames under 64 KiB".into(),
                            excerpt: "Truncate excerpts cleanly.".into(),
                            status: "active".into(),
                            tier: Some("T1".into()),
                            files: vec!["crates/rocky-proto/src/pipe.rs".into()],
                            created_ms: 2_000,
                            updated_ms: None,
                            attempt_meta: None,
                        },
                    ],
                    total_estimate: 3,
                    next_cursor: Some("2".into()),
                    revision: 1,
                }))
                .unwrap();
            handle
                .update(cx, |desk, _window, cx| {
                    desk.on_inbox(
                        cx,
                        true,
                        WindowSurface {
                            visible: true,
                            width: 1120.0,
                        },
                    );
                })
                .unwrap();

            for (mode, lang, vp) in [
                (ThemeMode::Dark, UiLang::En, (1120.0, 720.0)),
                (ThemeMode::Light, UiLang::Id, (560.0, 640.0)),
            ] {
                handle
                    .update(cx, |desk, _window, cx| {
                        desk.theme_mode = mode;
                        desk.ctl.ui_lang = lang;
                        desk.viewport_override = Some(vp);
                        cx.notify();
                    })
                    .unwrap();
                any_window
                    .update(cx, |_, window, cx| {
                        window.draw(cx).clear();
                    })
                    .unwrap();
            }

            // 3. Load more pagination sends cursor "2" and appends item.
            handle
                .update(cx, |desk, window, cx| {
                    desk.viewport_override = Some((1120.0, 720.0));
                    desk.on_knowledge_action(KnowledgeUiAction::LoadMore, window, cx);
                })
                .unwrap();
            let q2_id = match out_rx.try_recv().expect("LoadMore KnowledgeQuery") {
                ClientMsg::KnowledgeQuery {
                    id,
                    cursor: Some(ref c),
                    ..
                } if c == "2" => id,
                other => panic!("expected cursor KnowledgeQuery, got {other:?}"),
            };
            in_tx
                .send(Some(ServerMsg::KnowledgeList {
                    id: q2_id,
                    kind: KnowledgeKind::Rules,
                    items: vec![KnowledgeItem {
                        id: "rule-3".into(),
                        kind: KnowledgeKind::Rules,
                        repo_key: "/repo/a".into(),
                        repo_name: "rocky".into(),
                        title: "Verify citations".into(),
                        excerpt: "Witness quotes must match files.".into(),
                        status: "stale".into(),
                        tier: Some("T1".into()),
                        files: vec![],
                        created_ms: 3_000,
                        updated_ms: None,
                        attempt_meta: None,
                    }],
                    total_estimate: 3,
                    next_cursor: None,
                    revision: 1,
                }))
                .unwrap();
            handle
                .update(cx, |desk, _window, cx| {
                    desk.on_inbox(
                        cx,
                        true,
                        WindowSurface {
                            visible: true,
                            width: 1120.0,
                        },
                    );
                    assert_eq!(desk.knowledge.items().len(), 3);
                })
                .unwrap();

            // 4. Select item -> sends KnowledgeDetail, opens inspector, executes Accept -> KnowledgeAct,
            //    and auto-refreshes on KnowledgeUpdated.
            handle
                .update(cx, |desk, window, cx| {
                    desk.on_knowledge_action(
                        KnowledgeUiAction::SelectItem("rule-1".into()),
                        window,
                        cx,
                    );
                })
                .unwrap();
            let d_id = match out_rx.try_recv().expect("KnowledgeDetail request") {
                ClientMsg::KnowledgeDetail {
                    id,
                    kind: KnowledgeKind::Rules,
                    ref item_id,
                    ..
                } if item_id == "rule-1" => id,
                other => panic!("expected KnowledgeDetail, got {other:?}"),
            };
            in_tx
                .send(Some(ServerMsg::KnowledgeDetail {
                    id: d_id,
                    detail: KnowledgeDetail {
                        id: "rule-1".into(),
                        kind: KnowledgeKind::Rules,
                        repo_key: "/repo/a".into(),
                        repo_name: "rocky".into(),
                        title: "Never log secrets".into(),
                        body: "Always redact write-only API keys.".into(),
                        status: "needs_review".into(),
                        tier: Some("proposal".into()),
                        anchor_status: Some("fresh".into()),
                        files: vec!["crates/rocky-proto/src/config.rs".into()],
                        symbols: vec!["ConfigPatch".into()],
                        citations: vec![KnowledgeCitation {
                            file: "crates/rocky-proto/src/config.rs".into(),
                            line: Some(79),
                            quote: "set_byok_key => [REDACTED]".into(),
                        }],
                        allowed_actions: vec![
                            KnowledgeAction::Accept,
                            KnowledgeAction::Promote,
                            KnowledgeAction::Retire,
                            KnowledgeAction::NotUseful,
                        ],
                        created_ms: 1_000,
                        updated_ms: Some(1_500),
                        attempt_group: None,
                    },
                }))
                .unwrap();
            handle
                .update(cx, |desk, _window, cx| {
                    desk.on_inbox(
                        cx,
                        true,
                        WindowSurface {
                            visible: true,
                            width: 1120.0,
                        },
                    );
                    assert!(desk.workspace_state.inspector_open);
                })
                .unwrap();
            any_window
                .update(cx, |_, window, cx| {
                    window.draw(cx).clear();
                })
                .unwrap();

            handle
                .update(cx, |desk, window, cx| {
                    desk.on_knowledge_action(
                        KnowledgeUiAction::Act {
                            item_id: "rule-1".into(),
                            action: KnowledgeAction::Accept,
                            repo_key: Some("/repo/a".into()),
                        },
                        window,
                        cx,
                    );
                })
                .unwrap();
            let act_id = match out_rx.try_recv().expect("KnowledgeAct request") {
                ClientMsg::KnowledgeAct {
                    id,
                    ref item_id,
                    action: KnowledgeAction::Accept,
                    ..
                } if item_id == "rule-1" => id,
                other => panic!("expected KnowledgeAct, got {other:?}"),
            };
            in_tx
                .send(Some(ServerMsg::Ack {
                    id: act_id,
                    ok: true,
                    error: None,
                    cleanup_errors: 0,
                    notes: vec![],
                }))
                .unwrap();
            in_tx
                .send(Some(ServerMsg::KnowledgeUpdated { revision: 2 }))
                .unwrap();
            handle
                .update(cx, |desk, _window, cx| {
                    desk.on_inbox(
                        cx,
                        true,
                        WindowSurface {
                            visible: true,
                            width: 1120.0,
                        },
                    );
                    assert_eq!(desk.knowledge.revision(), 2);
                })
                .unwrap();
            let refresh_msgs: Vec<ClientMsg> =
                std::iter::from_fn(|| out_rx.try_recv().ok()).collect();
            assert!(
                refresh_msgs
                    .iter()
                    .any(|m| matches!(m, ClientMsg::KnowledgeQuery { .. })),
                "expected auto-refresh KnowledgeQuery after KnowledgeUpdated, got {refresh_msgs:?}"
            );
            assert!(
                refresh_msgs
                    .iter()
                    .any(|m| matches!(m, ClientMsg::KnowledgeDetail { .. })),
                "expected auto-refresh KnowledgeDetail after KnowledgeUpdated, got {refresh_msgs:?}"
            );

            // 5. Category switch to Invariants resets Retired filter and issues fresh query.
            handle
                .update(cx, |desk, window, cx| {
                    desk.on_knowledge_action(
                        KnowledgeUiAction::SelectStatus(KnowledgeStatusFilter::Retired),
                        window,
                        cx,
                    );
                    let _ = out_rx.try_recv();
                    desk.on_knowledge_action(
                        KnowledgeUiAction::SelectKind(KnowledgeKind::Invariants),
                        window,
                        cx,
                    );
                    assert_eq!(desk.knowledge.kind(), KnowledgeKind::Invariants);
                    assert_eq!(desk.knowledge.status(), KnowledgeStatusFilter::All);
                })
                .unwrap();
            assert!(matches!(
                out_rx.try_recv().expect("Invariants KnowledgeQuery"),
                ClientMsg::KnowledgeQuery {
                    kind: KnowledgeKind::Invariants,
                    status: KnowledgeStatusFilter::All,
                    ..
                }
            ));

            done_inner.set(true);
            cx.spawn(async move |cx| {
                let _ = cx.update(|cx| cx.quit());
            })
            .detach();
        });
    assert!(done.get());
}

#[cfg(target_os = "windows")]
#[test]
fn desk_view_settings_packs_ai_decision_watch_and_secret_clearing() {
    use gpui::{AnyWindowHandle, AppContext, WindowBounds, WindowOptions, size};
    use rocky_proto::config::{ConfigPatch, PackAction, PackSummary, PublicDeskConfig};

    use crate::desk_config_model::{DeskConfigUiAction, SecretKeySlot, SettingsTextField};
    use crate::search_input::Key;

    let _guard = HEADLESS_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir().unwrap();
    let done = Rc::new(Cell::new(false));
    let done_inner = Rc::clone(&done);

    gpui::Application::new()
        .with_assets(crate::assets::DeskAssets)
        .run(move |cx: &mut gpui::App| {
            let (out_tx, out_rx) = mpsc::channel();
            let (in_tx, in_rx) = mpsc::channel();
            let options = WindowOptions {
                show: false,
                focus: false,
                window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                    None,
                    size(px(1120.), px(720.)),
                    cx,
                ))),
                ..Default::default()
            };
            let handle = cx
                .open_window(options, |_window, cx| {
                    cx.new(|cx| {
                        let mut desk = build_test_desk_view(&dir, cx);
                        desk.ctl.outbox = Some(out_tx);
                        desk.ctl.inbox = Some(in_rx);
                        desk.ctl.model.set_conn(Conn::Connected);
                        desk.ctl.view = View::Agents;
                        desk
                    })
                })
                .unwrap();
            let any_window: AnyWindowHandle = handle.into();

            // 1. Navigate to Settings -> requests ConfigGet & PackList.
            handle
                .update(cx, |desk, window, cx| {
                    desk.on_workspace_action(WorkspaceAction::Navigate(Tab::Settings), window, cx);
                })
                .unwrap();
            let initial_msgs: Vec<ClientMsg> =
                std::iter::from_fn(|| out_rx.try_recv().ok()).collect();
            let cfg_id = initial_msgs
                .iter()
                .find_map(|m| match m {
                    ClientMsg::ConfigGet { id } => Some(*id),
                    _ => None,
                })
                .expect("ConfigGet sent on opening Settings");
            let pack_id = initial_msgs
                .iter()
                .find_map(|m| match m {
                    ClientMsg::PackList { id } => Some(*id),
                    _ => None,
                })
                .expect("PackList sent on opening Settings");

            // 2. Feed ConfigState & PackList and render in Dark/Light + EN/ID.
            in_tx
                .send(Some(ServerMsg::ConfigState {
                    id: Some(cfg_id),
                    config: PublicDeskConfig {
                        ai_enabled: false,
                        ai_provider: "ollama".into(),
                        ai_model: "qwen2.5:7b".into(),
                        ai_exposure: "sanitized".into(),
                        decision_engine: "heuristic".into(),
                        jev_provider: Some("typesafe".into()),
                        watch_notify: false,
                        check_registry: true,
                        byok_provider: "openai".into(),
                        byok_endpoint: "https://api.openai.com/v1".into(),
                        byok_model: "gpt-4o-mini".into(),
                        has_byok_key: false,
                        has_jev_key: true,
                        has_openrouter_key: false,
                        jev_key_env_override: false,
                        openrouter_key_env_override: true,
                    },
                }))
                .unwrap();
            in_tx
                .send(Some(ServerMsg::PackList {
                    id: Some(pack_id),
                    packs: vec![
                        PackSummary {
                            id: "rust-core".into(),
                            name: "Rust Core".into(),
                            version: "1.0.0".into(),
                            language: "rust".into(),
                            concept_count: 18,
                            installed: false,
                            installed_version: None,
                        },
                        PackSummary {
                            id: "ts-core".into(),
                            name: "TypeScript Core".into(),
                            version: "1.1.0".into(),
                            language: "typescript".into(),
                            concept_count: 24,
                            installed: true,
                            installed_version: Some("1.1.0".into()),
                        },
                    ],
                }))
                .unwrap();
            handle
                .update(cx, |desk, _window, cx| {
                    desk.on_inbox(
                        cx,
                        true,
                        WindowSurface {
                            visible: true,
                            width: 1120.0,
                        },
                    );
                })
                .unwrap();
            for (mode, lang) in [
                (ThemeMode::Dark, UiLang::En),
                (ThemeMode::Light, UiLang::Id),
            ] {
                handle
                    .update(cx, |desk, _window, cx| {
                        desk.theme_mode = mode;
                        desk.ctl.ui_lang = lang;
                        cx.notify();
                    })
                    .unwrap();
                any_window
                    .update(cx, |_, window, cx| {
                        window.draw(cx).clear();
                    })
                    .unwrap();
            }

            // 3. Syntax Pack Add & Remove actions.
            handle
                .update(cx, |desk, _window, cx| {
                    desk.on_desk_config_action(
                        DeskConfigUiAction::PackAct {
                            pack_id: "rust-core".into(),
                            action: PackAction::Add,
                        },
                        cx,
                    );
                    desk.on_desk_config_action(
                        DeskConfigUiAction::PackAct {
                            pack_id: "ts-core".into(),
                            action: PackAction::Remove,
                        },
                        cx,
                    );
                })
                .unwrap();
            assert!(matches!(
                out_rx.try_recv().unwrap(),
                ClientMsg::PackAct {
                    ref pack_id,
                    action: PackAction::Add,
                    ..
                } if pack_id == "rust-core"
            ));
            assert!(matches!(
                out_rx.try_recv().unwrap(),
                ClientMsg::PackAct {
                    ref pack_id,
                    action: PackAction::Remove,
                    ..
                } if pack_id == "ts-core"
            ));

            // 4. Config toggles: AI enabled, Watch notify, Check registry, Decision engine.
            handle
                .update(cx, |desk, _window, cx| {
                    desk.on_desk_config_action(DeskConfigUiAction::ToggleAiEnabled, cx);
                    desk.on_desk_config_action(DeskConfigUiAction::ToggleWatchNotify, cx);
                    desk.on_desk_config_action(DeskConfigUiAction::ToggleCheckRegistry, cx);
                    desk.on_desk_config_action(
                        DeskConfigUiAction::SetDecisionEngine("jev".into()),
                        cx,
                    );
                })
                .unwrap();
            assert!(matches!(
                out_rx.try_recv().unwrap(),
                ClientMsg::ConfigSet {
                    patch: ConfigPatch {
                        ai_enabled: Some(true),
                        ..
                    },
                    ..
                }
            ));
            assert!(matches!(
                out_rx.try_recv().unwrap(),
                ClientMsg::ConfigSet {
                    patch: ConfigPatch {
                        watch_notify: Some(true),
                        ..
                    },
                    ..
                }
            ));
            assert!(matches!(
                out_rx.try_recv().unwrap(),
                ClientMsg::ConfigSet {
                    patch: ConfigPatch {
                        check_registry: Some(false),
                        ..
                    },
                    ..
                }
            ));
            assert!(matches!(
                out_rx.try_recv().unwrap(),
                ClientMsg::ConfigSet {
                    patch: ConfigPatch {
                        decision_engine: Some(ref e),
                        ..
                    },
                    ..
                } if e == "jev"
            ));

            // 5. Secret buffers clear immediately on submit AND on leaving Settings.
            handle
                .update(cx, |desk, window, cx| {
                    desk.desk_config
                        .apply_field_key(SettingsTextField::ByokKey, Key::Char("sk-live-secret"));
                    desk.desk_config
                        .apply_field_key(SettingsTextField::JevKey, Key::Char("ts-unsaved-secret"));
                    desk.desk_config.apply_field_key(
                        SettingsTextField::OpenRouterKey,
                        Key::Char("or-unsaved-secret"),
                    );
                    desk.on_desk_config_action(
                        DeskConfigUiAction::SaveSecret(SecretKeySlot::Byok),
                        cx,
                    );
                    assert!(!desk.desk_config.secret_has_input(SecretKeySlot::Byok));
                    assert!(desk.desk_config.secret_has_input(SecretKeySlot::Jev));
                    assert!(desk.desk_config.secret_has_input(SecretKeySlot::OpenRouter));

                    desk.on_workspace_action(WorkspaceAction::Navigate(Tab::Knowledge), window, cx);
                    assert!(!desk.desk_config.secret_has_input(SecretKeySlot::Jev));
                    assert!(!desk.desk_config.secret_has_input(SecretKeySlot::OpenRouter));
                })
                .unwrap();
            assert!(matches!(
                out_rx.try_recv().unwrap(),
                ClientMsg::ConfigSet {
                    patch: ConfigPatch {
                        set_byok_key: Some(ref k),
                        ..
                    },
                    ..
                } if k == "sk-live-secret"
            ));

            done_inner.set(true);
            cx.spawn(async move |cx| {
                let _ = cx.update(|cx| cx.quit());
            })
            .detach();
        });
    assert!(done.get());
}

fn build_100_test_cards(now: u64) -> Vec<rocky_proto::cards::Card> {
    use rocky_proto::cards::{Card, CardStatus, Coverage, CoverageState, Importance};

    (0..100)
        .map(|i| Card {
            v: 1,
            card_id: format!("c-{i:03}"),
            rev: 1,
            repo_id: "r".into(),
            session_id: format!("s-{}", i % 10),
            agent_id: String::new(),
            agent_type: String::new(),
            parent_card_id: None,
            root: format!("/repos/repo-{}", i % 3),
            main_root: None,
            branch: Some("main".into()),
            status: if i % 10 == 0 {
                CardStatus::Failed
            } else {
                CardStatus::Done
            },
            started_ms: now.saturating_sub((i as u64 + 1) * 10_000),
            ended_ms: Some(now.saturating_sub((i as u64 + 1) * 10_000)),
            prompt: format!("Activity item {i}"),
            prompt_truncated: false,
            importance: Importance::None,
            blocks: Vec::new(),
            more_count: 0,
            reads: Vec::new(),
            reads_more: 0,
            flow: Vec::new(),
            flow_more: 0,
            outside_count: 0,
            coverage: Coverage {
                state: CoverageState::Full,
                reasons: Vec::new(),
            },
            sequence: None,
            cwd: None,
        })
        .collect()
}

fn build_test_syntax_glossary() -> rocky_proto::pipe::SyntaxGlossary {
    use rocky_proto::pipe::{GlossaryEntry, LocalizedText, PackInfo, SyntaxGlossary};

    SyntaxGlossary {
        packs: vec![PackInfo {
            id: "rust".into(),
            version: "1.0.0".into(),
            pinned: true,
        }],
        entries: vec![GlossaryEntry {
            concept: 20,
            pack: "rust@1.0.0".into(),
            title: LocalizedText {
                en: "Option type".into(),
                id: "Tipe Option".into(),
            },
            summary: LocalizedText {
                en: "Summary".into(),
                id: "Ringkasan".into(),
            },
            best_practice: LocalizedText {
                en: "Practice".into(),
                id: "Praktik".into(),
            },
            recall: None,
            link: "https://example.com/docs".into(),
        }],
    }
}

fn build_test_working_agent(now: u64) -> rocky_proto::pipe::AgentStatus {
    use rocky_proto::pipe::{AgentKey, AgentStatus, RepoInfo, Status};

    AgentStatus {
        key: AgentKey {
            session_id: "s-live".into(),
            agent_id: String::new(),
        },
        agent_type: None,
        status: Status::Working,
        action: None,
        summary: None,
        description: None,
        failures: 0,
        last_event_ms: now,
        quiet_10m: false,
        repo: RepoInfo {
            root: Some("/repos/repo-0".into()),
            main_root: None,
            name: "repo-0".into(),
            branch: Some("main".into()),
        },
        prompt: None,
        harness: None,
    }
}

fn build_test_settled_health() -> rocky_proto::pipe::Health {
    use rocky_proto::pipe::{ConsentState, Health, SetupHealth};

    Health {
        setup: SetupHealth {
            consent_state: ConsentState::Approved,
            ..SetupHealth::default()
        },
        ..Health::default()
    }
}

fn build_test_syntax_note(
    id: &str,
    card_id: &str,
    emitted_ms: u64,
) -> rocky_proto::syntax::SyntaxNote {
    use rocky_proto::pipe::{AgentKey, DiffSyntaxNote};
    use rocky_proto::syntax::SyntaxNote;

    SyntaxNote {
        note_id: id.into(),
        key: AgentKey {
            session_id: "s-live".into(),
            agent_id: String::new(),
        },
        card_id: card_id.into(),
        file_rel: "src/main.rs".into(),
        edit_ms: emitted_ms.saturating_sub(10),
        emitted_ms,
        line_no: 12,
        line: "let value = 1;".into(),
        notes: vec![DiffSyntaxNote {
            concept: 20,
            span: [4, 9],
            symbol: None,
        }],
        recall: None,
        relations: Vec::new(),
    }
}

#[test]
fn on_inbox_scopes_revisions_and_display_timestamp_headless() {
    use gpui::AppContext;
    use rocky_proto::pipe::StatusOp;

    let _guard = HEADLESS_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let done = std::rc::Rc::new(std::cell::Cell::new(false));
    let done_inner = std::rc::Rc::clone(&done);

    gpui::Application::headless().run(move |cx| {
        let dir = tempfile::TempDir::new().unwrap();
        let (out_tx, _out_rx) = mpsc::channel::<ClientMsg>();
        let (in_tx, in_rx) = mpsc::channel::<Option<ServerMsg>>();
        let now = super::now_ms();
        let cards = build_100_test_cards(now);
        let detail_card = cards[5].clone();

        let desk = cx.new(|cx| {
            let mut desk = build_test_desk_view(&dir, cx);
            desk.ctl.outbox = Some(out_tx);
            desk.ctl.inbox = Some(in_rx);
            desk.ctl.set_conn(Conn::Connected);
            desk.display_now_ms = now;
            desk.last_clock_minute = now / 60_000;
            desk.workspace_state.set_inspector_open(true);
            desk.syntax_glossary.replace(build_test_syntax_glossary());
            let _ = desk.ctl.model.apply(ServerMsg::Status {
                op: StatusOp::Upsert,
                agent: build_test_working_agent(now),
            });
            let req_id = match desk.cards.history.request_first_page(1) {
                ClientMsg::Cards { id, .. } => id,
                _ => unreachable!(),
            };
            desk.cards
                .history
                .on_cards(req_id, cards, Some("next".into()), vec![]);
            let detail_req = crate::cards_nav::open_detail(
                &mut desk.ctl.view,
                &mut desk.card_detail,
                &mut desk.block_diff,
                detail_card.card_id.clone(),
                42,
                None,
            );
            assert!(detail_req.is_some());
            desk.ensure_subviews(cx);
            desk.on_desk_notified(cx);
            desk
        });

        let (sidebar, activity_feed, inspector) = desk.read_with(cx, |desk, _| {
            let sub = desk.subviews.as_ref().expect("subviews created");
            (
                sub.sidebar.clone(),
                sub.activity_feed.clone(),
                sub.inspector.clone(),
            )
        });

        let snapshot_state = |cx: &gpui::App| {
            let d = desk.read(cx);
            (
                d.display_now_ms,
                d.detail_revision,
                d.syntax_revision,
                sidebar.read(cx).sync_invalidations,
                activity_feed.read(cx).sync_invalidations,
                inspector.read(cx).sync_invalidations,
                activity_feed.read(cx).remeasure_splices,
            )
        };
        let baseline = snapshot_state(cx);
        assert_eq!(
            baseline.6, 0,
            "initial sync builds items without remeasure splice"
        );

        let surface = WindowSurface {
            visible: true,
            width: 1120.0,
        };

        // 1. Unrelated daemon messages must NOT change display_now_ms, detail_revision,
        // syntax_revision, subview invalidations, or trigger any remeasure splice.
        in_tx
            .send(Some(ServerMsg::Health {
                health: build_test_settled_health(),
            }))
            .unwrap();
        in_tx
            .send(Some(ServerMsg::KnowledgeUpdated { revision: 1 }))
            .unwrap();
        desk.update(cx, |desk, cx| {
            desk.on_inbox(cx, true, surface);
            desk.on_desk_notified(cx);
        });
        assert_eq!(
            snapshot_state(cx),
            baseline,
            "unrelated messages must keep revisions, timestamp, subviews, and splice count unchanged"
        );

        // 2. ServerMsg::CardDetail increments detail_revision and invalidates ONLY InspectorView.
        in_tx
            .send(Some(ServerMsg::CardDetail {
                id: 42,
                card: detail_card,
                snippets: Vec::new(),
                translations: Vec::new(),
                pending: Vec::new(),
            }))
            .unwrap();
        desk.update(cx, |desk, cx| {
            desk.on_inbox(cx, true, surface);
            desk.on_desk_notified(cx);
        });
        let after_detail = snapshot_state(cx);
        assert_eq!(
            after_detail.0, baseline.0,
            "display_now_ms unchanged on CardDetail"
        );
        assert_eq!(
            after_detail.1,
            baseline.1 + 1,
            "detail_revision incremented on CardDetail"
        );
        assert_eq!(
            after_detail.2, baseline.2,
            "syntax_revision unchanged on CardDetail"
        );
        assert_eq!(
            after_detail.3, baseline.3,
            "SidebarView stays cached on CardDetail"
        );
        assert_eq!(
            after_detail.4, baseline.4,
            "ActivityFeedView stays cached on CardDetail"
        );
        assert_eq!(
            after_detail.5,
            baseline.5 + 1,
            "InspectorView invalidated on CardDetail"
        );
        assert_eq!(
            after_detail.6, baseline.6,
            "zero remeasure splices on CardDetail"
        );

        // 3. Admitting a ServerMsg::SyntaxNote increments syntax_revision and invalidates ONLY ActivityFeedView.
        in_tx
            .send(Some(ServerMsg::SyntaxNote {
                note: build_test_syntax_note("n-1", "c-live-1", super::now_ms()),
            }))
            .unwrap();
        desk.update(cx, |desk, cx| {
            desk.on_inbox(cx, true, surface);
            desk.on_desk_notified(cx);
        });
        let after_note = snapshot_state(cx);
        assert_eq!(
            after_note.0, after_detail.0,
            "display_now_ms unchanged on SyntaxNote"
        );
        assert_eq!(
            after_note.1, after_detail.1,
            "detail_revision unchanged on SyntaxNote"
        );
        assert_eq!(
            after_note.2,
            after_detail.2 + 1,
            "syntax_revision incremented on SyntaxNote"
        );
        assert_eq!(
            after_note.3, after_detail.3,
            "SidebarView stays cached on SyntaxNote"
        );
        assert_eq!(
            after_note.4,
            after_detail.4 + 1,
            "ActivityFeedView invalidated on SyntaxNote"
        );
        assert_eq!(
            after_note.5, after_detail.5,
            "InspectorView stays cached on SyntaxNote"
        );
        assert_eq!(
            after_note.6,
            after_detail.6 + 1,
            "legitimate syntax note splices once"
        );

        // 4. Settling/pruning the shown note (window hidden) increments syntax_revision only.
        desk.update(cx, |desk, cx| {
            desk.on_inbox(
                cx,
                false,
                WindowSurface {
                    visible: false,
                    width: 1120.0,
                },
            );
            desk.on_desk_notified(cx);
        });
        let after_settle = snapshot_state(cx);
        assert_eq!(
            after_settle.0, after_note.0,
            "display_now_ms unchanged on settle"
        );
        assert_eq!(
            after_settle.1, after_note.1,
            "detail_revision unchanged on settle"
        );
        assert_eq!(
            after_settle.2,
            after_note.2 + 1,
            "syntax_revision incremented on settle"
        );
        assert_eq!(
            after_settle.3, after_note.3,
            "SidebarView stays cached on settle"
        );
        assert_eq!(
            after_settle.4,
            after_note.4 + 1,
            "ActivityFeedView invalidated on settle"
        );
        assert_eq!(
            after_settle.5, after_note.5,
            "InspectorView stays cached on settle"
        );

        // 5. Clock minute boundary updates display_now_ms when history/agents exist.
        desk.update(cx, |desk, cx| {
            desk.last_clock_minute = (super::now_ms() / 60_000).saturating_sub(1);
            desk.display_now_ms = desk.display_now_ms.saturating_sub(1_000);
            let before_ts = desk.display_now_ms;
            desk.on_inbox(cx, true, surface);
            assert!(
                desk.display_now_ms > before_ts,
                "minute boundary with history must refresh display_now_ms"
            );
        });

        done_inner.set(true);
        cx.spawn(async move |cx| {
            let _ = cx.update(|cx| cx.quit());
        })
        .detach();
    });
    assert!(done.get());
}

#[test]
fn bench_inbox_10hz_burst_100_cards() {
    use gpui::AppContext;
    use rocky_proto::pipe::StatusOp;

    let _guard = HEADLESS_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let done = std::rc::Rc::new(std::cell::Cell::new(false));
    let done_inner = std::rc::Rc::clone(&done);

    gpui::Application::headless().run(move |cx| {
        let dir = tempfile::TempDir::new().unwrap();
        let (out_tx, _out_rx) = mpsc::channel::<ClientMsg>();
        let (in_tx, in_rx) = mpsc::channel::<Option<ServerMsg>>();
        let now = super::now_ms();
        let cards = build_100_test_cards(now);
        let detail_card = cards[5].clone();

        let desk = cx.new(|cx| {
            let mut desk = build_test_desk_view(&dir, cx);
            desk.ctl.outbox = Some(out_tx);
            desk.ctl.inbox = Some(in_rx);
            desk.ctl.set_conn(Conn::Connected);
            desk.display_now_ms = now;
            desk.last_clock_minute = now / 60_000;
            desk.workspace_state.set_inspector_open(true);
            desk.syntax_glossary.replace(build_test_syntax_glossary());
            let _ = desk.ctl.model.apply(ServerMsg::Status {
                op: StatusOp::Upsert,
                agent: build_test_working_agent(now),
            });
            let req_id = match desk.cards.history.request_first_page(1) {
                ClientMsg::Cards { id, .. } => id,
                _ => unreachable!(),
            };
            desk.cards
                .history
                .on_cards(req_id, cards, Some("next".into()), vec![]);
            let _ = crate::cards_nav::open_detail(
                &mut desk.ctl.view,
                &mut desk.card_detail,
                &mut desk.block_diff,
                detail_card.card_id.clone(),
                100,
                None,
            );
            desk.ensure_subviews(cx);
            desk.on_desk_notified(cx);
            desk
        });

        let (sidebar, activity_feed, inspector) = desk.read_with(cx, |desk, _| {
            let sub = desk.subviews.as_ref().expect("subviews created");
            (
                sub.sidebar.clone(),
                sub.activity_feed.clone(),
                sub.inspector.clone(),
            )
        });

        let base_sidebar = sidebar.read(cx).sync_invalidations;
        let base_feed = activity_feed.read(cx).sync_invalidations;
        let base_inspector = inspector.read(cx).sync_invalidations;
        let base_splices = activity_feed.read(cx).remeasure_splices;
        let surface = WindowSurface {
            visible: true,
            width: 1120.0,
        };

        let start = std::time::Instant::now();
        // Simulate a 5-second 10 Hz burst (50 ticks): 46 unrelated Health/KnowledgeUpdated
        // messages, 2 CardDetail replies, 1 SyntaxNote admission, and 1 SyntaxNote settle.
        for tick in 0..50u64 {
            match tick {
                10 | 30 => {
                    let req_id = 100 + tick;
                    desk.update(cx, |desk, _| {
                        let _ = crate::cards_nav::open_detail(
                            &mut desk.ctl.view,
                            &mut desk.card_detail,
                            &mut desk.block_diff,
                            format!("c-{:03}", (tick / 10) as usize),
                            req_id,
                            None,
                        );
                    });
                    let mut card = detail_card.clone();
                    card.card_id = format!("c-{:03}", (tick / 10) as usize);
                    in_tx
                        .send(Some(ServerMsg::CardDetail {
                            id: req_id,
                            card,
                            snippets: Vec::new(),
                            translations: Vec::new(),
                            pending: Vec::new(),
                        }))
                        .unwrap();
                }
                20 => {
                    in_tx
                        .send(Some(ServerMsg::SyntaxNote {
                            note: build_test_syntax_note(
                                "n-bench",
                                "c-live-bench",
                                super::now_ms(),
                            ),
                        }))
                        .unwrap();
                }
                40 => {
                    // Hidden surface settles the note.
                    desk.update(cx, |desk, cx| {
                        desk.on_inbox(
                            cx,
                            false,
                            WindowSurface {
                                visible: false,
                                width: 1120.0,
                            },
                        );
                        desk.on_desk_notified(cx);
                    });
                    continue;
                }
                _ if tick % 2 == 0 => {
                    in_tx
                        .send(Some(ServerMsg::Health {
                            health: build_test_settled_health(),
                        }))
                        .unwrap();
                }
                _ => {
                    in_tx
                        .send(Some(ServerMsg::KnowledgeUpdated { revision: tick }))
                        .unwrap();
                }
            }
            desk.update(cx, |desk, cx| {
                desk.on_inbox(cx, true, surface);
                desk.on_desk_notified(cx);
            });
        }
        let elapsed = start.elapsed();

        let sidebar_inv = sidebar.read(cx).sync_invalidations - base_sidebar;
        let feed_inv = activity_feed.read(cx).sync_invalidations - base_feed;
        let inspector_inv = inspector.read(cx).sync_invalidations - base_inspector;
        let splices = activity_feed.read(cx).remeasure_splices - base_splices;

        eprintln!(
            "[bench_inbox_10hz_burst_100_cards] 50 ticks elapsed={elapsed:?} \
             sidebar_invalidations={sidebar_inv} feed_invalidations={feed_inv} \
             inspector_invalidations={inspector_inv} remeasure_splices={splices}"
        );

        assert_eq!(
            sidebar_inv, 0,
            "unrelated burst must never invalidate SidebarView"
        );
        assert_eq!(
            inspector_inv, 2,
            "InspectorView must only invalidate on the 2 CardDetail updates"
        );
        assert_eq!(
            feed_inv, 4,
            "ActivityFeedView must only invalidate on the 2 selection changes + 2 syntax note events"
        );
        assert_eq!(
            splices, 2,
            "ActivityFeedView must only splice on the 2 syntax note events (0 on 46 unrelated messages)"
        );

        done_inner.set(true);
        cx.spawn(async move |cx| {
            let _ = cx.update(|cx| cx.quit());
        })
        .detach();
    });
    assert!(done.get());
}

#[test]
#[cfg_attr(
    target_os = "linux",
    ignore = "GPUI 0.2.2 Linux headless backend has no windows; covered by Windows CI"
)]
fn subviews_stay_cached_on_unrelated_inbox_messages_and_scope_detail_syntax_updates() {
    use gpui::{AnyWindowHandle, AppContext, Bounds, WindowBounds, WindowOptions, px, size};
    use rocky_proto::pipe::StatusOp;

    let _guard = HEADLESS_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let done = std::rc::Rc::new(std::cell::Cell::new(false));
    let done_inner = std::rc::Rc::clone(&done);

    gpui::Application::headless()
        .with_assets(crate::assets::DeskAssets)
        .run(move |cx| {
            let dir = tempfile::TempDir::new().unwrap();
            let (out_tx, _out_rx) = mpsc::channel::<ClientMsg>();
            let (in_tx, in_rx) = mpsc::channel::<Option<ServerMsg>>();
            let now = super::now_ms();
            let cards = build_100_test_cards(now);
            let detail_card = cards[5].clone();

            let options = WindowOptions {
                show: false,
                focus: false,
                window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                    None,
                    size(px(1120.), px(720.)),
                    cx,
                ))),
                ..Default::default()
            };
            let handle = cx
                .open_window(options, |_window, cx| {
                    cx.new(|cx| {
                        let mut desk = build_test_desk_view(&dir, cx);
                        desk.viewport_override = Some((1120.0, 720.0));
                        desk.ctl.outbox = Some(out_tx);
                        desk.ctl.inbox = Some(in_rx);
                        desk.ctl.set_conn(Conn::Connected);
                        desk.display_now_ms = now;
                        desk.last_clock_minute = now / 60_000;
                        desk.workspace_state.set_inspector_open(true);
                        desk.syntax_glossary.replace(build_test_syntax_glossary());
                        let _ = desk.ctl.model.apply(ServerMsg::Status {
                            op: StatusOp::Upsert,
                            agent: build_test_working_agent(now),
                        });
                        let req_id = match desk.cards.history.request_first_page(1) {
                            ClientMsg::Cards { id, .. } => id,
                            _ => unreachable!(),
                        };
                        desk.cards
                            .history
                            .on_cards(req_id, cards, Some("next".into()), vec![]);
                        let _ = crate::cards_nav::open_detail(
                            &mut desk.ctl.view,
                            &mut desk.card_detail,
                            &mut desk.block_diff,
                            detail_card.card_id.clone(),
                            42,
                            None,
                        );
                        desk
                    })
                })
                .unwrap();

            let any_window: AnyWindowHandle = handle.into();
            let draw = |cx: &mut gpui::App| {
                any_window
                    .update(cx, |_, window, cx| {
                        window.draw(cx).clear();
                    })
                    .unwrap();
            };

            // Frame 1: initial render of all cached subviews.
            draw(cx);
            let (sidebar, activity_feed, inspector) = handle
                .read_with(cx, |desk, _| {
                    let sub = desk.subviews.as_ref().expect("subviews created");
                    (
                        sub.sidebar.clone(),
                        sub.activity_feed.clone(),
                        sub.inspector.clone(),
                    )
                })
                .unwrap();

            let counts = |cx: &gpui::App| {
                let (ts, d_rev, s_rev) = handle
                    .read_with(cx, |d, _| {
                        (d.display_now_ms, d.detail_revision, d.syntax_revision)
                    })
                    .unwrap();
                (
                    ts,
                    d_rev,
                    s_rev,
                    sidebar.read(cx).renders,
                    activity_feed.read(cx).renders,
                    inspector.read(cx).renders,
                    activity_feed.read(cx).remeasure_splices,
                )
            };
            let surface = WindowSurface {
                visible: true,
                width: 1120.0,
            };
            let first = counts(cx);
            assert_eq!((first.3, first.4, first.5), (1, 1, 1));
            assert_eq!(first.6, 0);

            // Frame 2: unrelated daemon messages keep all three cached views untouched.
            in_tx
                .send(Some(ServerMsg::Health {
                    health: build_test_settled_health(),
                }))
                .unwrap();
            in_tx
                .send(Some(ServerMsg::KnowledgeUpdated { revision: 1 }))
                .unwrap();
            handle
                .update(cx, |desk, _, cx| desk.on_inbox(cx, true, surface))
                .unwrap();
            draw(cx);
            assert_eq!(
                counts(cx),
                first,
                "unrelated daemon messages must not redraw SidebarView, ActivityFeedView, or InspectorView"
            );

            // Frame 3: ServerMsg::CardDetail redraws InspectorView only.
            in_tx
                .send(Some(ServerMsg::CardDetail {
                    id: 42,
                    card: detail_card,
                    snippets: Vec::new(),
                    translations: Vec::new(),
                    pending: Vec::new(),
                }))
                .unwrap();
            handle
                .update(cx, |desk, _, cx| desk.on_inbox(cx, true, surface))
                .unwrap();
            draw(cx);
            let after_detail = counts(cx);
            assert_eq!(after_detail.0, first.0);
            assert_eq!(after_detail.1, first.1 + 1);
            assert_eq!(after_detail.2, first.2);
            assert_eq!(after_detail.3, 1, "SidebarView stays cached on CardDetail");
            assert_eq!(
                after_detail.4, 1,
                "ActivityFeedView stays cached on CardDetail"
            );
            assert_eq!(after_detail.5, 2, "InspectorView redraws on CardDetail");
            assert_eq!(after_detail.6, 0, "no remeasure splice on CardDetail");

            // Frame 4: admitting ServerMsg::SyntaxNote redraws ActivityFeedView only.
            in_tx
                .send(Some(ServerMsg::SyntaxNote {
                    note: build_test_syntax_note("n-win-1", "c-live-1", super::now_ms()),
                }))
                .unwrap();
            handle
                .update(cx, |desk, _, cx| desk.on_inbox(cx, true, surface))
                .unwrap();
            draw(cx);
            let after_note = counts(cx);
            assert_eq!(after_note.0, after_detail.0);
            assert_eq!(after_note.1, after_detail.1);
            assert_eq!(after_note.2, after_detail.2 + 1);
            assert_eq!(after_note.3, 1, "SidebarView stays cached on SyntaxNote");
            assert_eq!(after_note.4, 2, "ActivityFeedView redraws on SyntaxNote");
            assert_eq!(after_note.5, 2, "InspectorView stays cached on SyntaxNote");

            // Frame 5: settling the shown SyntaxNote redraws ActivityFeedView only.
            handle
                .update(cx, |desk, _, cx| {
                    desk.on_inbox(
                        cx,
                        false,
                        WindowSurface {
                            visible: false,
                            width: 1120.0,
                        },
                    );
                })
                .unwrap();
            draw(cx);
            let after_settle = counts(cx);
            assert_eq!(after_settle.1, after_note.1);
            assert_eq!(after_settle.2, after_note.2 + 1);
            assert_eq!(after_settle.3, 1, "SidebarView stays cached on settle");
            assert_eq!(after_settle.4, 3, "ActivityFeedView redraws on settle");
            assert_eq!(after_settle.5, 2, "InspectorView stays cached on settle");

            done_inner.set(true);
            cx.spawn(async move |cx| {
                let _ = cx.update(|cx| cx.quit());
            })
            .detach();
        });
    assert!(done.get());
}

#[test]
fn repo_banner_state_changes_invalidate_activity_feed_and_remeasure_banner_slot() {
    use crate::ui::setup_settings::SettingsAction;
    use gpui::{AppContext, ListOffset, px};
    use rocky_proto::pipe::{PendingRepo, StatusOp};

    let _guard = HEADLESS_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let done = std::rc::Rc::new(std::cell::Cell::new(false));
    let done_inner = std::rc::Rc::clone(&done);

    gpui::Application::headless().run(move |cx| {
        let dir = tempfile::TempDir::new().unwrap();
        let (out_tx, out_rx) = mpsc::channel::<ClientMsg>();
        let (in_tx, in_rx) = mpsc::channel::<Option<ServerMsg>>();
        let now = super::now_ms();
        let cards = build_100_test_cards(now);
        let alpha = PendingRepo {
            key: "k-alpha".to_string(),
            main: "/repos/alpha".to_string(),
            name: "alpha".to_string(),
        };
        let beta = PendingRepo {
            key: "k-beta".to_string(),
            main: "/repos/beta".to_string(),
            name: "beta".to_string(),
        };
        let gamma = PendingRepo {
            key: "k-gamma".to_string(),
            main: "/repos/gamma".to_string(),
            name: "gamma".to_string(),
        };

        let desk = cx.new(|cx| {
            let mut desk = build_test_desk_view(&dir, cx);
            desk.ctl.outbox = Some(out_tx);
            desk.ctl.inbox = Some(in_rx);
            desk.ctl.set_conn(Conn::Connected);
            desk.display_now_ms = now;
            desk.last_clock_minute = now / 60_000;
            desk.workspace_state.set_inspector_open(true);
            let _ = desk.ctl.model.apply(ServerMsg::Status {
                op: StatusOp::Upsert,
                agent: build_test_working_agent(now),
            });
            let req_id = match desk.cards.history.request_first_page(1) {
                ClientMsg::Cards { id, .. } => id,
                _ => unreachable!(),
            };
            desk.cards
                .history
                .on_cards(req_id, cards, Some("next".into()), vec![]);
            desk.setup.on_server_msg(&ServerMsg::RepoPending {
                repos: vec![alpha.clone()],
            });
            desk.ensure_subviews(cx);
            desk.on_desk_notified(cx);
            desk
        });

        let (sidebar, activity_feed, inspector) = desk.read_with(cx, |desk, _| {
            let sub = desk.subviews.as_ref().expect("subviews created");
            (
                sub.sidebar.clone(),
                sub.activity_feed.clone(),
                sub.inspector.clone(),
            )
        });

        let surface = WindowSurface {
            visible: true,
            width: 1120.0,
        };
        let scrolled = ListOffset {
            item_ix: 5,
            offset_in_item: px(12.0),
        };
        activity_feed.read(cx).list_state().scroll_to(scrolled);

        let snapshot = |cx: &gpui::App| {
            let top = activity_feed.read(cx).list_state().logical_scroll_top();
            (
                sidebar.read(cx).sync_invalidations,
                activity_feed.read(cx).sync_invalidations,
                inspector.read(cx).sync_invalidations,
                activity_feed.read(cx).remeasure_splices,
                (top.item_ix, f32::from(top.offset_in_item)),
            )
        };
        let base = snapshot(cx);
        assert_eq!(
            base.3, 0,
            "initial render must not trigger a remeasure splice"
        );
        assert_eq!(base.4, (5, 12.0));

        // 1. Unrelated daemon ticks keep invalidations and remeasure splices at zero.
        in_tx
            .send(Some(ServerMsg::Health {
                health: build_test_settled_health(),
            }))
            .unwrap();
        in_tx
            .send(Some(ServerMsg::KnowledgeUpdated { revision: 1 }))
            .unwrap();
        desk.update(cx, |desk, cx| {
            desk.on_inbox(cx, true, surface);
            desk.on_desk_notified(cx);
        });
        assert_eq!(
            snapshot(cx),
            base,
            "unrelated daemon ticks must keep sync_invalidations and remeasure_splices at zero"
        );

        let recv_repo_decision = |expected_root: &str, expected_allow: bool| -> u64 {
            while let Ok(msg) = out_rx.try_recv() {
                if let ClientMsg::RepoDecision { id, root, allow } = msg {
                    assert_eq!(root, expected_root);
                    assert_eq!(allow, expected_allow);
                    return id;
                }
            }
            panic!("expected RepoDecision({expected_root}, allow={expected_allow}) in outbox");
        };

        // 2. Clicking Allow starts RequestKind::RepoAllow, invalidating and remeasuring banner slot.
        desk.update(cx, |desk, cx| {
            desk.handle_setup_action(SettingsAction::RepoAllow(alpha.main.clone()), cx);
            desk.on_desk_notified(cx);
        });
        let allow_req_id = recv_repo_decision(&alpha.main, true);
        let after_allow = snapshot(cx);
        assert_eq!(
            after_allow.0, base.0,
            "SidebarView stays cached on Allow click"
        );
        assert_eq!(
            after_allow.1,
            base.1 + 1,
            "ActivityFeedView must invalidate on Allow click"
        );
        assert_eq!(
            after_allow.2, base.2,
            "InspectorView stays cached on Allow click"
        );
        assert_eq!(
            after_allow.3,
            base.3 + 1,
            "ActivityFeedView must remeasure banner slot on Allow click"
        );
        assert_eq!(
            after_allow.4,
            (5, 12.0),
            "banner slot splice must preserve scroll offset"
        );

        // 3. Failed daemon ack clears in-flight state and shows Control::Repo error.
        in_tx
            .send(Some(ServerMsg::Ack {
                id: allow_req_id,
                ok: false,
                error: Some("permission denied".to_string()),
                cleanup_errors: 0,
                notes: Vec::new(),
            }))
            .unwrap();
        desk.update(cx, |desk, cx| {
            desk.on_inbox(cx, true, surface);
            desk.on_desk_notified(cx);
        });
        let after_error = snapshot(cx);
        assert_eq!(
            after_error.1,
            after_allow.1 + 1,
            "ActivityFeedView must invalidate on Control::Repo error"
        );
        assert_eq!(
            after_error.3,
            after_allow.3 + 1,
            "ActivityFeedView must remeasure banner slot on Control::Repo error"
        );
        assert_eq!(after_error.4, (5, 12.0));

        // 4. Clicking No starts RequestKind::RepoDecline and clears the previous error.
        desk.update(cx, |desk, cx| {
            desk.handle_setup_action(SettingsAction::RepoRevoke(alpha.main.clone()), cx);
            desk.on_desk_notified(cx);
        });
        let decline_req_id = recv_repo_decision(&alpha.main, false);
        let after_decline = snapshot(cx);
        assert_eq!(
            after_decline.1,
            after_error.1 + 1,
            "ActivityFeedView must invalidate on No click"
        );
        assert_eq!(
            after_decline.3,
            after_error.3 + 1,
            "ActivityFeedView must remeasure banner slot on No click"
        );
        assert_eq!(after_decline.4, (5, 12.0));

        // 5. Daemon error after No click invalidates and remeasures again.
        in_tx
            .send(Some(ServerMsg::Ack {
                id: decline_req_id,
                ok: false,
                error: Some("write failed".to_string()),
                cleanup_errors: 0,
                notes: Vec::new(),
            }))
            .unwrap();
        desk.update(cx, |desk, cx| {
            desk.on_inbox(cx, true, surface);
            desk.on_desk_notified(cx);
        });
        let after_decline_error = snapshot(cx);
        assert_eq!(after_decline_error.1, after_decline.1 + 1);
        assert_eq!(after_decline_error.3, after_decline.3 + 1);
        assert_eq!(after_decline_error.4, (5, 12.0));

        // 6. Same-length pending repo swap (alpha -> beta) invalidates and remeasures.
        in_tx
            .send(Some(ServerMsg::RepoPending {
                repos: vec![beta.clone()],
            }))
            .unwrap();
        desk.update(cx, |desk, cx| {
            desk.on_inbox(cx, true, surface);
            desk.on_desk_notified(cx);
        });
        let after_swap = snapshot(cx);
        assert_eq!(
            after_swap.1,
            after_decline_error.1 + 1,
            "same-length pending repo swap must invalidate ActivityFeedView"
        );
        assert_eq!(
            after_swap.3,
            after_decline_error.3 + 1,
            "same-length pending repo swap must remeasure banner slot"
        );
        assert_eq!(after_swap.4, (5, 12.0));

        // 7. Simultaneous activity_gen (structure_changed) + banner_sig update while
        // has_banners remains true still remeasures the FeedItem::Banners slot.
        let mut second_agent = build_test_working_agent(now + 1_000);
        second_agent.key.agent_id = "agent-live-2".to_string();
        in_tx
            .send(Some(ServerMsg::Status {
                op: StatusOp::Upsert,
                agent: second_agent,
            }))
            .unwrap();
        in_tx
            .send(Some(ServerMsg::RepoPending { repos: vec![gamma] }))
            .unwrap();
        desk.update(cx, |desk, cx| {
            desk.on_inbox(cx, true, surface);
            desk.on_desk_notified(cx);
        });
        let after_simultaneous = snapshot(cx);
        assert_eq!(
            after_simultaneous.1,
            after_swap.1 + 1,
            "simultaneous structure + banner update must invalidate ActivityFeedView"
        );
        assert_eq!(
            after_simultaneous.3,
            after_swap.3 + 1,
            "simultaneous structure + banner update must still splice FeedItem::Banners"
        );

        // 8. Unrelated daemon ticks after banner updates remain zero-invalidation and zero-splice.
        in_tx
            .send(Some(ServerMsg::Health {
                health: build_test_settled_health(),
            }))
            .unwrap();
        in_tx
            .send(Some(ServerMsg::KnowledgeUpdated { revision: 2 }))
            .unwrap();
        desk.update(cx, |desk, cx| {
            desk.on_inbox(cx, true, surface);
            desk.on_desk_notified(cx);
        });
        assert_eq!(
            snapshot(cx),
            after_simultaneous,
            "unrelated daemon ticks after banner updates must not invalidate or splice"
        );

        done_inner.set(true);
        cx.spawn(async move |cx| {
            let _ = cx.update(|cx| cx.quit());
        })
        .detach();
    });
    assert!(done.get());
}
