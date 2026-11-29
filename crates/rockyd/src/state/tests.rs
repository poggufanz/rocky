use super::*;
use rocky_proto::pipe::Status::*;

fn ev(name: &str, sid: &str, aid: Option<&str>) -> HookEvent {
    HookEvent {
        hook_event_name: name.into(),
        session_id: sid.into(),
        cwd: Some("C:/r".into()),
        agent_id: aid.map(str::to_string),
        agent_type: None,
        tool_name: None,
        tool_use_id: None,
        transcript_path: None,
        agent_transcript_path: None,
        notification_type: None,
        target_path: None,
        command: None,
        description: None,
        prompt: None,
        truncated: false,
        ..Default::default()
    }
}

fn repo(_: &str) -> RepoInfo {
    RepoInfo {
        root: Some("C:/r".into()),
        main_root: None,
        name: "r".into(),
        branch: Some("main".into()),
    }
}

fn key(s: &str, a: &str) -> AgentKey {
    AgentKey {
        session_id: s.into(),
        agent_id: a.into(),
    }
}

fn main_key(s: &str) -> AgentKey {
    key(s, "")
}

fn tool_ev(
    name: &str,
    sid: &str,
    aid: Option<&str>,
    tool: &str,
    id: &str,
    target: Option<&str>,
) -> HookEvent {
    let mut e = ev(name, sid, aid);
    e.tool_name = Some(tool.into());
    e.tool_use_id = Some(id.into());
    e.target_path = target.map(str::to_string);
    e
}

#[test]
fn session_start_is_idle() {
    let mut st = StatusState::new();
    let out = st.apply(&ev("SessionStart", "S1", None), 1, &mut repo);
    assert!(matches!(out, ApplyOutcome::Changed(_)));
    assert_eq!(st.get(&main_key("S1")).unwrap().status, Idle);
}

