//! Integration and contract tests for protocol v11 (`KnowledgeWorker`, `ConfigPackWorker`,
//! wire size guards, stdin-only secret writes, `InboxWorker` invalidation, and `syntax_pack` reload).

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use rocky_proto::config::{ConfigPatch, PackAction};
use rocky_proto::knowledge::{
    KNOWLEDGE_WIRE_CAP, KnowledgeAction, KnowledgeCitation, KnowledgeDetail, KnowledgeItem,
    KnowledgeKind, KnowledgeStatusFilter,
};
use rocky_proto::paths::{cli_record_path, inbox_state_path, pipe_name};
use rocky_proto::pipe::{ClientMsg, LINE_CAP, PROTOCOL_VERSION, ServerMsg, encode};
use rockyd::config_pack::{ConfigPackRouter, NodeConfigPackCli};
use rockyd::knowledge::{cap_knowledge_detail_msg, cap_knowledge_list_msg};
use serde_json::{Value, json};
use tempfile::TempDir;

const GUARD: Duration = Duration::from_secs(10);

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

fn built_cli_entry() -> PathBuf {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .join("dist")
        .join("index.js");
    assert!(
        path.is_file(),
        "dist/index.js must be built before running rockyd protocol_v11 integration tests: {}",
        path.display()
    );
    path
}

fn write_json(path: &Path, value: &Value) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, value.to_string()).unwrap();
}

#[test]
fn knowledge_wire_guard_caps_list_and_detail_below_56kib() {
    let mut big_items = Vec::new();
    for i in 0..50 {
        big_items.push(KnowledgeItem {
            id: format!("rule-{i}"),
            kind: KnowledgeKind::Rules,
            repo_key: "c:/work/repo".into(),
            repo_name: "repo".into(),
            title: format!("Rule {i}"),
            excerpt: "x".repeat(2_000),
            status: "active".into(),
            tier: Some("T1".into()),
            files: vec!["src/a.ts".into()],
            created_ms: 1_700_000_000_000 + i as u64,
            updated_ms: None,
        });
    }

    let list_msg = cap_knowledge_list_msg(
        1,
        KnowledgeKind::Rules,
        big_items,
        50,
        Some("50".into()),
        10,
        3,
    );
    let list_wire = encode(&list_msg);
    assert!(
        list_wire.len() <= KNOWLEDGE_WIRE_CAP,
        "list wire {} exceeded 56 KiB",
        list_wire.len()
    );
    assert!(list_wire.len() < LINE_CAP);
    let ServerMsg::KnowledgeList {
        items, next_cursor, ..
    } = list_msg
    else {
        panic!("expected KnowledgeList");
    };
    assert!(items.len() < 50);
    assert_eq!(next_cursor, Some((10 + items.len()).to_string()));

    let detail = KnowledgeDetail {
        id: "rule-huge".into(),
        kind: KnowledgeKind::Rules,
        repo_key: "c:/work/repo".into(),
        repo_name: "repo".into(),
        title: "Huge rule".into(),
        body: "b".repeat(120 * 1024),
        status: "active".into(),
        tier: Some("T1".into()),
        anchor_status: Some("fresh".into()),
        files: vec!["src/a.ts".into()],
        symbols: vec!["sym".into()],
        citations: (0..10)
            .map(|i| KnowledgeCitation {
                file: format!("src/f{i}.ts"),
                line: Some(i + 1),
                quote: "q".repeat(1024),
            })
            .collect(),
        allowed_actions: vec![KnowledgeAction::Retire],
        created_ms: 1_700_000_000_000,
        updated_ms: None,
    };

    let detail_msg = cap_knowledge_detail_msg(2, detail);
    let detail_wire = encode(&detail_msg);
    assert!(
        detail_wire.len() <= KNOWLEDGE_WIRE_CAP,
        "detail wire {} exceeded 56 KiB",
        detail_wire.len()
    );
    assert!(detail_wire.len() < LINE_CAP);
    let ServerMsg::KnowledgeDetail { detail, .. } = detail_msg else {
        panic!("expected KnowledgeDetail");
    };
    assert!(detail.body.ends_with("… [truncated]"));
}

