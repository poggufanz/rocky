//! End-to-end integration tests for the `rockyd` v10 Inbox attention router.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use rocky_proto::cards::{
    Block, BlockSymbol, BlockVia, CARD_VERSION, Card, CardStatus, Coverage, CoverageState,
    Importance, Label, SymbolKind,
};
use rocky_proto::inbox::{
    INBOX_RISKY_CAP, INBOX_TRIAGE_CAP, InboxAction, InboxLane, RiskySeverity, RuleTriageKind,
};
use rocky_proto::paths::{cards_dir, inbox_state_path};
use rocky_proto::pipe::{ClientMsg, ServerMsg};
use serde_json::{Value, json};
use tempfile::TempDir;

const GUARD: Duration = Duration::from_secs(30);

struct KillOnDrop(Child);

impl Drop for KillOnDrop {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn node_on_path() -> PathBuf {
    let names: &[&str] = if cfg!(windows) {
        &["node.exe", "node"]
    } else {
        &["node"]
    };
    let path = std::env::var_os("PATH").unwrap_or_default();
    std::env::split_paths(&path)
        .flat_map(|dir| names.iter().map(move |name| dir.join(name)))
        .find(|candidate| candidate.is_file())
        .expect("node must be on PATH")
}

fn fixture_entry() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join("inbox-cli.cjs")
}

fn write_json(path: &Path, value: &Value) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, value.to_string()).unwrap();
}

