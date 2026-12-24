use rocky_proto::cards::{
    BashInfo, Block, BlockSymbol, BlockVia, CARD_VERSION, Card, CardStatus, Coverage,
    CoverageState, Importance, Label, Quote, SymbolKind,
};
use rocky_proto::pipe::ClientMsg;

use super::*;

#[test]
fn workspace_round_three_search_hides_grace_replaced_by_saved_history() {
    use rocky_proto::pipe::{PromptText, StatusOp};

    let mut agent = workspace_agent("/work/rocky");
    agent.prompt = Some(PromptText {
        text: "Investigate the transient handoff".into(),
        truncated: false,
    });
    let previous = [(agent.key.clone(), agent.clone())].into_iter().collect();
    agent.status = Status::Done;
    agent.last_event_ms = 2_000;
    let mut linger = crate::now_model::SessionLinger::default();
    linger.observe(
        &ServerMsg::Status {
            op: StatusOp::Upsert,
            agent,
        },
        &previous,
        2_000,
    );
    let mut cards = WorkspaceCards::default();
    assert!(cards.search("transient handoff".into(), None, 1).is_some());
    cards
        .search
        .as_mut()
        .unwrap()
        .on_cards(1, Vec::new(), None, Vec::new());
    let activity = |cards: &WorkspaceCards| {
        cards.activity(
            UiLang::En,
            (None, None),
            &Default::default(),
            &linger,
            2_100,
        )
    };
    let rows = activity(&cards);
    assert_eq!(rows.len(), 1);
    assert!(matches!(rows[0].id, ActivityId::Live(..)));
    assert!(rows[0].grace.is_some());
    let saved = sample_card("saved", 1_000, Some(2_000));
    let push = ServerMsg::Card {
        item: saved.clone(),
    };
    cards.listing_for(&push).on_push(saved);
    assert!(cards.activity_list().items().is_empty());
    assert_eq!(cards.history.items()[0].card_id, "saved");
    assert!(activity(&cards).is_empty());
    assert!(cards.search(String::new(), None, 2).is_none());
    let rows = activity(&cards);
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].id, ActivityId::Card("saved".into()));
}

#[test]
fn workspace_round_two_saved_turn_replaces_offline_grace_after_remove_or_snapshot() {
    use rocky_proto::pipe::{Health, ServerMsg, StatusOp};

    let live = workspace_agent("/work/rocky");
    let previous = [(live.key.clone(), live.clone())].into_iter().collect();
    let events = [
        ServerMsg::Status {
            op: StatusOp::Remove,
            agent: live,
        },
        ServerMsg::Snapshot {
            agents: Vec::new(),
            aggregate: Status::Idle,
            health: Health::default(),
            settings: Default::default(),
            repo_pending: Vec::new(),
            translate: Default::default(),
            syntax: Default::default(),
            inbox: Default::default(),
            knowledge_revision: 0,
        },
    ];
    for event in events {
        let mut linger = crate::now_model::SessionLinger::default();
        linger.observe(&event, &previous, 3_000);
        let mut cards = CardsModel::new();
        cards.on_push(sample_card("earlier", 100, Some(900)));
        let mut other = sample_card("other-project", 1_000, Some(2_000));
        other.root = "/work/other".into();
        other.main_root = None;
        cards.on_push(other);
        let rows = cards.activity(
            UiLang::En,
            (None, None),
            &Default::default(),
            &linger,
            3_200,
        );
        assert_eq!(rows.iter().filter(|row| row.grace.is_some()).count(), 1);

        let mut open = sample_card("saved", 1_000, None);
        open.status = CardStatus::Open;
        cards.on_push(open);
        let mut saved = sample_card("saved", 1_000, Some(2_000));
        saved.rev = 2;
        cards.on_push(saved);
        for at in [3_500, 15_000] {
            let rows = cards.activity(UiLang::En, (None, None), &Default::default(), &linger, at);
            assert_eq!(rows.len(), 3);
            assert!(rows.iter().all(|row| matches!(row.id, ActivityId::Card(_))));
        }
    }
}

fn workspace_agent(root: &str) -> rocky_proto::pipe::AgentStatus {
    use rocky_proto::pipe::{AgentKey, AgentStatus, RepoInfo};
    AgentStatus {
        key: AgentKey {
            session_id: "sess-1".into(),
            agent_id: String::new(),
        },
        agent_type: None,
        status: Status::Working,
        action: None,
        summary: None,
        description: None,
        failures: 0,
        last_event_ms: 1_500,
        quiet_10m: false,
        repo: RepoInfo {
            root: Some(root.into()),
            main_root: None,
            name: root.into(),
            branch: None,
        },
        prompt: None,
        harness: Some("codex".into()),
    }
}

#[test]
fn workspace_review_an_open_card_does_not_claim_another_projects_live_agent() {
    let mut cards = CardsModel::new();
    let mut card = sample_card("old", 1_000, None);
    card.status = CardStatus::Open;
    cards.on_push(card);
    let agent = workspace_agent("/work/other");
    let agents = [(agent.key.clone(), agent)].into_iter().collect();
    let rows = cards.activity(
        UiLang::En,
        (None, None),
        &agents,
        &Default::default(),
        2_000,
    );
    assert_eq!(rows.len(), 2);
    let history = rows
        .iter()
        .find(|row| row.id == ActivityId::Card("old".into()))
        .unwrap();
    assert_eq!(history.summary.status, Status::Idle);
    assert_eq!(history.harness, None);
    assert_eq!(
        rows.iter()
            .filter(|row| row.summary.status == Status::Working)
            .count(),
        1
    );
}

#[test]
fn workspace_review_activity_groups_share_counts_with_every_filter() {
    let mut cards = CardsModel::new();
    cards.on_push(sample_card("completed", 10, Some(20)));
    let mut failed = sample_card("failed", 20, Some(30));
    failed.status = CardStatus::Failed;
    cards.on_push(failed);
    let running = workspace_agent("/work/rocky");
    let mut waiting = workspace_agent("/work/other");
    waiting.key.session_id = "waiting".into();
    waiting.status = Status::NeedsYou;
    let agents = [
        (running.key.clone(), running),
        (waiting.key.clone(), waiting),
    ]
    .into_iter()
    .collect();
    let groups = ActivityGroups::new(cards.activity(
        UiLang::En,
        (None, None),
        &agents,
        &Default::default(),
        2_000,
    ));
    let counts: Vec<_> = groups.counts().collect();
    assert_eq!(
        counts,
        [
            (StatusFilter::All, 4),
            (StatusFilter::Live, 2),
            (StatusFilter::Failed, 1),
            (StatusFilter::Done, 1)
        ]
    );
    for (filter, count) in counts {
        let visible: Vec<_> = groups.visible(filter).flat_map(|(_, rows)| rows).collect();
        assert_eq!(visible.len(), count);
        assert!(visible.iter().all(|row| filter.matches(row.summary.status)));
    }
    let failed: Vec<_> = groups
        .visible(StatusFilter::Failed)
        .flat_map(|(_, rows)| rows)
        .map(|row| &row.id)
        .collect();
    assert_eq!(failed, [&ActivityId::Card("failed".into())]);
    let done: Vec<_> = groups
        .visible(StatusFilter::Done)
        .flat_map(|(_, rows)| rows)
        .map(|row| &row.id)
        .collect();
    assert_eq!(done, [&ActivityId::Card("completed".into())]);
}

#[test]
fn workspace_review_a_saved_turn_replaces_its_grace_row_and_keeps_other_turns() {
    use rocky_proto::pipe::{ServerMsg, StatusOp};

    let mut cards = CardsModel::new();
    cards.on_push(sample_card("earlier", 100, Some(900)));
    let mut live = workspace_agent("/work/rocky");
    let previous = [(live.key.clone(), live.clone())].into_iter().collect();
    let mut linger = crate::now_model::SessionLinger::default();
    live.status = Status::Done;
    live.last_event_ms = 2_000;
    linger.observe(
        &ServerMsg::Status {
            op: StatusOp::Upsert,
            agent: live.clone(),
        },
        &previous,
        2_150,
    );
    let agents = [(live.key.clone(), live.clone())].into_iter().collect();
    let rows = cards.activity(UiLang::En, (None, None), &agents, &linger, 2_200);
    assert_eq!(rows.len(), 2);
    assert_eq!(
        rows[0].grace,
        Some(crate::now_model::GraceState::JustFinished)
    );

    let mut other = sample_card("other-project", 1_000, Some(2_000));
    other.root = "/work/other".into();
    other.main_root = None;
    cards.on_push(other);
    let rows = cards.activity(UiLang::En, (None, None), &agents, &linger, 2_250);
    assert_eq!(rows.len(), 3);
    assert_eq!(rows.iter().filter(|row| row.grace.is_some()).count(), 1);

    cards.on_push(sample_card("finished", 1_000, Some(2_000)));
    let rows = cards.activity(UiLang::En, (None, None), &agents, &linger, 2_300);
    assert_eq!(rows.len(), 3);
    assert!(rows.iter().all(|row| matches!(row.id, ActivityId::Card(_))));
}

#[test]
fn workspace_filters_running_waiting_and_closed_cards() {
    let statuses = [
        Status::Working,
        Status::NeedsYou,
        Status::Failed,
        Status::Done,
        Status::Idle,
        Status::Ended,
    ];
    let matching = |filter: StatusFilter| {
        statuses
            .into_iter()
            .filter(|&status| filter.matches(status))
            .collect::<Vec<_>>()
    };
    assert_eq!(matching(StatusFilter::All), statuses);
    assert_eq!(
        matching(StatusFilter::Live),
        [Status::Working, Status::NeedsYou]
    );
    assert_eq!(matching(StatusFilter::Failed), [Status::Failed]);
    assert_eq!(
        matching(StatusFilter::Done),
        [Status::Done, Status::Idle, Status::Ended]
    );
}

#[test]
fn workspace_inspector_splits_at_1020_and_keeps_full_diff_in_overlay() {
    assert_eq!(
        InspectorPlacement::for_window(1019.99, false),
        InspectorPlacement::Overlay
    );
    assert_eq!(
        InspectorPlacement::for_window(1020.0, false),
        InspectorPlacement::Side
    );
    assert_eq!(
        InspectorPlacement::for_window(1500.0, true),
        InspectorPlacement::Overlay
    );
}

