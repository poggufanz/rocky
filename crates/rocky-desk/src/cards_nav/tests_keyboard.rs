use super::tests::sample_card;
use super::*;

#[test]
fn workspace_keys_focus_one_visible_row_in_display_order() {
    let rows = [
        ActivityId::Card("running".into()),
        ActivityId::Live(
            ProjectId("project".into()),
            AgentKey {
                session_id: "session".into(),
                agent_id: String::new(),
            },
        ),
        ActivityId::Card("done".into()),
    ];
    let select = |key, selected| {
        map_workspace_key(
            key,
            false,
            false,
            WorkspaceKeyState {
                activity_rows: Some(&rows),
                selected,
                ..Default::default()
            },
        )
    };
    let first = Some(WorkspaceKeyAction::FocusActivity(0));
    let middle = Some(WorkspaceKeyAction::FocusActivity(1));
    let last = Some(WorkspaceKeyAction::FocusActivity(2));
    assert_eq!(select("j", None), first);
    assert_eq!(select("j", Some(&rows[0])), middle);
    assert_eq!(select("down", Some(&rows[1])), last);
    assert_eq!(select("up", Some(&rows[2])), middle);
    assert_eq!(select("k", Some(&rows[1])), first);
    assert_eq!(select("up", Some(&rows[0])), None);
    assert_eq!(select("down", Some(&rows[2])), None);
    assert_eq!(
        select("j", Some(&ActivityId::Card("filtered out".into()))),
        first
    );
    assert_eq!(
        map_workspace_key(
            "j",
            false,
            false,
            WorkspaceKeyState {
                activity_rows: Some(&[]),
                ..Default::default()
            }
        ),
        None
    );
}

#[test]
fn workspace_selection_reveals_clipped_rows_with_minimal_scroll() {
    for (row, offset, max_offset, expected) in [
        (280.0..340.0, -100.0, 500.0, -100.0), // already visible
        (270.0..330.0, 0.0, 500.0, -30.0),     // clipped below
        (370.0..430.0, -30.0, 500.0, -130.0),  // next row is offscreen
        (220.0..280.0, -150.0, 500.0, -120.0), // clipped above
        (110.0..150.0, -200.0, 500.0, -10.0),  // offscreen above
        (250.0..700.0, -200.0, 500.0, -200.0), // tall row fills the viewport
        (250.0..700.0, -100.0, 500.0, -150.0), // reveal a tall row's leading edge
        (270.0..330.0, 0.0, 20.0, -20.0),      // content limit
    ] {
        let actual = reveal_row_offset(row.clone(), 100.0..300.0, offset, max_offset);
        assert_eq!(actual, expected, "row {row:?} at offset {offset}");
    }
}

#[test]
fn workspace_keys_open_the_first_available_block_diff() {
    fn action(key: &str, detail: Option<&DetailModel>) -> Option<WorkspaceKeyAction> {
        map_workspace_key(
            key,
            false,
            false,
            WorkspaceKeyState {
                view: View::CardDetail,
                detail,
                inspector_open: true,
                page_or_row_focused: true,
                ..Default::default()
            },
        )
    }

    let (mut detail, _) = DetailModel::open("card".into(), 1, None);
    assert_eq!(action("d", None), None);
    assert_eq!(action("enter", Some(&detail)), None);

    let mut card = sample_card("card");
    let mut unrecorded = card.blocks[0].clone();
    unrecorded.seq = 1;
    unrecorded.recorded = false;
    card.blocks.insert(0, unrecorded);
    detail.on_detail(1, card, Vec::new(), Vec::new(), Vec::new(), UiLang::En);
    for key in ["enter", "d"] {
        assert_eq!(
            action(key, Some(&detail)),
            Some(WorkspaceKeyAction::Card(CardAction::OpenDiff(7)))
        );
    }
}

