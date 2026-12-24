use rocky_proto::pipe::{Action, Outcome, ServerMsg, Status, StatusOp, TimelineKind};

use super::tests::{agent, key, snapshot, step_entry, timeline_msg};
use super::*;
use crate::view::Model;

#[test]
fn final_review_working_to_idle_enters_grace() {
    let working = agent("interrupted", "", Status::Working, 1_000);
    let key = working.key.clone();
    let mut selected = LiveSelection::new(workspace_project(&working), key.clone());
    let mut model = Model::new();
    model.apply(snapshot(vec![working.clone()]));
    let mut linger = SessionLinger::new(50);
    let idle = ServerMsg::Status {
        op: StatusOp::Upsert,
        agent: AgentStatus {
            status: Status::Idle,
            last_event_ms: 1_010,
            ..working
        },
    };
    linger.observe(&idle, model.agents(), 2_000);
    selected.track_grace(&linger, &model, 2_000, Some(&idle));
    model.apply(idle);
    assert_eq!(model.agents()[&key].status, Status::Idle);
    assert_eq!(
        linger.get(&key, 2_049).map(|(_, state)| state),
        Some(GraceState::Stopped)
    );
    assert_eq!(
        selected.detail(&model, UiLang::En, 2_049).unwrap().grace,
        Some(GraceState::Stopped)
    );
    assert!(linger.get(&key, 2_050).is_none());
    assert!(!selected.is_visible(&model, 2_050));
}

#[test]
fn final_review_absent_live_timeline_stays_distinct_from_empty_reply() {
    let child = agent("session", "child", Status::Working, 1_000);
    for (lang, loading, empty) in [
        (UiLang::En, "Loading timeline…", "No steps recorded"),
        (UiLang::Id, "Memuat linimasa…", "Langkah tidak tercatat"),
    ] {
        assert_eq!(
            live_detail(&child, None, lang, None, false, false).timeline_notice(lang),
            Some(loading)
        );
        assert_eq!(
            live_detail(&child, Some(&[]), lang, None, false, false).timeline_notice(lang),
            Some(empty)
        );
        let step = step_entry(
            900,
            TimelineKind::Tool,
            Some("Read"),
            Some("src/lib.rs"),
            None,
            None,
        );
        assert_eq!(
            live_detail(&child, Some(&[step]), lang, None, false, false).timeline_notice(lang),
            None
        );
    }
}

fn apply_selected(
    model: &mut Model,
    linger: &mut SessionLinger,
    selected: &mut LiveSelection,
    msg: ServerMsg,
    now_ms: u64,
) {
    linger.observe_inbox(&msg, model.agents(), now_ms, 1);
    selected.track_grace(linger, model, now_ms, Some(&msg));
    model.apply(msg);
}

fn child_grace(entries: Vec<TimelineEntry>) -> (Model, SessionLinger, LiveSelection, AgentStatus) {
    let mut child = agent("session", "child", Status::Working, 1_000);
    child.action = Some(Action {
        tool_name: "Bash".into(),
        target_path: None,
        tool_use_id: None,
        command: Some(GRACE_COMMAND.into()),
    });
    child.description = Some("Inspect the project".into());
    let mut model = Model::new();
    model.apply(snapshot(vec![child.clone()]));
    model.set_inspected(Some(child.key.clone()));
    model.apply(timeline_msg(child.key.clone(), entries));
    let mut linger = SessionLinger::default();
    let mut selected = LiveSelection::new(workspace_project(&child), child.key.clone());
    let ended = ServerMsg::Status {
        op: StatusOp::Upsert,
        agent: AgentStatus {
            status: Status::Done,
            last_event_ms: 1_100,
            ..child.clone()
        },
    };
    apply_selected(&mut model, &mut linger, &mut selected, ended, 2_000);
    (model, linger, selected, child)
}

const GRACE_COMMAND: &str = "echo recorded command";

fn grace_command(text: Option<&str>) -> TimelineEntry {
    step_entry(
        1_050,
        TimelineKind::Tool,
        Some("Bash"),
        text,
        Some(Outcome::Ok),
        None,
    )
}