fn sample_activity_row(id: &str, status: Status, updated_ms: u64) -> ActivityRow {
    ActivityRow {
        id: ActivityId::Card(id.into()),
        summary: ActivitySummary {
            key: rocky_proto::pipe::AgentKey {
                session_id: format!("sess-{id}"),
                agent_id: String::new(),
            },
            project_id: ProjectId("/work/rocky".into()),
            title: format!("Task {id}"),
            project: Some("rocky".into()),
            project_locator: Some("/work/rocky".into()),
            project_is_folder: false,
            status,
            updated_ms,
        },
        harness: Some("codex".into()),
        grace: None,
        files: Vec::new(),
        files_more: 0,
    }
}

#[test]
fn needs_you_rows_lead_the_live_group() {
    let groups = ActivityGroups::new(vec![
        sample_activity_row("working-new", Status::Working, 4_000),
        sample_activity_row("needs-old", Status::NeedsYou, 3_000),
        sample_activity_row("failed", Status::Failed, 2_000),
        sample_activity_row("done", Status::Done, 1_000),
    ]);
    let live: Vec<_> = groups
        .visible(StatusFilter::Live)
        .flat_map(|(_, rows)| rows)
        .map(|r| r.summary.status)
        .collect();
    assert_eq!(live, [Status::NeedsYou, Status::Working]);
    assert_eq!(
        groups
            .visible(StatusFilter::Failed)
            .flat_map(|(_, rows)| rows)
            .count(),
        1
    );
    let counts: Vec<_> = groups.counts().collect();
    assert_eq!(
        counts,
        [
            (StatusFilter::All, 4),
            (StatusFilter::Live, 2),
            (StatusFilter::Failed, 1),
            (StatusFilter::Done, 1),
        ]
    );
    assert_eq!(groups.rows().count(), 4);
}

#[test]
fn pulse_ignores_old_rows_and_clamps_future_rows() {
    let now = 10_000_000;
    let rows = [
        sample_activity_row("now", Status::Done, now),
        sample_activity_row("bucket23-edge", Status::Done, now - 299_999),
        sample_activity_row("bucket22", Status::Working, now - 300_000),
        sample_activity_row("dropped", Status::Done, now - 7_200_000),
        sample_activity_row("future", Status::NeedsYou, now + 60_000),
        sample_activity_row("failed21", Status::Failed, now - 600_000),
    ];
    let p = pulse(rows.iter(), now);
    assert_eq!(p.counts[23], 3);
    assert_eq!(p.counts[22], 1);
    assert_eq!(p.counts[21], 1);
    assert_eq!(p.failed[21], 1);
    assert_eq!((p.total, p.failed_total), (5, 1));
    assert_eq!(PULSE_BUCKET_MS, 300_000);
    assert_eq!(PULSE_BUCKETS, 24);
}

#[test]
fn pulse_of_no_rows_is_flat() {
    let p = pulse(std::iter::empty(), 1_000);
    assert_eq!((p.total, p.counts), (0, [0; 24]));
    assert_eq!((p.failed_total, p.failed), (0, [0; 24]));
}

#[test]
fn live_group_preserves_recency_within_needs_you_and_working() {
    let groups = ActivityGroups::new(vec![
        sample_activity_row("work-new", Status::Working, 5_000),
        sample_activity_row("needs-new", Status::NeedsYou, 4_000),
        sample_activity_row("work-old", Status::Working, 3_000),
        sample_activity_row("needs-old", Status::NeedsYou, 2_000),
    ]);
    let ids: Vec<_> = groups
        .visible(StatusFilter::Live)
        .flat_map(|(_, rows)| rows)
        .map(|row| &row.id)
        .collect();
    assert_eq!(
        ids,
        [
            &ActivityId::Card("needs-new".into()),
            &ActivityId::Card("needs-old".into()),
            &ActivityId::Card("work-new".into()),
            &ActivityId::Card("work-old".into()),
        ]
    );
}

#[test]
fn pulse_oldest_boundary_and_single_bucket_do_not_panic() {
    let now = 10_000_000;
    let rows = [
        sample_activity_row("oldest-kept", Status::Failed, now - 7_199_999),
        sample_activity_row("oldest-drop", Status::Failed, now - 7_200_000),
        sample_activity_row("ancient", Status::Done, 0),
    ];
    let p = pulse(rows.iter(), now);
    assert_eq!(p.counts[0], 1);
    assert_eq!(p.failed[0], 1);
    assert_eq!((p.total, p.failed_total), (1, 1));

    let same_bucket = [
        sample_activity_row("a", Status::Done, 500),
        sample_activity_row("b", Status::Failed, 500),
        sample_activity_row("c", Status::Working, u64::MAX),
    ];
    let p2 = pulse(same_bucket.iter(), 0);
    assert_eq!(p2.counts[23], 3);
    assert_eq!(p2.failed[23], 1);
    assert_eq!((p2.total, p2.failed_total), (3, 1));
}
use crate::i18n::UiLang;

pub(super) fn sample_card(id: &str, started_ms: u64, ended_ms: Option<u64>) -> Card {
    Card {
        v: CARD_VERSION,
        card_id: id.to_string(),
        rev: 1,
        repo_id: "repo-1".to_string(),
        root: "/work/rocky".to_string(),
        main_root: Some("/work/rocky".to_string()),
        branch: Some("main".to_string()),
        session_id: "sess-1".to_string(),
        agent_id: String::new(),
        agent_type: String::new(),
        parent_card_id: None,
        started_ms,
        ended_ms,
        status: CardStatus::Done,
        prompt: "Fix discount calculation".to_string(),
        prompt_truncated: false,
        importance: Importance::Medium,
        blocks: Vec::new(),
        more_count: 0,
        flow: Vec::new(),
        flow_more: 0,
        outside_count: 0,
        reads: Vec::new(),
        reads_more: 0,
        sequence: None,
        cwd: None,
        coverage: Coverage {
            state: CoverageState::Full,
            reasons: Vec::new(),
        },
    }
}

pub(super) fn sample_block(seq: u32, path: &str, labels: Vec<Label>) -> Block {
    Block {
        seq,
        path: path.to_string(),
        symbol: None,
        labels,
        importance: Importance::Medium,
        via: BlockVia::Edit,
        tool_use_ids: vec![format!("tu-{seq}")],
        bash: None,
        before: Some("sha-before".to_string()),
        after: Some("sha-after".to_string()),
        recorded: true,
        line: Some(12),
        added: Some(3),
        removed: Some(1),
        quote: None,
    }
}

#[test]
fn first_page_request_shape() {
    let mut model = CardsModel::new();
    assert!(!model.loading());
    assert!(!model.has_more());

    let msg = model.request_first_page(7);
    assert_eq!(
        msg,
        ClientMsg::Cards {
            id: 7,
            query: None,
            before: None,
            limit: 20,
            translate_to: None,
        }
    );
    assert!(model.loading());

    let q_msg = model.set_query("auth".to_string(), 8);
    assert_eq!(
        q_msg,
        ClientMsg::Cards {
            id: 8,
            query: Some("auth".to_string()),
            before: None,
            limit: 20,
            translate_to: None,
        }
    );
    assert_eq!(model.query(), "auth");
    assert!(model.loading());

    let refresh = model.request_first_page(9);
    assert_eq!(
        refresh,
        ClientMsg::Cards {
            id: 9,
            query: Some("auth".to_string()),
            before: None,
            limit: 20,
            translate_to: None,
        }
    );
}

#[test]
fn more_uses_next_cursor_and_stops_at_none() {
    let mut model = CardsModel::new();
    assert!(model.request_more(1).is_none());

    let _ = model.request_first_page(1);
    assert!(model.request_more(2).is_none());

    model.on_cards(
        1,
        vec![sample_card("c2", 1_000, Some(2_000))],
        Some("2000:c2".to_string()),
        Vec::new(),
    );
    assert!(!model.loading());
    assert!(model.has_more());

    let more = model.request_more(2);
    assert_eq!(
        more,
        Some(ClientMsg::Cards {
            id: 2,
            query: None,
            before: Some("2000:c2".to_string()),
            limit: 20,
            translate_to: None,
        })
    );
    assert!(model.loading());
    assert!(model.request_more(3).is_none());

    model.on_cards(
        2,
        vec![sample_card("c1", 500, Some(1_000))],
        None,
        Vec::new(),
    );
    assert!(!model.loading());
    assert!(!model.has_more());
    assert!(model.request_more(3).is_none());

    let ids: Vec<String> = model
        .rows(UiLang::En)
        .into_iter()
        .map(|r| r.card_id)
        .collect();
    assert_eq!(ids, vec!["c2", "c1"]);
}

#[test]
fn stale_reply_ignored() {
    let mut model = CardsModel::new();
    // Unsolicited reply with no pending request is ignored.
    model.on_cards(
        99,
        vec![sample_card("ghost", 100, Some(200))],
        None,
        Vec::new(),
    );
    assert!(model.rows(UiLang::En).is_empty());

    let _ = model.request_first_page(10);
    let _ = model.set_query("discount".to_string(), 11);

    // Stale reply for id 10 must not clear loading or populate items.
    model.on_cards(
        10,
        vec![sample_card("stale", 100, Some(200))],
        Some("200:stale".to_string()),
        Vec::new(),
    );
    assert!(model.loading());
    assert!(!model.has_more());
    assert!(model.rows(UiLang::En).is_empty());

    let mut fresh = sample_card("fresh", 300, Some(400));
    fresh.blocks.push(sample_block(
        1,
        "src/discount.rs",
        vec![Label::BodyChanged {}],
    ));
    model.on_cards(11, vec![fresh], None, Vec::new());
    assert!(!model.loading());
    let rows = model.rows(UiLang::En);
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].card_id, "fresh");
}

