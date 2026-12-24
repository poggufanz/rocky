use rocky_proto::cards::{Block, BlockVia, Card, CardStatus, Coverage, CoverageState, Importance};
use rocky_proto::pipe::{BlockSnippet, DiffLine, DiffLineKind, SnippetLine};

use super::*;
use crate::now_model::{GraceState, SessionLinger};
use crate::view::Model;

fn working_for_card(card: &Card) -> rocky_proto::pipe::AgentStatus {
    use rocky_proto::pipe::{AgentStatus, RepoInfo, Status};
    AgentStatus {
        key: AgentKey {
            session_id: card.session_id.clone(),
            agent_id: card.agent_id.clone(),
        },
        agent_type: None,
        status: Status::Working,
        action: None,
        summary: None,
        description: None,
        failures: 0,
        last_event_ms: 1_700,
        quiet_10m: false,
        repo: RepoInfo {
            root: Some(card.root.clone()),
            main_root: None,
            name: "repo".into(),
            branch: None,
        },
        prompt: None,
        harness: None,
    }
}

#[test]
fn final_review_saved_turn_before_next_working_turn_promotes_the_selection() {
    assert_selected_turn_handoff(true);
}

#[test]
fn final_review_saved_turn_after_next_working_turn_promotes_the_selection() {
    assert_selected_turn_handoff(false);
}

fn assert_selected_turn_handoff(saved_first: bool) {
    use rocky_proto::pipe::{PromptText, Status, StatusOp, TimelineEntry, TimelineKind};

    let a = sample_card("turn-a");
    let mut working = working_for_card(&a);
    let prompt = |text: &str| {
        Some(PromptText {
            text: text.into(),
            truncated: false,
        })
    };
    working.prompt = prompt("Selected turn A");
    let key = working.key.clone();
    let mut live = Some(LiveSelection::new(
        crate::cards_model::workspace_project(&working),
        key.clone(),
    ));
    let upsert = |agent| ServerMsg::Status {
        op: StatusOp::Upsert,
        agent,
    };
    let mut model = Model::new();
    model.apply(upsert(working.clone()));
    let timeline = |ms, path: &str| ServerMsg::Timeline {
        id: 1,
        key: key.clone(),
        entries: vec![TimelineEntry {
            ms,
            kind: TimelineKind::Tool,
            tool_name: Some("Read".into()),
            text: Some(path.into()),
            outcome: None,
            dur_ms: None,
        }],
    };
    model.apply(timeline(1_650, "src/turn-a.rs"));
    let mut stopped = working.clone();
    stopped.status = Status::Done;
    stopped.last_event_ms = 2_000;
    let next = rocky_proto::pipe::AgentStatus {
        prompt: prompt("Next turn B"),
        last_event_ms: 2_100,
        ..working
    };
    let mut cards = WorkspaceCards::default();
    let mut linger = SessionLinger::default();
    let mut view = View::CardDetail;
    let mut detail = None;
    let mut diff = None;
    let mut handoff = None;
    let mut messages = [upsert(stopped), ServerMsg::Card { item: a }, upsert(next)];
    if !saved_first {
        messages.swap(1, 2);
    }
    for msg in messages {
        route_card_msg(
            &msg,
            &mut view,
            cards.listing_for(&msg),
            &mut detail,
            &mut diff,
            UiLang::En,
        );
        linger.observe(&msg, model.agents(), 2_100);
        live.as_mut()
            .unwrap()
            .track_grace(&linger, &model, 2_100, Some(&msg));
        model.apply(msg);
        remember_live_handoff(&mut handoff, live.as_ref(), &cards);
    }
    model.apply(timeline(2_101, "src/turn-b.rs"));
    assert_eq!(model.agents()[&key].status, Status::Working);
    assert!(linger.get(&key, 2_100).is_none());
    let pending = live.as_ref().unwrap();
    assert!(pending.activity_id(&linger, 2_100).is_none());
    let displayed = pending.detail(&model, UiLang::En, 2_100).unwrap();
    assert_eq!(displayed.prompt_clean, "Selected turn A");
    assert_eq!(displayed.grace, Some(GraceState::JustFinished));
    assert_eq!(displayed.steps.unwrap()[0].0, 1_650);
    assert!(!pending.is_visible(&model, 2_100 + crate::now_model::DEAD_HARNESS_LINGER_MS));
    let request = promote_live_detail(&mut live, &mut detail, handoff, None, || 10);
    assert_eq!(
        request,
        Some(ClientMsg::CardDetail {
            id: 10,
            card_id: "turn-a".into(),
            translate_to: None
        })
    );
    assert_eq!(detail.as_ref().unwrap().card_id(), "turn-a");
    assert!(live.is_none());
}