fn make_risky_card(card_id: &str, repo: &Path, ended_ms: u64, label: Label) -> Card {
    let root = repo.to_string_lossy().into_owned();
    Card {
        v: CARD_VERSION,
        card_id: card_id.to_string(),
        rev: 1,
        repo_id: "repo01".to_string(),
        root: root.clone(),
        main_root: Some(root),
        branch: Some("main".to_string()),
        session_id: "sess-1".to_string(),
        agent_id: String::new(),
        agent_type: "claude".to_string(),
        parent_card_id: None,
        started_ms: ended_ms.saturating_sub(1_000),
        ended_ms: Some(ended_ms),
        status: CardStatus::Done,
        prompt: format!("Change for {card_id}"),
        prompt_truncated: false,
        importance: Importance::High,
        blocks: vec![Block {
            seq: 1,
            path: "src/auth.rs".to_string(),
            symbol: Some(BlockSymbol {
                kind: SymbolKind::Function,
                name: "verify".to_string(),
                container: None,
                exported: true,
                nth: 0,
            }),
            labels: vec![label],
            importance: Importance::High,
            via: BlockVia::Edit,
            tool_use_ids: Vec::new(),
            bash: None,
            before: None,
            after: None,
            recorded: true,
            line: Some(12),
            added: Some(0),
            removed: Some(4),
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

fn read_until(
    client: &mut transport::Client,
    what: &str,
    want: impl Fn(&ServerMsg) -> bool,
) -> ServerMsg {
    let start = Instant::now();
    loop {
        let msg = client.recv();
        if want(&msg) {
            return msg;
        }
        assert!(
            start.elapsed() < GUARD,
            "{what} never arrived (last: {msg:?})"
        );
    }
}

#[test]
fn inbox_query_actions_and_agent_env_stripping_end_to_end() {
    let dir = TempDir::new().unwrap();
    let root = fs::canonicalize(dir.path()).unwrap();
    // Strip Windows verbatim prefix so Node.js and canonical_path see standard paths.
    let root_str = root.to_string_lossy();
    let clean_root = PathBuf::from(root_str.strip_prefix(r"\\?\").unwrap_or(&root_str));

    let home = clean_root.join("rocky-home");
    let user = clean_root.join("user-home");
    let repo = clean_root.join("repo");
    fs::create_dir_all(&home).unwrap();
    fs::create_dir_all(&user).unwrap();
    fs::create_dir_all(&repo).unwrap();

    // Seed CLI record pointing to our self-contained inbox fixture.
    write_json(
        &home.join("bin").join("cli.json"),
        &json!({
            "v": 1,
            "node": node_on_path().to_string_lossy(),
            "entry": fixture_entry().to_string_lossy(),
            "version": "2.0.0"
        }),
    );

    let now = now_ms();
    // Seed 4 risky cards so Lane 1 caps at 3 with overflow_count == 1.
    let cards = [
        make_risky_card("c-err", &repo, now - 4_000, Label::ErrorHandlingRemoved {}),
        make_risky_card(
            "c-test",
            &repo,
            now - 3_000,
            Label::TestSkipped {
                name: "checks_auth".into(),
            },
        ),
        make_risky_card("c-sym", &repo, now - 2_000, Label::SymbolRemoved {}),
        make_risky_card(
            "c-dep",
            &repo,
            now - 1_000,
            Label::DepAdded {
                name: "anyhow".into(),
                version: "1.0".into(),
            },
        ),
    ];
    let cards_path = cards_dir(&home).join("repo01.jsonl");
    fs::create_dir_all(cards_path.parent().unwrap()).unwrap();
    let mut lines = String::new();
    for card in &cards {
        lines.push_str(&serde_json::to_string(card).unwrap());
        lines.push('\n');
    }
    fs::write(&cards_path, lines).unwrap();

    // Seed Lane 2 proposals + stale rules for the fake CLI.
    write_json(
        &home.join("fake-inbox-cli-state.json"),
        &json!({
            "pending": [
                {
                    "id": "rat-cand",
                    "tier": "candidate",
                    "anchorStatus": "fresh",
                    "files": ["src/auth.rs"],
                    "excerpt": "Candidate rule.",
                    "ts": now - 1_000
                },
                {
                    "id": "rat-test",
                    "tier": "test-anchored",
                    "anchorStatus": "fresh",
                    "files": ["src/auth.rs", "src/auth.test.rs"],
                    "excerpt": "Test-anchored rule.",
                    "ts": now - 5_000
                }
            ],
            "stale": [
                {
                    "id": "rat-stale",
                    "tier": "candidate",
                    "anchorStatus": "stale",
                    "files": ["src/old.rs"],
                    "excerpt": "Stale rule.",
                    "ts": now - 3_000
                }
            ]
        }),
    );

    // Spawn rockyd with agent session env vars deliberately set to verify stripping!
    let _daemon = KillOnDrop(
        Command::new(env!("CARGO_BIN_EXE_rockyd"))
            .env("ROCKY_HOME", &home)
            .env("HOME", &user)
            .env("USERPROFILE", &user)
            .env("ROCKY_AGENT_SESSION", "claude-code:injected-parent")
            .env(
                "ROCKY_WRAPPED_AGENT",
                "claude-code:injected-parent:claude-code",
            )
            .env_remove("CLAUDE_CONFIG_DIR")
            .env_remove("XDG_RUNTIME_DIR")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn rockyd"),
    );

    let mut client = transport::connect(&home);
    client.send(&ClientMsg::Hello {
        client: "desk".into(),
        version: "0.1.0".into(),
    });
    assert!(matches!(client.recv(), ServerMsg::Hello { .. }));
    client.send(&ClientMsg::Subscribe);
    assert!(matches!(client.recv(), ServerMsg::Snapshot { .. }));

    // 1. InboxQuery returns both capped lanes.
    client.send(&ClientMsg::InboxQuery {
        id: 10,
        repo_key: None,
        include_snoozed: false,
    });
    let ServerMsg::InboxSnapshot {
        id,
        risky_changes,
        rule_triage,
        ..
    } = read_until(&mut client, "InboxSnapshot", |m| {
        matches!(m, ServerMsg::InboxSnapshot { id: 10, .. })
    })
    else {
        unreachable!();
    };
    assert_eq!(id, 10);
    assert_eq!(risky_changes.cap, INBOX_RISKY_CAP);
    assert_eq!(risky_changes.items.len(), 3);
    assert_eq!(risky_changes.overflow_count, 1);
    assert_eq!(risky_changes.items[0].severity, RiskySeverity::High);

    assert_eq!(rule_triage.cap, INBOX_TRIAGE_CAP);
    assert!(rule_triage.batchable);
    assert_eq!(rule_triage.items.len(), 2);
    assert_eq!(rule_triage.overflow_count, 1);
    assert_eq!(rule_triage.items[0].rule_id, "rat-test");
    assert_eq!(rule_triage.items[0].kind, RuleTriageKind::Proposal);
    assert_eq!(rule_triage.items[1].rule_id, "rat-stale");
    assert_eq!(rule_triage.items[1].kind, RuleTriageKind::Stale);

    // 2. Snooze a risky change item -> persisted in inbox-state.jsonl and InboxUpdated broadcast.
    client.send(&ClientMsg::InboxAct {
        id: 11,
        item_id: "risky:c-sym".into(),
        lane: InboxLane::RiskyChange,
        action: InboxAction::Snooze,
        snooze_ms: Some(14_400_000),
        reason: None,
        repo_key: None,
    });
    let ack = read_until(&mut client, "snooze ack", |m| {
        matches!(m, ServerMsg::Ack { id: 11, .. })
    });
    assert!(matches!(ack, ServerMsg::Ack { ok: true, .. }));
    assert!(inbox_state_path(&home).is_file());
    assert!(!home.join("memory.jsonl").exists());

    // 3. Promote a Lane 2 rule -> succeeds even though daemon inherited ROCKY_AGENT_SESSION!
    client.send(&ClientMsg::InboxAct {
        id: 12,
        item_id: "triage:rat-test".into(),
        lane: InboxLane::RuleTriage,
        action: InboxAction::Promote,
        snooze_ms: None,
        reason: None,
        repo_key: None,
    });
    let ack_promote = read_until(&mut client, "promote ack", |m| {
        matches!(m, ServerMsg::Ack { id: 12, .. })
    });
    assert!(
        matches!(ack_promote, ServerMsg::Ack { ok: true, .. }),
        "{ack_promote:?}"
    );

    // 4. Batch retire the remaining 2 rules.
    client.send(&ClientMsg::InboxBatchAct {
        id: 13,
        item_ids: vec!["triage:rat-stale".into(), "triage:rat-cand".into()],
        action: InboxAction::Retire,
        reason: Some("Cleaned up.".into()),
        repo_key: None,
    });
    let ack_batch = read_until(&mut client, "batch retire ack", |m| {
        matches!(m, ServerMsg::Ack { id: 13, .. })
    });
    assert!(
        matches!(ack_batch, ServerMsg::Ack { ok: true, .. }),
        "{ack_batch:?}"
    );

    // Confirm InboxUpdated reflects 0 remaining triage items and 3 remaining risky items.
    let updated = read_until(&mut client, "InboxUpdated", |m| {
        matches!(
            m,
            ServerMsg::InboxUpdated { summary }
                if summary.risky_count == 3 && summary.triage_count == 0
        )
    });
    assert!(matches!(updated, ServerMsg::InboxUpdated { .. }));

    // Confirm every Node CLI spawn had agent session env vars stripped!
    let log_text = fs::read_to_string(home.join("fake-inbox-cli.log")).unwrap();
    let entries: Vec<Value> = log_text
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert!(!entries.is_empty());
    for entry in &entries {
        assert_eq!(entry["hasAgentSession"], json!(false), "{entry}");
        assert_eq!(entry["hasWrappedAgent"], json!(false), "{entry}");
    }
}

#[cfg(windows)]
mod transport {
    use std::io::{Read, Write};
    use std::path::Path;
    use std::sync::mpsc::{self, Receiver};
    use std::thread;
    use std::time::{Duration, Instant};

    use interprocess::os::windows::named_pipe::pipe_mode::Bytes;
    use interprocess::os::windows::named_pipe::{DuplexPipeStream, SendPipeStream};
    use rocky_proto::paths::pipe_name;
    use rocky_proto::pipe::{ClientMsg, ServerMsg, decode, encode};

    use super::GUARD;

    pub struct Client {
        writer: SendPipeStream<Bytes>,
        chunks: Receiver<Option<Vec<u8>>>,
        buf: Vec<u8>,
    }

    pub fn connect(home: &Path) -> Client {
        let name = pipe_name(home);
        let start = Instant::now();
        let stream = loop {
            match DuplexPipeStream::<Bytes>::connect_by_path(name.as_str()) {
                Ok(stream) => break stream,
                Err(error) => {
                    assert!(start.elapsed() < GUARD, "connect timed out: {error}");
                    thread::sleep(Duration::from_millis(10));
                }
            }
        };
        let (mut reader, writer) = stream.split();
        let (tx, rx) = mpsc::channel();
        thread::spawn(move || {
            let mut raw = [0_u8; 4096];
            loop {
                match reader.read(&mut raw) {
                    Ok(0) | Err(_) => {
                        let _ = tx.send(None);
                        break;
                    }
                    Ok(n) => {
                        if tx.send(Some(raw[..n].to_vec())).is_err() {
                            break;
                        }
                    }
                }
            }
        });
        Client {
            writer,
            chunks: rx,
            buf: Vec::new(),
        }
    }

    impl Client {
        pub fn send(&mut self, msg: &ClientMsg) {
            self.writer
                .write_all(encode(msg).as_bytes())
                .expect("write to daemon");
            self.writer.flush().expect("flush to daemon");
        }

        pub fn recv(&mut self) -> ServerMsg {
            let deadline = Instant::now() + GUARD;
            loop {
                if let Some(i) = self.buf.iter().position(|&b| b == b'\n') {
                    let line: Vec<u8> = self.buf.drain(..=i).collect();
                    let text = String::from_utf8(line).expect("daemon sent UTF-8");
                    return decode(&text).expect("daemon sent valid message");
                }
                let left = deadline.saturating_duration_since(Instant::now());
                assert!(!left.is_zero(), "read timed out");
                match self.chunks.recv_timeout(left) {
                    Ok(Some(chunk)) => self.buf.extend_from_slice(&chunk),
                    Ok(None) | Err(mpsc::RecvTimeoutError::Disconnected) => {
                        panic!("the daemon closed the pipe")
                    }
                    Err(mpsc::RecvTimeoutError::Timeout) => panic!("read timed out"),
                }
            }
        }
    }
}

#[cfg(unix)]
mod transport {
    use std::io::{BufRead, BufReader, Write};
    use std::os::unix::net::UnixStream;
    use std::path::Path;
    use std::thread;
    use std::time::{Duration, Instant};

    use rocky_proto::paths::socket_path_from;
    use rocky_proto::pipe::{ClientMsg, ServerMsg, decode, encode};

    use super::GUARD;

    pub struct Client {
        writer: UnixStream,
        reader: BufReader<UnixStream>,
    }

    pub fn connect(home: &Path) -> Client {
        let path = socket_path_from(home, None);
        let start = Instant::now();
        let stream = loop {
            match UnixStream::connect(&path) {
                Ok(stream) => break stream,
                Err(error) => {
                    assert!(start.elapsed() < GUARD, "connect timed out: {error}");
                    thread::sleep(Duration::from_millis(10));
                }
            }
        };
        stream.set_read_timeout(Some(GUARD)).unwrap();
        let reader = BufReader::new(stream.try_clone().unwrap());
        Client {
            writer: stream,
            reader,
        }
    }

    impl Client {
        pub fn send(&mut self, msg: &ClientMsg) {
            self.writer
                .write_all(encode(msg).as_bytes())
                .expect("write to daemon");
            self.writer.flush().expect("flush to daemon");
        }

        pub fn recv(&mut self) -> ServerMsg {
            let mut line = String::new();
            let read = self.reader.read_line(&mut line).expect("read from daemon");
            assert!(read > 0, "the daemon closed the socket");
            decode(&line).expect("daemon sent valid message")
        }
    }
}