#[test]
fn push_respects_query_and_replaces_revision() {
    let mut model = CardsModel::new();
    let _ = model.request_first_page(1);
    model.on_cards(
        1,
        vec![
            sample_card("c3", 2_000, Some(3_000)),
            sample_card("c1", 500, Some(1_000)),
        ],
        None,
        Vec::new(),
    );

    // Insert new card between c3 (3000) and c1 (1000).
    model.on_push(sample_card("c2", 1_500, Some(2_000)));
    let ids: Vec<String> = model
        .rows(UiLang::En)
        .into_iter()
        .map(|r| r.card_id)
        .collect();
    assert_eq!(ids, vec!["c3", "c2", "c1"]);

    // Older or equal revision is ignored.
    let mut same_rev = sample_card("c2", 1_500, Some(9_000));
    same_rev.prompt = "Should not replace".to_string();
    model.on_push(same_rev);
    assert_eq!(model.rows(UiLang::En)[1].title, "Fix discount calculation");

    // Higher revision replaces in place, never twice.
    let mut rev2 = sample_card("c2", 1_500, Some(9_000));
    rev2.rev = 2;
    rev2.prompt = "Updated prompt".to_string();
    model.on_push(rev2);
    let rows = model.rows(UiLang::En);
    assert_eq!(rows.len(), 3);
    assert_eq!(rows[1].card_id, "c2");
    assert_eq!(rows[1].title, "Updated prompt");

    // Active query filtering on push.
    let _ = model.set_query("auth".to_string(), 2);
    model.on_cards(2, Vec::new(), None, Vec::new());

    let mut non_matching = sample_card("no-match", 3_000, Some(4_000));
    non_matching.blocks.push(sample_block(
        1,
        "src/billing.rs",
        vec![Label::BodyChanged {}],
    ));
    model.on_push(non_matching);
    assert!(model.rows(UiLang::En).is_empty());

    let mut path_matching = sample_card("match-path", 3_100, Some(4_100));
    path_matching.blocks.push(sample_block(
        1,
        "src/AUTH/login.rs",
        vec![Label::BodyChanged {}],
    ));
    model.on_push(path_matching);

    let mut repo_matching = sample_card("match-repo", 2_500, Some(3_500));
    repo_matching.main_root = None;
    repo_matching.root = "C:\\work\\AuthService".to_string();
    model.on_push(repo_matching);

    let ids: Vec<String> = model
        .rows(UiLang::En)
        .into_iter()
        .map(|r| r.card_id)
        .collect();
    assert_eq!(ids, vec!["match-path", "match-repo"]);

    // Higher revision of matched card replaces in place while searching.
    let mut rev2_match = sample_card("match-path", 3_100, Some(4_200));
    rev2_match.rev = 2;
    rev2_match.prompt = "Auth v2".to_string();
    rev2_match.blocks.push(sample_block(
        1,
        "src/AUTH/login.rs",
        vec![Label::BodyChanged {}],
    ));
    model.on_push(rev2_match);
    let rows = model.rows(UiLang::En);
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].title, "Auth v2");
}

#[test]
fn subagent_nests_under_parent_on_page() {
    let mut model = CardsModel::new();
    let _ = model.request_first_page(1);

    let mut parent = sample_card("parent", 1_000, Some(5_000));
    parent.prompt = "Refactor parser".to_string();

    let mut other = sample_card("other", 2_000, Some(4_500));
    other.prompt = "Other task".to_string();

    let mut child = sample_card("child", 1_500, Some(3_000));
    child.agent_id = "sub-1".to_string();
    child.agent_type = "Explore".to_string();
    child.parent_card_id = Some("parent".to_string());
    child.prompt = "Inspect grammar files".to_string();

    model.on_cards(1, vec![parent, other, child], None, Vec::new());
    let rows = model.rows(UiLang::En);
    assert_eq!(rows.len(), 3);

    assert_eq!(rows[0].card_id, "parent");
    assert!(!rows[0].indent);
    assert_eq!(rows[0].title, "Refactor parser");

    assert_eq!(rows[1].card_id, "child");
    assert!(rows[1].indent);
    assert_eq!(rows[1].title, "Inspect grammar files");

    assert_eq!(rows[2].card_id, "other");
    assert!(!rows[2].indent);
}

#[test]
fn subagent_without_parent_shows_type_prefix() {
    let mut model = CardsModel::new();
    let _ = model.request_first_page(1);

    let mut orphan = sample_card("sub-orphan", 1_000, Some(2_000));
    orphan.agent_id = "sub-1".to_string();
    orphan.agent_type = "Explore".to_string();
    orphan.parent_card_id = Some("missing-parent".to_string());
    orphan.prompt = "Search error handlers".to_string();

    let mut no_parent = sample_card("sub-none", 900, Some(1_500));
    no_parent.agent_id = "sub-2".to_string();
    no_parent.agent_type = "Worker".to_string();
    no_parent.parent_card_id = None;
    no_parent.prompt = "Check tests".to_string();

    model.on_cards(1, vec![orphan, no_parent], None, Vec::new());
    let rows = model.rows(UiLang::En);
    assert_eq!(rows.len(), 2);
    assert!(!rows[0].indent);
    assert_eq!(rows[0].title, "Explore \u{203a} Search error handlers");
    assert!(!rows[1].indent);
    assert_eq!(rows[1].title, "Worker \u{203a} Check tests");
}

#[test]
fn three_edit_rows_then_more_counts_more_count() {
    let mut model = CardsModel::new();
    let _ = model.request_first_page(1);

    let mut card = sample_card("c1", 1_000, Some(2_000));
    card.main_root = None;
    card.root = "C:\\work\\desk\\".to_string();
    for i in 1..=5 {
        let mut blk = sample_block(
            i,
            &format!("src/dir/file_{i}.rs"),
            vec![Label::BodyChanged {}],
        );
        if i == 2 {
            blk.importance = Importance::High;
            blk.symbol = Some(BlockSymbol {
                kind: SymbolKind::Function,
                name: "compute".to_string(),
                container: None,
                exported: false,
                nth: 0,
            });
        }
        card.blocks.push(blk);
    }
    card.more_count = 3;

    model.on_cards(1, vec![card], None, Vec::new());

    let id_rows = model.rows(UiLang::Id);
    assert_eq!(id_rows[0].meta, "desk \u{00b7} 8 edit");
    assert_eq!(id_rows[0].meta_high.as_deref(), Some("1 penting"));
    assert_eq!(id_rows[0].edits.len(), 3);
    assert_eq!(id_rows[0].edits[0].file, "file_1.rs");
    assert_eq!(id_rows[0].edits[1].file, "file_2.rs");
    assert_eq!(id_rows[0].edits[1].symbol.as_deref(), Some("compute()"));
    assert!(id_rows[0].edits[1].high);
    assert!(!id_rows[0].edits[0].high);
    assert_eq!(id_rows[0].more.as_deref(), Some("+5 edit lagi"));

    let en_rows = model.rows(UiLang::En);
    assert_eq!(en_rows[0].meta, "desk \u{00b7} 8 edits");
    assert_eq!(en_rows[0].meta_high.as_deref(), Some("1 important"));
    assert_eq!(en_rows[0].more.as_deref(), Some("+5 more edits"));
}

#[test]
fn format_only_blocks_collapse() {
    let mut model = CardsModel::new();
    let _ = model.request_first_page(1);

    let mut card = sample_card("c1", 1_000, Some(2_000));
    card.blocks = vec![
        sample_block(1, "src/a.rs", vec![Label::FormatOnly {}]),
        sample_block(2, "src/b.rs", vec![Label::BodyChanged {}]),
        sample_block(3, "src/c.rs", vec![Label::FormatOnly {}]),
        sample_block(4, "src/d.rs", vec![Label::FormatOnly {}]),
        sample_block(5, "src/e.rs", vec![Label::ReturnChanged {}]),
        sample_block(6, "src/f.rs", vec![Label::LoopAdded {}]),
    ];
    card.more_count = 1;

    model.on_cards(1, vec![card], None, Vec::new());

    let id_rows = model.rows(UiLang::Id);
    assert_eq!(id_rows[0].edits.len(), 3);
    assert_eq!(id_rows[0].edits[0].file, "");
    assert_eq!(id_rows[0].edits[0].chip, "3 file hanya berubah format");
    assert_eq!(id_rows[0].edits[1].file, "b.rs");
    assert_eq!(id_rows[0].edits[2].file, "e.rs");
    // 6 blocks total - (3 collapsed + 1 + 1 = 5 shown) + 1 more_count = 2 remaining
    assert_eq!(id_rows[0].more.as_deref(), Some("+2 edit lagi"));

    let en_rows = model.rows(UiLang::En);
    assert_eq!(en_rows[0].edits[0].chip, "3 files changed formatting only");
    assert_eq!(en_rows[0].more.as_deref(), Some("+2 more edits"));
}

#[test]
fn bash_group_row_and_uncertain_mark() {
    let mut model = CardsModel::new();
    let _ = model.request_first_page(1);

    let mut card = sample_card("c1", 1_000, Some(2_000));
    let mut b1 = sample_block(1, "src/gen/a.ts", vec![Label::BodyChanged {}]);
    b1.via = BlockVia::Bash;
    b1.bash = Some(BashInfo {
        cmd: "npm run gen".to_string(),
        candidates: 1,
    });

    let mut b2 = sample_block(2, "src/gen/b.ts", vec![Label::BodyChanged {}]);
    b2.via = BlockVia::Bash;
    b2.bash = Some(BashInfo {
        cmd: "npm run gen".to_string(),
        candidates: 1,
    });

    let mut b3 = sample_block(3, "src/out/c.ts", vec![Label::BodyChanged {}]);
    b3.via = BlockVia::Bash;
    b3.bash = Some(BashInfo {
        cmd: "prettier --write .".to_string(),
        candidates: 2,
    });

    card.blocks = vec![b1, b2, b3];
    model.on_cards(1, vec![card], None, Vec::new());

    let id_rows = model.rows(UiLang::Id);
    assert_eq!(id_rows[0].edits.len(), 2);
    assert_eq!(
        id_rows[0].edits[0].bash,
        Some(BashRow {
            before: "2 file berubah saat".to_string(),
            cmd: "npm run gen".to_string(),
            after: "berjalan".to_string(),
            uncertain: None,
        })
    );
    assert_eq!(
        id_rows[0].edits[1].bash,
        Some(BashRow {
            before: "1 file berubah saat".to_string(),
            cmd: "prettier --write .".to_string(),
            after: "berjalan".to_string(),
            uncertain: Some("\u{00b7} agen tidak pasti".to_string()),
        })
    );

    let en_rows = model.rows(UiLang::En);
    assert_eq!(
        en_rows[0].edits[0].bash,
        Some(BashRow {
            before: "2 files changed while".to_string(),
            cmd: "npm run gen".to_string(),
            after: "ran".to_string(),
            uncertain: None,
        })
    );
    assert_eq!(
        en_rows[0].edits[1].bash,
        Some(BashRow {
            before: "1 files changed while".to_string(),
            cmd: "prettier --write .".to_string(),
            after: "ran".to_string(),
            uncertain: Some("\u{00b7} agent uncertain".to_string()),
        })
    );
}