#[test]
fn residual_review_child_grace_displays_a_late_timeline_for_its_selected_turn() {
    let (mut model, mut linger, mut selected, child) = child_grace(vec![]);
    assert_eq!(
        selected
            .detail(&model, UiLang::En, 2_000)
            .unwrap()
            .timeline_notice(UiLang::En),
        Some("No steps recorded")
    );
    let reply = timeline_msg(child.key.clone(), vec![grace_command(Some(GRACE_COMMAND))]);
    apply_selected(&mut model, &mut linger, &mut selected, reply, 2_010);
    let expected = Some(vec![(1_050, GRACE_COMMAND.into())]);
    assert_eq!(
        selected.detail(&model, UiLang::En, 2_010).unwrap().steps,
        expected
    );

    let key = child.key.clone();
    let next = ServerMsg::Status {
        op: StatusOp::Upsert,
        agent: AgentStatus {
            last_event_ms: 1_200,
            ..child
        },
    };
    apply_selected(&mut model, &mut linger, &mut selected, next, 2_020);
    let next_reply = timeline_msg(
        key,
        vec![TimelineEntry {
            ms: 1_220,
            ..grace_command(Some("echo next turn"))
        }],
    );
    apply_selected(&mut model, &mut linger, &mut selected, next_reply, 2_030);
    assert_eq!(
        selected.detail(&model, UiLang::En, 2_030).unwrap().steps,
        expected
    );
}

#[test]
fn residual_review_grace_reply_stops_at_the_pinned_turn_finish() {
    let (mut model, mut linger, mut selected, child) = child_grace(vec![]);
    assert_eq!(selected.grace().unwrap().finished_ms, Some(1_100));
    let finished_next = ServerMsg::Status {
        op: StatusOp::Upsert,
        agent: AgentStatus {
            status: Status::Done,
            last_event_ms: 1_350,
            ..child.clone()
        },
    };
    apply_selected(&mut model, &mut linger, &mut selected, finished_next, 2_010);

    let next_step = TimelineEntry {
        ms: 1_300,
        ..grace_command(Some("echo next turn"))
    };
    let reply = timeline_msg(
        child.key.clone(),
        vec![
            grace_command(Some(GRACE_COMMAND)),
            step_entry(1_100, TimelineKind::SubagentStop, None, None, None, None),
            step_entry(1_100, TimelineKind::SubagentStart, None, None, None, None),
            next_step.clone(),
        ],
    );
    apply_selected(&mut model, &mut linger, &mut selected, reply, 2_020);
    let expected = Some(vec![(1_050, GRACE_COMMAND.into())]);
    assert_eq!(
        selected.detail(&model, UiLang::En, 2_020).unwrap().steps,
        expected
    );

    let mut reopened = LiveSelection::new(workspace_project(&child), child.key.clone());
    reopened.track_grace(&linger, &model, 2_020, None);
    assert_eq!(
        reopened.detail(&model, UiLang::En, 2_020).unwrap().steps,
        expected
    );

    let later_only = timeline_msg(child.key, vec![next_step]);
    apply_selected(&mut model, &mut linger, &mut selected, later_only, 2_030);
    assert_eq!(
        selected.detail(&model, UiLang::En, 2_030).unwrap().steps,
        expected
    );
}

