use rocky_proto::pipe::Status;

use super::*;

#[test]
fn inspector_opens_on_selection_and_closes_from_either_control() {
    let mut state = WorkspaceState::default();
    assert_eq!(state.inspector_placement(1400.0, View::Agents), None);

    state.set_inspector_open(true);
    assert_eq!(
        state.inspector_placement(1020.0, View::CardDetail),
        Some(InspectorPlacement::Side)
    );
    assert_eq!(
        state.inspector_placement(1019.0, View::CardDetail),
        Some(InspectorPlacement::Overlay)
    );

    state.toggle_inspector();
    assert_eq!(state.inspector_placement(1400.0, View::CardDetail), None);
    state.toggle_inspector();
    assert_eq!(
        state.inspector_placement(1400.0, View::CardDetail),
        Some(InspectorPlacement::Side)
    );
    state.set_inspector_open(false);
    assert_eq!(state.inspector_placement(900.0, View::CardDetail), None);
    assert_eq!(
        state.inspector_placement(1400.0, View::BlockDiff),
        Some(InspectorPlacement::Overlay)
    );
}

#[test]
fn returning_to_activity_after_live_selection_loss_closes_the_overlay() {
    let mut state = WorkspaceState::default();
    state.set_inspector_open(true);
    assert_eq!(
        state.inspector_placement(1019.0, View::CardDetail),
        Some(InspectorPlacement::Overlay)
    );

    state.close_inspector_if_selection_lost(View::CardDetail, View::Agents);
    assert_eq!(state.inspector_placement(1019.0, View::Agents), None);

    state.toggle_inspector();
    state.close_inspector_if_selection_lost(View::Agents, View::Agents);
    assert_eq!(
        state.inspector_placement(1019.0, View::Agents),
        Some(InspectorPlacement::Overlay)
    );
}

#[test]
fn timeline_and_settings_start_with_the_inspector_closed() {
    let mut state = WorkspaceState::default();
    let mut view = View::CardDetail;
    state.set_inspector_open(true);

    assert!(state.select_tab(Tab::Flow, &mut view));
    assert_eq!(view, View::Agents);
    assert_eq!(state.inspector_placement(1400.0, view), None);
    state.toggle_inspector();
    assert_eq!(
        state.inspector_placement(1400.0, view),
        Some(InspectorPlacement::Side)
    );

    assert!(state.select_tab(Tab::Settings, &mut view));
    assert_eq!(view, View::Settings);
    assert_eq!(state.inspector_placement(1400.0, view), None);
    state.toggle_inspector();
    assert_eq!(state.inspector_placement(1400.0, view), None);
    assert_eq!(state.inspector_placement(900.0, view), None);
}

#[test]
fn settings_view_never_exposes_inspector_placement() {
    let mut state = WorkspaceState::default();
    state.set_inspector_open(true);
    assert_eq!(state.inspector_placement(1400.0, View::Settings), None);
    assert_eq!(state.inspector_placement(800.0, View::Settings), None);
}

#[test]
fn switching_workspace_tabs_keeps_project_and_agent_scope() {
    let mut state = WorkspaceState::default();
    let mut view = View::Agents;
    let project = ProjectId("project-a".into());
    state.select_scope(Some(project.clone()), Some("session-a".into()), &mut view);

    for tab in [Tab::Flow, Tab::Agents, Tab::Flow] {
        assert!(state.select_tab(tab, &mut view));
        assert_eq!(state.active_tab(view), tab);
        assert_eq!(state.project.as_ref(), Some(&project));
        assert_eq!(state.session.as_deref(), Some("session-a"));
    }

    // The same switch is available for All projects without selecting a project.
    state.select_scope(None, None, &mut view);
    assert_eq!(state.active_tab(view), Tab::Flow);
    assert!(state.select_tab(Tab::Agents, &mut view));
    assert!(state.select_tab(Tab::Flow, &mut view));
    assert_eq!(state.project, None);
    assert_eq!(state.session, None);
}

#[test]
fn selecting_a_project_or_all_projects_leaves_settings() {
    for project in [Some(ProjectId("project-b".into())), None] {
        let mut state = WorkspaceState::default();
        let mut view = View::Agents;
        assert!(state.select_tab(Tab::Flow, &mut view));
        assert!(state.select_tab(Tab::Settings, &mut view));
        state.toggle_inspector();

        state.select_scope(project.clone(), None, &mut view);
        assert_eq!(view, View::Agents);
        assert_eq!(state.active_tab(view), Tab::Agents);
        assert_eq!(state.project, project);
        assert_eq!(state.inspector_placement(1400.0, view), None);
    }
}

fn session(id: &str, harness: &str, status: Status, last_ms: u64) -> SessionTab {
    SessionTab {
        id: id.to_string(),
        harness: Some(harness.to_string()),
        title: id.to_string(),
        status,
        last_ms,
        last_step_ms: None,
    }
}

#[test]
fn harness_preview_caps_icons_at_three_and_counts_hidden_agents() {
    for (total, visible, overflow) in [(0, 0, 0), (1, 1, 0), (3, 3, 0), (4, 3, 1), (51, 3, 48)] {
        let sessions: Vec<_> = (0..total)
            .map(|i| session(&i.to_string(), "codex", Status::Done, i))
            .collect();
        let preview = project_harness_preview(&sessions);
        assert_eq!(preview.visible_icons, vec![HarnessKind::Codex; visible]);
        assert_eq!(preview.overflow_count, overflow, "{total} agents");
    }
}

#[test]
fn harness_preview_prioritizes_active_agents_then_recency() {
    let sessions = [
        session("old-done", "other", Status::Done, 30),
        session("waiting", "claude-code", Status::NeedsYou, 10),
        session("new-done", "gemini", Status::Done, 40),
        session("running", "codex", Status::Working, 20),
    ];
    let preview = project_harness_preview(&sessions);
    assert_eq!(
        preview.visible_icons,
        vec![
            HarnessKind::Codex,
            HarnessKind::ClaudeCode,
            HarnessKind::Other("gemini".into()),
        ]
    );
}