#[test]
fn unrecorded_and_outside_repo_chips() {
    let mut model = CardsModel::new();
    let _ = model.request_first_page(1);

    let mut card = sample_card("c1", 1_000, Some(2_000));
    card.root = "/work/rocky".to_string();

    let mut unrecorded = sample_block(1, "src/lib.rs", Vec::new());
    unrecorded.recorded = false;
    unrecorded.before = None;
    unrecorded.after = None;

    let mut tilde = sample_block(2, "~/notes/todo.md", Vec::new());
    tilde.recorded = false;
    tilde.before = None;
    tilde.after = None;

    let mut abs_outside = sample_block(3, "/work/rocky-other/file.rs", Vec::new());
    abs_outside.recorded = false;
    abs_outside.before = None;
    abs_outside.after = None;

    card.blocks = vec![unrecorded, tilde, abs_outside];
    model.on_cards(1, vec![card], None, Vec::new());

    let id_rows = model.rows(UiLang::Id);
    assert_eq!(id_rows[0].edits[0].chip, "tidak direkam");
    assert_eq!(id_rows[0].edits[1].chip, "File lain");
    assert_eq!(id_rows[0].edits[2].chip, "File lain");
    assert!(
        id_rows[0].edits[0]
            .tooltip
            .iter()
            .any(|l| l.text == "Repo belum diizinkan. Hanya path yang tercatat.")
    );

    let en_rows = model.rows(UiLang::En);
    assert_eq!(en_rows[0].edits[0].chip, "not recorded");
    assert_eq!(en_rows[0].edits[1].chip, "Other files");
    assert_eq!(en_rows[0].edits[2].chip, "Other files");
    assert!(
        en_rows[0].edits[0]
            .tooltip
            .iter()
            .any(|l| l.text == "Repo not allowed yet. Only the path is recorded.")
    );
}

#[test]
fn search_marks_matching_rows_only() {
    let mut model = CardsModel::new();
    let _ = model.set_query("BILLING".to_string(), 1);

    let mut card = sample_card("c1", 1_000, Some(2_000));
    card.main_root = Some("/work/rocky".to_string());
    card.blocks = vec![
        sample_block(1, "src/billing/tax.rs", vec![Label::BodyChanged {}]),
        sample_block(2, "src/main.rs", vec![Label::BodyChanged {}]),
    ];
    model.on_cards(1, vec![card.clone()], None, Vec::new());

    let rows = model.rows(UiLang::En);
    assert!(rows[0].edits[0].matched);
    assert!(!rows[0].edits[1].matched);

    // Query matching only the repo marks no edit row.
    let _ = model.set_query("rocky".to_string(), 2);
    model.on_cards(2, vec![card.clone()], None, Vec::new());
    let rows = model.rows(UiLang::En);
    assert!(!rows[0].edits[0].matched);
    assert!(!rows[0].edits[1].matched);

    // Empty query marks no edit row.
    let _ = model.set_query(String::new(), 3);
    model.on_cards(3, vec![card], None, Vec::new());
    let rows = model.rows(UiLang::En);
    assert!(!rows[0].edits[0].matched);
    assert!(!rows[0].edits[1].matched);
}

#[test]
fn list_rows_are_single_line() {
    let mut model = CardsModel::new();
    let _ = model.request_first_page(1);

    let mut card = sample_card("c1", 1_000, None);
    let long_first_line = "x".repeat(1_000);
    card.prompt = format!("{long_first_line}\nsecond line details");

    let mut blk = sample_block(1, "src/a.rs", vec![Label::BodyChanged {}]);
    blk.via = BlockVia::Bash;
    blk.bash = Some(BashInfo {
        cmd: format!("echo {}\n&& echo next", "y".repeat(200)),
        candidates: 1,
    });
    blk.quote = Some(Quote {
        text: format!("{}\nline2", "q".repeat(300)),
        shared: false,
    });
    card.blocks.push(blk);

    model.on_cards(1, vec![card], None, Vec::new());
    let rows = model.rows(UiLang::En);
    assert_eq!(rows.len(), 1);
    let row = &rows[0];

    assert!(!row.title.contains('\n'));
    assert!(!row.title.contains('\r'));
    assert!(row.title.chars().count() <= 81);
    assert!(row.title.ends_with('\u{2026}'));

    assert_eq!(row.time.len(), 5);
    assert_eq!(&row.time[2..3], ":");
    assert!(row.time.bytes().enumerate().all(|(i, b)| {
        if i == 2 {
            b == b':'
        } else {
            b.is_ascii_digit()
        }
    }));

    let bash = row.edits[0].bash.as_ref().expect("bash row");
    assert!(!bash.cmd.contains('\n'));
    assert!(!bash.cmd.contains('\r'));

    let quote_line = &row.edits[0].tooltip[1];
    assert!(!quote_line.text.contains('\n'));
    assert!(!quote_line.text.contains('\r'));
    assert!(quote_line.text.chars().count() <= 200);
}

#[test]
fn tooltip_lists_full_labels_quote_and_origin() {
    let mut model = CardsModel::new();
    let _ = model.request_first_page(1);

    let mut card = sample_card("c1", 1_000, Some(2_000));
    let mut blk = sample_block(
        1,
        "src/pricing.rs",
        vec![
            Label::ParamsChanged {
                added: 1,
                removed: 0,
                changed: 2,
            },
            Label::SymbolAdded {},
        ],
    );
    blk.symbol = Some(BlockSymbol {
        kind: SymbolKind::Function,
        name: "apply".to_string(),
        container: None,
        exported: true,
        nth: 0,
    });
    blk.quote = Some(Quote {
        text: "Added discount parameter.".to_string(),
        shared: false,
    });
    blk.via = BlockVia::Bash;
    blk.bash = Some(BashInfo {
        cmd: "cargo xtask gen".to_string(),
        candidates: 1,
    });
    blk.recorded = false;

    card.blocks.push(blk);
    model.on_cards(1, vec![card], None, Vec::new());

    let id_tip = &model.rows(UiLang::Id)[0].edits[0].tooltip;
    assert_eq!(
        id_tip,
        &vec![
            TooltipLine {
                text: "parameter: 1 baru, 2 diubah".to_string(),
                code: None,
            },
            TooltipLine {
                text: "fungsi baru".to_string(),
                code: None,
            },
            TooltipLine {
                text: "Added discount parameter.".to_string(),
                code: None,
            },
            TooltipLine {
                text: "lewat Bash".to_string(),
                code: Some("cargo xtask gen".to_string()),
            },
            TooltipLine {
                text: "Repo belum diizinkan. Hanya path yang tercatat.".to_string(),
                code: None,
            },
            TooltipLine {
                text: "publik (menurut kode)".to_string(),
                code: None,
            },
        ]
    );

    let en_tip = &model.rows(UiLang::En)[0].edits[0].tooltip;
    assert_eq!(
        en_tip,
        &vec![
            TooltipLine {
                text: "parameters: 1 added, 2 changed".to_string(),
                code: None,
            },
            TooltipLine {
                text: "new function".to_string(),
                code: None,
            },
            TooltipLine {
                text: "Added discount parameter.".to_string(),
                code: None,
            },
            TooltipLine {
                text: "via Bash".to_string(),
                code: Some("cargo xtask gen".to_string()),
            },
            TooltipLine {
                text: "Repo not allowed yet. Only the path is recorded.".to_string(),
                code: None,
            },
            TooltipLine {
                text: "public (per code)".to_string(),
                code: None,
            },
        ]
    );
}

#[test]
fn symbol_kinds_single_format_only_and_windows_paths() {
    let mut model = CardsModel::new();
    let _ = model.request_first_page(1);

    let mut card = sample_card("c1", 2_000, None);
    card.main_root = Some("C:\\Work\\MyApp".to_string());
    card.root = "C:\\Work\\MyApp-wt".to_string();

    let mut method_blk = sample_block(1, "src/lib.rs", vec![Label::FormatOnly {}]);
    method_blk.symbol = Some(BlockSymbol {
        kind: SymbolKind::Method,
        name: "save".to_string(),
        container: Some("Repo".to_string()),
        exported: false,
        nth: 0,
    });

    let mut struct_blk = sample_block(
        2,
        "C:/work/myapp-wt/src/types.rs",
        vec![Label::BodyChanged {}],
    );
    struct_blk.symbol = Some(BlockSymbol {
        kind: SymbolKind::Struct,
        name: "Config".to_string(),
        container: None,
        exported: false,
        nth: 0,
    });

    let mut win_outside = sample_block(3, "c:\\work\\other\\secret.rs", Vec::new());
    win_outside.recorded = false;

    let mut rel_escape = sample_block(4, "src/../../outside.rs", Vec::new());
    rel_escape.recorded = false;

    card.blocks = vec![method_blk, struct_blk, win_outside, rel_escape];
    model.on_cards(1, vec![card], Some("2000:c1".to_string()), Vec::new());

    let rows = model.rows(UiLang::En);
    assert_eq!(rows[0].meta, "MyApp \u{00b7} 4 edits");
    assert_eq!(rows[0].meta_high, None);
    // A single format_only block collapses into the summary row.
    assert_eq!(rows[0].edits[0].symbol, None);
    assert_eq!(rows[0].edits[0].file, "");
    assert_eq!(rows[0].edits[0].chip, "1 files changed formatting only");
    assert_eq!(rows[0].edits[1].symbol.as_deref(), Some("Config"));
    assert_eq!(rows[0].edits[1].chip, "body changed");
    assert_eq!(rows[0].edits[2].chip, "Other files");
    assert_eq!(rows[0].more.as_deref(), Some("+1 more edits"));

    // First-page refresh (e.g. reconnect) keeps current rows while loading, then replaces them.
    let _ = model.request_first_page(2);
    assert!(model.loading());
    assert_eq!(model.rows(UiLang::En).len(), 1);
    let mut c2 = sample_card("c2", 3_000, Some(4_000));
    let mut method_only = sample_block(1, "src/repo.rs", vec![Label::BodyChanged {}]);
    method_only.symbol = Some(BlockSymbol {
        kind: SymbolKind::Method,
        name: "save".to_string(),
        container: Some("Repo".to_string()),
        exported: false,
        nth: 0,
    });
    c2.blocks.push(method_only);
    model.on_cards(2, vec![c2], None, Vec::new());
    assert!(!model.loading());
    let refreshed = model.rows(UiLang::En);
    assert_eq!(refreshed.len(), 1);
    assert_eq!(refreshed[0].card_id, "c2");
    assert_eq!(refreshed[0].edits[0].symbol.as_deref(), Some("save()"));
}

