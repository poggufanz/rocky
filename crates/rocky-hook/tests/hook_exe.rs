use std::collections::BTreeMap;
use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use rocky_proto::hook::{DropReason, STDIN_CAP};
use rocky_proto::spool::{ENV_VALUE_CAP, SpoolBody, SpoolRecord};

const EDIT_FIXTURE: &[u8] = include_bytes!("fixtures/edit.json");

fn run(args: &[&str], stdin: &[u8], home: &Path) -> (i32, Vec<u8>, Vec<u8>) {
    run_with_env(args, stdin, &[], home)
}

/// Runs the hook with a cleared environment: only `env` and `ROCKY_HOME` are set.
fn run_with_env(
    args: &[&str],
    stdin: &[u8],
    env: &[(&str, &str)],
    home: &Path,
) -> (i32, Vec<u8>, Vec<u8>) {
    let mut child = Command::new(env!("CARGO_BIN_EXE_rocky-hook"))
        .args(args)
        .env_clear()
        .envs(env.iter().copied())
        .env("ROCKY_HOME", home)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let data = stdin.to_vec();
    let mut input = child.stdin.take().unwrap();
    // Write from a thread so large stdin cannot deadlock against wait_with_output.
    let writer = std::thread::spawn(move || {
        let _ = input.write_all(&data);
    });
    let out = child.wait_with_output().unwrap();
    writer.join().unwrap();
    (out.status.code().unwrap_or(-1), out.stdout, out.stderr)
}

fn spool_files(home: &Path) -> Vec<PathBuf> {
    let dir = home.join("desk").join("spool");
    let mut files: Vec<PathBuf> = fs::read_dir(&dir)
        .map(|entries| {
            entries
                .filter_map(Result::ok)
                .map(|e| e.path())
                .filter(|p| p.extension().is_some_and(|ext| ext == "json"))
                .collect()
        })
        .unwrap_or_default();
    files.sort();
    files
}