#[test]
fn final_review_card_push_closes_a_diff_when_its_sequence_changes_path() {
    assert_new_revision_closes_diff(RevisionSource::Push, false);
}

#[test]
fn final_review_card_push_closes_a_diff_when_the_last_block_is_retracted() {
    assert_new_revision_closes_diff(RevisionSource::Push, true);
}

#[test]
fn final_review_detail_reply_closes_a_diff_when_its_sequence_changes_path() {
    assert_new_revision_closes_diff(RevisionSource::Detail, false);
}

#[test]
fn residual_review_card_list_reply_closes_a_diff_and_refreshes_the_selected_card() {
    assert_new_revision_closes_diff(RevisionSource::List, false);
}

enum RevisionSource {
    Push,
    Detail,
    List,
}

fn assert_new_revision_closes_diff(source: RevisionSource, retract: bool) {
    let mut view = View::CardDetail;
    let mut cards = CardsModel::new();
    let original = sample_card("changed");
    let seq = original.blocks[0].seq;
    let (mut loaded, _) = DetailModel::open(original.card_id.clone(), 1, None);
    loaded.on_detail(1, original.clone(), vec![], vec![], vec![], UiLang::En);
    let mut detail = Some(loaded);
    let mut diff = None;
    assert!(open_diff(&mut view, detail.as_ref(), &mut diff, seq, 2).is_some());
    let old_page = ServerMsg::BlockDiff {
        id: 2,
        lines: vec![DiffLine {
            syntax_notes: Vec::new(),
            kind: DiffLineKind::Added,
            text: "+original file".into(),
        }],
        page: 0,
        pages: 2,
        missing: false,
    };
    let route = |msg: &ServerMsg,
                 view: &mut View,
                 cards: &mut CardsModel,
                 detail: &mut Option<DetailModel>,
                 diff: &mut Option<DiffModel>| {
        route_card_msg(msg, view, cards, detail, diff, UiLang::En)
    };
    assert!(route(
        &old_page,
        &mut view,
        &mut cards,
        &mut detail,
        &mut diff
    ));
    assert!(matches!(
        diff.as_ref().unwrap().state(),
        DiffState::Page { .. }
    ));

    let mut revised = original;
    revised.rev += 1;
    if retract {
        revised.blocks.clear();
    } else {
        revised.blocks[0].path = "src/late.rs".into();
    }
    let announcement = match source {
        RevisionSource::Push => Some(ServerMsg::Card {
            item: revised.clone(),
        }),
        RevisionSource::Detail => None,
        RevisionSource::List => {
            cards.request_first_page(7);
            let reply = |id| ServerMsg::Cards {
                id,
                items: vec![revised.clone()],
                next: None,
                translations: vec![],
            };
            route(&reply(6), &mut view, &mut cards, &mut detail, &mut diff);
            assert_eq!(view, View::BlockDiff);
            assert!(diff.is_some());
            Some(reply(7))
        }
    };
    if let Some(announcement) = announcement {
        assert!(route(
            &announcement,
            &mut view,
            &mut cards,
            &mut detail,
            &mut diff,
        ));
        assert_eq!(view, View::CardDetail);
        assert!(diff.is_none());
        assert!(open_diff(&mut view, detail.as_ref(), &mut diff, seq, 3).is_none());
        assert_eq!(
            detail.as_mut().unwrap().refresh_revision(|| 4),
            Some(ClientMsg::CardDetail {
                id: 4,
                card_id: revised.card_id.clone(),
                translate_to: None,
            })
        );
        assert!(open_diff(&mut view, detail.as_ref(), &mut diff, seq, 3).is_none());
        assert_eq!(
            map_workspace_key(
                "d",
                false,
                false,
                WorkspaceKeyState {
                    view,
                    detail: detail.as_ref(),
                    ..WorkspaceKeyState::default()
                },
            ),
            None
        );
    } else {
        assert!(
            detail
                .as_mut()
                .unwrap()
                .retarget(4, Some(QuoteLang::En))
                .is_some()
        );
    }
    assert!(route(
        &ServerMsg::CardDetail {
            id: 4,
            card: revised,
            snippets: vec![],
            translations: vec![],
            pending: vec![],
        },
        &mut view,
        &mut cards,
        &mut detail,
        &mut diff,
    ));
    assert_eq!(view, View::CardDetail);
    assert!(diff.is_none());
    assert!(!route(
        &old_page,
        &mut view,
        &mut cards,
        &mut detail,
        &mut diff
    ));
    let DetailState::Ready(ready) = detail.as_ref().unwrap().state() else {
        panic!("expected refreshed card");
    };
    assert_eq!(
        ready.blocks().next().map(|block| block.path.as_str()),
        (!retract).then_some("src/late.rs")
    );
    if retract {
        assert_eq!(
            map_workspace_key(
                "d",
                false,
                false,
                WorkspaceKeyState {
                    view,
                    detail: detail.as_ref(),
                    ..WorkspaceKeyState::default()
                },
            ),
            None
        );
    } else {
        assert!(open_diff(&mut view, detail.as_ref(), &mut diff, seq, 5).is_some());
    }
}