#[test]
fn config_patch_debug_redacts_and_stdin_write_never_leaks_secrets() {
    let tmp = TempDir::new().unwrap();
    let home = tmp.path().join("rocky-home");
    fs::create_dir_all(&home).unwrap();
    write_json(
        &cli_record_path(&home),
        &json!({
            "v": 1,
            "node": node_on_path(),
            "entry": built_cli_entry(),
            "version": "2.0.0"
        }),
    );

    let secret_byok = "sk-byok-secret-abc123";
    let secret_jev = "ts-jev-secret-def456";
    let secret_or = "sk-or-secret-ghi789";

    let patch = ConfigPatch {
        ai_enabled: Some(true),
        ai_model: Some("qwen3:0.6b".into()),
        ai_exposure: Some("sanitized".into()),
        decision_engine: Some("jev".into()),
        jev_provider: Some("openrouter".into()),
        watch_notify: Some(false),
        check_registry: Some(true),
        byok_provider: Some("openrouter".into()),
        byok_endpoint: Some("https://openrouter.ai/api/v1".into()),
        byok_model: Some("anthropic/claude-sonnet".into()),
        set_byok_key: Some(secret_byok.into()),
        set_jev_key: Some(secret_jev.into()),
        set_openrouter_key: Some(secret_or.into()),
        ..ConfigPatch::default()
    };

    let debug_str = format!("{patch:?}");
    assert!(!debug_str.contains(secret_byok));
    assert!(!debug_str.contains(secret_jev));
    assert!(!debug_str.contains(secret_or));
    assert_eq!(debug_str.matches("[REDACTED]").count(), 3);

    let router = ConfigPackRouter::with_cli(NodeConfigPackCli::new(home.clone()));
    let (ack, update) = router.config_set(42, &patch);
    assert!(
        matches!(
            ack,
            ServerMsg::Ack {
                id: 42,
                ok: true,
                ..
            }
        ),
        "{ack:?}"
    );
    let Some(rockyd::config_pack::ConfigPackUpdate::Config(cfg)) = update else {
        panic!("expected Config update");
    };
    let state_msg = ServerMsg::ConfigState {
        id: None,
        config: cfg,
    };
    let wire = encode(&state_msg);
    assert!(!wire.contains(secret_byok));
    assert!(!wire.contains(secret_jev));
    assert!(!wire.contains(secret_or));

    let fetched = router.config_get(43);
    let ServerMsg::ConfigState {
        id: Some(43),
        config,
    } = fetched
    else {
        panic!("expected ConfigState, got {fetched:?}");
    };
    assert!(config.ai_enabled);
    assert_eq!(config.ai_provider, "ollama");
    assert_eq!(config.decision_engine, "jev");
    assert_eq!(config.jev_provider.as_deref(), Some("openrouter"));
    assert!(!config.watch_notify);
    assert!(config.check_registry);
    assert!(config.has_byok_key);
    assert!(config.has_jev_key);
    assert!(config.has_openrouter_key);

    // Reject unsafe pack_id before spawning Node.
    let (bad_pack_ack, bad_pack_upd) = router.pack_act(44, "../evil", PackAction::Add);
    assert!(matches!(
        bad_pack_ack,
        ServerMsg::Ack {
            id: 44,
            ok: false,
            ..
        }
    ));
    assert!(bad_pack_upd.is_none());
}