#[test]
fn antigravity_responses_are_exact_and_desk_projects_native_hooks() {
    let payload = br#"{
        "conversationId": "antigravity-session",
        "workspacePaths": ["/workspace"],
        "toolCall": {"name": "write_to_file", "args": {"TargetFile": "/workspace/file.ts"}},
        "stepIdx": 4,
        "lastUserInput": "private-prompt",
        "hookEventName": "PostToolUse"
    }"#;
    for (event, response) in [
        ("PreToolUse", b"".as_slice()),
        ("PostToolUse", b"{}"),
        ("Stop", br#"{"decision":""}"#),
    ] {
        let home = tempfile::tempdir().unwrap();
        let args = ["desk-hook", "antigravity", event];
        assert_eq!(
            run(&args, payload, home.path()),
            (0, response.to_vec(), vec![])
        );
        let files = spool_files(home.path());
        assert_eq!(files.len(), 1);
        let record = fs::read_to_string(&files[0]).unwrap();
        assert!(!record.contains("private-prompt"));
        let record: SpoolRecord = serde_json::from_str(&record).unwrap();
        assert_eq!(record.harness, "antigravity");
        let SpoolBody::Event { event: captured } = record.body else {
            panic!("expected a native Antigravity event")
        };
        assert_eq!(captured.hook_event_name, event);
        assert_eq!(captured.session_id, "antigravity-session");
        assert_eq!(captured.cwd.as_deref(), Some("/workspace"));
        if event != "Stop" {
            assert_eq!(captured.tool_name.as_deref(), Some("Write"));
            assert_eq!(captured.tool_use_id.as_deref(), Some("step-4"));
        }
        assert_eq!(
            captured.target_path.as_deref(),
            (event == "PostToolUse").then_some("/workspace/file.ts")
        );
        assert_eq!(
            run(&args, b"{", home.path()),
            (0, response.to_vec(), vec![])
        );
    }
    let home = tempfile::tempdir().unwrap();
    assert_eq!(
        run(
            &["desk-hook", "antigravity", "Stop"],
            br#"{"conversationId":"failed","terminationReason":"error"}"#,
            home.path(),
        ),
        (0, br#"{"decision":""}"#.to_vec(), vec![]),
    );
}

fn read_record(path: &Path) -> SpoolRecord {
    serde_json::from_slice(&fs::read(path).unwrap()).unwrap()
}

#[test]
fn round3_native_turn_keys_reach_desk_spool_with_harness_precedence() {
    for (harness, event_name, session_key, turn_key) in [
        ("claude-code", "UserPromptSubmit", "session_id", "prompt_id"),
        (
            "cursor",
            "beforeSubmitPrompt",
            "conversation_id",
            "generation_id",
        ),
    ] {
        for (key, expected) in [
            (serde_json::json!("native-turn"), Some("native-turn")),
            (serde_json::json!(""), None),
            (serde_json::json!({"bad": true}), None),
            (serde_json::Value::Null, None),
        ] {
            let home = tempfile::tempdir().unwrap();
            let mut payload = serde_json::json!({
                "hook_event_name": event_name,
                "turn_id": "foreign-turn",
                "prompt_id": "foreign-prompt",
                "generation_id": "foreign-generation",
            });
            payload[session_key] = serde_json::json!("session");
            if key.is_null() {
                payload.as_object_mut().unwrap().remove(turn_key);
            } else {
                payload[turn_key] = key;
            }
            let response = if harness == "cursor" {
                b"{\"continue\":true}\n".to_vec()
            } else {
                Vec::new()
            };
            assert_eq!(
                run(
                    &["desk-hook", harness],
                    &serde_json::to_vec(&payload).unwrap(),
                    home.path()
                ),
                (0, response, vec![]),
            );
            let record = read_record(&spool_files(home.path())[0]);
            let SpoolBody::Event { event } = record.body else {
                panic!("native payload should produce a spool event");
            };
            assert_eq!(event.session_id, "session");
            assert_eq!(event.hook_event_name, "UserPromptSubmit");
            assert_eq!(event.turn_id.as_deref(), expected, "{harness}");
        }
    }
}

#[test]
fn valid_payload_writes_one_record() {
    let home = tempfile::tempdir().unwrap();
    let (code, out, err) = run(&["desk-hook", "claude-code"], EDIT_FIXTURE, home.path());
    assert_eq!((code, out.len(), err.len()), (0, 0, 0));
    let files = spool_files(home.path());
    assert_eq!(files.len(), 1);
    let rec = read_record(&files[0]);
    assert!(
        matches!(rec.body, SpoolBody::Event { .. }) && rec.harness == "claude-code" && rec.v == 1
    );
}

#[test]
fn live_gemini_hooks_round_trip_through_the_desk_spool() {
    let fixture = include_str!("../../../src/test/fixtures/harnesses/gemini-cli/live-hooks.jsonl");
    let expected = [
        "SessionStart",
        "UserPromptSubmit",
        "PreToolUse",
        "PostToolUse",
        "Stop",
        "SessionEnd",
    ];
    assert_eq!(fixture.lines().count(), expected.len());

    for (line, name) in fixture.lines().zip(expected) {
        let home = tempfile::tempdir().unwrap();
        let row: serde_json::Value = serde_json::from_str(line).unwrap();
        let payload = serde_json::to_vec(&row["stdin"]).unwrap();
        assert_eq!(
            run_with_env(
                &["desk-hook", "gemini-cli"],
                &payload,
                &[("GEMINI_SETTINGS", "settings.json")],
                home.path(),
            ),
            (0, vec![], vec![])
        );
        let files = spool_files(home.path());
        assert_eq!(files.len(), 1);
        let wire = fs::read_to_string(&files[0]).unwrap();
        let record: SpoolRecord = serde_json::from_str(&wire).unwrap();
        assert_eq!(record.harness, "gemini-cli");
        assert_eq!(record.config_dir.as_deref(), Some("settings.json"));
        let SpoolBody::Event { event } = record.body else {
            panic!("expected a live Gemini event");
        };
        assert_eq!(event.hook_event_name, name);
        assert_eq!(
            event.session_id,
            row["stdin"]["session_id"].as_str().unwrap()
        );
        if matches!(name, "PreToolUse" | "PostToolUse") {
            assert_eq!(event.tool_name.as_deref(), Some("read_file"));
            assert_eq!(event.target_path.as_deref(), Some("sample.txt"));
        }
        assert!(!wire.contains("Rocky hook fixture"));
        assert!(!wire.contains("Read the sample."));
    }
}

#[test]
fn wrapped_gemini_shell_failure_records_exit_code_in_the_desk_spool() {
    let payload = include_bytes!(
        "../../../src/test/fixtures/harnesses/gemini-cli/wrapped-shell-failure.json"
    );
    let home = tempfile::tempdir().unwrap();
    assert_eq!(
        run(&["desk-hook", "gemini-cli"], payload, home.path()),
        (0, vec![], vec![])
    );
    let files = spool_files(home.path());
    assert_eq!(files.len(), 1);
    let SpoolBody::Event { event } = read_record(&files[0]).body else {
        panic!("expected a Gemini shell result");
    };
    assert_eq!(event.tool_name.as_deref(), Some("Bash"));
    assert_eq!(event.exit_code, Some(2));
    assert_eq!(event.error_head.as_deref(), Some("Error: missing entry"));
}

#[test]
fn generic_spools_wrap_lifecycle_events() {
    for name in ["SessionStart", "Stop"] {
        let home = tempfile::tempdir().unwrap();
        let payload = serde_json::to_vec(&serde_json::json!({
            "hook_event_name": name,
            "session_id": "wrap-session",
            "cwd": "/repo",
            "future_field": {"private": "IGNORED"},
        }))
        .unwrap();
        assert_eq!(
            run(&["desk-hook", "generic"], &payload, home.path()),
            (0, vec![], vec![])
        );
        let files = spool_files(home.path());
        assert_eq!(files.len(), 1);
        let rec = read_record(&files[0]);
        assert_eq!(rec.harness, "generic");
        assert_eq!(rec.config_dir, None);
        let event = event(rec);
        assert_eq!(event.hook_event_name, name);
        assert_eq!(event.session_id, "wrap-session");
        assert_eq!(event.cwd.as_deref(), Some("/repo"));
        assert!(!fs::read_to_string(&files[0]).unwrap().contains("IGNORED"));
    }
}

#[test]
fn copilot_spools_unnamed_lifecycle_events() {
    let start = br#"{"sessionId":"s","timestamp":1768473000000,"cwd":"/repo","source":"startup"}"#;
    let stop = br#"{"sessionId":"s","timestamp":1768473000001,"cwd":"/repo","transcriptPath":"/repo/transcript.jsonl","stopReason":"end_turn","stop_hook_active":false}"#;
    let end = br#"{"sessionId":"s","timestamp":1768473000002,"cwd":"/repo","reason":"user_exit"}"#;
    for (raw, configured, name, transcript) in [
        (start.as_slice(), None, "SessionStart", None),
        (
            stop.as_slice(),
            None,
            "Stop",
            Some("/repo/transcript.jsonl"),
        ),
        (start.as_slice(), Some("sessionStart"), "SessionStart", None),
        (
            stop.as_slice(),
            Some("agentStop"),
            "Stop",
            Some("/repo/transcript.jsonl"),
        ),
        (end.as_slice(), Some("sessionEnd"), "SessionEnd", None),
    ] {
        let home = tempfile::tempdir().unwrap();
        let mut args = vec!["desk-hook", "copilot-cli"];
        args.extend(configured);
        assert_eq!(run(&args, raw, home.path()), (0, vec![], vec![]));
        let files = spool_files(home.path());
        assert_eq!(files.len(), 1);
        let record = read_record(&files[0]);
        assert_eq!(record.harness, "copilot-cli");
        let hook = event(record);
        assert_eq!(hook.hook_event_name, name);
        assert_eq!(hook.session_id, "s");
        assert_eq!(hook.cwd.as_deref(), Some("/repo"));
        assert_eq!(hook.transcript_path.as_deref(), transcript);
    }
}

#[test]
fn copilot_pre_tool_hook_records_config_dir_and_exits_zero_on_bad_input() {
    let home = tempfile::tempdir().unwrap();
    let args = ["desk-hook", "copilot-cli", "preToolUse"];
    let payload =
        br#"{"sessionId":"s","toolName":"edit","toolArgs":{"path":"src/a.ts"},"cwd":"/repo"}"#;
    assert_eq!(
        run_with_env(&args, payload, &[("COPILOT_HOME", "/copilot")], home.path()),
        (0, vec![], vec![])
    );
    let records = spool_files(home.path());
    let record = read_record(&records[0]);
    assert_eq!(record.config_dir.as_deref(), Some("/copilot"));
    let hook = event(record);
    assert_eq!(hook.hook_event_name, "PreToolUse");
    assert_eq!(hook.session_id, "s");
    assert_eq!(hook.target_path.as_deref(), Some("src/a.ts"));
    assert_eq!(
        run(&args, b"invalid JSON", home.path()),
        (0, vec![], vec![])
    );
}

#[test]
fn personal_copilot_hook_yields_to_the_matching_repository_hook() {
    let home = tempfile::tempdir().unwrap();
    let repo_a = home.path().join("repo-a");
    let repo_b = home.path().join("repo-b");
    let nested = repo_b.join("src");
    let hooks = repo_b.join(".github").join("hooks");
    fs::create_dir_all(repo_a.join(".git")).unwrap();
    fs::create_dir_all(repo_b.join(".git")).unwrap();
    fs::create_dir_all(&nested).unwrap();
    fs::create_dir_all(&hooks).unwrap();
    let config_path = hooks.join("rocky.json");
    let mut config = serde_json::json!({
        "version": 1,
        "hooks": { "PreToolUse": { "hooks": [{ "command": "\"rocky-hook\" desk-hook vscode PreToolUse" }] } },
    });
    fs::write(&config_path, config.to_string()).unwrap();
    let personal = ["desk-hook", "copilot-cli", "preToolUse", "--personal"];
    let payload = |cwd: &Path, session: &str, tool: &str| {
        serde_json::to_vec(&serde_json::json!({"cwd": cwd, "sessionId":session, "toolName":tool}))
            .unwrap()
    };
    let allowed = (0, b"{\"permissionDecision\":\"allow\"}\n".to_vec(), vec![]);
    assert_eq!(
        run(&personal, &payload(&repo_a, "repo-a", "view"), home.path()),
        allowed
    );
    let input = payload(&nested, "repo-b", "view");
    assert_eq!(run(&personal, &input, home.path()), allowed);
    assert_eq!(
        run(&["desk-hook", "vscode", "PreToolUse"], &input, home.path()),
        (0, vec![], vec![])
    );
    let sessions = || {
        let mut sessions = spool_files(home.path())
            .iter()
            .map(|path| {
                let record = read_record(path);
                (record.harness.clone(), event(record).session_id)
            })
            .collect::<Vec<_>>();
        sessions.sort();
        sessions
    };
    assert_eq!(
        sessions(),
        [
            ("copilot-cli".into(), "repo-a".into()),
            ("vscode".into(), "repo-b".into())
        ]
    );
    let listener = serde_json::json!({
        "version": 1,
        "hooks": { "PreToolUse": [{ "hooks": [{ "command": "\nrocky  hook\tlisten-event  vscode  --surface local\r\n" }] }] },
    });
    fs::write(&config_path, listener.to_string()).unwrap();
    assert_eq!(
        run(
            &personal,
            &payload(&nested, "repo-b-listener", "view"),
            home.path()
        ),
        allowed
    );
    assert_eq!(sessions().len(), 2);
    fs::write(&config_path, format!("// Commented JSON\n{listener}")).unwrap();
    assert_eq!(
        run(
            &personal,
            &payload(&nested, "repo-b-commented", "view"),
            home.path()
        ),
        allowed
    );
    assert_eq!(sessions().len(), 3);
    config["disableAllHooks"] = true.into();
    fs::write(&config_path, config.to_string()).unwrap();
    assert_eq!(
        run(
            &personal,
            &payload(&nested, "repo-b-disabled", "view"),
            home.path()
        ),
        allowed
    );
    assert_eq!(
        sessions(),
        [
            ("copilot-cli".into(), "repo-a".into()),
            ("copilot-cli".into(), "repo-b-commented".into()),
            ("copilot-cli".into(), "repo-b-disabled".into()),
            ("vscode".into(), "repo-b".into())
        ]
    );
    config["disableAllHooks"] = false.into();
    config["hooks"]["PreToolUse"]["matcher"] = "edit".into();
    fs::write(&config_path, config.to_string()).unwrap();
    let before = sessions().len();
    assert_eq!(
        run(
            &personal,
            &payload(&nested, "repo-b-edit", "edit"),
            home.path()
        ),
        allowed
    );
    assert_eq!(sessions().len(), before);
    assert_eq!(
        run(
            &personal,
            &payload(&nested, "repo-b-bash", "bash"),
            home.path()
        ),
        allowed
    );
    assert_eq!(sessions().len(), before + 1);
    assert!(sessions().contains(&("copilot-cli".into(), "repo-b-bash".into())));
    config["hooks"]["PreToolUse"]["matcher"] = "edit|bash".into();
    fs::write(&config_path, config.to_string()).unwrap();
    assert_eq!(
        run(
            &personal,
            &payload(&nested, "repo-b-covered", "bash"),
            home.path()
        ),
        allowed
    );
    assert_eq!(sessions().len(), before + 1);

    config["hooks"]["agentStop"] =
        serde_json::json!([{ "command": "rocky-hook desk-hook vscode agentStop" }]);
    fs::write(&config_path, config.to_string()).unwrap();
    assert_eq!(
        run(
            &["desk-hook", "copilot-cli", "agentStop", "--personal"],
            &payload(&nested, "repo-b-stop", "view"),
            home.path()
        ),
        (0, vec![], vec![])
    );
    assert_eq!(sessions().len(), before + 1);
}

#[test]
fn configured_event_fills_missing_identity_without_overriding_stdin() {
    for (raw, configured, name) in [
        (
            br#"{"sessionId":"s","source":"startup"}"#.as_slice(),
            "agentStop",
            "Stop",
        ),
        (
            br#"{"sessionId":"s","hookEventName":"sessionStart"}"#.as_slice(),
            "agentStop",
            "SessionStart",
        ),
    ] {
        let home = tempfile::tempdir().unwrap();
        let args = ["desk-hook", "copilot-cli", configured];
        assert_eq!(run(&args, raw, home.path()), (0, vec![], vec![]));
        let files = spool_files(home.path());
        assert_eq!(files.len(), 1);
        assert_eq!(event(read_record(&files[0])).hook_event_name, name);
    }
}

#[test]
fn generic_parse_and_spool_errors_are_silent() {
    let home = tempfile::tempdir().unwrap();
    assert_eq!(
        run(&["desk-hook", "generic"], b"{}", home.path()),
        (0, vec![], vec![])
    );
    let files = spool_files(home.path());
    assert_eq!(files.len(), 1);
    assert!(matches!(
        read_record(&files[0]).body,
        SpoolBody::Dropped {
            reason: DropReason::Parse,
            bytes: 2
        }
    ));
    let broken = tempfile::tempdir().unwrap();
    fs::write(broken.path().join("desk"), b"not a dir").unwrap();
    let start = br#"{"hook_event_name":"SessionStart","session_id":"s"}"#;
    assert_eq!(
        run(&["desk-hook", "generic"], start, broken.path()),
        (0, vec![], vec![])
    );
}

#[test]
fn oversize_writes_dropped() {
    let big = vec![b'x'; STDIN_CAP + 1];
    for harness in ["claude-code", "generic"] {
        let home = tempfile::tempdir().unwrap();
        let (code, out, err) = run(&["desk-hook", harness], &big, home.path());
        assert_eq!((code, out.len(), err.len()), (0, 0, 0));
        let files = spool_files(home.path());
        assert_eq!(files.len(), 1);
        let rec = read_record(&files[0]);
        assert_eq!(rec.harness, harness);
        assert!(matches!(
            rec.body,
            SpoolBody::Dropped {
                reason: DropReason::Oversize,
                bytes,
            } if bytes == (STDIN_CAP + 1) as u64
        ));
    }
}

#[test]
fn empty_and_non_utf8_stdin_write_dropped_parse() {
    for (stdin, n) in [(b"".as_slice(), 0u64), (b"\xff\xfe".as_slice(), 2u64)] {
        let home = tempfile::tempdir().unwrap();
        let (code, out, err) = run(&["desk-hook", "claude-code"], stdin, home.path());
        assert_eq!((code, out.len(), err.len()), (0, 0, 0));
        let files = spool_files(home.path());
        assert_eq!(files.len(), 1);
        let rec = read_record(&files[0]);
        assert!(matches!(
            rec.body,
            SpoolBody::Dropped {
                reason: DropReason::Parse,
                bytes,
            } if bytes == n
        ));
    }
}

#[test]
fn missing_dirs_are_created() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("not-there-yet");
    let (code, out, err) = run(&["desk-hook", "claude-code"], EDIT_FIXTURE, &home);
    assert_eq!((code, out.len(), err.len()), (0, 0, 0));
    assert_eq!(spool_files(&home).len(), 1);
}