#[test]
fn residual_review_disabling_tool_text_immediately_scrubs_the_grace_timeline() {
    use rocky_proto::settings::Settings;

    let read_command = step_entry(
        1_070,
        TimelineKind::Tool,
        Some("Read"),
        Some("private command carried by Read"),
        None,
        None,
    );
    let entries = vec![grace_command(Some(GRACE_COMMAND)), read_command];
    let (mut model, mut linger, mut selected, child) = child_grace(entries.clone());
    assert_eq!(
        selected
            .detail(&model, UiLang::En, 2_000)
            .unwrap()
            .steps
            .unwrap()[0]
            .1,
        GRACE_COMMAND
    );
    let settings = ServerMsg::Settings {
        settings: Settings {
            tool_text: false,
            ..Settings::default()
        },
    };
    apply_selected(&mut model, &mut linger, &mut selected, settings, 2_010);
    let expected = Some(vec![(1_050, "Bash".into()), (1_070, "Read".into())]);
    assert_eq!(
        selected.detail(&model, UiLang::Id, 2_010).unwrap().steps,
        expected
    );

    // A queued reply can still carry the text captured before the setting took effect.
    let reply = timeline_msg(child.key.clone(), entries);
    apply_selected(&mut model, &mut linger, &mut selected, reply, 2_020);
    assert_eq!(
        selected.detail(&model, UiLang::Id, 2_020).unwrap().steps,
        expected
    );

    let on = ServerMsg::Settings {
        settings: Settings::default(),
    };
    apply_selected(&mut model, &mut linger, &mut selected, on, 2_030);
    let mut reopened = LiveSelection::new(workspace_project(&child), child.key);
    reopened.track_grace(&linger, &model, 2_030, None);
    assert_eq!(
        reopened.detail(&model, UiLang::Id, 2_030).unwrap().steps,
        expected
    );
}

#[test]
fn residual_review_daemon_scrubbed_reply_keeps_a_custom_tool_path() {
    use rocky_proto::settings::Settings;

    let (mut model, mut linger, mut selected, child) = child_grace(vec![]);
    let off = ServerMsg::Settings {
        settings: Settings {
            tool_text: false,
            ..Settings::default()
        },
    };
    apply_selected(&mut model, &mut linger, &mut selected, off.clone(), 2_010);
    let reply = ServerMsg::Timeline {
        id: 2,
        key: child.key,
        entries: vec![
            grace_command(None),
            step_entry(
                1_070,
                TimelineKind::Tool,
                Some("CustomFileTool"),
                Some("src/lib.rs"),
                None,
                None,
            ),
        ],
    };
    apply_selected(&mut model, &mut linger, &mut selected, reply, 2_020);
    apply_selected(&mut model, &mut linger, &mut selected, off, 2_030);
    assert_eq!(
        selected.detail(&model, UiLang::En, 2_030).unwrap().steps,
        Some(vec![(1_050, "Bash".into()), (1_070, "src/lib.rs".into())])
    );
}

#[test]
fn residual_review_offline_grace_keeps_steps_newer_than_the_last_status() {
    let working = agent("offline", "", Status::Working, 1_000);
    let mut model = Model::new();
    model.apply(snapshot(vec![working.clone()]));
    model.set_inspected(Some(working.key.clone()));
    let entries = vec![grace_command(Some(GRACE_COMMAND))];
    model.apply(timeline_msg(working.key.clone(), entries.clone()));
    let mut linger = SessionLinger::default();
    let mut selected = LiveSelection::new(workspace_project(&working), working.key.clone());
    let expected = Some(vec![(1_050, GRACE_COMMAND.into())]);
    assert_eq!(
        selected.detail(&model, UiLang::En, 1_900).unwrap().steps,
        expected
    );

    let removed = ServerMsg::Status {
        op: StatusOp::Remove,
        agent: working.clone(),
    };
    apply_selected(&mut model, &mut linger, &mut selected, removed, 2_000);
    let detail = selected.detail(&model, UiLang::En, 2_000).unwrap();
    assert_eq!(detail.grace, Some(GraceState::Offline));
    assert_eq!(detail.steps, expected);

    let reply = timeline_msg(
        working.key,
        vec![
            TimelineEntry {
                ms: 1_030,
                ..grace_command(Some("echo earlier step"))
            },
            entries[0].clone(),
            TimelineEntry {
                ms: 1_070,
                ..grace_command(Some("echo unobserved step"))
            },
        ],
    );
    apply_selected(&mut model, &mut linger, &mut selected, reply, 2_010);
    assert_eq!(
        selected.detail(&model, UiLang::En, 2_010).unwrap().steps,
        Some(vec![
            (1_030, "echo earlier step".into()),
            (1_050, GRACE_COMMAND.into()),
        ])
    );
}