#[test]
fn meta_splits_high_importance_part_cleanly() {
    let mut model = CardsModel::new();
    let _ = model.request_first_page(1);

    let mut with_high = sample_card("c-high", 2_000, Some(3_000));
    with_high.main_root = Some("/work/web-shop".to_string());
    let mut b1 = sample_block(1, "src/cart.ts", vec![Label::SymbolAdded {}]);
    b1.importance = Importance::Medium;
    let mut b2 = sample_block(
        2,
        "package.json",
        vec![Label::DepAdded {
            name: "dinero.js".to_string(),
            version: "^1.9.1".to_string(),
        }],
    );
    b2.importance = Importance::High;
    let mut b3 = sample_block(
        3,
        "src/cart.test.ts",
        vec![Label::TestSkipped {
            name: "applies rate".to_string(),
        }],
    );
    b3.importance = Importance::High;
    with_high.blocks = vec![b1, b2, b3];

    let mut without_repo = sample_card("c-norepo", 1_000, Some(2_000));
    without_repo.main_root = None;
    without_repo.root = "C:\\".to_string();
    let mut b_only_high = sample_block(1, "auth.ts", vec![Label::BodyChanged {}]);
    b_only_high.importance = Importance::High;
    without_repo.blocks = vec![b_only_high];

    let mut no_high_blocks = sample_card("c-none", 500, Some(1_000));
    no_high_blocks.importance = Importance::High;
    no_high_blocks.blocks = vec![sample_block(1, "state.rs", vec![Label::GuardAdded {}])];

    model.on_cards(
        1,
        vec![with_high, without_repo, no_high_blocks],
        None,
        Vec::new(),
    );

    let id_rows = model.rows(UiLang::Id);
    assert_eq!(id_rows[0].meta, "web-shop \u{00b7} 3 edit");
    assert_eq!(id_rows[0].meta_high.as_deref(), Some("2 penting"));
    assert_eq!(id_rows[1].meta, "1 edit");
    assert_eq!(id_rows[1].meta_high.as_deref(), Some("1 penting"));
    assert_eq!(id_rows[2].meta, "rocky \u{00b7} 1 edit");
    assert_eq!(id_rows[2].meta_high, None);

    let en_rows = model.rows(UiLang::En);
    assert_eq!(en_rows[0].meta, "web-shop \u{00b7} 3 edits");
    assert_eq!(en_rows[0].meta_high.as_deref(), Some("2 important"));
    assert_eq!(en_rows[1].meta, "1 edit");
    assert_eq!(en_rows[1].meta_high.as_deref(), Some("1 important"));
    assert_eq!(en_rows[2].meta, "rocky \u{00b7} 1 edit");
    assert_eq!(en_rows[2].meta_high, None);
}

#[test]
fn non_git_card_location_falls_back_to_cwd_then_flow_cwd() {
    use rocky_proto::cards::{FlowKind, FlowStep};

    let mut by_cwd = sample_card("c-cwd", 1_000, Some(2_000));
    by_cwd.main_root = None;
    by_cwd.root = String::new();
    by_cwd.cwd = Some("C:\\Users\\me\\scratch\\notes-folder".to_string());
    assert_eq!(repo_name(&by_cwd).as_deref(), Some("notes-folder"));
    assert_eq!(
        card_repo_locator(&by_cwd).as_deref(),
        Some("C:\\Users\\me\\scratch\\notes-folder")
    );
    let summary = ActivitySummary::card(&by_cwd, "t".into());
    assert!(summary.project_is_folder);
    assert_eq!(summary.project.as_deref(), Some("notes-folder"));

    // Older JSONL cards have no Card.cwd; the first flow step's cwd resolves.
    let mut by_flow = sample_card("c-flow-cwd", 1_000, Some(2_000));
    by_flow.main_root = None;
    by_flow.root = String::new();
    by_flow.cwd = None;
    by_flow.flow = vec![FlowStep {
        kind: FlowKind::Cmd,
        text: "ls".to_string(),
        ok: true,
        dur_ms: 5,
        seqs: Vec::new(),
        exit_code: None,
        error: None,
        start_ms: None,
        end_ms: None,
        cwd: Some("/tmp/plain-folder".to_string()),
        tool_use_id: None,
        desc: None,
    }];
    assert_eq!(repo_name(&by_flow).as_deref(), Some("plain-folder"));
    assert_eq!(
        super::rows::card_cwd_fallback(&by_flow).as_deref(),
        Some("/tmp/plain-folder")
    );

    // No root and no cwd anywhere: no location (grouped as No repository).
    let mut nowhere = sample_card("c-nowhere", 1_000, Some(2_000));
    nowhere.main_root = None;
    nowhere.root = "C:\\".to_string();
    nowhere.cwd = None;
    assert_eq!(repo_name(&nowhere), None);
    assert_eq!(card_repo_locator(&nowhere), None);
    assert!(!ActivitySummary::card(&nowhere, "t".into()).project_is_folder);
}

#[test]
fn row_titles_clean_forwarded_prompts_without_rewriting_cards() {
    let mut model = CardsModel::new();
    let mut card = sample_card("c-forwarded", 1_000, Some(2_000));
    card.prompt = r#"[T3 Code: the agent in T3 thread "802a7903-f216-4b4b-92a6-6ca2b1c0cad5" sent this message, not the user.]
<user_request>Fix the cart total. Check rounding too.</user_request>"#
        .to_string();
    let original = card.prompt.clone();
    model.on_push(card);

    assert_eq!(model.rows(UiLang::En)[0].title, "Fix the cart total.");
    assert_eq!(model.items()[0].prompt, original);
}

#[test]
fn row_titles_format_harness_envelopes_and_plain_prompts() {
    let mut model = CardsModel::new();
    let _ = model.request_first_page(1);

    let mut notice = sample_card("c-notice", 6_000, Some(7_000));
    notice.prompt = "<task-notification>\n<task-id>t1</task-id>\n</task-notification>".to_string();

    let mut sub_notice = sample_card("c-sub-notice", 5_000, Some(6_000));
    sub_notice.agent_id = "sub-1".to_string();
    sub_notice.agent_type = "Explore".to_string();
    sub_notice.prompt = " \n<task-notification>\n<status>completed</status>".to_string();

    let mut cmd_bare = sample_card("c-cmd-bare", 4_000, Some(5_000));
    cmd_bare.prompt = "<command-name>/compact</command-name>\n<command-message>compact</command-message>\n<command-args></command-args>".to_string();

    let mut cmd_args = sample_card("c-cmd-args", 3_000, Some(4_000));
    cmd_args.prompt = "<command-message>review</command-message>\n<command-name>/review</command-name>\n<command-args>64 --fast</command-args>".to_string();

    let mut plain = sample_card("c-plain", 2_000, Some(3_000));
    plain.prompt = "Fix discount calculation".to_string();

    let mut mid_mention = sample_card("c-mid", 1_000, Some(2_000));
    mid_mention.prompt = "Please explain what <task-notification> means".to_string();

    model.on_cards(
        1,
        vec![notice, sub_notice, cmd_bare, cmd_args, plain, mid_mention],
        None,
        Vec::new(),
    );

    let en_rows = model.rows(UiLang::En);
    assert_eq!(en_rows[0].title, "Background task notice");
    assert_eq!(en_rows[1].title, "Explore \u{203a} Background task notice");
    assert_eq!(en_rows[2].title, "/compact");
    assert_eq!(en_rows[3].title, "/review 64 --fast");
    assert_eq!(en_rows[4].title, "Fix discount calculation");
    assert_eq!(
        en_rows[5].title,
        "Please explain what <task-notification> means"
    );

    let id_rows = model.rows(UiLang::Id);
    assert_eq!(id_rows[0].title, "Notifikasi task latar");
    assert_eq!(id_rows[1].title, "Explore \u{203a} Notifikasi task latar");
    assert_eq!(id_rows[2].title, "/compact");
    assert_eq!(id_rows[3].title, "/review 64 --fast");
    assert_eq!(id_rows[4].title, "Fix discount calculation");
    assert_eq!(
        id_rows[5].title,
        "Please explain what <task-notification> means"
    );
}

fn chip_row(seq: u32, chip: &str, high: bool) -> EditRow {
    EditRow {
        seq,
        file: format!("f{seq}.json"),
        symbol: None,
        chip: chip.to_string(),
        high,
        matched: false,
        bash: None,
        tooltip: Vec::new(),
    }
}

#[test]
fn shared_plain_chip_moves_to_the_card_once() {
    let mut rows = vec![
        chip_row(1, "Other files", false),
        chip_row(2, "Other files", false),
    ];
    assert_eq!(
        rows::hoist_shared_chip(&mut rows),
        Some("Other files".to_string())
    );
    assert!(rows.iter().all(|r| r.chip.is_empty()));
}

#[test]
fn mixed_single_or_important_chips_stay_on_rows() {
    let mut mixed = vec![chip_row(1, "Other files", false), chip_row(2, "", false)];
    assert_eq!(rows::hoist_shared_chip(&mut mixed), None);
    assert_eq!(mixed[0].chip, "Other files");

    let mut single = vec![chip_row(1, "Other files", false)];
    assert_eq!(rows::hoist_shared_chip(&mut single), None);

    let mut high = vec![
        chip_row(1, "public API", true),
        chip_row(2, "public API", true),
    ];
    assert_eq!(rows::hoist_shared_chip(&mut high), None);
    assert_eq!(high[1].chip, "public API");
}

#[test]
fn final_review_activity_chip_carries_recorded_command_attribution() {
    let mut card = sample_card("c1", 1_000, Some(2_000));
    let bash = Block {
        via: BlockVia::Bash,
        bash: Some(BashInfo {
            cmd: "generate files".into(),
            candidates: 2,
        }),
        ..sample_block(2, "src/mixed.rs", vec![])
    };
    card.blocks = vec![
        sample_block(1, "src/mixed.rs", vec![]),
        bash.clone(),
        sample_block(3, "src/direct.rs", vec![]),
        Block {
            seq: 4,
            path: "src/unrecorded.rs".into(),
            recorded: false,
            ..bash
        },
    ];
    let mut model = CardsModel::new();
    model.on_push(card);
    let rows = model.rows(UiLang::En);
    assert_eq!(
        rows[0]
            .files
            .iter()
            .map(|chip| (chip.name.as_str(), chip.via_cmd))
            .collect::<Vec<_>>(),
        [
            ("mixed.rs", true),
            ("direct.rs", false),
            ("unrecorded.rs", false)
        ]
    );
}