#[test]
fn unwritable_spool_still_exits_zero() {
    let home = tempfile::tempdir().unwrap();
    fs::write(home.path().join("desk"), b"not a dir").unwrap();
    let (code, out, err) = run(&["desk-hook", "claude-code"], EDIT_FIXTURE, home.path());
    assert_eq!((code, out.len(), err.len()), (0, 0, 0));
}

#[test]
fn unknown_args_exit_zero_without_file() {
    let home = tempfile::tempdir().unwrap();
    for args in [
        ["foo"].as_slice(),
        ["desk-hook", "copilot-cli", "agentStop", "extra"].as_slice(),
    ] {
        let (code, out, err) = run(args, EDIT_FIXTURE, home.path());
        assert_eq!((code, out.len(), err.len()), (0, 0, 0));
        assert!(spool_files(home.path()).is_empty());
    }
}

#[test]
fn home_with_spaces_and_non_ascii() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("José Ñ rocky");
    let (code, out, err) = run(&["desk-hook", "claude-code"], EDIT_FIXTURE, &home);
    assert_eq!((code, out.len(), err.len()), (0, 0, 0));
    assert_eq!(spool_files(&home).len(), 1);
}

fn bash_payload(command: &str, description: &str) -> Vec<u8> {
    serde_json::to_vec(&serde_json::json!({
        "session_id": "s1",
        "hook_event_name": "PreToolUse",
        "tool_name": "Bash",
        "tool_use_id": "t1",
        "tool_input": {"command": command, "description": description},
    }))
    .unwrap()
}