#[test]
fn workspace_round_two_revision_reply_survives_disabling_translation() {
    let mut view = View::Agents;
    let mut cards = CardsModel::new();
    let mut detail = None;
    let mut diff = None;
    let _ = open_detail(
        &mut view,
        &mut detail,
        &mut diff,
        "picked".into(),
        1,
        Some(QuoteLang::En),
    );
    let mut route = |msg, detail: &mut Option<DetailModel>| {
        route_card_msg(&msg, &mut view, &mut cards, detail, &mut diff, UiLang::En)
    };
    let reply = |id, card| ServerMsg::CardDetail {
        id,
        card,
        snippets: Vec::new(),
        translations: Vec::new(),
        pending: Vec::new(),
    };
    let mut newer = sample_card("picked");
    assert!(route(reply(1, newer.clone()), &mut detail));
    newer.rev = 2;
    newer.blocks[0].path = "src/revised.rs".into();
    assert!(route(
        ServerMsg::Card {
            item: newer.clone()
        },
        &mut detail
    ));
    let selected = detail.as_mut().unwrap();
    assert!(matches!(
        selected.refresh_revision(|| 2),
        Some(ClientMsg::CardDetail { id: 2, .. })
    ));
    assert_eq!(selected.retarget(3, None), None);
    assert_eq!(selected.pending_id(), Some(2));
    assert!(route(reply(2, newer), &mut detail));
    let selected = detail.as_mut().unwrap();
    let DetailState::Ready(ready) = selected.state() else {
        panic!("expected refreshed detail")
    };
    assert_eq!(ready.blocks().next().unwrap().path, "src/revised.rs");
    assert_eq!(selected.refresh_revision(|| 4), None);
}

#[test]
fn workspace_round_two_selected_grace_promotes_to_the_matching_saved_detail() {
    use rocky_proto::pipe::{Status, StatusOp};

    let mut card = sample_card("saved");
    let agent = working_for_card(&card);
    let key = agent.key.clone();
    let project = crate::cards_model::workspace_project(&agent);
    let previous = [(key.clone(), agent.clone())].into_iter().collect();
    let mut finished = agent.clone();
    finished.status = Status::Done;
    finished.last_event_ms = 2_000;
    let events = [
        ServerMsg::Status {
            op: StatusOp::Upsert,
            agent: finished,
        },
        ServerMsg::Status {
            op: StatusOp::Remove,
            agent,
        },
    ];
    let mut older = sample_card("older");
    older.started_ms = 100;
    older.ended_ms = Some(900);
    card.blocks[0].path = "src/saved.rs".into();
    for event in events {
        let mut linger = SessionLinger::default();
        linger.observe(&event, &previous, 3_000);
        let mut live = Some(LiveSelection::new(project.clone(), key.clone()));
        live.as_mut()
            .unwrap()
            .track_grace(&linger, &Model::new(), 3_000, None);
        let mut cards = WorkspaceCards::default();
        cards.history.on_push(older.clone());
        let mut handoff = None;
        remember_live_handoff(&mut handoff, live.as_ref(), &cards);
        assert!(handoff.is_none());
        // The inbox matches a saved card before sweeping grace on the expiry tick.
        assert!(linger.get(&key, 15_000).is_none());
        cards.history.on_push(card.clone());
        remember_live_handoff(&mut handoff, live.as_ref(), &cards);
        let mut detail = None;
        assert_eq!(
            promote_live_detail(&mut live, &mut detail, handoff, Some(QuoteLang::En), || 5),
            Some(ClientMsg::CardDetail {
                id: 5,
                card_id: "saved".into(),
                translate_to: Some(QuoteLang::En)
            }),
        );
        assert!(live.is_none());
        let selected = detail.as_mut().unwrap();
        assert_eq!(selected.card_id(), "saved");
        selected.on_detail(
            5,
            card.clone(),
            Vec::new(),
            Vec::new(),
            Vec::new(),
            UiLang::En,
        );
        let DetailState::Ready(ready) = selected.state() else {
            panic!("expected saved card detail")
        };
        assert_eq!(ready.blocks().next().unwrap().path, "src/saved.rs");
    }
}