#[test]
fn command_edit_only_card_keeps_its_file_chips() {
    let mut card = sample_card("command-only", 1_000, Some(2_000));
    card.blocks = [(1, "src/a.rs"), (2, "src/a.rs"), (3, "src/b.rs")]
        .into_iter()
        .map(|(seq, path)| Block {
            via: BlockVia::Bash,
            ..sample_block(seq, path, vec![])
        })
        .collect();
    let mut model = CardsModel::new();
    model.on_push(card);
    let rows = model.rows(UiLang::En);
    assert_eq!(
        rows[0]
            .files
            .iter()
            .map(|chip| (chip.name.as_str(), chip.edits, chip.via_cmd))
            .collect::<Vec<_>>(),
        [("a.rs", 2, true), ("b.rs", 1, true)]
    );
}

#[test]
fn file_chips_merge_repeat_edits_and_cap_at_four() {
    let mut card = sample_card("c1", 1_000, Some(2_000));
    card.blocks = vec![
        sample_block(1, "src/a.rs", Vec::new()),
        sample_block(2, "src/a.rs", Vec::new()),
        sample_block(3, "src/b.rs", Vec::new()),
        sample_block(4, "src/c.rs", Vec::new()),
        sample_block(5, "src/d.rs", Vec::new()),
        sample_block(6, "src/e.rs", Vec::new()),
        sample_block(7, "src/f.rs", Vec::new()),
    ];
    let mut model = CardsModel::new();
    let _ = model.request_first_page(1);
    model.on_cards(1, vec![card], None, Vec::new());
    let rows = model.rows(UiLang::En);
    let names: Vec<(&str, u32)> = rows[0]
        .files
        .iter()
        .map(|f| (f.name.as_str(), f.edits))
        .collect();
    assert_eq!(
        names,
        vec![("a.rs", 2), ("b.rs", 1), ("c.rs", 1), ("d.rs", 1)]
    );
    assert_eq!(rows[0].files_more, 2);
    assert_eq!(rows[0].files[0].tooltip[0].text, "src/a.rs");
}

#[test]
fn file_chips_with_one_name_keep_their_folder() {
    let mut card = sample_card("c1", 1_000, Some(2_000));
    card.blocks = vec![
        sample_block(1, "~/.claude/settings.json", Vec::new()),
        sample_block(2, "~/profile/home/settings.json", Vec::new()),
        sample_block(3, "src/a.rs", Vec::new()),
    ];
    let mut model = CardsModel::new();
    let _ = model.request_first_page(1);
    model.on_cards(1, vec![card], None, Vec::new());
    let names: Vec<String> = model.rows(UiLang::En)[0]
        .files
        .iter()
        .map(|f| f.name.clone())
        .collect();
    assert_eq!(
        names,
        vec![".claude/settings.json", "home/settings.json", "a.rs"]
    );
}

#[test]
fn rows_for_keeps_only_cards_of_the_project() {
    let mut cards = CardsModel::new();
    let mut other = sample_card("other", 2_000, Some(2_100));
    other.main_root = None;
    other.root = "/work/other".to_string();
    cards.request_first_page(1);
    cards.on_cards(
        1,
        vec![sample_card("mine", 1_000, Some(1_100)), other],
        None,
        Vec::new(),
    );

    let project = crate::atlas_model::ProjectId("/work/rocky".to_string());
    let rows = cards.rows_for(UiLang::En, &project);

    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].card_id, "mine");
}

#[test]
fn card_matches_project_spelled_differently_by_git() {
    // Cards store canonical roots; the sidebar's project id is git's spelling.
    let mut card = sample_card("mine", 1_000, Some(1_100));
    card.main_root = Some("c:/sharreddata/project/testing-rocky".to_string());
    let git = "C:\\SharredData\\project\\testing-rocky\\";
    assert!(super::in_project(&card, git, true));
    assert!(!super::in_project(&card, git, false));
    assert!(!super::in_project(
        &card,
        "C:/SharredData/project/other",
        true
    ));
}

#[test]
fn empty_log_for_a_project_says_so_when_other_projects_have_cards() {
    let mut cards = CardsModel::new();
    cards.request_first_page(1);
    cards.on_cards(1, Vec::new(), None, Vec::new());
    let project = crate::atlas_model::ProjectId("/work/rocky".to_string());
    assert_eq!(cards.empty_msg_for(Some(&project)), CardMsg::Empty);

    let mut other = sample_card("other", 2_000, Some(2_100));
    other.main_root = None;
    other.root = "/work/other".to_string();
    let _ = cards.request_first_page(2);
    cards.on_cards(2, vec![other], None, Vec::new());
    assert_eq!(
        cards.empty_msg_for(Some(&project)),
        CardMsg::EmptyForProject
    );
    assert_eq!(cards.empty_msg_for(None), CardMsg::Empty);
}

#[test]
fn set_target_refetches_once() {
    use rocky_proto::translate::QuoteLang;

    let mut model = CardsModel::new();
    let first = model.set_target(Some(QuoteLang::En), 1);
    assert_eq!(
        first,
        Some(ClientMsg::Cards {
            id: 1,
            query: None,
            before: None,
            limit: 20,
            translate_to: Some(QuoteLang::En),
        })
    );
    assert!(model.set_target(Some(QuoteLang::En), 2).is_none());

    let off = model.set_target(None, 3);
    assert_eq!(
        off,
        Some(ClientMsg::Cards {
            id: 3,
            query: None,
            before: None,
            limit: 20,
            translate_to: None,
        })
    );
    assert!(model.set_target(None, 4).is_none());
}

#[test]
fn tooltip_shows_cached_translation() {
    use rocky_proto::translate::{QuoteLang, QuoteTranslation, quote_key};

    let raw = "Saya cek parser dulu.";
    let translated = "I checked the parser first.";
    let mut card = sample_card("c1", 1_000, Some(2_000));
    let mut block = sample_block(1, "src/parser.rs", vec![Label::BodyChanged {}]);
    block.quote = Some(Quote {
        text: raw.to_string(),
        shared: false,
    });
    card.blocks = vec![block];

    let mut model = CardsModel::new();
    let _ = model.set_target(Some(QuoteLang::En), 1);
    model.on_cards(
        1,
        vec![card],
        None,
        vec![QuoteTranslation {
            quote_key: quote_key(raw),
            from: QuoteLang::Id,
            text: format!("**{translated}**"),
        }],
    );

    let rows = model.rows(UiLang::En);
    let edit_tooltip = &rows[0].edits[0].tooltip;
    let idx = edit_tooltip
        .iter()
        .position(|line| line.text == translated)
        .expect("translated quote line in edit tooltip");
    assert_eq!(edit_tooltip[idx + 1].text, "translated from Indonesian");

    let file_tooltip = &rows[0].files[0].tooltip;
    let f_idx = file_tooltip
        .iter()
        .position(|line| line.text == translated)
        .expect("translated quote line in file tooltip");
    assert_eq!(file_tooltip[f_idx + 1].text, "translated from Indonesian");
}

#[test]
fn tooltip_filters_wrong_language_empty_clean_and_clears_on_retarget() {
    use rocky_proto::translate::{QuoteLang, QuoteTranslation, quote_key};

    let raw_kept = "Merah.";
    let raw_wrong = "Biru.";
    let raw_empty = "Hijau.";

    let mut card = sample_card("c1", 2_000, Some(3_000));
    let mut b1 = sample_block(1, "src/a.rs", Vec::new());
    b1.quote = Some(Quote {
        text: raw_kept.to_string(),
        shared: false,
    });
    let mut b2 = sample_block(2, "src/b.rs", Vec::new());
    b2.quote = Some(Quote {
        text: raw_wrong.to_string(),
        shared: false,
    });
    let mut b3 = sample_block(3, "src/c.rs", Vec::new());
    b3.quote = Some(Quote {
        text: raw_empty.to_string(),
        shared: false,
    });
    card.blocks = vec![b1, b2, b3];

    let mut model = CardsModel::new();
    let _ = model.set_target(Some(QuoteLang::En), 1);
    model.on_cards(
        1,
        vec![card.clone()],
        Some("3000:c1".to_string()),
        vec![
            QuoteTranslation {
                quote_key: quote_key(raw_kept),
                from: QuoteLang::Id,
                text: "Red.".to_string(),
            },
            // Wrong direction (`from.other() == Id != En`): ignored.
            QuoteTranslation {
                quote_key: quote_key(raw_wrong),
                from: QuoteLang::En,
                text: "Should be ignored.".to_string(),
            },
            // Cleans to empty: treated as no translation, falls back to original.
            QuoteTranslation {
                quote_key: quote_key(raw_empty),
                from: QuoteLang::Id,
                text: "- *".to_string(),
            },
        ],
    );

    let rows = model.rows(UiLang::En);
    assert_eq!(
        rows[0].edits[0].tooltip,
        vec![
            TooltipLine::text("Red."),
            TooltipLine::text("translated from Indonesian"),
        ]
    );
    assert_eq!(rows[0].edits[1].tooltip, vec![TooltipLine::text(raw_wrong)]);
    assert_eq!(rows[0].edits[2].tooltip, vec![TooltipLine::text(raw_empty)]);

    // Load more keeps page 1 translations and adds page 2 translations.
    let raw_p2 = "Kuning.";
    let mut p2_card = sample_card("c2", 1_000, Some(2_000));
    let mut b_p2 = sample_block(1, "src/d.rs", Vec::new());
    b_p2.quote = Some(Quote {
        text: raw_p2.to_string(),
        shared: false,
    });
    p2_card.blocks = vec![b_p2];
    let more = model.request_more(2).unwrap();
    assert!(matches!(
        more,
        ClientMsg::Cards {
            id: 2,
            translate_to: Some(QuoteLang::En),
            ..
        }
    ));
    model.on_cards(
        2,
        vec![p2_card],
        None,
        vec![QuoteTranslation {
            quote_key: quote_key(raw_p2),
            from: QuoteLang::Id,
            text: "Yellow.".to_string(),
        }],
    );
    let rows = model.rows(UiLang::En);
    assert_eq!(rows[0].edits[0].tooltip[0].text, "Red.");
    assert_eq!(rows[1].edits[0].tooltip[0].text, "Yellow.");

    // Switching target off clears existing translations immediately and refetches with None.
    let off = model.set_target(None, 3).unwrap();
    assert!(matches!(
        off,
        ClientMsg::Cards {
            id: 3,
            translate_to: None,
            ..
        }
    ));
    assert_eq!(
        model.rows(UiLang::En)[0].edits[0].tooltip,
        vec![TooltipLine::text(raw_kept)]
    );
}