#[test]
fn residual_review_disabling_tool_text_scrubs_cached_grace_status() {
    use rocky_proto::settings::Settings;

    let (mut model, mut linger, mut selected, child) = child_grace(vec![]);
    let off = ServerMsg::Settings {
        settings: Settings {
            tool_text: false,
            ..Settings::default()
        },
    };
    apply_selected(&mut model, &mut linger, &mut selected, off, 2_010);

    let listed = linger.get(&child.key, 2_010).unwrap().0;
    let pinned = &selected.grace().unwrap().agent;
    for cached in [listed, pinned] {
        let action = cached.action.as_ref().unwrap();
        assert_eq!(action.tool_name, "Bash");
        assert_eq!(action.command, None);
        assert_eq!(cached.description, None);
    }
}

#[test]
fn residual_review_scrubbed_timeline_reply_replaces_text_in_grace() {
    let (mut model, mut linger, mut selected, child) =
        child_grace(vec![grace_command(Some(GRACE_COMMAND))]);
    let scrubbed = timeline_msg(child.key, vec![grace_command(None)]);
    apply_selected(&mut model, &mut linger, &mut selected, scrubbed, 2_010);
    assert_eq!(
        selected.detail(&model, UiLang::En, 2_010).unwrap().steps,
        Some(vec![(1_050, "Bash".into())])
    );
}

#[test]
fn workspace_review_disabling_change_cards_scrubs_a_grace_prompt() {
    use rocky_proto::pipe::PromptText;
    use rocky_proto::settings::Settings;

    let mut model = Model::new();
    let mut running = agent("one", "", Status::Working, 1_000);
    running.prompt = Some(PromptText {
        text: "private live prompt".into(),
        truncated: false,
    });
    model.apply(snapshot(vec![running.clone()]));
    let mut linger = SessionLinger::default();
    let mut selected = LiveSelection::new(workspace_project(&running), running.key.clone());
    let mut ended = running.clone();
    ended.status = Status::Done;
    let ended = ServerMsg::Status {
        op: StatusOp::Upsert,
        agent: ended,
    };
    linger.observe(&ended, model.agents(), 2_000);
    selected.track_grace(&linger, &model, 2_000, Some(&ended));
    model.apply(ended);
    assert!(linger.get(&running.key, 2_000).unwrap().0.prompt.is_some());

    let off = ServerMsg::Settings {
        settings: Settings {
            cards: false,
            ..Settings::default()
        },
    };
    linger.observe(&off, model.agents(), 2_100);
    selected.track_grace(&linger, &model, 2_100, Some(&off));
    model.apply(off);
    let (cached, grace) = linger.get(&running.key, 2_100).unwrap();
    assert_eq!(grace, GraceState::JustFinished);
    assert!(cached.prompt.is_none());
    assert!(model.agents()[&running.key].prompt.is_none());
    assert!(
        !selected
            .detail(&model, UiLang::En, 2_100)
            .unwrap()
            .prompt_clean
            .contains("private live prompt")
    );
    assert!(
        !live_detail(cached, Some(&[]), UiLang::En, Some(grace), false, false)
            .prompt_clean
            .contains("private live prompt")
    );
}

#[test]
fn workspace_review_remove_keeps_last_working_status_without_extending_its_grace() {
    let mut linger = SessionLinger::default();
    let running = agent("gone", "", Status::Working, 1_000);
    let removed = ServerMsg::Status {
        op: StatusOp::Remove,
        agent: running.clone(),
    };
    linger.observe(&removed, &BTreeMap::new(), 2_000);
    linger.observe(&removed, &BTreeMap::new(), 2_100);
    assert_eq!(
        linger.get(&running.key, 13_999),
        Some((&running, GraceState::Offline))
    );
    assert_eq!(linger.get(&running.key, 14_000), None);
}