#[test]
fn workspace_review_pushes_refresh_selected_detail_and_coalesce_inflight_revisions() {
    let mut view = View::Agents;
    let mut cards = CardsModel::new();
    let mut detail = None;
    let mut diff = None;
    let _ = open_detail(&mut view, &mut detail, &mut diff, "picked".into(), 1, None);
    let mut route = |msg, detail: &mut Option<DetailModel>| {
        route_card_msg(&msg, &mut view, &mut cards, detail, &mut diff, UiLang::En)
    };
    let reply = |id, card| ServerMsg::CardDetail {
        id,
        card,
        snippets: Vec::new(),
        translations: Vec::new(),
        pending: Vec::new(),
    };
    let mut rev = sample_card("picked");
    assert!(route(reply(1, rev.clone()), &mut detail));
    let mut unrelated = sample_card("other");
    unrelated.rev = 10;
    assert!(route(ServerMsg::Card { item: unrelated }, &mut detail));
    assert_eq!(detail.as_mut().unwrap().refresh_revision(|| 2), None);

    rev.rev = 2;
    rev.blocks[0].path = "src/new.rs".into();
    assert!(route(ServerMsg::Card { item: rev.clone() }, &mut detail));
    assert_eq!(
        detail.as_mut().unwrap().refresh_revision(|| 2),
        Some(ClientMsg::CardDetail {
            id: 2,
            card_id: "picked".into(),
            translate_to: None,
        })
    );

    let mut latest = rev.clone();
    latest.rev = 3;
    latest.blocks[0].path = "src/latest.rs".into();
    assert!(route(
        ServerMsg::Card {
            item: latest.clone()
        },
        &mut detail
    ));
    assert_eq!(detail.as_mut().unwrap().refresh_revision(|| 3), None);
    assert!(route(reply(2, rev), &mut detail));
    assert_eq!(
        detail.as_mut().unwrap().refresh_revision(|| 3),
        Some(ClientMsg::CardDetail {
            id: 3,
            card_id: "picked".into(),
            translate_to: None,
        })
    );
    assert!(route(reply(3, latest.clone()), &mut detail));
    assert!(route(ServerMsg::Card { item: latest }, &mut detail));
    let detail = detail.as_mut().unwrap();
    assert_eq!(detail.refresh_revision(|| 4), None);
    let DetailState::Ready(ready) = detail.state() else {
        panic!("expected refreshed detail")
    };
    assert_eq!(ready.blocks().next().unwrap().path, "src/latest.rs");
    assert_eq!(view, View::CardDetail);
}

#[test]
fn workspace_selecting_a_card_preserves_search_and_an_open_selection() {
    let mut cards = CardsModel::new();
    let _ = cards.set_query("cart validation".into(), 1);
    let mut view = View::Agents;
    let mut detail = None;
    let mut diff = None;
    let _ = open_detail(&mut view, &mut detail, &mut diff, "c1".into(), 2, None);
    let _ = open_detail(&mut view, &mut detail, &mut diff, "c1".into(), 3, None);
    assert_eq!(cards.query(), "cart validation");
    assert_eq!(detail.as_ref().map(DetailModel::card_id), Some("c1"));
    assert_eq!(detail.as_ref().and_then(DetailModel::pending_id), Some(2));
}
use crate::card_detail_model::{DetailState, DiffState};
use crate::cards_model::PAGE_LIMIT;