#[test]
fn daemon_v11_knowledge_config_and_pack_end_to_end() {
    let tmp = TempDir::new().unwrap();
    let user = tmp.path().join("user");
    let home = tmp.path().join("rocky-home");
    let repo = tmp.path().join("repo");
    fs::create_dir_all(&user).unwrap();
    fs::create_dir_all(&home).unwrap();
    fs::create_dir_all(repo.join(".git")).unwrap();
    fs::create_dir_all(repo.join(".rocky")).unwrap();
    fs::create_dir_all(repo.join("src")).unwrap();

    fs::write(
        repo.join("src").join("cache.ts"),
        "export const CACHE_MAX = 64;\n",
    )
    .unwrap();
    fs::write(
        repo.join(".rocky").join("invariants.md"),
        "Id: inv-cache-cap\nInvariant: Cache stays capped at 64.\nGuarded by: src/cache.ts\nWitness: CACHE_MAX\n",
    )
    .unwrap();

    let now = now_ms();
    let repo_str = repo.to_string_lossy().into_owned();
    let memory_lines = [
        json!({
            "kind": "rationale",
            "id": "rat-prop-v11",
            "ts": now - 10_000,
            "v": 1,
            "cwd": repo_str,
            "agent": "claude-code",
            "rationale_fidelity": "summary",
            "source": "propose",
            "excerpt": "Keep cache entries bounded by CACHE_MAX.",
            "files": ["src/cache.ts"]
        }),
        json!({
            "kind": "rationale",
            "id": "rat-human-v11",
            "ts": now - 20_000,
            "v": 1,
            "cwd": repo_str,
            "agent": "human",
            "rationale_fidelity": "raw",
            "source": "human",
            "excerpt": "Flush cache on shutdown.",
            "files": ["src/cache.ts"]
        }),
        json!({
            "kind": "failure",
            "id": "fail-v11",
            "ts": now - 40_000,
            "cwd": repo_str,
            "cmd": "npm test",
            "exitCode": 1,
            "fingerprint": "aaaa1111bbbb2222",
            "signature": ["Error: cache overflow"],
            "excerpt": "Error: cache overflow",
            "resolvedBy": "fix-v11"
        }),
        json!({
            "kind": "fix",
            "id": "fix-v11",
            "ts": now - 35_000,
            "cwd": repo_str,
            "cmd": "npm test",
            "failureIds": ["fail-v11"]
        }),
    ];
    fs::write(
        home.join("memory.jsonl"),
        memory_lines
            .iter()
            .map(|v| v.to_string())
            .collect::<Vec<_>>()
            .join("\n")
            + "\n",
    )
    .unwrap();

    let canonical_repo = rocky_proto::paths::canonical_path(&repo_str, cfg!(windows));
    write_json(
        &home.join("listening").join("repo-consents.json"),
        &json!({ canonical_repo.clone(): true }),
    );
    write_json(
        &cli_record_path(&home),
        &json!({
            "v": 1,
            "node": node_on_path(),
            "entry": built_cli_entry(),
            "version": "2.0.0"
        }),
    );

    let _daemon = KillOnDrop(
        Command::new(env!("CARGO_BIN_EXE_rockyd"))
            .env("ROCKY_HOME", &home)
            .env("HOME", &user)
            .env("USERPROFILE", &user)
            .env("ROCKY_AGENT_SESSION", "claude-code:parent-test")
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
    let snap = client.recv();
    assert!(matches!(
        snap,
        ServerMsg::Snapshot {
            knowledge_revision: 0,
            ..
        }
    ));

    // 1. KnowledgeQuery across all 4 kinds + pagination
    client.send(&ClientMsg::KnowledgeQuery {
        id: 1,
        repo_key: Some(canonical_repo.clone()),
        kind: KnowledgeKind::Rules,
        status: KnowledgeStatusFilter::All,
        search: None,
        cursor: None,
        limit: 1,
    });
    let ServerMsg::KnowledgeList {
        items,
        total_estimate,
        next_cursor,
        ..
    } = read_until(&mut client, "rules page 1", |m| {
        matches!(m, ServerMsg::KnowledgeList { id: 1, .. })
    })
    else {
        unreachable!();
    };
    assert_eq!(items.len(), 1);
    assert_eq!(total_estimate, 2);
    assert_eq!(next_cursor.as_deref(), Some("1"));
    assert_eq!(items[0].id, "rat-prop-v11");

    for (req_id, kind) in [
        (2, KnowledgeKind::Invariants),
        (3, KnowledgeKind::Attempts),
        (4, KnowledgeKind::Memory),
    ] {
        client.send(&ClientMsg::KnowledgeQuery {
            id: req_id,
            repo_key: Some(canonical_repo.clone()),
            kind,
            status: KnowledgeStatusFilter::All,
            search: None,
            cursor: None,
            limit: 10,
        });
        let ServerMsg::KnowledgeList {
            kind: resp_kind,
            items,
            ..
        } = read_until(
            &mut client,
            "knowledge kind query",
            |m| matches!(m, ServerMsg::KnowledgeList { id, .. } if *id == req_id),
        )
        else {
            unreachable!();
        };
        assert_eq!(resp_kind, kind);
        assert!(!items.is_empty(), "expected non-empty items for {kind:?}");
    }

    // 2. KnowledgeDetail
    client.send(&ClientMsg::KnowledgeDetail {
        id: 5,
        kind: KnowledgeKind::Rules,
        item_id: "rat-prop-v11".into(),
        repo_key: Some(canonical_repo.clone()),
    });
    let ServerMsg::KnowledgeDetail { detail, .. } = read_until(&mut client, "detail", |m| {
        matches!(m, ServerMsg::KnowledgeDetail { id: 5, .. })
    }) else {
        unreachable!();
    };
    assert_eq!(detail.id, "rat-prop-v11");
    assert!(detail.allowed_actions.contains(&KnowledgeAction::Accept));

    // 3. Ensure Inbox sees rat-prop-v11 before KnowledgeAct (seed card or query repo).
    // Seed a lightweight card so InboxWorker tracks this repo in unfiltered summaries.
    let card_line = json!({
        "v": rocky_proto::cards::CARD_VERSION,
        "card_id": "card-v11",
        "rev": 1,
        "repo_id": "repo-v11",
        "root": repo_str,
        "main_root": repo_str,
        "branch": "main",
        "session_id": "sess-v11",
        "agent_id": "",
        "agent_type": "claude",
        "started_ms": now - 5_000,
        "ended_ms": now - 4_000,
        "status": "done",
        "prompt": "Update cache",
        "prompt_truncated": false,
        "importance": "low",
        "blocks": [],
        "more_count": 0,
        "flow": [],
        "flow_more": 0,
        "outside_count": 0,
        "reads": [],
        "reads_more": 0,
        "coverage": { "state": "full", "reasons": [] }
    });
    fs::create_dir_all(rocky_proto::paths::cards_dir(&home)).unwrap();
    fs::write(
        rocky_proto::paths::cards_dir(&home).join("2026-12-08.jsonl"),
        format!("{card_line}\n"),
    )
    .unwrap();

    client.send(&ClientMsg::InboxQuery {
        id: 6,
        repo_key: None,
        include_snoozed: false,
    });
    let ServerMsg::InboxSnapshot { rule_triage, .. } =
        read_until(&mut client, "inbox before", |m| {
            matches!(m, ServerMsg::InboxSnapshot { id: 6, .. })
        })
    else {
        unreachable!();
    };
    assert!(
        rule_triage
            .items
            .iter()
            .any(|r| r.rule_id == "rat-prop-v11")
    );

    // 4. KnowledgeAct(Accept) -> KnowledgeUpdated + InboxWorker invalidation
    client.send(&ClientMsg::KnowledgeAct {
        id: 7,
        item_id: "rat-prop-v11".into(),
        action: KnowledgeAction::Accept,
        reason: None,
        repo_key: Some(canonical_repo.clone()),
    });
    let mut saw_ack = false;
    let mut saw_knowledge_updated = false;
    let mut saw_inbox_updated = false;
    let deadline = Instant::now() + GUARD;
    while !(saw_ack && saw_knowledge_updated && saw_inbox_updated) {
        assert!(
            Instant::now() < deadline,
            "timed out waiting for KnowledgeAct side-effects: ack={saw_ack} ku={saw_knowledge_updated} iu={saw_inbox_updated}"
        );
        match client.recv() {
            ServerMsg::Ack {
                id: 7, ok: true, ..
            } => saw_ack = true,
            ServerMsg::KnowledgeUpdated { revision: 1 } => saw_knowledge_updated = true,
            ServerMsg::InboxUpdated { summary } if summary.triage_count == 0 => {
                saw_inbox_updated = true
            }
            _ => {}
        }
    }

    // 5. KnowledgeAct(NotUseful) -> writes inbox-state.jsonl and bumps revision
    client.send(&ClientMsg::KnowledgeAct {
        id: 8,
        item_id: "rat-human-v11".into(),
        action: KnowledgeAction::NotUseful,
        reason: Some("Already documented.".into()),
        repo_key: Some(canonical_repo.clone()),
    });
    let ack8 = read_until(&mut client, "not_useful ack", |m| {
        matches!(m, ServerMsg::Ack { id: 8, .. })
    });
    assert!(matches!(ack8, ServerMsg::Ack { ok: true, .. }));
    assert!(inbox_state_path(&home).is_file());

    // 6. ConfigGet & ConfigSet (stdin-only, zero raw secrets in ConfigState)
    client.send(&ClientMsg::ConfigGet { id: 9 });
    let ServerMsg::ConfigState {
        id: Some(9),
        config: initial_cfg,
    } = read_until(&mut client, "config get", |m| {
        matches!(m, ServerMsg::ConfigState { id: Some(9), .. })
    })
    else {
        unreachable!();
    };
    assert!(!initial_cfg.has_byok_key);

    let secret = "sk-e2e-never-in-wire-999";
    client.send(&ClientMsg::ConfigSet {
        id: 10,
        patch: ConfigPatch {
            watch_notify: Some(false),
            byok_provider: Some("openai".into()),
            set_byok_key: Some(secret.into()),
            ..ConfigPatch::default()
        },
    });
    let mut saw_cfg_ack = false;
    let mut saw_cfg_broadcast = false;
    let deadline = Instant::now() + GUARD;
    while !(saw_cfg_ack && saw_cfg_broadcast) {
        assert!(Instant::now() < deadline, "timed out waiting for ConfigSet");
        match client.recv() {
            ServerMsg::Ack {
                id: 10, ok: true, ..
            } => saw_cfg_ack = true,
            ServerMsg::ConfigState { id: None, config } => {
                assert!(config.has_byok_key);
                assert!(!config.watch_notify);
                let encoded = encode(&ServerMsg::ConfigState { id: None, config });
                assert!(!encoded.contains(secret));
                saw_cfg_broadcast = true;
            }
            _ => {}
        }
    }

    // 7. PackList & PackAct(Add/Remove) -> reloads syntax_pack.rs + broadcasts SyntaxGlossary & PackList
    client.send(&ClientMsg::PackList { id: 11 });
    let ServerMsg::PackList {
        id: Some(11),
        packs,
    } = read_until(&mut client, "pack list", |m| {
        matches!(m, ServerMsg::PackList { id: Some(11), .. })
    })
    else {
        unreachable!();
    };
    assert!(packs.iter().any(|p| p.id == "rust" && !p.installed));

    client.send(&ClientMsg::PackAct {
        id: 12,
        pack_id: "rust".into(),
        action: PackAction::Add,
    });
    let mut saw_pack_ack = false;
    let mut saw_glossary = false;
    let mut saw_pack_list = false;
    let deadline = Instant::now() + GUARD;
    while !(saw_pack_ack && saw_glossary && saw_pack_list) {
        assert!(
            Instant::now() < deadline,
            "timed out waiting for PackAct Add"
        );
        match client.recv() {
            ServerMsg::Ack {
                id: 12, ok: true, ..
            } => saw_pack_ack = true,
            ServerMsg::SyntaxGlossary { glossary } => {
                if glossary.packs.iter().any(|p| p.id == "rust") && !glossary.entries.is_empty() {
                    saw_glossary = true;
                }
            }
            ServerMsg::PackList { id: None, packs } => {
                if packs.iter().any(|p| p.id == "rust" && p.installed) {
                    saw_pack_list = true;
                }
            }
            _ => {}
        }
    }

    client.send(&ClientMsg::PackAct {
        id: 13,
        pack_id: "rust".into(),
        action: PackAction::Remove,
    });
    let mut saw_rm_ack = false;
    let mut saw_rm_glossary = false;
    let mut saw_rm_list = false;
    let deadline = Instant::now() + GUARD;
    while !(saw_rm_ack && saw_rm_glossary && saw_rm_list) {
        assert!(
            Instant::now() < deadline,
            "timed out waiting for PackAct Remove"
        );
        match client.recv() {
            ServerMsg::Ack {
                id: 13, ok: true, ..
            } => saw_rm_ack = true,
            ServerMsg::SyntaxGlossary { glossary } if glossary.packs.is_empty() => {
                saw_rm_glossary = true;
            }
            ServerMsg::PackList { id: None, packs }
                if packs.iter().any(|p| p.id == "rust" && !p.installed) =>
            {
                saw_rm_list = true;
            }
            _ => {}
        }
    }

    assert_eq!(PROTOCOL_VERSION, 11);
    let _ = pipe_name(&home);
}

fn read_until(
    client: &mut transport::Client,
    label: &str,
    pred: impl Fn(&ServerMsg) -> bool,
) -> ServerMsg {
    let deadline = Instant::now() + GUARD;
    while Instant::now() < deadline {
        let msg = client.recv();
        if pred(&msg) {
            return msg;
        }
    }
    panic!("timed out waiting for {label}");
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