#[test]
fn tooltip_credits_only_translated_lines_when_mixed_with_misses() {
    use rocky_proto::translate::{QuoteLang, QuoteTranslation, quote_key};

    let raw_hit_a = "Merah.";
    let raw_miss_a = "Biru.";
    let raw_miss_b = "Kuning.";
    let raw_hit_b1 = "Hijau.";
    let raw_hit_b2 = "Putih.";

    let mut card = sample_card("c-mix", 2_000, Some(3_000));
    let mut b1 = sample_block(1, "src/a.rs", Vec::new());
    b1.quote = Some(Quote {
        text: raw_hit_a.to_string(),
        shared: false,
    });
    let mut b2 = sample_block(2, "src/a.rs", Vec::new());
    b2.quote = Some(Quote {
        text: raw_miss_a.to_string(),
        shared: false,
    });
    let mut b3 = sample_block(3, "src/b.rs", Vec::new());
    b3.quote = Some(Quote {
        text: raw_miss_b.to_string(),
        shared: false,
    });
    let mut b4 = sample_block(4, "src/b.rs", Vec::new());
    b4.quote = Some(Quote {
        text: raw_hit_b1.to_string(),
        shared: false,
    });
    let mut b5 = sample_block(5, "src/b.rs", Vec::new());
    b5.quote = Some(Quote {
        text: raw_hit_b2.to_string(),
        shared: false,
    });
    card.blocks = vec![b1, b2, b3, b4, b5];

    let mut model = CardsModel::new();
    let _ = model.set_target(Some(QuoteLang::En), 1);
    model.on_cards(
        1,
        vec![card],
        None,
        vec![
            QuoteTranslation {
                quote_key: quote_key(raw_hit_a),
                from: QuoteLang::Id,
                text: "Red.".to_string(),
            },
            QuoteTranslation {
                quote_key: quote_key(raw_hit_b1),
                from: QuoteLang::Id,
                text: "Green.".to_string(),
            },
            QuoteTranslation {
                quote_key: quote_key(raw_hit_b2),
                from: QuoteLang::Id,
                text: "White.".to_string(),
            },
        ],
    );

    let rows = model.rows(UiLang::En);
    assert_eq!(
        rows[0].files[0].tooltip,
        vec![
            TooltipLine::text("src/a.rs"),
            TooltipLine::text("Red."),
            TooltipLine::text("translated from Indonesian"),
            TooltipLine::text("Biru."),
        ]
    );
    assert_eq!(
        rows[0].files[1].tooltip,
        vec![
            TooltipLine::text("src/b.rs"),
            TooltipLine::text("Green."),
            TooltipLine::text("White."),
            TooltipLine::text("translated from Indonesian"),
            TooltipLine::text("Kuning."),
        ]
    );
}

#[test]
fn tooltip_translations_stay_scoped_per_card_and_drop_on_push() {
    use rocky_proto::translate::{QuoteLang, QuoteTranslation, quote_key};

    let shown = format!("{}...", "x".repeat(197));
    let translated_a = "Translated card A quote.";

    let mut card_a = sample_card("card-a", 2_000, Some(3_000));
    let mut blk_a = sample_block(1, "src/a.rs", Vec::new());
    blk_a.quote = Some(Quote {
        text: shown.clone(),
        shared: false,
    });
    card_a.blocks = vec![blk_a];

    let mut card_b = sample_card("card-b", 1_000, Some(2_000));
    let mut blk_b = sample_block(1, "src/b.rs", Vec::new());
    blk_b.quote = Some(Quote {
        text: shown.clone(),
        shared: false,
    });
    card_b.blocks = vec![blk_b];

    let mut model = CardsModel::new();
    let _ = model.set_target(Some(QuoteLang::En), 1);
    model.on_cards(
        1,
        vec![card_a.clone()],
        Some("3000:card-a".to_string()),
        vec![QuoteTranslation {
            quote_key: quote_key(&shown),
            from: QuoteLang::Id,
            text: translated_a.to_string(),
        }],
    );

    let _ = model.request_more(2).expect("load page 2");
    model.on_cards(2, vec![card_b], None, Vec::new());

    let rows = model.rows(UiLang::En);
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].card_id, "card-a");
    assert_eq!(
        rows[0].edits[0].tooltip,
        vec![
            TooltipLine::text(translated_a),
            TooltipLine::text("translated from Indonesian"),
        ]
    );
    assert_eq!(
        rows[0].files[0].tooltip,
        vec![
            TooltipLine::text("src/a.rs"),
            TooltipLine::text(translated_a),
            TooltipLine::text("translated from Indonesian"),
        ]
    );

    assert_eq!(rows[1].card_id, "card-b");
    assert_eq!(rows[1].edits[0].tooltip, vec![TooltipLine::text(&shown)]);
    assert_eq!(
        rows[1].files[0].tooltip,
        vec![TooltipLine::text("src/b.rs"), TooltipLine::text(&shown)]
    );
    assert!(
        !rows[1].edits[0]
            .tooltip
            .iter()
            .any(|l| l.text.starts_with("translated from"))
    );

    // A pushed revision of card-a drops its cached translation until refetched.
    let mut pushed_a = card_a;
    pushed_a.rev = 2;
    model.on_push(pushed_a);

    let rows = model.rows(UiLang::En);
    assert_eq!(rows[0].card_id, "card-a");
    assert_eq!(rows[0].edits[0].tooltip, vec![TooltipLine::text(&shown)]);
    assert_eq!(
        rows[0].files[0].tooltip,
        vec![TooltipLine::text("src/a.rs"), TooltipLine::text(&shown)]
    );
}

#[test]
fn page_reply_stores_translations_for_pushed_card_at_same_rev_not_newer() {
    use rocky_proto::translate::{QuoteLang, QuoteTranslation, quote_key};

    let raw_b = "Perbarui halaman selesai.";
    let translated_b = "Updated the done page.";
    let raw_c = "Simpan versi baru.";
    let translated_c = "Saved the new version.";

    let mut card_b = sample_card("card-b", 2_000, Some(3_000));
    card_b.rev = 4;
    let mut blk_b = sample_block(1, "src/b.rs", Vec::new());
    blk_b.quote = Some(Quote {
        text: raw_b.to_string(),
        shared: false,
    });
    card_b.blocks = vec![blk_b];

    let mut card_c_newer = sample_card("card-c", 1_000, Some(2_000));
    card_c_newer.rev = 5;
    let mut blk_c_newer = sample_block(1, "src/c.rs", Vec::new());
    blk_c_newer.quote = Some(Quote {
        text: raw_c.to_string(),
        shared: false,
    });
    card_c_newer.blocks = vec![blk_c_newer];

    let mut card_c_older = card_c_newer.clone();
    card_c_older.rev = 4;

    let mut card_a = sample_card("card-a", 3_000, Some(4_000));
    card_a.rev = 1;

    let mut model = CardsModel::new();
    let _ = model.set_target(Some(QuoteLang::En), 1);
    model.on_cards(1, vec![card_a], Some("4000:card-a".to_string()), Vec::new());

    // Push card B at rev 4 and card C at rev 5 before the next page arrives.
    model.on_push(card_b.clone());
    model.on_push(card_c_newer);

    let _ = model.request_more(2).expect("load page 2");
    model.on_cards(
        2,
        vec![card_b, card_c_older],
        None,
        vec![
            QuoteTranslation {
                quote_key: quote_key(raw_b),
                from: QuoteLang::Id,
                text: translated_b.to_string(),
            },
            QuoteTranslation {
                quote_key: quote_key(raw_c),
                from: QuoteLang::Id,
                text: translated_c.to_string(),
            },
        ],
    );

    let rows = model.rows(UiLang::En);
    let row_b = rows.iter().find(|r| r.card_id == "card-b").expect("card-b");
    assert_eq!(
        row_b.edits[0].tooltip,
        vec![
            TooltipLine::text(translated_b),
            TooltipLine::text("translated from Indonesian"),
        ]
    );
    assert_eq!(
        row_b.files[0].tooltip,
        vec![
            TooltipLine::text("src/b.rs"),
            TooltipLine::text(translated_b),
            TooltipLine::text("translated from Indonesian"),
        ]
    );

    let row_c = rows.iter().find(|r| r.card_id == "card-c").expect("card-c");
    assert_eq!(row_c.edits[0].tooltip, vec![TooltipLine::text(raw_c)]);
    assert_eq!(
        row_c.files[0].tooltip,
        vec![TooltipLine::text("src/c.rs"), TooltipLine::text(raw_c)]
    );
    assert!(
        !row_c.edits[0]
            .tooltip
            .iter()
            .any(|l| l.text.starts_with("translated from"))
    );
}

#[test]
fn page_reply_skips_translations_for_pushed_card_with_trimmed_blocks() {
    use rocky_proto::translate::{QuoteLang, QuoteTranslation, quote_key};

    let shown = format!("{}...", "x".repeat(197));

    let mut blk_1 = sample_block(1, "src/b1.rs", Vec::new());
    blk_1.quote = Some(Quote {
        text: shown.clone(),
        shared: false,
    });
    let mut blk_2 = sample_block(2, "src/b2.rs", Vec::new());
    blk_2.quote = Some(Quote {
        text: shown.clone(),
        shared: false,
    });

    let mut card_b_pushed = sample_card("card-b", 2_000, Some(3_000));
    card_b_pushed.rev = 4;
    card_b_pushed.blocks = vec![blk_1.clone(), blk_2];

    let mut card_b_trimmed = sample_card("card-b", 2_000, Some(3_000));
    card_b_trimmed.rev = 4;
    card_b_trimmed.blocks = vec![blk_1];
    card_b_trimmed.more_count = 1;

    let mut card_a = sample_card("card-a", 3_000, Some(4_000));
    card_a.rev = 1;

    let mut model = CardsModel::new();
    let _ = model.set_target(Some(QuoteLang::En), 1);
    model.on_cards(1, vec![card_a], Some("4000:card-a".to_string()), Vec::new());

    // Push full card B at rev 4 before page 2 delivers a trimmed copy at the same rev.
    model.on_push(card_b_pushed);

    let _ = model.request_more(2).expect("load page 2");
    model.on_cards(
        2,
        vec![card_b_trimmed],
        None,
        vec![QuoteTranslation {
            quote_key: quote_key(&shown),
            from: QuoteLang::Id,
            text: "Translated.".to_string(),
        }],
    );

    let rows = model.rows(UiLang::En);
    let row_b = rows.iter().find(|r| r.card_id == "card-b").expect("card-b");
    assert_eq!(row_b.edits.len(), 2);
    assert_eq!(row_b.edits[0].tooltip, vec![TooltipLine::text(&shown)]);
    assert_eq!(row_b.edits[1].tooltip, vec![TooltipLine::text(&shown)]);
    assert_eq!(
        row_b.files[0].tooltip,
        vec![TooltipLine::text("src/b1.rs"), TooltipLine::text(&shown)]
    );
    assert_eq!(
        row_b.files[1].tooltip,
        vec![TooltipLine::text("src/b2.rs"), TooltipLine::text(&shown)]
    );
    assert!(
        !row_b
            .edits
            .iter()
            .flat_map(|e| e.tooltip.iter())
            .chain(row_b.files.iter().flat_map(|f| f.tooltip.iter()))
            .any(|l| l.text.starts_with("translated from"))
    );
}