pub(super) fn sample_card(id: &str) -> Card {
    Card {
        v: 1,
        card_id: id.to_string(),
        rev: 1,
        repo_id: "r1".to_string(),
        root: "C:/repo".to_string(),
        main_root: None,
        branch: Some("main".to_string()),
        session_id: "s1".to_string(),
        agent_id: "a1".to_string(),
        agent_type: "claude".to_string(),
        parent_card_id: None,
        started_ms: 1_000,
        ended_ms: Some(2_000),
        status: CardStatus::Done,
        prompt: "fix parser".to_string(),
        prompt_truncated: false,
        importance: Importance::Medium,
        blocks: vec![Block {
            seq: 7,
            path: "src/lib.rs".to_string(),
            symbol: None,
            labels: Vec::new(),
            importance: Importance::Medium,
            via: BlockVia::Edit,
            tool_use_ids: Vec::new(),
            bash: None,
            before: Some("a".to_string()),
            after: Some("b".to_string()),
            recorded: true,
            line: Some(10),
            added: Some(1),
            removed: Some(1),
            quote: None,
        }],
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

#[test]
fn reconnect_refreshes_open_views() {
    let mut cards = CardsModel::new();
    let mut next = 10_u64;
    let mut alloc = || {
        next += 1;
        next
    };
    let _ = cards.set_query("auth".to_string(), alloc());

    // List only: requests page 1 keeping query "auth".
    let msgs = on_reconnect(&mut cards, None, None, None, &mut alloc);
    assert_eq!(
        msgs,
        vec![ClientMsg::Cards {
            id: 12,
            query: Some("auth".to_string()),
            before: None,
            limit: PAGE_LIMIT,
            translate_to: None,
        }]
    );

    // Detail + diff open at page 2: requests page 1 + detail + same seq/page diff.
    let (mut detail, _) = DetailModel::open("c1".to_string(), alloc(), None);
    detail.on_detail(
        13,
        sample_card("c1"),
        Vec::new(),
        Vec::new(),
        Vec::new(),
        UiLang::En,
    );
    assert!(matches!(detail.state(), DetailState::Ready(_)));

    let (mut diff, _) = DiffModel::open("c1".to_string(), 7, alloc());
    diff.on_diff(
        14,
        vec![DiffLine {
            syntax_notes: Vec::new(),
            kind: DiffLineKind::Added,
            text: "+ok".to_string(),
        }],
        0,
        3,
        false,
    );
    let _ = diff.go(2, alloc());
    diff.on_diff(
        15,
        vec![DiffLine {
            syntax_notes: Vec::new(),
            kind: DiffLineKind::Added,
            text: "+p2".to_string(),
        }],
        2,
        3,
        false,
    );
    assert!(matches!(diff.state(), DiffState::Page { page: 2, .. }));

    let msgs = on_reconnect(
        &mut cards,
        Some(&mut detail),
        Some(&mut diff),
        None,
        &mut alloc,
    );
    assert_eq!(
        msgs,
        vec![
            ClientMsg::Cards {
                id: 16,
                query: Some("auth".to_string()),
                before: None,
                limit: PAGE_LIMIT,
                translate_to: None,
            },
            ClientMsg::CardDetail {
                id: 17,
                card_id: "c1".to_string(),
                translate_to: None,
            },
            ClientMsg::BlockDiff {
                id: 18,
                card_id: "c1".to_string(),
                seq: 7,
                page: 2,
            },
        ]
    );
    assert_eq!(detail.pending_id(), Some(17));
    assert_eq!(diff.pending_id(), Some(18));
    assert_eq!(detail.state(), &DetailState::Loading);
    assert_eq!(diff.state(), &DiffState::Loading);

    let mut view = View::BlockDiff;
    let mut opt_detail = Some(detail);
    let mut opt_diff = Some(diff);
    assert!(route_card_msg(
        &ServerMsg::CardDetail {
            id: 17,
            card: sample_card("c1"),
            snippets: Vec::new(),
            translations: Vec::new(),
            pending: Vec::new(),
        },
        &mut view,
        &mut cards,
        &mut opt_detail,
        &mut opt_diff,
        UiLang::En,
    ));
    assert!(matches!(
        opt_detail.as_ref().unwrap().state(),
        DetailState::Ready(_)
    ));
    assert!(route_card_msg(
        &ServerMsg::BlockDiff {
            id: 18,
            lines: vec![DiffLine {
                syntax_notes: Vec::new(),
                kind: DiffLineKind::Added,
                text: "+refreshed".to_string(),
            }],
            page: 2,
            pages: 3,
            missing: false,
        },
        &mut view,
        &mut cards,
        &mut opt_detail,
        &mut opt_diff,
        UiLang::En,
    ));
    assert!(matches!(
        opt_diff.as_ref().unwrap().state(),
        DiffState::Page {
            page: 2,
            pages: 3,
            ..
        }
    ));
}

#[test]
fn inbox_routes_card_messages() {
    let mut view = View::Agents;
    let mut cards = CardsModel::new();
    let mut detail = None;
    let mut diff = None;

    let req = cards.request_first_page(1);
    assert!(matches!(req, ClientMsg::Cards { id: 1, .. }));

    // Cards reply populates the list model.
    let changed = route_card_msg(
        &ServerMsg::Cards {
            id: 1,
            items: vec![sample_card("c1")],
            next: None,
            translations: Vec::new(),
        },
        &mut view,
        &mut cards,
        &mut detail,
        &mut diff,
        UiLang::En,
    );
    assert!(changed);
    assert_eq!(cards.rows(UiLang::En).len(), 1);

    // Card push updates/inserts into CardsModel.
    let mut updated = sample_card("c2");
    updated.started_ms = 2_000;
    let changed = route_card_msg(
        &ServerMsg::Card { item: updated },
        &mut view,
        &mut cards,
        &mut detail,
        &mut diff,
        UiLang::En,
    );
    assert!(changed);
    assert_eq!(cards.rows(UiLang::En).len(), 2);

    // Open detail (id 2), verify unrelated Ack (999) is ignored, then matching CardDetail updates it.
    let _ = open_detail(&mut view, &mut detail, &mut diff, "c1".to_string(), 2, None);
    let ignored = route_card_msg(
        &ServerMsg::Ack {
            id: 999,
            ok: false,
            error: Some("not_found".to_string()),
            cleanup_errors: 0,
            notes: Vec::new(),
        },
        &mut view,
        &mut cards,
        &mut detail,
        &mut diff,
        UiLang::En,
    );
    assert!(!ignored);
    assert_eq!(view, View::CardDetail);
    assert_eq!(detail.as_ref().unwrap().state(), &DetailState::Loading);

    let changed = route_card_msg(
        &ServerMsg::CardDetail {
            id: 2,
            card: sample_card("c1"),
            snippets: vec![BlockSnippet {
                seq: 7,
                lines: vec![SnippetLine::Added {
                    text: "+x".to_string(),
                }],
            }],
            translations: Vec::new(),
            pending: Vec::new(),
        },
        &mut view,
        &mut cards,
        &mut detail,
        &mut diff,
        UiLang::En,
    );
    assert!(changed);
    assert!(matches!(
        detail.as_ref().unwrap().state(),
        DetailState::Ready(_)
    ));

    // Open diff (id 3), verify matching BlockDiff updates it.
    let _ = open_diff(&mut view, detail.as_ref(), &mut diff, 7, 3);
    let changed = route_card_msg(
        &ServerMsg::BlockDiff {
            id: 3,
            lines: vec![DiffLine {
                syntax_notes: Vec::new(),
                kind: DiffLineKind::Added,
                text: "+line".to_string(),
            }],
            page: 0,
            pages: 1,
            missing: false,
        },
        &mut view,
        &mut cards,
        &mut detail,
        &mut diff,
        UiLang::En,
    );
    assert!(changed);
    assert!(matches!(
        diff.as_ref().unwrap().state(),
        DiffState::Page { .. }
    ));

    // Reconnect re-opens diff (id 5) and ends NotFound -> clears both diff and detail, returns to list.
    let mut seq_id = 3_u64;
    let _ = on_reconnect(&mut cards, detail.as_mut(), diff.as_mut(), None, || {
        seq_id += 1;
        seq_id
    });
    assert_eq!(detail.as_ref().unwrap().pending_id(), Some(5));
    assert_eq!(diff.as_ref().unwrap().pending_id(), Some(6));
    assert_eq!(detail.as_ref().unwrap().state(), &DetailState::Loading);
    assert_eq!(diff.as_ref().unwrap().state(), &DiffState::Loading);

    let changed = route_card_msg(
        &ServerMsg::Ack {
            id: 6,
            ok: false,
            error: Some("not_found".to_string()),
            cleanup_errors: 0,
            notes: Vec::new(),
        },
        &mut view,
        &mut cards,
        &mut detail,
        &mut diff,
        UiLang::En,
    );
    assert!(changed);
    assert_eq!(view, View::Agents);
    assert!(detail.is_none());
    assert!(diff.is_none());
}

#[test]
fn view_navigation_back_and_forth() {
    let mut view = View::Agents;
    let mut detail = None;
    let mut diff = None;

    let msg = open_detail(&mut view, &mut detail, &mut diff, "c1".to_string(), 1, None);
    assert_eq!(
        msg,
        Some(ClientMsg::CardDetail {
            id: 1,
            card_id: "c1".to_string(),
            translate_to: None,
        })
    );
    assert_eq!(view, View::CardDetail);
    assert!(detail.is_some());
    assert!(diff.is_none());

    let msg = open_diff(&mut view, detail.as_ref(), &mut diff, 9, 2);
    assert_eq!(
        msg,
        Some(ClientMsg::BlockDiff {
            id: 2,
            card_id: "c1".to_string(),
            seq: 9,
            page: 0,
        })
    );
    assert_eq!(view, View::BlockDiff);
    assert!(detail.is_some());
    assert!(diff.is_some());

    back_from_diff(&mut view, &mut diff);
    assert_eq!(view, View::CardDetail);
    assert!(detail.is_some());
    assert!(diff.is_none());

    back_from_detail(&mut view, &mut detail, &mut diff);
    assert_eq!(view, View::Agents);
    assert!(detail.is_none());
    assert!(diff.is_none());
}

#[test]
fn reopened_detail_not_found_returns_to_list() {
    use crate::cards_model::InspectorPlacement;
    use crate::workspace_model::WorkspaceState;

    let mut cards = CardsModel::new();
    let mut view = View::Agents;
    let mut detail = None;
    let mut diff = None;

    let _ = open_detail(&mut view, &mut detail, &mut diff, "c1".to_string(), 1, None);
    let _ = open_diff(&mut view, detail.as_ref(), &mut diff, 7, 2);

    let mut next = 2_u64;
    let _ = on_reconnect(&mut cards, detail.as_mut(), diff.as_mut(), None, || {
        next += 1;
        next
    });
    assert_eq!(detail.as_ref().unwrap().pending_id(), Some(4));

    let mut workspace = WorkspaceState::default();
    workspace.set_inspector_open(true);
    let previous_view = view;
    assert_eq!(
        workspace.inspector_placement(1019.0, previous_view),
        Some(InspectorPlacement::Overlay)
    );
    // Even while viewing diff, reopened detail NotFound closes both diff and detail.
    let changed = route_card_msg(
        &ServerMsg::Ack {
            id: 4,
            ok: false,
            error: Some("not_found".to_string()),
            cleanup_errors: 0,
            notes: Vec::new(),
        },
        &mut view,
        &mut cards,
        &mut detail,
        &mut diff,
        UiLang::En,
    );
    workspace.close_inspector_if_selection_lost(previous_view, view);
    assert!(changed);
    assert_eq!(view, View::Agents);
    assert_eq!(workspace.inspector_placement(1019.0, view), None);
    assert!(detail.is_none());
    assert!(diff.is_none());
}

#[test]
fn reopened_detail_retargeted_not_found_returns_to_list() {
    let mut cards = CardsModel::new();
    let mut view = View::Agents;
    let mut detail = None;
    let mut diff = None;

    let _ = open_detail(&mut view, &mut detail, &mut diff, "c1".to_string(), 1, None);
    let _ = open_diff(&mut view, detail.as_ref(), &mut diff, 7, 2);

    let mut next = 2_u64;
    let _ = on_reconnect(&mut cards, detail.as_mut(), diff.as_mut(), None, || {
        next += 1;
        next
    });
    assert_eq!(detail.as_ref().unwrap().pending_id(), Some(4));

    // Retargeting while the reopen is still in-flight replaces the request id
    // without clearing the reconnect flag until the replacement request resolves.
    let req = detail.as_mut().unwrap().retarget(5, Some(QuoteLang::En));
    assert_eq!(
        req,
        Some(ClientMsg::CardDetail {
            id: 5,
            card_id: "c1".to_string(),
            translate_to: Some(QuoteLang::En),
        })
    );
    assert_eq!(detail.as_ref().unwrap().pending_id(), Some(5));

    let changed = route_card_msg(
        &ServerMsg::Ack {
            id: 5,
            ok: false,
            error: Some("not_found".to_string()),
            cleanup_errors: 0,
            notes: Vec::new(),
        },
        &mut view,
        &mut cards,
        &mut detail,
        &mut diff,
        UiLang::En,
    );
    assert!(changed);
    assert_eq!(view, View::Agents);
    assert!(detail.is_none());
    assert!(diff.is_none());
}

#[test]
fn direct_not_found_stays_on_view() {
    let mut cards = CardsModel::new();
    let mut view = View::Agents;
    let mut detail = None;
    let mut diff = None;

    let _ = open_detail(
        &mut view,
        &mut detail,
        &mut diff,
        "missing".to_string(),
        1,
        None,
    );
    let changed = route_card_msg(
        &ServerMsg::Ack {
            id: 1,
            ok: false,
            error: Some("not_found".to_string()),
            cleanup_errors: 0,
            notes: Vec::new(),
        },
        &mut view,
        &mut cards,
        &mut detail,
        &mut diff,
        UiLang::En,
    );
    assert!(changed);
    assert_eq!(view, View::CardDetail);
    assert_eq!(detail.as_ref().unwrap().state(), &DetailState::NotFound);

    let _ = open_diff(&mut view, detail.as_ref(), &mut diff, 3, 2);
    let changed = route_card_msg(
        &ServerMsg::Ack {
            id: 2,
            ok: false,
            error: Some("not_found".to_string()),
            cleanup_errors: 0,
            notes: Vec::new(),
        },
        &mut view,
        &mut cards,
        &mut detail,
        &mut diff,
        UiLang::En,
    );
    assert!(changed);
    assert_eq!(view, View::BlockDiff);
    assert_eq!(diff.as_ref().unwrap().state(), &DiffState::NotFound);
}

#[test]
fn search_key_mapping() {
    let s = SearchInput::default();
    assert_eq!(
        map_search_key(&s, "a", Some("a"), false, false),
        SearchKeyAction::Updated(SearchInput {
            text: "a".to_string()
        })
    );
    let s = SearchInput {
        text: "foo".to_string(),
    };
    assert_eq!(
        map_search_key(&s, "space", None, false, false),
        SearchKeyAction::Updated(SearchInput {
            text: "foo ".to_string()
        })
    );
    assert_eq!(
        map_search_key(&s, "backspace", None, false, false),
        SearchKeyAction::Updated(SearchInput {
            text: "fo".to_string()
        })
    );
    assert_eq!(
        map_search_key(&s, "escape", None, false, false),
        SearchKeyAction::Updated(SearchInput {
            text: String::new()
        })
    );
    assert_eq!(
        map_search_key(&s, "v", None, true, false),
        SearchKeyAction::RequestPaste
    );
    assert_eq!(
        map_search_key(&s, "c", None, true, false),
        SearchKeyAction::Ignored
    );
    assert_eq!(
        map_search_key(&s, "enter", None, false, false),
        SearchKeyAction::Ignored
    );
}

#[test]
fn route_card_msg_handles_failed_cards_ack_first() {
    let mut view = View::Agents;
    let mut cards = CardsModel::new();
    let mut detail = None;
    let mut diff = None;

    let _ = cards.request_first_page(10);
    let _ = open_detail(
        &mut view,
        &mut detail,
        &mut diff,
        "c1".to_string(),
        11,
        None,
    );

    // Unrelated Ack leaves cards loading and detail untouched.
    assert!(!route_card_msg(
        &ServerMsg::Ack {
            id: 999,
            ok: false,
            error: Some("internal".to_string()),
            cleanup_errors: 0,
            notes: Vec::new(),
        },
        &mut view,
        &mut cards,
        &mut detail,
        &mut diff,
        UiLang::En,
    ));
    assert!(cards.loading());

    // Failed Ack for pending cards id clears loading without touching detail.
    assert!(route_card_msg(
        &ServerMsg::Ack {
            id: 10,
            ok: false,
            error: Some("too_large".to_string()),
            cleanup_errors: 0,
            notes: Vec::new(),
        },
        &mut view,
        &mut cards,
        &mut detail,
        &mut diff,
        UiLang::En,
    ));
    assert!(!cards.loading());
    assert_eq!(detail.as_ref().unwrap().state(), &DetailState::Loading);

    // Populate page 1 with cursor, fail load-more via route_card_msg, then retry.
    let _ = cards.request_first_page(12);
    assert!(route_card_msg(
        &ServerMsg::Cards {
            id: 12,
            items: vec![sample_card("c1")],
            next: Some("cur1".to_string()),
            translations: Vec::new(),
        },
        &mut view,
        &mut cards,
        &mut detail,
        &mut diff,
        UiLang::En,
    ));
    assert!(cards.request_more(13).is_some());
    assert!(cards.loading());
    assert!(route_card_msg(
        &ServerMsg::Ack {
            id: 13,
            ok: false,
            error: Some("internal".to_string()),
            cleanup_errors: 0,
            notes: Vec::new(),
        },
        &mut view,
        &mut cards,
        &mut detail,
        &mut diff,
        UiLang::En,
    ));
    assert!(!cards.loading());
    assert_eq!(
        cards.request_more(14),
        Some(ClientMsg::Cards {
            id: 14,
            query: None,
            before: Some("cur1".to_string()),
            limit: PAGE_LIMIT,
            translate_to: None,
        })
    );
}

#[test]
fn syntax_review_reconnect_snapshot_requests_current_page_only_for_same_preference() {
    use rocky_proto::pipe::{Health, Status};
    use rocky_proto::settings::Settings;

    for (previous, current, expected_page) in [
        (true, false, 0),
        (false, true, 0),
        (true, true, 1),
        (false, false, 1),
    ] {
        let mut view = View::BlockDiff;
        let mut cards = CardsModel::new();
        let mut detail = None;
        let (mut open, _) = DiffModel::open("card".into(), 7, 1);
        open.set_syntax_notes_enabled(previous);
        open.on_diff(1, Vec::new(), 0, 2, false);
        let _ = open.go(1, 2).unwrap();
        open.on_diff(2, Vec::new(), 1, 2, false);
        // A pending reply for the old layout can already be queued behind the snapshot.
        let _ = open.go(1, 3).unwrap();
        let mut diff = Some(open);
        let snapshot = ServerMsg::Snapshot {
            agents: Vec::new(),
            aggregate: Status::Idle,
            health: Health::default(),
            settings: Settings {
                syntax_notes_in_diff: current,
                ..Default::default()
            },
            repo_pending: Vec::new(),
            translate: Default::default(),
            syntax: Default::default(),
            inbox: Default::default(),
            knowledge_revision: 0,
        };
        route_card_msg(
            &snapshot,
            &mut view,
            &mut cards,
            &mut detail,
            &mut diff,
            UiLang::En,
        );
        route_card_msg(
            &ServerMsg::BlockDiff {
                id: 3,
                lines: Vec::new(),
                page: 1,
                pages: 2,
                missing: false,
            },
            &mut view,
            &mut cards,
            &mut detail,
            &mut diff,
            UiLang::En,
        );
        let mut ids = 10..;
        let sent = on_reconnect(&mut cards, None, diff.as_mut(), None, || {
            ids.next().unwrap()
        });
        assert_eq!(
            sent.last(),
            Some(&ClientMsg::BlockDiff {
                id: 11,
                card_id: "card".into(),
                seq: 7,
                page: expected_page,
            }),
            "{previous} -> {current}"
        );
        assert_eq!(diff.as_ref().unwrap().page(), expected_page);
    }
}