fn event(rec: SpoolRecord) -> rocky_proto::hook::HookEvent {
    match rec.body {
        SpoolBody::Event { event } => event,
        other => panic!("expected an event record, got {other:?}"),
    }
}

#[test]
fn secret_in_bash_command_never_reaches_spool_bytes() {
    let home = tempfile::tempdir().unwrap();
    let payload = bash_payload(
        r#"curl -H "Authorization: Bearer abcdefghijklmnop" https://example.test"#,
        "Call the endpoint",
    );
    let (code, out, err) = run(&["desk-hook", "claude-code"], &payload, home.path());
    assert_eq!((code, out.len(), err.len()), (0, 0, 0));
    let files = spool_files(home.path());
    assert_eq!(files.len(), 1);
    let text = String::from_utf8(fs::read(&files[0]).unwrap()).unwrap();
    assert!(!text.contains("abcdefghijklmnop"), "{text}");
    let event = event(read_record(&files[0]));
    assert!(
        event
            .command
            .as_deref()
            .unwrap()
            .contains("[redacted credential assignment]")
    );
    assert_eq!(event.description.as_deref(), Some("Call the endpoint"));
}

#[test]
fn marker_disables_tool_text_capture() {
    let home = tempfile::tempdir().unwrap();
    fs::create_dir_all(home.path().join("desk")).unwrap();
    fs::write(home.path().join("desk").join("tool-text-off"), b"").unwrap();
    let payload = bash_payload("echo hello", "Say hello");
    let (code, out, err) = run(&["desk-hook", "claude-code"], &payload, home.path());
    assert_eq!((code, out.len(), err.len()), (0, 0, 0));
    let files = spool_files(home.path());
    assert_eq!(files.len(), 1);
    let event = event(read_record(&files[0]));
    assert!(event.command.is_none() && event.description.is_none());
    let text = String::from_utf8(fs::read(&files[0]).unwrap()).unwrap();
    assert!(
        !text.contains("echo hello") && !text.contains("Say hello"),
        "{text}"
    );
}