#[test]
fn native_cline_hooks_drive_the_existing_lifecycle() {
    use rocky_proto::hook::{Capture, parse_hook_payload_for};

    let mut st = StatusState::new();
    let key = main_key("s");
    let capture = Capture {
        tool_text: true,
        prompt: true,
    };
    let lifecycle = [
        (br#"{"hookName":"agent_start","taskId":"s","workspaceRoots":["C:/r"],"agent_id":"root","parent_agent_id":null}"#.as_slice(), Idle),
        (br#"{"hookName":"prompt_submit","taskId":"s","userPromptSubmit":{"prompt":"check it","attachments":[]},"agent_id":"root","parent_agent_id":null}"#, Working),
        (br#"{"hookName":"tool_call","taskId":"s","tool_call":{"id":"t","name":"run_commands","input":{"command":"node --version"}},"agent_id":"root","parent_agent_id":null}"#, Working),
        (br#"{"hookName":"tool_result","taskId":"s","tool_result":{"id":"t","name":"run_commands","input":{"command":"node --version"},"error":"command failed","durationMs":45},"agent_id":"root","parent_agent_id":null}"#, Working),
        (br#"{"hookName":"agent_end","taskId":"s","agent_id":"root","parent_agent_id":null}"#, Done),
    ];
    st.set_session_harness("s", "cline");
    for (i, (raw, status)) in lifecycle.into_iter().enumerate() {
        let event = parse_hook_payload_for("cline", raw, capture).unwrap();
        if i == 1 {
            assert_eq!(event.prompt.as_deref(), Some("check it"));
        }
        st.apply(&event, 100 + i as u64, &mut repo);
        assert_eq!(st.get(&key).unwrap().status, status);
        if i == 2 {
            let action = st.get(&key).unwrap().action.unwrap();
            assert_eq!(action.tool_name, "Bash");
            assert_eq!(action.command.as_deref(), Some("node --version"));
            assert_eq!(action.tool_use_id.as_deref(), Some("t"));
        } else if i == 3 {
            assert_eq!(st.get(&key).unwrap().action, None);
        }
    }
    let agent = st.get(&key).unwrap();
    assert_eq!(agent.failures, 1);
    assert_eq!(agent.harness.as_deref(), Some("cline"));
    assert!(
        st.timeline(&key)
            .iter()
            .any(|step| step.kind == TimelineKind::Tool && step.outcome == Some(Outcome::Failed))
    );
}

#[test]
fn gemini_after_tool_error_marks_edit_failed_in_state() {
    use rocky_proto::hook::{Capture, parse_hook_payload_for};
    use serde_json::json;

    let capture = Capture {
        tool_text: false,
        prompt: false,
    };
    let key = main_key("s");
    let before = br#"{"hook_event_name":"BeforeTool","session_id":"s","cwd":"C:/r","tool_name":"write_file","tool_use_id":"t","tool_input":{"file_path":"C:/r/a.ts"}}"#;
    for (error, outcome, failures) in [
        (
            json!({"type":"FILE_WRITE_ERROR","message":"cannot write file"}),
            Outcome::Failed,
            1,
        ),
        (serde_json::Value::Null, Outcome::Ok, 0),
    ] {
        let mut st = StatusState::new();
        st.apply(
            &parse_hook_payload_for("gemini-cli", before, capture).unwrap(),
            1,
            &mut repo,
        );
        let after = serde_json::to_vec(&json!({
            "hook_event_name":"AfterTool", "session_id":"s", "tool_name":"write_file", "tool_use_id":"t",
            "tool_response":{"error":error,"llmContent":"write result"}
        })).unwrap();
        let event = parse_hook_payload_for("gemini-cli", &after, capture).unwrap();
        assert_eq!(event.exit_code, None);
        st.apply(&event, 2, &mut repo);
        let state = st.get(&key).unwrap();
        assert_eq!(state.action, None);
        assert_eq!(state.failures, failures);
        let timeline = st.timeline(&key);
        let edit = timeline
            .iter()
            .find(|step| step.kind == TimelineKind::Tool)
            .unwrap();
        assert_eq!(edit.tool_name.as_deref(), Some("Write"));
        assert_eq!(edit.outcome, Some(outcome));
    }
}

#[test]
fn cursor_stop_status_drives_daemon_terminal_state() {
    use rocky_proto::hook::{Capture, parse_hook_payload_for};

    let capture = Capture {
        tool_text: false,
        prompt: false,
    };
    let key = main_key("s");
    for (native, canonical, status) in [
        ("completed", "Stop", Done),
        ("aborted", "Interrupt", Idle),
        ("error", "StopFailure", Failed),
    ] {
        let mut st = StatusState::new();
        st.apply(&ev("UserPromptSubmit", "s", None), 1, &mut repo);
        let raw = serde_json::to_vec(&serde_json::json!({"hook_event_name":"stop","conversation_id":"s","status":native,"loop_count":0})).unwrap();
        let event = parse_hook_payload_for("cursor", &raw, capture).unwrap();
        assert_eq!(event.hook_event_name, canonical);
        st.apply(&event, 2, &mut repo);
        assert_eq!(st.get(&key).unwrap().status, status);
    }
}

#[test]
fn native_copilot_tool_outcomes_stay_with_the_child_agent() {
    use rocky_proto::hook::{Capture, parse_hook_payload_for_with_event};
    use serde_json::{Value, json};

    let capture = Capture {
        tool_text: true,
        prompt: false,
    };
    let parse = |raw: &Value, event| {
        parse_hook_payload_for_with_event(
            "copilot-cli",
            &serde_json::to_vec(raw).unwrap(),
            capture,
            event,
        )
        .unwrap()
    };
    let mut st = StatusState::new();
    let parent = main_key("s");
    let child = key("s", "child");
    let start =
        json!({"sessionId":"s","timestamp":1768473000000_i64,"cwd":"C:/r","source":"startup"});
    st.apply(&parse(&start, None), 1, &mut repo);
    let child_start = json!({"sessionId":"s","timestamp":1768473000001_i64,"cwd":"C:/r","agentId":"child","agentType":"explore","agentName":"explore"});
    st.apply(&parse(&child_start, Some("subagentStart")), 2, &mut repo);

    let before = json!({"sessionId":"s","timestamp":1768473000002_i64,"cwd":"C:/r","agentId":"child","agentType":"explore","toolName":"bash","toolArgs":{"command":"node --version"}});
    let child_tool = parse(&before, None);
    assert_eq!(child_tool.agent_id.as_deref(), Some("child"));
    assert_eq!(child_tool.agent_type.as_deref(), Some("explore"));
    st.apply(&child_tool, 3, &mut repo);
    assert_eq!(st.get(&child).unwrap().action.unwrap().tool_name, "Bash");
    assert_eq!(st.get(&parent).unwrap().action, None);

    let mut success = before.clone();
    success["toolResult"] =
        json!({"resultType":"success","textResultForLlm":"Exit code: 7\nerror: example"});
    st.apply(&parse(&success, None), 4, &mut repo);
    assert_eq!(st.get(&child).unwrap().failures, 0);
    assert_eq!(st.get(&child).unwrap().action, None);

    st.apply(&child_tool, 5, &mut repo);
    let mut failed = before;
    failed["error"] = json!("command timed out");
    st.apply(&parse(&failed, None), 6, &mut repo);
    assert_eq!(st.get(&child).unwrap().failures, 1);
    assert_eq!(
        st.get(&child).unwrap().agent_type.as_deref(),
        Some("explore")
    );
    let outcomes: Vec<_> = st
        .timeline(&child)
        .into_iter()
        .filter(|step| step.kind == TimelineKind::Tool)
        .map(|step| step.outcome)
        .collect();
    assert_eq!(outcomes, vec![Some(Outcome::Ok), Some(Outcome::Failed)]);
    assert_eq!(st.get(&parent).unwrap().failures, 0);
    assert_eq!(st.get(&parent).unwrap().status, Idle);
    assert_eq!(st.timeline(&parent).len(), 1);
}

#[test]
fn prompt_then_pre_tool_is_working_with_action() {
    let mut st = StatusState::new();
    st.apply(&ev("SessionStart", "S1", None), 1, &mut repo);
    st.apply(&ev("UserPromptSubmit", "S1", None), 2, &mut repo);
    assert_eq!(st.get(&main_key("S1")).unwrap().status, Working);
    st.apply(
        &tool_ev("PreToolUse", "S1", None, "Edit", "t1", Some("C:/r/a.ts")),
        3,
        &mut repo,
    );
    let a = st.get(&main_key("S1")).unwrap();
    assert_eq!(a.status, Working);
    let action = a.action.unwrap();
    assert_eq!(action.tool_name, "Edit");
    assert_eq!(action.target_path.as_deref(), Some("C:/r/a.ts"));
}

#[test]
fn post_tool_failure_counts() {
    let mut st = StatusState::new();
    st.apply(
        &tool_ev("PreToolUse", "S1", None, "Edit", "t1", Some("C:/r/a.ts")),
        1,
        &mut repo,
    );
    st.apply(
        &tool_ev("PostToolUseFailure", "S1", None, "Edit", "t1", None),
        2,
        &mut repo,
    );
    let a = st.get(&main_key("S1")).unwrap();
    assert_eq!(a.failures, 1);
    assert_eq!(a.action, None);
}

#[test]
fn codex_nonzero_exit_and_interrupt_update_live_status() {
    let mut st = StatusState::new();
    let key = main_key("codex-session");
    st.set_session_harness(&key.session_id, "codex");
    st.apply(&ev("SessionStart", &key.session_id, None), 1, &mut repo);
    st.apply(&ev("UserPromptSubmit", &key.session_id, None), 2, &mut repo);
    let mut pre = tool_ev(
        "PreToolUse",
        &key.session_id,
        None,
        "exec_command",
        "cmd-1",
        None,
    );
    st.apply(&pre, 3, &mut repo);
    let mut post = pre.clone();
    post.hook_event_name = "PostToolUse".into();
    post.exit_code = Some(1);
    st.apply(&post, 4, &mut repo);
    assert_eq!(st.get(&key).unwrap().action, None);

    pre.tool_use_id = Some("cmd-2".into());
    st.apply(&pre, 5, &mut repo);
    let working = st.get(&key).unwrap();
    assert_eq!(working.status, Working);
    assert!(working.action.is_some());
    st.apply(&ev("Interrupt", &key.session_id, None), 6, &mut repo);

    let agent = st.get(&key).unwrap();
    assert_eq!(agent.harness.as_deref(), Some("codex"));
    assert_eq!(
        (agent.status, agent.action, agent.failures),
        (Idle, None, 1)
    );
    let timeline = st.timeline(&key);
    assert!(timeline.iter().any(|step| {
        step.tool_name.as_deref() == Some("exec_command")
            && step.ms == 3
            && step.outcome == Some(Outcome::Failed)
    }));
    assert_eq!(timeline.last().unwrap().kind, TimelineKind::TurnFailed);

    pre.tool_use_id = Some("cmd-3".into());
    st.apply(&pre, 7, &mut repo);
    post.tool_use_id = pre.tool_use_id;
    post.exit_code = Some(0);
    st.apply(&post, 8, &mut repo);
    assert_eq!(st.get(&key).unwrap().action, None);
}

#[test]
fn permission_request_needs_you_then_cleared_by_pre_tool() {
    let mut st = StatusState::new();
    let mut perm = ev("PermissionRequest", "S1", None);
    perm.tool_name = Some("Bash".into());
    st.apply(&perm, 1, &mut repo);
    let a = st.get(&main_key("S1")).unwrap();
    assert_eq!(a.status, NeedsYou);
    assert_eq!(a.summary.as_deref(), Some("Bash"));
    st.apply(
        &tool_ev("PreToolUse", "S1", None, "Bash", "t1", None),
        2,
        &mut repo,
    );
    assert_eq!(st.get(&main_key("S1")).unwrap().status, Working);
}

#[test]
fn notification_types_map_to_needs_you() {
    let mut st = StatusState::new();
    for (i, ty) in [
        "permission_prompt",
        "agent_needs_input",
        "elicitation_dialog",
    ]
    .iter()
    .enumerate()
    {
        let sid = format!("S{i}");
        let mut n = ev("Notification", &sid, None);
        n.notification_type = Some((*ty).into());
        st.apply(&n, 1, &mut repo);
        let a = st.get(&main_key(&sid)).unwrap();
        assert_eq!(a.status, NeedsYou, "{ty}");
        assert_eq!(a.summary.as_deref(), Some(*ty), "{ty}");
    }
    st.apply(&ev("SessionStart", "Sx", None), 1, &mut repo);
    let mut idle = ev("Notification", "Sx", None);
    idle.notification_type = Some("idle_prompt".into());
    st.apply(&idle, 2, &mut repo);
    assert_eq!(st.get(&main_key("Sx")).unwrap().status, Idle);
}

#[test]
fn subagent_lifecycle_and_tool_routing() {
    let mut st = StatusState::new();
    st.apply(&ev("SessionStart", "S1", None), 1, &mut repo);
    let mut start = ev("SubagentStart", "S1", Some("A1"));
    start.agent_type = Some("Explore".into());
    st.apply(&start, 2, &mut repo);
    let child = st.get(&key("S1", "A1")).unwrap();
    assert_eq!(child.status, Working);
    assert_eq!(child.agent_type.as_deref(), Some("Explore"));
    st.apply(
        &tool_ev("PreToolUse", "S1", Some("A1"), "Read", "t1", Some("f")),
        3,
        &mut repo,
    );
    assert_eq!(st.get(&main_key("S1")).unwrap().action, None);
    assert_eq!(
        st.get(&key("S1", "A1")).unwrap().action.unwrap().tool_name,
        "Read"
    );
    st.apply(&ev("SubagentStop", "S1", Some("A1")), 4, &mut repo);
    let child = st.get(&key("S1", "A1")).unwrap();
    assert_eq!(child.status, Done);
    assert_eq!(child.action, None);
}

#[test]
fn stop_done_and_stop_failure_failed() {
    let mut st = StatusState::new();
    st.apply(&ev("UserPromptSubmit", "S1", None), 1, &mut repo);
    st.apply(&ev("Stop", "S1", None), 2, &mut repo);
    assert_eq!(st.get(&main_key("S1")).unwrap().status, Done);
    st.apply(&ev("UserPromptSubmit", "S2", None), 3, &mut repo);
    st.apply(&ev("StopFailure", "S2", None), 4, &mut repo);
    assert_eq!(st.get(&main_key("S2")).unwrap().status, Failed);
}

#[test]
fn session_end_marks_all_ended_then_removed_after_hour() {
    let mut st = StatusState::new();
    st.apply(&ev("SessionStart", "S1", None), 1, &mut repo);
    st.apply(&ev("SubagentStart", "S1", Some("A1")), 2, &mut repo);
    st.apply(&ev("SessionEnd", "S1", None), 100, &mut repo);
    assert_eq!(st.get(&main_key("S1")).unwrap().status, Ended);
    assert_eq!(st.get(&key("S1", "A1")).unwrap().status, Ended);
    let ch = st.tick(100 + ENDED_REMOVE_MS);
    assert!(ch.removed.contains(&main_key("S1")));
    assert!(ch.removed.contains(&key("S1", "A1")));
    assert_eq!(st.get(&main_key("S1")), None);
    assert_eq!(st.get(&key("S1", "A1")), None);
}

#[test]
fn done_goes_idle_after_30m_and_working_flags_quiet_after_10m() {
    let mut st = StatusState::new();
    st.apply(&ev("UserPromptSubmit", "S1", None), 100, &mut repo);
    st.apply(&ev("Stop", "S1", None), 200, &mut repo);
    st.apply(&ev("UserPromptSubmit", "S2", None), 300, &mut repo);
    let ch = st.tick(200 + DONE_TO_IDLE_MS);
    assert_eq!(st.get(&main_key("S1")).unwrap().status, Idle);
    assert!(ch.upserted.contains(&main_key("S1")));
    let w = st.get(&main_key("S2")).unwrap();
    assert_eq!(w.status, Working);
    assert!(w.quiet_10m);
    assert!(ch.upserted.contains(&main_key("S2")));
}

#[test]
fn parallel_tools_keep_latest_in_flight() {
    let mut st = StatusState::new();
    st.apply(
        &tool_ev("PreToolUse", "S1", None, "Read", "t1", Some("a")),
        1,
        &mut repo,
    );
    st.apply(
        &tool_ev("PreToolUse", "S1", None, "Edit", "t2", Some("b")),
        2,
        &mut repo,
    );
    st.apply(
        &tool_ev("PostToolUse", "S1", None, "Read", "t1", None),
        3,
        &mut repo,
    );
    let action = st.get(&main_key("S1")).unwrap().action.unwrap();
    assert_eq!(action.tool_name, "Edit");
    assert_eq!(action.tool_use_id.as_deref(), Some("t2"));
    st.apply(
        &tool_ev("PostToolUse", "S1", None, "Edit", "t2", None),
        4,
        &mut repo,
    );
    assert_eq!(st.get(&main_key("S1")).unwrap().action, None);
}

#[test]
fn late_event_is_dropped() {
    let mut st = StatusState::new();
    st.apply(&ev("SessionStart", "S1", None), 100, &mut repo);
    let out = st.apply(&ev("UserPromptSubmit", "S1", None), 99, &mut repo);
    assert_eq!(out, ApplyOutcome::Late);
    assert_eq!(st.get(&main_key("S1")).unwrap().status, Idle);
    let out = st.apply(&ev("UserPromptSubmit", "S1", None), 100, &mut repo);
    assert!(matches!(out, ApplyOutcome::Changed(_)));
    assert_eq!(st.get(&main_key("S1")).unwrap().status, Working);
}

#[test]
fn unknown_session_creates_agent_lazily() {
    let mut st = StatusState::new();
    st.apply(
        &tool_ev("PreToolUse", "S1", None, "Read", "t1", None),
        1,
        &mut repo,
    );
    let a = st.get(&main_key("S1")).unwrap();
    assert_eq!(a.status, Working);
    assert_eq!(a.repo, repo("C:/r"));
}

#[test]
fn aggregate_priority() {
    let mut st = StatusState::new();
    let mut perm = ev("PermissionRequest", "S1", None);
    perm.tool_name = Some("Bash".into());
    st.apply(&perm, 1, &mut repo);
    st.apply(&ev("UserPromptSubmit", "S2", None), 2, &mut repo);
    st.apply(&ev("StopFailure", "S2", None), 3, &mut repo);
    st.apply(&ev("UserPromptSubmit", "S3", None), 4, &mut repo);
    st.apply(&ev("UserPromptSubmit", "S4", None), 5, &mut repo);
    st.apply(&ev("Stop", "S4", None), 6, &mut repo);
    st.apply(&ev("SessionStart", "S5", None), 7, &mut repo);
    st.apply(&ev("SessionStart", "S6", None), 8, &mut repo);
    st.apply(&ev("SessionEnd", "S6", None), 9, &mut repo);
    assert_eq!(st.aggregate(), NeedsYou);
    st.apply(&ev("SessionEnd", "S1", None), 10, &mut repo);
    assert_eq!(st.aggregate(), Failed);
    st.apply(&ev("SessionEnd", "S2", None), 11, &mut repo);
    assert_eq!(st.aggregate(), Working);
    st.apply(&ev("SessionEnd", "S3", None), 12, &mut repo);
    assert_eq!(st.aggregate(), Done);
    st.apply(&ev("SessionEnd", "S4", None), 13, &mut repo);
    assert_eq!(st.aggregate(), Idle);
    st.apply(&ev("SessionEnd", "S5", None), 14, &mut repo);
    assert_eq!(st.aggregate(), Idle);
}

fn with_description(mut e: HookEvent, description: &str) -> HookEvent {
    e.description = Some(description.into());
    e
}

#[test]
fn single_in_flight_agent_tool_names_the_child() {
    let mut st = StatusState::new();
    st.apply(&ev("UserPromptSubmit", "S1", None), 1, &mut repo);
    let pre = tool_ev("PreToolUse", "S1", None, "Agent", "t1", None);
    st.apply(&with_description(pre, "scan repo"), 2, &mut repo);
    let mut start = ev("SubagentStart", "S1", Some("A1"));
    start.agent_type = Some("general-purpose".into());
    st.apply(&start, 3, &mut repo);
    assert_eq!(
        st.get(&key("S1", "A1")).unwrap().description.as_deref(),
        Some("scan repo")
    );
    // The second child finds the only Agent call already paired.
    st.apply(&ev("SubagentStart", "S1", Some("A2")), 4, &mut repo);
    assert_eq!(st.get(&key("S1", "A2")).unwrap().description, None);
}

#[test]
fn zero_or_two_candidates_leave_description_empty() {
    let mut st = StatusState::new();
    st.apply(&ev("SubagentStart", "S1", Some("A1")), 1, &mut repo);
    assert_eq!(st.get(&key("S1", "A1")).unwrap().description, None);

    let mut st = StatusState::new();
    st.apply(&ev("UserPromptSubmit", "S1", None), 1, &mut repo);
    for (i, tool) in ["Agent", "Task"].into_iter().enumerate() {
        let id = format!("t{i}");
        let pre = tool_ev("PreToolUse", "S1", None, tool, &id, None);
        st.apply(&with_description(pre, tool), 2, &mut repo);
    }
    st.apply(&ev("SubagentStart", "S1", Some("A2")), 3, &mut repo);
    assert_eq!(st.get(&key("S1", "A2")).unwrap().description, None);
}

#[test]
fn main_done_leaves_working_child_working() {
    let mut st = StatusState::new();
    st.apply(&ev("UserPromptSubmit", "S1", None), 1, &mut repo);
    st.apply(&ev("SubagentStart", "S1", Some("A1")), 2, &mut repo);
    st.apply(&ev("Stop", "S1", None), 3, &mut repo);
    assert_eq!(st.get(&main_key("S1")).unwrap().status, Done);
    assert_eq!(st.get(&key("S1", "A1")).unwrap().status, Working);
}

#[test]
fn async_post_tool_use_after_stop_keeps_done_from_both_directions() {
    let mut st = StatusState::new();
    st.apply(
        &tool_ev("PreToolUse", "S1", None, "Bash", "t1", None),
        1,
        &mut repo,
    );
    st.apply(&ev("Stop", "S1", None), 2, &mut repo);
    st.apply(
        &tool_ev("PostToolUse", "S1", None, "Bash", "t1", None),
        3,
        &mut repo,
    );
    let a = st.get(&main_key("S1")).unwrap();
    assert_eq!(a.status, Done);
    assert_eq!(a.last_event_ms, 3);

    let mut st = StatusState::new();
    st.apply(
        &tool_ev("PreToolUse", "S1", None, "Bash", "t1", None),
        1,
        &mut repo,
    );
    st.apply(
        &tool_ev("PostToolUse", "S1", None, "Bash", "t1", None),
        2,
        &mut repo,
    );
    st.apply(&ev("Stop", "S1", None), 3, &mut repo);
    assert_eq!(st.get(&main_key("S1")).unwrap().status, Done);
}

#[test]
fn new_prompt_removes_finished_children_only() {
    let mut st = StatusState::new();
    st.apply(&ev("UserPromptSubmit", "S1", None), 1, &mut repo);
    st.apply(&ev("SubagentStart", "S1", Some("A1")), 2, &mut repo);
    st.apply(&ev("SubagentStop", "S1", Some("A1")), 3, &mut repo);
    st.apply(&ev("SubagentStart", "S1", Some("A2")), 4, &mut repo);
    let out = st.apply(&ev("UserPromptSubmit", "S1", None), 5, &mut repo);
    let ApplyOutcome::Changed(changes) = out else {
        panic!("prompt must be applied, got {out:?}");
    };
    assert_eq!(changes.removed, vec![key("S1", "A1")]);
    assert_eq!(st.get(&key("S1", "A1")), None);
    assert!(st.timeline(&key("S1", "A1")).is_empty());
    assert!(st.get(&key("S1", "A2")).is_some());
}

#[test]
fn finished_child_removed_after_30m_not_idled() {
    let mut st = StatusState::new();
    st.apply(&ev("UserPromptSubmit", "S1", None), 1, &mut repo);
    st.apply(&ev("SubagentStart", "S1", Some("A1")), 2, &mut repo);
    st.apply(&ev("SubagentStop", "S1", Some("A1")), 3, &mut repo);
    st.apply(&ev("Stop", "S1", None), 4, &mut repo);
    let ch = st.tick(4 + CHILD_REMOVE_MS);
    assert!(ch.removed.contains(&key("S1", "A1")));
    assert_eq!(st.get(&key("S1", "A1")), None);
    assert!(!ch.removed.contains(&main_key("S1")));
    assert!(ch.upserted.contains(&main_key("S1")));
    assert_eq!(st.get(&main_key("S1")).unwrap().status, Idle);

    st.apply(&ev("SubagentStart", "S1", Some("A2")), 5, &mut repo);
    st.apply(&ev("StopFailure", "S1", Some("A2")), 6, &mut repo);
    let ch = st.tick(6 + CHILD_REMOVE_MS);
    assert!(ch.removed.contains(&key("S1", "A2")));
    assert_eq!(st.get(&key("S1", "A2")), None);
}

#[test]
fn tool_text_off_strips_and_clears() {
    let mut st = StatusState::new();
    let mut pre = tool_ev("PreToolUse", "S1", None, "Bash", "t1", None);
    pre.command = Some("npm test".into());
    st.apply(&pre, 1, &mut repo);
    assert_eq!(
        st.get(&main_key("S1"))
            .unwrap()
            .action
            .unwrap()
            .command
            .as_deref(),
        Some("npm test")
    );
    assert_eq!(st.set_tool_text(false), vec![main_key("S1")]);
    assert_eq!(
        st.get(&main_key("S1")).unwrap().action.unwrap().command,
        None
    );
    assert!(!st.tool_text());

    let mut e = ev("PreToolUse", "S1", None);
    e.command = Some("npm test".into());
    e.description = Some("run the tests".into());
    let off = st.prepare(e.clone());
    assert_eq!(off.command, None);
    assert_eq!(off.description, None);

    let mut fail = tool_ev("PostToolUseFailure", "S1", None, "Bash", "t2", None);
    fail.exit_code = Some(1);
    fail.error_head = Some("Error: boom".into());
    let off_fail = st.prepare(fail.clone());
    assert_eq!(off_fail.exit_code, Some(1));
    assert_eq!(off_fail.error_head, None);

    st.set_tool_text(true);
    assert!(st.tool_text());
    assert_eq!(st.prepare(e.clone()), e);
    assert_eq!(st.prepare(fail.clone()), fail);
}

#[test]
fn tool_text_off_clears_child_description_and_in_flight_text() {
    let mut st = StatusState::new();
    let mut pre = tool_ev("PreToolUse", "S1", None, "Agent", "t1", None);
    pre.command = Some("delegate".into());
    st.apply(&with_description(pre, "scan repo"), 1, &mut repo);
    st.apply(&ev("SubagentStart", "S1", Some("A1")), 2, &mut repo);
    // A second delegation is in flight when the text is turned off.
    let mut pre = tool_ev("PreToolUse", "S1", None, "Agent", "t2", None);
    pre.command = Some("delegate again".into());
    st.apply(&with_description(pre, "scan tests"), 3, &mut repo);
    assert_eq!(
        st.set_tool_text(false),
        vec![main_key("S1"), key("S1", "A1")]
    );
    assert_eq!(st.get(&key("S1", "A1")).unwrap().description, None);

    st.set_tool_text(true);
    st.apply(&ev("SubagentStart", "S1", Some("A2")), 4, &mut repo);
    assert_eq!(
        st.get(&key("S1", "A2")).unwrap().description,
        None,
        "the in-flight description was cleared"
    );
}

#[test]
fn tool_entry_pending_then_ok_or_failed() {
    let mut st = StatusState::new();
    st.apply(
        &tool_ev(
            "PreToolUse",
            "S1",
            None,
            "Edit",
            "t1",
            Some("C:/r/src/a.ts"),
        ),
        1,
        &mut repo,
    );
    let tl = st.timeline(&main_key("S1"));
    assert_eq!(tl.len(), 1);
    assert_eq!(tl[0].ms, 1);
    assert_eq!(tl[0].kind, TimelineKind::Tool);
    assert_eq!(tl[0].tool_name.as_deref(), Some("Edit"));
    assert_eq!(tl[0].text.as_deref(), Some("src/a.ts"));
    assert_eq!(tl[0].outcome, Some(Outcome::Pending));
    st.apply(
        &tool_ev("PostToolUse", "S1", None, "Edit", "t1", None),
        2,
        &mut repo,
    );
    assert_eq!(st.timeline(&main_key("S1"))[0].outcome, Some(Outcome::Ok));

    let mut pre = tool_ev("PreToolUse", "S1", None, "Bash", "t2", None);
    pre.command = Some("npm test".into());
    st.apply(&pre, 3, &mut repo);
    let tl = st.timeline(&main_key("S1"));
    assert_eq!(tl[1].text.as_deref(), Some("npm test"));
    assert_eq!(tl[1].outcome, Some(Outcome::Pending));
    st.apply(
        &tool_ev("PostToolUseFailure", "S1", None, "Bash", "t2", None),
        4,
        &mut repo,
    );
    assert_eq!(
        st.timeline(&main_key("S1"))[1].outcome,
        Some(Outcome::Failed)
    );

    // Without an id, the newest pending entry changes.
    st.apply(
        &tool_ev("PreToolUse", "S1", None, "Read", "t3", Some("C:/r/b.ts")),
        5,
        &mut repo,
    );
    let mut post = ev("PostToolUse", "S1", None);
    post.tool_name = Some("Read".into());
    st.apply(&post, 6, &mut repo);
    let tl = st.timeline(&main_key("S1"));
    assert_eq!(tl[2].outcome, Some(Outcome::Ok));
    assert_eq!(tl[2].text.as_deref(), Some("b.ts"));
}

#[test]
fn timeline_keeps_last_50() {
    let mut st = StatusState::new();
    for i in 0..60u64 {
        let id = format!("t{i}");
        let target = format!("C:/r/f{i}");
        st.apply(
            &tool_ev("PreToolUse", "S1", None, "Read", &id, Some(&target)),
            1 + i,
            &mut repo,
        );
    }
    let tl = st.timeline(&main_key("S1"));
    assert_eq!(tl.len(), 50);
    assert_eq!(tl[0].text.as_deref(), Some("f10"));
    assert_eq!(tl[0].ms, 11);
    assert_eq!(tl[49].text.as_deref(), Some("f59"));
}

#[test]
fn kinds_follow_the_event_table() {
    let mut st = StatusState::new();
    st.apply(&ev("SessionStart", "S1", None), 1, &mut repo);
    st.apply(&ev("UserPromptSubmit", "S1", None), 2, &mut repo);
    let mut perm = ev("PermissionRequest", "S1", None);
    perm.tool_name = Some("Bash".into());
    st.apply(&perm, 3, &mut repo);
    st.apply(&ev("Stop", "S1", None), 4, &mut repo);
    let tl = st.timeline(&main_key("S1"));
    let kinds: Vec<_> = tl.iter().map(|e| e.kind).collect();
    assert_eq!(
        kinds,
        vec![
            TimelineKind::SessionStart,
            TimelineKind::TurnStart,
            TimelineKind::NeedsYou,
            TimelineKind::TurnDone,
        ]
    );
    assert_eq!(tl[2].tool_name.as_deref(), Some("Bash"));

    st.apply(&ev("SubagentStart", "S1", Some("A1")), 5, &mut repo);
    st.apply(&ev("SubagentStop", "S1", Some("A1")), 6, &mut repo);
    let kinds: Vec<_> = st
        .timeline(&key("S1", "A1"))
        .iter()
        .map(|e| e.kind)
        .collect();
    assert_eq!(
        kinds,
        vec![TimelineKind::SubagentStart, TimelineKind::SubagentStop]
    );
}

#[test]
fn session_end_entry_on_every_updated_agent() {
    let mut st = StatusState::new();
    st.apply(&ev("SessionStart", "S1", None), 1, &mut repo);
    st.apply(&ev("SubagentStart", "S1", Some("A1")), 2, &mut repo);
    st.apply(&ev("SessionStart", "S2", None), 3, &mut repo);
    st.apply(&ev("SessionEnd", "S1", None), 4, &mut repo);
    assert_eq!(
        st.timeline(&main_key("S1")).last().unwrap().kind,
        TimelineKind::SessionEnd
    );
    assert_eq!(
        st.timeline(&key("S1", "A1")).last().unwrap().kind,
        TimelineKind::SessionEnd
    );
    assert_eq!(
        st.timeline(&main_key("S2")).last().unwrap().kind,
        TimelineKind::SessionStart
    );
}

#[test]
fn gap_marks_live_agents_only() {
    let mut st = StatusState::new();
    st.apply(&ev("UserPromptSubmit", "S1", None), 1, &mut repo);
    st.apply(&ev("UserPromptSubmit", "S2", None), 2, &mut repo);
    st.apply(&ev("SessionEnd", "S2", None), 3, &mut repo);
    let ended = st.timeline(&main_key("S2"));
    st.record_gap(&Gap {
        from_ms: 5,
        to_ms: 9,
        count: 2,
        reason: GapReason::HookDropped,
    });
    let tl = st.timeline(&main_key("S1"));
    let last = tl.last().unwrap();
    assert_eq!(last.ms, 9);
    assert_eq!(last.kind, TimelineKind::Gap);
    assert_eq!(last.text.as_deref(), Some("hook_dropped"));
    assert_eq!(st.timeline(&main_key("S2")), ended);
}

#[test]
fn tool_text_off_clears_command_text_keeps_paths() {
    let mut st = StatusState::new();
    let mut pre = tool_ev("PreToolUse", "S1", None, "Bash", "t2", None);
    pre.command = Some("npm test".into());
    st.apply(&pre, 1, &mut repo);
    st.apply(
        &tool_ev("PostToolUse", "S1", None, "Bash", "t2", None),
        2,
        &mut repo,
    );
    st.apply(
        &tool_ev(
            "PreToolUse",
            "S1",
            None,
            "Edit",
            "t1",
            Some("C:/r/src/a.ts"),
        ),
        3,
        &mut repo,
    );
    st.apply(
        &tool_ev("PostToolUse", "S1", None, "Edit", "t1", None),
        4,
        &mut repo,
    );
    assert!(st.set_tool_text(false).is_empty());
    let tl = st.timeline(&main_key("S1"));
    assert_eq!(tl[0].text, None);
    assert_eq!(tl[1].text.as_deref(), Some("src/a.ts"));
}

#[test]
fn subagent_start_entry_text_is_child_description() {
    let mut st = StatusState::new();
    st.apply(&ev("UserPromptSubmit", "S1", None), 1, &mut repo);
    let pre = tool_ev("PreToolUse", "S1", None, "Agent", "t1", None);
    st.apply(&with_description(pre, "scan repo"), 2, &mut repo);
    st.apply(&ev("SubagentStart", "S1", Some("A1")), 3, &mut repo);
    let tl = st.timeline(&key("S1", "A1"));
    assert_eq!(tl[0].kind, TimelineKind::SubagentStart);
    assert_eq!(tl[0].text.as_deref(), Some("scan repo"));
    st.set_tool_text(false);
    assert_eq!(st.timeline(&key("S1", "A1"))[0].text, None);
}

#[test]
fn tool_text_is_repo_relative_across_separators_and_case() {
    let mut st = StatusState::new();
    st.apply(
        &tool_ev(
            "PreToolUse",
            "S1",
            None,
            "Edit",
            "t1",
            Some("c:\\R\\src\\a.ts"),
        ),
        1,
        &mut repo,
    );
    let tl = st.timeline(&main_key("S1"));
    assert_eq!(tl[0].text.as_deref(), Some("src/a.ts"));

    st.apply(
        &tool_ev("PreToolUse", "S1", None, "Edit", "t2", Some("D:/x/b.ts")),
        2,
        &mut repo,
    );
    let tl = st.timeline(&main_key("S1"));
    assert_eq!(tl[1].text.as_deref(), Some("D:/x/b.ts"));
}

#[test]
fn unknown_key_has_empty_timeline() {
    let st = StatusState::new();
    assert!(st.timeline(&key("x", "")).is_empty());
}

/// Resolves a cwd to a repo whose root is the cwd itself.
fn repo_at(cwd: &str) -> RepoInfo {
    RepoInfo {
        root: Some(cwd.into()),
        main_root: None,
        name: cwd.into(),
        branch: None,
    }
}

/// The event with its cwd set, or with no cwd at all.
fn in_dir(mut e: HookEvent, cwd: Option<&str>) -> HookEvent {
    e.cwd = cwd.map(str::to_string);
    e
}

fn root_of(st: &StatusState, sid: &str) -> Option<String> {
    st.get(&main_key(sid)).unwrap().repo.root
}

#[test]
fn session_repo_follows_session_start_not_later_prompts() {
    let mut st = StatusState::new();
    st.apply(
        &in_dir(ev("SessionStart", "S1", None), Some("/a")),
        1,
        &mut repo_at,
    );
    st.apply(
        &in_dir(ev("UserPromptSubmit", "S1", None), Some("/b")),
        2,
        &mut repo_at,
    );
    assert_eq!(root_of(&st, "S1").as_deref(), Some("/a"));
}

#[test]
fn first_event_with_cwd_names_session_without_start() {
    let mut st = StatusState::new();
    let bare = tool_ev("PreToolUse", "S1", None, "Read", "t1", None);
    st.apply(&in_dir(bare, None), 1, &mut repo_at);
    let with_cwd = tool_ev("PreToolUse", "S1", None, "Read", "t2", None);
    st.apply(&in_dir(with_cwd, Some("/c")), 2, &mut repo_at);
    assert_eq!(root_of(&st, "S1").as_deref(), Some("/c"));
}

#[test]
fn session_start_with_cwd_always_sets_the_repo() {
    let mut st = StatusState::new();
    st.apply(
        &in_dir(ev("SessionStart", "S1", None), Some("/a")),
        1,
        &mut repo_at,
    );
    st.apply(
        &in_dir(ev("SessionStart", "S1", None), Some("/b")),
        2,
        &mut repo_at,
    );
    assert_eq!(root_of(&st, "S1").as_deref(), Some("/b"));
}

#[test]
fn session_roots_lists_distinct_roots() {
    let mut st = StatusState::new();
    st.apply(
        &in_dir(ev("SessionStart", "S1", None), Some("/a")),
        1,
        &mut repo_at,
    );
    st.apply(
        &in_dir(ev("SessionStart", "S2", None), Some("/a")),
        2,
        &mut repo_at,
    );
    st.apply(
        &in_dir(ev("SessionStart", "S3", None), Some("/b")),
        3,
        &mut repo_at,
    );
    st.apply(&in_dir(ev("PreToolUse", "S4", None), None), 4, &mut repo_at);
    assert_eq!(st.session_roots(), vec!["/a".to_string(), "/b".to_string()]);
}

#[test]
fn tool_entry_gets_dur_ms_on_outcome_and_keeps_none_while_pending() {
    let mut st = StatusState::new();
    st.apply(&ev("SessionStart", "S1", None), 10, &mut repo);
    st.apply(&ev("UserPromptSubmit", "S1", None), 20, &mut repo);
    st.apply(
        &tool_ev("PreToolUse", "S1", None, "Edit", "t1", Some("C:/r/a.ts")),
        100,
        &mut repo,
    );
    assert_eq!(st.timeline(&main_key("S1"))[2].dur_ms, None);

    st.apply(
        &tool_ev("PostToolUse", "S1", None, "Edit", "t1", None),
        350,
        &mut repo,
    );
    st.apply(
        &tool_ev("PreToolUse", "S1", None, "Bash", "t2", None),
        400,
        &mut repo,
    );
    st.apply(
        &tool_ev("PostToolUseFailure", "S1", None, "Bash", "t2", None),
        405,
        &mut repo,
    );
    st.apply(
        &tool_ev("PreToolUse", "S1", None, "Read", "t3", Some("C:/r/b.ts")),
        500,
        &mut repo,
    );
    st.apply(
        &tool_ev("PostToolUse", "S1", None, "Read", "t3", None),
        500,
        &mut repo,
    );
    st.apply(
        &tool_ev("PreToolUse", "S1", None, "Read", "t4", Some("C:/r/c.ts")),
        600,
        &mut repo,
    );
    st.apply(&ev("Stop", "S1", None), 700, &mut repo);

    let tl = st.timeline(&main_key("S1"));
    assert_eq!(tl[0].dur_ms, None);
    assert_eq!(tl[1].dur_ms, None);
    assert_eq!(tl[2].outcome, Some(Outcome::Ok));
    assert_eq!(tl[2].dur_ms, Some(250));
    assert_eq!(tl[3].outcome, Some(Outcome::Failed));
    assert_eq!(tl[3].dur_ms, Some(5));
    assert_eq!(tl[4].outcome, Some(Outcome::Ok));
    assert_eq!(tl[4].dur_ms, Some(0));
    assert_eq!(tl[5].outcome, Some(Outcome::Pending));
    assert_eq!(tl[5].dur_ms, None);
    assert_eq!(tl[6].dur_ms, None);
}

#[test]
fn set_prompt_updates_main_agent_only_and_skips_stale_prompts() {
    let mut st = StatusState::new();
    let missing = st.set_prompt(
        "missing",
        10,
        PromptText {
            text: "ignored".into(),
            truncated: false,
        },
    );
    assert_eq!(missing, None);

    st.apply(&ev("UserPromptSubmit", "S1", None), 100, &mut repo);
    st.apply(&ev("SubagentStart", "S1", Some("A1")), 110, &mut repo);
    let first = PromptText {
        text: "first".into(),
        truncated: false,
    };
    assert_eq!(
        st.set_prompt("S1", 100, first.clone()),
        Some(main_key("S1"))
    );
    assert_eq!(st.get(&main_key("S1")).unwrap().prompt, Some(first.clone()));
    assert_eq!(st.get(&key("S1", "A1")).unwrap().prompt, None);

    // Repeating the same prompt returns None; a stale timestamp is ignored.
    assert_eq!(st.set_prompt("S1", 100, first.clone()), None);
    assert_eq!(
        st.set_prompt(
            "S1",
            99,
            PromptText {
                text: "stale".into(),
                truncated: false,
            },
        ),
        None
    );
    assert_eq!(st.get(&main_key("S1")).unwrap().prompt, Some(first));

    let second = PromptText {
        text: "second".into(),
        truncated: true,
    };
    assert_eq!(
        st.set_prompt("S1", 200, second.clone()),
        Some(main_key("S1"))
    );
    assert_eq!(st.get(&main_key("S1")).unwrap().prompt, Some(second));
    assert_eq!(st.get(&key("S1", "A1")).unwrap().prompt, None);
}

#[test]
fn prompts_switch_clears_held_drops_off_events_and_accepts_next_when_on() {
    let mut st = StatusState::new();
    st.apply(&ev("SessionStart", "S1", None), 10, &mut repo);
    st.apply(&ev("SessionStart", "S2", None), 11, &mut repo);

    let first = PromptText {
        text: "first".into(),
        truncated: false,
    };
    assert_eq!(st.set_prompt("S1", 20, first.clone()), Some(main_key("S1")));
    assert_eq!(st.get(&main_key("S1")).unwrap().prompt, Some(first));
    assert_eq!(st.get(&main_key("S2")).unwrap().prompt, None);

    // Turning prompts off clears held prompts and reports only the agent whose prompt cleared.
    assert_eq!(st.set_prompts_enabled(false), vec![main_key("S1")]);
    assert!(!st.prompts_enabled());
    assert_eq!(st.get(&main_key("S1")).unwrap().prompt, None);
    assert_eq!(st.set_prompts_enabled(false), Vec::<AgentKey>::new());

    // While off, prepare strips prompts and set_prompt ignores new prompts.
    let mut off_ev = ev("UserPromptSubmit", "S1", None);
    off_ev.prompt = Some("dropped-prompt".into());
    assert_eq!(st.prepare(off_ev).prompt, None);
    assert_eq!(
        st.set_prompt(
            "S1",
            30,
            PromptText {
                text: "dropped-prompt".into(),
                truncated: false,
            },
        ),
        None
    );
    assert_eq!(st.get(&main_key("S1")).unwrap().prompt, None);

    // Turning prompts back on does not restore dropped prompts, and accepts the next one.
    assert_eq!(st.set_prompts_enabled(true), Vec::<AgentKey>::new());
    assert!(st.prompts_enabled());
    assert_eq!(st.get(&main_key("S1")).unwrap().prompt, None);

    let next = PromptText {
        text: "after-on".into(),
        truncated: false,
    };
    assert_eq!(st.set_prompt("S1", 40, next.clone()), Some(main_key("S1")));
    assert_eq!(st.get(&main_key("S1")).unwrap().prompt, Some(next));
}

#[test]
fn agents_carry_the_harness_of_their_session() {
    let mut st = StatusState::new();
    st.set_session_harness("S1", "codex");
    st.apply(&ev("SessionStart", "S1", None), 1, &mut repo);
    st.apply(&ev("SubagentStart", "S1", Some("sub-1")), 2, &mut repo);
    assert_eq!(
        st.get(&main_key("S1")).unwrap().harness.as_deref(),
        Some("codex")
    );
    assert_eq!(
        st.get(&key("S1", "sub-1")).unwrap().harness.as_deref(),
        Some("codex")
    );
    // A session the daemon never saw a harness for stays None.
    st.apply(&ev("SessionStart", "S2", None), 3, &mut repo);
    assert_eq!(st.get(&main_key("S2")).unwrap().harness, None);
}

#[test]
fn a_sessions_harness_is_forgotten_when_its_last_agent_leaves() {
    let mut st = StatusState::new();
    st.set_session_harness("S1", "codex");
    st.set_session_harness("S1", "codex");
    st.apply(&ev("SessionStart", "S1", None), 1, &mut repo);
    st.apply(&ev("SessionEnd", "S1", None), 100, &mut repo);
    assert_eq!(st.harness.len(), 1);
    st.tick(100 + ENDED_REMOVE_MS);
    assert_eq!(st.get(&main_key("S1")), None);
    assert!(st.harness.is_empty(), "{:?}", st.harness);
}