#[test]
fn workspace_enter_yields_to_the_focused_second_file() {
    let (mut detail, _) = DetailModel::open("card".into(), 1, None);
    let mut card = sample_card("card");
    let mut second = card.blocks[0].clone();
    second.seq = 8;
    second.path = "src/second.rs".into();
    card.blocks.push(second);
    detail.on_detail(1, card, Vec::new(), Vec::new(), Vec::new(), UiLang::En);

    let focused_control = WorkspaceKeyState {
        view: View::CardDetail,
        detail: Some(&detail),
        inspector_open: true,
        ..Default::default()
    };
    assert_eq!(
        map_workspace_key("enter", false, false, focused_control),
        None
    );
    assert_eq!(
        map_workspace_key("d", false, false, focused_control),
        Some(WorkspaceKeyAction::Card(CardAction::OpenDiff(7)))
    );
}

#[test]
fn workspace_enter_opens_diff_when_the_compact_inspector_panel_has_focus() {
    let (mut detail, _) = DetailModel::open("card".into(), 1, None);
    detail.on_detail(
        1,
        sample_card("card"),
        Vec::new(),
        Vec::new(),
        Vec::new(),
        UiLang::En,
    );

    let panel = WorkspaceKeyState {
        view: View::CardDetail,
        detail: Some(&detail),
        inspector_open: true,
        modal_panel_focused: true,
        ..Default::default()
    };
    assert_eq!(
        map_workspace_key("enter", false, false, panel),
        Some(WorkspaceKeyAction::Card(CardAction::OpenDiff(7)))
    );
    let child = WorkspaceKeyState {
        modal_panel_focused: false,
        ..panel
    };
    assert_eq!(map_workspace_key("enter", false, false, child), None);
    let harness = WorkspaceKeyState {
        view: View::Settings,
        harness_open: true,
        ..panel
    };
    assert_eq!(map_workspace_key("enter", false, false, harness), None);
}

#[test]
fn workspace_escape_closes_one_layer_per_press() {
    let escape = |view, harness_open, inspector_open| {
        map_workspace_key(
            "escape",
            false,
            false,
            WorkspaceKeyState {
                view,
                harness_open,
                inspector_open,
                ..Default::default()
            },
        )
    };
    assert_eq!(
        escape(View::BlockDiff, false, true),
        Some(WorkspaceKeyAction::Card(CardAction::BackFromDiff))
    );
    assert_eq!(
        escape(View::CardDetail, false, true),
        Some(WorkspaceKeyAction::Card(CardAction::BackFromDetail))
    );
    assert_eq!(escape(View::CardDetail, false, false), None);
    assert_eq!(
        escape(View::Agents, false, true),
        Some(WorkspaceKeyAction::Card(CardAction::BackFromDetail))
    );
    assert_eq!(escape(View::Agents, false, false), None);
    assert_eq!(
        escape(View::Settings, true, true),
        Some(WorkspaceKeyAction::CloseHarness)
    );
    assert_eq!(
        escape(View::Agents, true, true),
        Some(WorkspaceKeyAction::CloseHarness)
    );
    assert_eq!(
        escape(View::CardDetail, true, true),
        Some(WorkspaceKeyAction::CloseHarness)
    );
    assert_eq!(
        escape(View::BlockDiff, true, true),
        Some(WorkspaceKeyAction::CloseHarness)
    );
    assert_eq!(
        escape(View::Settings, false, true),
        Some(WorkspaceKeyAction::Card(CardAction::BackFromDetail))
    );
    assert_eq!(escape(View::Settings, false, false), None);
    assert_eq!(
        map_workspace_key(
            "escape",
            false,
            true,
            WorkspaceKeyState {
                view: View::CardDetail,
                ..Default::default()
            }
        ),
        None
    );
}