#[test]
fn long_command_is_cut_and_flagged() {
    let home = tempfile::tempdir().unwrap();
    let payload = bash_payload(&"x".repeat(500), "A long command");
    let (code, out, err) = run(&["desk-hook", "claude-code"], &payload, home.path());
    assert_eq!((code, out.len(), err.len()), (0, 0, 0));
    let files = spool_files(home.path());
    assert_eq!(files.len(), 1);
    let event = event(read_record(&files[0]));
    assert!(event.command.as_deref().unwrap().chars().count() <= 200);
    assert!(event.truncated);
    let text = String::from_utf8(fs::read(&files[0]).unwrap()).unwrap();
    assert!(text.contains("\"truncated\":true"), "{text}");
}

#[test]
fn multibyte_command_crossing_the_scan_cut_stays_well_formed() {
    let home = tempfile::tempdir().unwrap();
    let command = format!("a{}", "😀".repeat(1100));
    let payload = bash_payload(&command, "Emoji punctuation");
    let (code, out, err) = run(&["desk-hook", "claude-code"], &payload, home.path());
    assert_eq!((code, out.len(), err.len()), (0, 0, 0));
    let files = spool_files(home.path());
    assert_eq!(files.len(), 1);
    let event = event(read_record(&files[0]));
    assert!(event.command.as_deref().unwrap().chars().count() <= 200);
    assert!(event.truncated);
}