#[test]
fn workspace_review_permission_tool_is_projected_as_an_activity_note() {
    let mut waiting = agent("waiting", "", Status::NeedsYou, 1_000);
    waiting.summary = Some("Bash".into());
    let detail = live_detail(&waiting, Some(&[]), UiLang::En, None, false, false);
    assert_eq!(detail.status_note.as_deref(), Some("Bash"));
    assert_eq!(detail.summary.status, Status::NeedsYou);
}

#[test]
fn workspace_offline_card_stays_in_scope_through_grace_and_leaves_on_expiry() {
    use crate::cards_model::{ActivityId, CardsModel, workspace_project};

    let mut model = Model::new();
    let running = agent("one", "", Status::Working, 1_000);
    let project = workspace_project(&running);
    model.apply(snapshot(vec![running.clone()]));
    let cards = CardsModel::new();
    let mut linger = SessionLinger::default();
    let empty = snapshot(Vec::new());
    linger.observe(&empty, model.agents(), 2_000);
    model.apply(empty);
    let rows = cards.activity(
        UiLang::En,
        (Some(&project), Some("one")),
        model.agents(),
        &linger,
        13_999,
    );
    assert_eq!(rows.len(), 1);
    assert_eq!(
        rows[0].id,
        ActivityId::Live(project.clone(), running.key.clone())
    );
    assert_eq!(rows[0].grace, Some(GraceState::Offline));
    assert_eq!(rows[0].summary.status, Status::Working);
    assert!(
        cards
            .activity(
                UiLang::En,
                (Some(&project), Some("two")),
                model.agents(),
                &linger,
                13_999
            )
            .is_empty()
    );
    assert!(linger.expire(14_000));
    assert!(
        cards
            .activity(
                UiLang::En,
                (Some(&project), Some("one")),
                model.agents(),
                &linger,
                14_000
            )
            .is_empty()
    );

    let again = snapshot(vec![running]);
    linger.observe(&again, model.agents(), 14_001);
    model.apply(again);
    let rows = cards.activity(
        UiLang::En,
        (Some(&project), Some("one")),
        model.agents(),
        &linger,
        14_001,
    );
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].grace, None);
}

#[test]
fn workspace_ended_and_offline_sessions_linger_then_expire() {
    let mut model = Model::new();
    let a = agent("one", "", Status::Working, 1_000);
    let b = agent("two", "", Status::NeedsYou, 1_100);
    model.apply(snapshot(vec![a.clone(), b.clone()]));
    let mut linger = SessionLinger::default();
    let ended = ServerMsg::Status {
        op: StatusOp::Upsert,
        agent: agent("one", "", Status::Ended, 2_000),
    };
    linger.observe(&ended, model.agents(), 2_000);
    model.apply(ended);
    let removed = ServerMsg::Status {
        op: StatusOp::Remove,
        agent: b.clone(),
    };
    linger.observe(&removed, model.agents(), 2_500);
    let state = |key, at| linger.get(key, at).map(|(_, state)| state);
    assert_eq!(state(&a.key, 13_999), Some(GraceState::JustFinished));
    assert_eq!(state(&a.key, 14_000), None);
    assert_eq!(state(&b.key, 14_499), Some(GraceState::Offline));
    assert_eq!(state(&b.key, 14_500), None);

    let mut shorter = SessionLinger::new(10);
    shorter.observe(&removed, model.agents(), 2_500);
    assert_eq!(shorter.get(&b.key, 2_509), Some((&b, GraceState::Offline)));
    assert_eq!(shorter.get(&b.key, 2_510), None);
}

