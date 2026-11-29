use super::tests::sample_card;
use super::*;

#[test]
fn workspace_keys_move_one_visible_row_in_display_order() {
    let project = ProjectId("project".into());
    let key = AgentKey {
        session_id: "session".into(),
        agent_id: String::new(),
    };
    let rows = [
        ActivityId::Card("running".into()),
        ActivityId::Live(project.clone(), key.clone()),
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
    let first = Some(WorkspaceKeyAction::Card(CardAction::OpenDetail(
        "running".into(),
    )));
    let middle = Some(WorkspaceKeyAction::Card(CardAction::OpenLive(project, key)));
    let last = Some(WorkspaceKeyAction::Card(CardAction::OpenDetail(
        "done".into(),
    )));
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
fn workspace_keys_open_the_first_available_block_diff() {
    fn action(key: &str, detail: Option<&DetailModel>) -> Option<WorkspaceKeyAction> {
        map_workspace_key(
            key,
            false,
            false,
            WorkspaceKeyState {
                view: View::CardDetail,
                detail,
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
fn workspace_escape_closes_one_layer_per_press() {
    let escape = |view, harness_open| {
        map_workspace_key(
            "escape",
            false,
            false,
            WorkspaceKeyState {
                view,
                harness_open,
                ..Default::default()
            },
        )
    };
    assert_eq!(
        escape(View::BlockDiff, false),
        Some(WorkspaceKeyAction::Card(CardAction::BackFromDiff))
    );
    assert_eq!(
        escape(View::CardDetail, false),
        Some(WorkspaceKeyAction::Card(CardAction::BackFromDetail))
    );
    assert_eq!(escape(View::Agents, false), None);
    assert_eq!(
        escape(View::Settings, true),
        Some(WorkspaceKeyAction::CloseHarness)
    );
    assert_eq!(escape(View::Settings, false), None);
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