fn shell_env_map(rec: SpoolRecord) -> BTreeMap<String, String> {
    match rec.body {
        SpoolBody::ShellEnv { env } => env,
        other => panic!("expected a shell_env record, got {other:?}"),
    }
}

#[test]
fn shell_env_writes_one_record_with_only_allowlisted_names() {
    let home = tempfile::tempdir().unwrap();
    let (code, out, err) = run_with_env(
        &["shell-env"],
        b"",
        &[
            ("CLAUDE_CONFIG_DIR", "/a"),
            ("CODEX_HOME", "/b"),
            ("CURSOR_HOME", "/cursor"),
            ("OPENCODE_CONFIG", "/open/config.json"),
            ("PI_AGENT_DIR", "/pi"),
            ("OMP_HOME", "/omp"),
            ("PATH", "/usr/bin"),
            ("SECRET_TOKEN", "x"),
        ],
        home.path(),
    );
    assert_eq!((code, out.len(), err.len()), (0, 0, 0));
    let files = spool_files(home.path());
    assert_eq!(files.len(), 1);
    let rec = read_record(&files[0]);
    assert_eq!(rec.v, 1);
    assert_eq!(rec.harness, "shell");
    assert_eq!(
        shell_env_map(rec),
        BTreeMap::from([
            ("CLAUDE_CONFIG_DIR".to_owned(), "/a".to_owned()),
            ("CODEX_HOME".to_owned(), "/b".to_owned()),
            ("CURSOR_HOME".to_owned(), "/cursor".to_owned()),
            ("OPENCODE_CONFIG".to_owned(), "/open/config.json".to_owned()),
            ("PI_AGENT_DIR".to_owned(), "/pi".to_owned()),
            ("OMP_HOME".to_owned(), "/omp".to_owned()),
        ])
    );
}