#[test]
fn model_caches_active_timelines_and_drops_on_completion() {
    let mut model = Model::new();
    let k1 = key("S1", "");
    let k2 = key("S2", "");

    model.apply(snapshot(vec![
        agent("S1", "", Status::Working, 50_000),
        agent("S2", "", Status::Done, 40_000),
    ]));

    // Active unopened key stores timeline; done unopened key drops it.
    model.apply(timeline_msg(
        k1.clone(),
        vec![step_entry(
            45_000,
            TimelineKind::Tool,
            Some("Bash"),
            Some("ls"),
            Some(Outcome::Ok),
            Some(1_000),
        )],
    ));
    model.apply(timeline_msg(
        k2.clone(),
        vec![step_entry(
            35_000,
            TimelineKind::Tool,
            Some("Bash"),
            Some("pwd"),
            Some(Outcome::Ok),
            Some(1_000),
        )],
    ));

    assert!(model.timeline(&k1).is_some());
    assert!(model.timeline(&k2).is_none());

    // Preserved across Snapshot while still active.
    model.apply(snapshot(vec![agent("S1", "", Status::NeedsYou, 60_000)]));
    assert!(model.timeline(&k1).is_some());

    // Transitioning S1 to Done drops its cached timeline.
    model.apply(ServerMsg::Status {
        op: StatusOp::Upsert,
        agent: agent("S1", "", Status::Done, 70_000),
    });
    assert!(model.timeline(&k1).is_none());
}

#[test]
fn timeline_fetch_debounces_500ms_flushes_trailing_and_resets() {
    let k1 = key("S1", "");
    let mut model = Model::new();
    let mut fetch = TimelineFetch::new();

    // First snapshot emits immediately at t = 1_000.
    let snap = snapshot(vec![
        agent("S1", "", Status::Working, 900),
        agent("S2", "", Status::Done, 800),
    ]);
    model.apply(snap.clone());
    assert_eq!(
        fetch.on_msg(&snap, &model.active_primary_keys(), 1_000),
        vec![k1.clone()]
    );

    // Upsert within 500 ms suppresses immediate send and schedules trailing flush.
    let upsert_fast = ServerMsg::Status {
        op: StatusOp::Upsert,
        agent: agent("S1", "", Status::Working, 1_100),
    };
    model.apply(upsert_fast.clone());
    assert!(
        fetch
            .on_msg(&upsert_fast, &model.active_primary_keys(), 1_200)
            .is_empty()
    );

    // Before 500 ms has elapsed, poll emits nothing.
    assert!(fetch.poll(&model.active_primary_keys(), 1_499).is_empty());

    // At 500 ms, poll flushes S1.
    assert_eq!(
        fetch.poll(&model.active_primary_keys(), 1_500),
        vec![k1.clone()]
    );
    // Subsequent poll with no new Upsert emits nothing.
    assert!(fetch.poll(&model.active_primary_keys(), 1_550).is_empty());

    // Leaving the active list cancels pending but preserves an unexpired cooldown timestamp.
    let upsert_pending = ServerMsg::Status {
        op: StatusOp::Upsert,
        agent: agent("S1", "", Status::NeedsYou, 1_550),
    };
    model.apply(upsert_pending.clone());
    assert!(
        fetch
            .on_msg(&upsert_pending, &model.active_primary_keys(), 1_600)
            .is_empty()
    );
    let upsert_done = ServerMsg::Status {
        op: StatusOp::Upsert,
        agent: agent("S1", "", Status::Done, 1_700),
    };
    model.apply(upsert_done.clone());
    assert!(
        fetch
            .on_msg(&upsert_done, &model.active_primary_keys(), 1_700)
            .is_empty()
    );

    // Reactivating inside the remaining cooldown (last send was at 1_500) defers until 2_000.
    let upsert_reactivate_early = ServerMsg::Status {
        op: StatusOp::Upsert,
        agent: agent("S1", "", Status::Working, 1_800),
    };
    model.apply(upsert_reactivate_early.clone());
    assert!(
        fetch
            .on_msg(
                &upsert_reactivate_early,
                &model.active_primary_keys(),
                1_800
            )
            .is_empty()
    );
    assert!(fetch.poll(&model.active_primary_keys(), 1_999).is_empty());
    assert_eq!(
        fetch.poll(&model.active_primary_keys(), 2_000),
        vec![k1.clone()]
    );

    // Transitioning to Done and staying inactive past cooldown lets later reactivation fetch right away.
    let upsert_done_again = ServerMsg::Status {
        op: StatusOp::Upsert,
        agent: agent("S1", "", Status::Done, 2_100),
    };
    model.apply(upsert_done_again.clone());
    assert!(
        fetch
            .on_msg(&upsert_done_again, &model.active_primary_keys(), 2_100)
            .is_empty()
    );
    assert!(fetch.poll(&model.active_primary_keys(), 3_000).is_empty());

    // Re-entering active fetches right away, and reset clears cooldowns immediately.
    let upsert_back = ServerMsg::Status {
        op: StatusOp::Upsert,
        agent: agent("S1", "", Status::Working, 3_100),
    };
    model.apply(upsert_back.clone());
    assert_eq!(
        fetch.on_msg(&upsert_back, &model.active_primary_keys(), 3_100),
        vec![k1.clone()]
    );

    fetch.reset();
    let reconnect = snapshot(vec![agent("S1", "", Status::Working, 3_150)]);
    model.apply(reconnect.clone());
    assert_eq!(
        fetch.on_msg(&reconnect, &model.active_primary_keys(), 3_200),
        vec![k1]
    );
}