#[test]
fn collapsed_inspector_keeps_row_navigation_without_diff_shortcuts() {
    let (mut detail, _) = DetailModel::open("card".into(), 1, None);
    detail.on_detail(
        1,
        sample_card("card"),
        Vec::new(),
        Vec::new(),
        Vec::new(),
        UiLang::En,
    );
    let rows = [
        ActivityId::Card("card".into()),
        ActivityId::Card("next".into()),
    ];
    let state = WorkspaceKeyState {
        view: View::CardDetail,
        activity_rows: Some(&rows),
        selected: Some(&rows[0]),
        detail: Some(&detail),
        page_or_row_focused: true,
        ..Default::default()
    };
    for key in ["enter", "d"] {
        assert_eq!(map_workspace_key(key, false, false, state), None, "{key}");
    }
    assert_eq!(
        map_workspace_key("j", false, false, state),
        Some(WorkspaceKeyAction::FocusActivity(1))
    );
    assert_eq!(
        map_workspace_key("/", false, false, state),
        Some(WorkspaceKeyAction::Card(CardAction::FocusSearch))
    );
}

#[test]
fn workspace_shortcuts_respect_search_focus() {
    let rows = [ActivityId::Card("visible".into())];
    let state = WorkspaceKeyState {
        activity_rows: Some(&rows),
        ..Default::default()
    };
    assert_eq!(
        map_workspace_key("/", false, false, state),
        Some(WorkspaceKeyAction::Card(CardAction::FocusSearch))
    );
    assert_eq!(
        map_workspace_key("t", false, false, state),
        Some(WorkspaceKeyAction::ToggleTheme)
    );
    assert_eq!(map_workspace_key("t", true, false, state), None);
    assert_eq!(map_workspace_key("t", false, true, state), None);
    assert_eq!(
        map_workspace_key("/", false, false, WorkspaceKeyState::default()),
        None
    );

    let search = WorkspaceKeyState {
        search_focused: true,
        ..state
    };
    for key in ["j", "k", "down", "up", "enter", "d", "/", "t"] {
        assert_eq!(map_workspace_key(key, false, false, search), None, "{key}");
    }
    assert_eq!(
        map_workspace_key("escape", false, false, search),
        Some(WorkspaceKeyAction::LeaveSearch)
    );
}

#[test]
fn escape_closes_the_legend_before_search_and_inspector() {
    let state = WorkspaceKeyState {
        legend_open: true,
        search_focused: true,
        inspector_open: true,
        ..Default::default()
    };
    assert_eq!(
        map_workspace_key("escape", false, false, state),
        Some(WorkspaceKeyAction::CloseLegend)
    );
    let diff = WorkspaceKeyState {
        view: View::BlockDiff,
        legend_open: true,
        ..Default::default()
    };
    assert_eq!(
        map_workspace_key("escape", false, false, diff),
        Some(WorkspaceKeyAction::Card(CardAction::BackFromDiff))
    );
    let harness = WorkspaceKeyState {
        view: View::Agents,
        harness_open: true,
        legend_open: true,
        search_focused: true,
        inspector_open: true,
        ..Default::default()
    };
    assert_eq!(
        map_workspace_key("escape", false, false, harness),
        Some(WorkspaceKeyAction::CloseHarness)
    );
    let harness_blocks_bg = WorkspaceKeyState {
        view: View::Agents,
        activity_rows: Some(&[crate::cards_model::ActivityId::Card("c1".into())]),
        harness_open: true,
        inspector_open: true,
        ..Default::default()
    };
    for key in ["j", "k", "down", "up", "/", "d", "enter"] {
        assert_eq!(
            map_workspace_key(key, false, false, harness_blocks_bg),
            None,
            "key {key} should be blocked while Connections modal is open"
        );
    }
    let search_only = WorkspaceKeyState {
        legend_open: false,
        search_focused: true,
        inspector_open: true,
        ..Default::default()
    };
    assert_eq!(
        map_workspace_key("escape", false, false, search_only),
        Some(WorkspaceKeyAction::LeaveSearch)
    );
    let inspector_only = WorkspaceKeyState {
        legend_open: false,
        search_focused: false,
        inspector_open: true,
        ..Default::default()
    };
    assert_eq!(
        map_workspace_key("escape", false, false, inspector_only),
        Some(WorkspaceKeyAction::Card(CardAction::BackFromDetail))
    );
}