#[test]
fn pulse_cache_ignores_search_and_status_filter_changes() {
    use std::collections::BTreeMap;

    let mut cards = WorkspaceCards::default();
    let now = 10_000_000;
    let done = sample_card("done-1", now - 60_000, Some(now - 30_000));
    let mut failed = sample_card("fail-1", now - 400_000, Some(now - 360_000));
    failed.status = CardStatus::Failed;
    cards.history.on_push(done);
    cards.history.on_push(failed);

    let agents = BTreeMap::new();
    let linger = crate::now_model::SessionLinger::default();
    let mut cache = PulseCache::default();

    let baseline = cache.pulse(&cards.history, (None, None), &agents, 0, &linger, now);
    assert_eq!(baseline.total, 2);
    assert_eq!(baseline.failed_total, 1);
    assert_eq!(cache.rebuilds(), 1);

    // Changing status filter does not change Pulse or invalidate the cache.
    for filter in StatusFilter::ALL {
        let groups =
            ActivityGroups::new(cards.activity(UiLang::En, (None, None), &agents, &linger, now));
        let _visible: Vec<_> = groups.visible(filter).collect();
        let after_filter = cache.pulse(&cards.history, (None, None), &agents, 0, &linger, now);
        assert_eq!(after_filter, baseline);
    }
    assert_eq!(cache.rebuilds(), 1);

    // Starting a search and populating search results leaves Pulse and cache untouched.
    assert!(cards.search("only-missing".into(), None, 1).is_some());
    cards
        .search
        .as_mut()
        .unwrap()
        .on_cards(1, Vec::new(), None, Vec::new());
    let during_search = cache.pulse(&cards.history, (None, None), &agents, 0, &linger, now);
    assert_eq!(during_search, baseline);
    assert_eq!(cache.rebuilds(), 1);

    // Clearing search also hits the cache.
    assert!(cards.search(String::new(), None, 2).is_none());
    let after_clear = cache.pulse(&cards.history, (None, None), &agents, 0, &linger, now);
    assert_eq!(after_clear, baseline);
    assert_eq!(cache.rebuilds(), 1);
}

#[test]
fn pulse_cache_ages_rows_across_bucket_boundaries_without_rebuilding() {
    use std::collections::BTreeMap;

    let mut history = CardsModel::new();
    let t0 = 20_000_000;
    let mut card = sample_card("aging", t0 - 1_000, Some(t0));
    card.status = CardStatus::Failed;
    history.on_push(card);

    let agents = BTreeMap::new();
    let linger = crate::now_model::SessionLinger::default();
    let mut cache = PulseCache::default();

    let p0 = cache.pulse(&history, (None, None), &agents, 0, &linger, t0);
    assert_eq!(p0.counts[23], 1);
    assert_eq!(p0.failed[23], 1);
    assert_eq!(p0.total, 1);
    assert_eq!(cache.rebuilds(), 1);

    // Advance by one 5-minute bucket: row moves from bucket 23 to 22 without rebuilding.
    let p1 = cache.pulse(
        &history,
        (None, None),
        &agents,
        0,
        &linger,
        t0 + PULSE_BUCKET_MS,
    );
    assert_eq!(p1.counts[23], 0);
    assert_eq!(p1.counts[22], 1);
    assert_eq!(p1.failed[22], 1);
    assert_eq!(p1.total, 1);
    assert_eq!(cache.rebuilds(), 1);

    // Advance past the full 2-hour window: row ages out completely without rebuilding.
    let p2 = cache.pulse(
        &history,
        (None, None),
        &agents,
        0,
        &linger,
        t0 + PULSE_BUCKET_MS * (PULSE_BUCKETS as u64),
    );
    assert_eq!(p2, Pulse::default());
    assert_eq!(cache.rebuilds(), 1);
}

#[test]
fn pulse_cache_invalidates_on_history_live_linger_and_scope_changes() {
    use rocky_proto::pipe::{ServerMsg, StatusOp};

    let now = 30_000_000;
    let mut history = CardsModel::new();
    history.on_push(sample_card("c1", now - 2_000, Some(now - 1_000)));
    let mut model = crate::view::Model::new();
    let mut linger = crate::now_model::SessionLinger::default();
    let mut cache = PulseCache::default();

    let p1 = cache.pulse(
        &history,
        (None, None),
        model.agents(),
        model.agents_revision(),
        &linger,
        now,
    );
    assert_eq!(p1.total, 1);
    assert_eq!(cache.rebuilds(), 1);

    // History push invalidates cache.
    let mut c2 = sample_card("c2", now - 5_000, Some(now - 4_000));
    c2.root = "/work/other".into();
    c2.main_root = None;
    c2.status = CardStatus::Failed;
    history.on_push(c2);
    let p2 = cache.pulse(
        &history,
        (None, None),
        model.agents(),
        model.agents_revision(),
        &linger,
        now,
    );
    assert_eq!(p2.total, 2);
    assert_eq!(p2.failed_total, 1);
    assert_eq!(cache.rebuilds(), 2);

    // Live-state change invalidates cache.
    let mut live = workspace_agent("/work/rocky");
    live.key.session_id = "live-sess".into();
    live.last_event_ms = now - 500;
    model.apply(ServerMsg::Status {
        op: StatusOp::Upsert,
        agent: live.clone(),
    });
    let p3 = cache.pulse(
        &history,
        (None, None),
        model.agents(),
        model.agents_revision(),
        &linger,
        now,
    );
    assert_eq!(p3.total, 3);
    assert_eq!(cache.rebuilds(), 3);

    // Linger transition invalidates cache; expiry at `now + DEAD_HARNESS_LINGER_MS` also invalidates.
    let mut ended = live.clone();
    ended.status = Status::Done;
    ended.last_event_ms = now;
    let finish_msg = ServerMsg::Status {
        op: StatusOp::Upsert,
        agent: ended,
    };
    linger.observe(&finish_msg, model.agents(), now);
    model.apply(finish_msg);
    let p4 = cache.pulse(
        &history,
        (None, None),
        model.agents(),
        model.agents_revision(),
        &linger,
        now + 100,
    );
    assert_eq!(p4.total, 3);
    assert_eq!(cache.rebuilds(), 4);

    // Once linger expires, the cache invalidates even before `linger.expire()` runs.
    let p5 = cache.pulse(
        &history,
        (None, None),
        model.agents(),
        model.agents_revision(),
        &linger,
        now + crate::now_model::DEAD_HARNESS_LINGER_MS,
    );
    assert_eq!(p5.total, 2);
    assert_eq!(cache.rebuilds(), 5);

    // Scope change invalidates cache.
    let other_project = card_project(&history.items()[1]);
    let p6 = cache.pulse(
        &history,
        (Some(&other_project), None),
        model.agents(),
        model.agents_revision(),
        &linger,
        now + crate::now_model::DEAD_HARNESS_LINGER_MS,
    );
    assert_eq!(p6.total, 1);
    assert_eq!(p6.failed_total, 1);
    assert_eq!(cache.rebuilds(), 6);
}

#[test]
fn pulse_cache_matches_unfiltered_history_activity_across_scopes() {
    use rocky_proto::pipe::{ServerMsg, StatusOp};

    let now = 40_000_000;
    let mut history = CardsModel::new();
    let mut open = sample_card("open-1", now - 60_000, None);
    open.status = CardStatus::Open;
    open.session_id = "s-open".into();
    let mut failed = sample_card("fail-1", now - 350_000, Some(now - 310_000));
    failed.status = CardStatus::Failed;
    failed.session_id = "s-fail".into();
    let mut other = sample_card("other-1", now - 20_000, Some(now - 10_000));
    other.root = "/work/other".into();
    other.main_root = None;
    other.session_id = "s-other".into();
    let other_project = card_project(&other);
    let rocky_project = card_project(&open);
    history.on_push(open);
    history.on_push(failed);
    history.on_push(other);

    let mut model = crate::view::Model::new();
    let mut open_agent = workspace_agent("/work/rocky");
    open_agent.key.session_id = "s-open".into();
    open_agent.status = Status::Failed;
    open_agent.last_event_ms = now - 5_000;
    let mut live_only = workspace_agent("/work/rocky");
    live_only.key.session_id = "s-live".into();
    live_only.last_event_ms = now - 2_000;
    let mut linger_agent = workspace_agent("/work/other");
    linger_agent.key.session_id = "s-linger".into();
    linger_agent.last_event_ms = now - 3_000;
    for agent in [&open_agent, &live_only, &linger_agent] {
        model.apply(ServerMsg::Status {
            op: StatusOp::Upsert,
            agent: agent.clone(),
        });
    }

    let mut linger = crate::now_model::SessionLinger::default();
    let mut finished = linger_agent.clone();
    finished.status = Status::Done;
    finished.last_event_ms = now - 1_000;
    let finish_msg = ServerMsg::Status {
        op: StatusOp::Upsert,
        agent: finished,
    };
    linger.observe(&finish_msg, model.agents(), now - 1_000);
    model.apply(finish_msg);

    let mut cache = PulseCache::default();
    let scopes: [(Option<&ProjectId>, Option<&str>); 4] = [
        (None, None),
        (Some(&rocky_project), None),
        (Some(&other_project), None),
        (Some(&rocky_project), Some("s-open")),
    ];
    for scope in scopes {
        let expected = pulse(
            history
                .activity(UiLang::En, scope, model.agents(), &linger, now)
                .iter(),
            now,
        );
        let actual = cache.pulse(
            &history,
            scope,
            model.agents(),
            model.agents_revision(),
            &linger,
            now,
        );
        assert_eq!(actual, expected, "scope={scope:?}");
    }
}