#[test]
fn cursor_prompt_and_pre_tool_continue_even_if_the_payload_is_invalid() {
    for (args, payload) in [
        (
            &["desk-hook", "cursor"][..],
            &br#"{"hook_event_name":"beforeSubmitPrompt","conversation_id":"session"}"#[..],
        ),
        (
            &["desk-hook", "cursor", "beforeSubmitPrompt"][..],
            &b"invalid"[..],
        ),
        (&["desk-hook", "cursor", "preToolUse"][..], &b"invalid"[..]),
    ] {
        let home = tempfile::tempdir().unwrap();
        let (code, out, err) =
            run_with_env(args, payload, &[("CURSOR_HOME", "/cursor")], home.path());
        assert_eq!(code, 0);
        assert_eq!(out, b"{\"continue\":true}\n");
        assert!(err.is_empty());
        let files = spool_files(home.path());
        assert_eq!(files.len(), 1);
        let record = read_record(&files[0]);
        assert_eq!(record.config_dir.as_deref(), Some("/cursor"));
        if let SpoolBody::Event { event } = record.body {
            assert_eq!(event.hook_event_name, "UserPromptSubmit");
            assert_eq!(event.session_id, "session");
        } else {
            assert_eq!(payload, b"invalid");
        }
    }
}

#[test]
fn shell_env_without_known_vars_writes_nothing() {
    let home = tempfile::tempdir().unwrap();
    let (code, out, err) = run_with_env(
        &["shell-env"],
        b"",
        &[("PATH", "/usr/bin"), ("SECRET_TOKEN", "x")],
        home.path(),
    );
    assert_eq!((code, out.len(), err.len()), (0, 0, 0));
    assert!(spool_files(home.path()).is_empty());
}

#[test]
fn shell_env_drops_oversized_values() {
    let home = tempfile::tempdir().unwrap();
    let oversized = "x".repeat(ENV_VALUE_CAP + 1);
    let (code, out, err) = run_with_env(
        &["shell-env"],
        b"",
        &[("CODEX_HOME", oversized.as_str()), ("COPILOT_HOME", "/c")],
        home.path(),
    );
    assert_eq!((code, out.len(), err.len()), (0, 0, 0));
    let files = spool_files(home.path());
    assert_eq!(files.len(), 1);
    assert_eq!(
        shell_env_map(read_record(&files[0])),
        BTreeMap::from([("COPILOT_HOME".to_owned(), "/c".to_owned())])
    );

    let only_oversized = tempfile::tempdir().unwrap();
    let (code, out, err) = run_with_env(
        &["shell-env"],
        b"",
        &[("CODEX_HOME", oversized.as_str())],
        only_oversized.path(),
    );
    assert_eq!((code, out.len(), err.len()), (0, 0, 0));
    assert!(spool_files(only_oversized.path()).is_empty());
}

#[test]
fn shell_env_keeps_a_value_of_exactly_the_cap() {
    let home = tempfile::tempdir().unwrap();
    let at_cap = "y".repeat(ENV_VALUE_CAP);
    let (code, out, err) = run_with_env(
        &["shell-env"],
        b"",
        &[("OPENCODE_CONFIG", at_cap.as_str())],
        home.path(),
    );
    assert_eq!((code, out.len(), err.len()), (0, 0, 0));
    let files = spool_files(home.path());
    assert_eq!(files.len(), 1);
    assert_eq!(
        shell_env_map(read_record(&files[0])).get("OPENCODE_CONFIG"),
        Some(&at_cap)
    );
}

#[test]
fn shell_env_drops_empty_values() {
    let home = tempfile::tempdir().unwrap();
    let (code, out, err) = run_with_env(
        &["shell-env"],
        b"",
        &[("CLAUDE_CONFIG_DIR", "")],
        home.path(),
    );
    assert_eq!((code, out.len(), err.len()), (0, 0, 0));
    assert!(spool_files(home.path()).is_empty());
}

#[test]
fn shell_env_with_extra_argv_writes_nothing() {
    let home = tempfile::tempdir().unwrap();
    let (code, out, err) = run_with_env(
        &["shell-env", "extra"],
        b"",
        &[("CLAUDE_CONFIG_DIR", "/a")],
        home.path(),
    );
    assert_eq!((code, out.len(), err.len()), (0, 0, 0));
    assert!(spool_files(home.path()).is_empty());
}

#[test]
fn desk_hook_records_claude_config_dir() {
    let home = tempfile::tempdir().unwrap();
    let (code, out, err) = run_with_env(
        &["desk-hook", "claude-code"],
        EDIT_FIXTURE,
        &[("CLAUDE_CONFIG_DIR", "/p")],
        home.path(),
    );
    assert_eq!((code, out.len(), err.len()), (0, 0, 0));
    let files = spool_files(home.path());
    assert_eq!(files.len(), 1);
    assert_eq!(read_record(&files[0]).config_dir.as_deref(), Some("/p"));
}