#[test]
fn timeline_fetch_debounces_wanted_request_after_automatic_fetch() {
    let k1 = key("S1", "");
    let mut model = Model::new();
    let mut fetch = TimelineFetch::new();

    let snap = snapshot(vec![agent("S1", "", Status::Working, 900)]);
    model.apply(snap.clone());
    assert_eq!(
        fetch.on_msg(&snap, &model.active_primary_keys(), 1_000),
        vec![k1.clone()]
    );

    model.apply(timeline_msg(
        k1.clone(),
        (1..=4)
            .map(|i| {
                step_entry(
                    i * 100,
                    TimelineKind::Tool,
                    Some("Bash"),
                    Some(&format!("step-{i}")),
                    Some(Outcome::Ok),
                    Some(1_000),
                )
            })
            .collect(),
    ));

    // Wanting the key at t = 1_100 must not send another request inside 500 ms, while cached steps remain visible.
    assert!(!fetch.on_wanted(&k1, &model.active_primary_keys(), 1_100));

    assert!(fetch.poll(&model.active_primary_keys(), 1_499).is_empty());
    assert_eq!(
        fetch.poll(&model.active_primary_keys(), 1_500),
        vec![k1.clone()]
    );

    // Wanting outside the cooldown sends immediately and records last_sent for subsequent upserts.
    assert!(fetch.on_wanted(&k1, &model.active_primary_keys(), 2_100));

    let upsert = ServerMsg::Status {
        op: StatusOp::Upsert,
        agent: agent("S1", "", Status::Working, 2_200),
    };
    model.apply(upsert.clone());
    assert!(
        fetch
            .on_msg(&upsert, &model.active_primary_keys(), 2_200)
            .is_empty()
    );
    assert_eq!(fetch.poll(&model.active_primary_keys(), 2_600), vec![k1]);
}

#[test]
fn timeline_fetch_leaves_non_primary_child_requests_unthrottled() {
    let k_main = key("S1", "");
    let k_child = key("S1", "sub-1");
    let mut model = Model::new();
    let mut fetch = TimelineFetch::new();

    let snap = snapshot(vec![
        agent("S1", "", Status::Working, 900),
        agent("S1", "sub-1", Status::Working, 950),
    ]);
    model.apply(snap.clone());
    assert_eq!(
        fetch.on_msg(&snap, &model.active_primary_keys(), 1_000),
        vec![k_main.clone()]
    );

    // Wanting a non-primary child sends immediately and never enters cooldown or pending.
    assert!(fetch.on_wanted(&k_child, &model.active_primary_keys(), 1_000));
    assert!(fetch.on_wanted(&k_child, &model.active_primary_keys(), 1_200));
    assert!(fetch.poll(&model.active_primary_keys(), 1_500).is_empty());

    // Active main rows still respect the 500 ms wanted cooldown and trailing flush.
    assert!(fetch.on_wanted(&k_main, &model.active_primary_keys(), 1_600));
    assert!(!fetch.on_wanted(&k_main, &model.active_primary_keys(), 1_700));
    assert_eq!(
        fetch.poll(&model.active_primary_keys(), 2_100),
        vec![k_main]
    );
}