#[test]
fn desk_hook_omits_config_dir_without_the_variable() {
    let home = tempfile::tempdir().unwrap();
    let (code, out, err) = run(&["desk-hook", "claude-code"], EDIT_FIXTURE, home.path());
    assert_eq!((code, out.len(), err.len()), (0, 0, 0));
    let files = spool_files(home.path());
    assert_eq!(files.len(), 1);
    let text = String::from_utf8(fs::read(&files[0]).unwrap()).unwrap();
    assert!(!text.contains("config_dir"), "{text}");
}

#[test]
fn desk_hook_ignores_claude_config_dir_for_other_harnesses() {
    let home = tempfile::tempdir().unwrap();
    let (code, out, err) = run_with_env(
        &["desk-hook", "codex"],
        EDIT_FIXTURE,
        &[("CLAUDE_CONFIG_DIR", "/p")],
        home.path(),
    );
    assert_eq!((code, out.len(), err.len()), (0, 0, 0));
    let files = spool_files(home.path());
    assert_eq!(files.len(), 1);
    assert_eq!(read_record(&files[0]).config_dir, None);
}

#[test]
fn desk_hook_config_dir_follows_the_value_cap() {
    let at_cap = "p".repeat(ENV_VALUE_CAP);
    let over_cap = "p".repeat(ENV_VALUE_CAP + 1);
    for (value, kept) in [
        (at_cap.as_str(), true),
        (over_cap.as_str(), false),
        ("", false),
    ] {
        let home = tempfile::tempdir().unwrap();
        let (code, out, err) = run_with_env(
            &["desk-hook", "claude-code"],
            EDIT_FIXTURE,
            &[("CLAUDE_CONFIG_DIR", value)],
            home.path(),
        );
        assert_eq!((code, out.len(), err.len()), (0, 0, 0));
        let files = spool_files(home.path());
        assert_eq!(files.len(), 1);
        assert_eq!(
            read_record(&files[0]).config_dir.is_some(),
            kept,
            "CLAUDE_CONFIG_DIR of {} bytes",
            value.len()
        );
    }
}

fn user_prompt_submit_payload(prompt: &str) -> Vec<u8> {
    serde_json::to_vec(&serde_json::json!({
        "session_id": "s1",
        "hook_event_name": "UserPromptSubmit",
        "prompt": prompt,
    }))
    .unwrap()
}

#[test]
fn user_prompt_submit_prompt_reaches_spool() {
    let home = tempfile::tempdir().unwrap();
    let payload = user_prompt_submit_payload("fix the cart");
    let (code, out, err) = run(&["desk-hook", "claude-code"], &payload, home.path());
    assert_eq!((code, out.len(), err.len()), (0, 0, 0));
    let files = spool_files(home.path());
    assert_eq!(files.len(), 1);
    let event = event(read_record(&files[0]));
    assert_eq!(event.prompt.as_deref(), Some("fix the cart"));
}

#[test]
fn cards_off_marker_keeps_prompt_out_of_spool() {
    let home = tempfile::tempdir().unwrap();
    fs::create_dir_all(home.path().join("desk")).unwrap();
    fs::write(home.path().join("desk").join("cards-off"), b"").unwrap();
    let payload = user_prompt_submit_payload("fix the cart");
    let (code, out, err) = run(&["desk-hook", "claude-code"], &payload, home.path());
    assert_eq!((code, out.len(), err.len()), (0, 0, 0));
    let files = spool_files(home.path());
    assert_eq!(files.len(), 1);
    let event = event(read_record(&files[0]));
    assert_eq!(event.prompt, None);
    let text = String::from_utf8(fs::read(&files[0]).unwrap()).unwrap();
    assert!(
        !text.contains("\"prompt\"") && !text.contains("fix the cart"),
        "{text}"
    );
}

#[test]
fn post_tool_use_failure_bash_reaches_spool() {
    let home = tempfile::tempdir().unwrap();
    let payload = br#"{"hook_event_name":"PostToolUseFailure","session_id":"s","tool_name":"Bash","tool_use_id":"t1","tool_input":{"command":"npm test"},"error":"Exit code 1\nError: Cannot find module 'express'\nSECRET_SECOND_LINE","is_interrupt":false}"#;
    let (code, out, err) = run(&["desk-hook", "claude-code"], payload, home.path());
    assert_eq!((code, out.len(), err.len()), (0, 0, 0));
    let files = spool_files(home.path());
    assert_eq!(files.len(), 1);
    let text = String::from_utf8(fs::read(&files[0]).unwrap()).unwrap();
    assert!(text.contains("\"exit_code\":1"), "{text}");
    assert!(!text.contains("SECRET_SECOND_LINE"), "{text}");
    let ev = event(read_record(&files[0]));
    assert_eq!(ev.exit_code, Some(1));
    assert_eq!(
        ev.error_head.as_deref(),
        Some("Error: Cannot find module 'express'")
    );
}
