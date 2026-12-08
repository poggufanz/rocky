//! Background worker and Node CLI bridge for Desk Config and interactive Syntax Packs.
//!
//! Secret mutations (`ConfigSet`) pass JSON strictly over stdin and never appear
//! in argv or logs. `PackAct` updates trigger a `syntax_pack.rs` reload and
//! broadcast both `ServerMsg::SyntaxGlossary` and `ServerMsg::PackList`.

use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, Sender, SyncSender};
use std::thread;
use std::time::Duration;

use rocky_proto::config::{ConfigPatch, PackAction, PackSummary, PublicDeskConfig};
use rocky_proto::pipe::ServerMsg;
use serde::Deserialize;

use crate::cli_bridge::{
    CliRunError, last_non_empty_line, run_node_cli_with_stdin, summarize_cli_stderr,
};
use crate::guard::records::read_cli;

pub const CONFIG_QUERY_TIMEOUT: Duration = Duration::from_millis(3_000);
pub const CONFIG_ACTION_TIMEOUT: Duration = Duration::from_millis(10_000);

/// Validates `pack_id` against `[a-z0-9._-]+`, rejecting empty, oversized,
/// path-traversal (`..`), or flag-shaped (`-`) identifiers.
pub fn is_safe_pack_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && !id.starts_with('-')
        && !id.contains("..")
        && id.bytes().all(|b| {
            b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'.' | b'_' | b'-')
        })
}

#[derive(Debug, Deserialize)]
struct PackListJson {
    packs: Vec<PackSummary>,
}

pub trait ConfigPackCli: Send + Sync {
    fn config_get(&self) -> Result<PublicDeskConfig, CliRunError>;
    fn config_set(&self, patch: &ConfigPatch) -> Result<PublicDeskConfig, CliRunError>;
    fn pack_list(&self) -> Result<Vec<PackSummary>, CliRunError>;
    fn pack_act(&self, pack_id: &str, action: PackAction) -> Result<Vec<PackSummary>, CliRunError>;
}

#[derive(Debug, Clone)]
pub struct NodeConfigPackCli {
    rocky_home: PathBuf,
    query_timeout: Duration,
    action_timeout: Duration,
}

impl NodeConfigPackCli {
    pub fn new(rocky_home: PathBuf) -> Self {
        Self {
            rocky_home,
            query_timeout: CONFIG_QUERY_TIMEOUT,
            action_timeout: CONFIG_ACTION_TIMEOUT,
        }
    }

    pub fn with_timeouts(
        rocky_home: PathBuf,
        query_timeout: Duration,
        action_timeout: Duration,
    ) -> Self {
        Self {
            rocky_home,
            query_timeout,
            action_timeout,
        }
    }
}

impl ConfigPackCli for NodeConfigPackCli {
    fn config_get(&self) -> Result<PublicDeskConfig, CliRunError> {
        let cli = read_cli(&self.rocky_home).ok_or(CliRunError::NoCli)?;
        let args = vec![
            "config".to_string(),
            "get".to_string(),
            "--json".to_string(),
        ];
        let out = run_node_cli_with_stdin(
            &cli,
            &self.rocky_home,
            &self.rocky_home,
            &args,
            None,
            self.query_timeout,
        )?;
        if out.code != Some(0) {
            return Err(CliRunError::Exit(
                out.code,
                summarize_cli_stderr(&out.stderr),
            ));
        }
        let line = last_non_empty_line(&out.stdout)?;
        serde_json::from_str::<PublicDeskConfig>(line)
            .map_err(|err| CliRunError::BadOutput(err.to_string()))
    }

    fn config_set(&self, patch: &ConfigPatch) -> Result<PublicDeskConfig, CliRunError> {
        let cli = read_cli(&self.rocky_home).ok_or(CliRunError::NoCli)?;
        let payload = serde_json::to_vec(patch)
            .map_err(|_| CliRunError::BadOutput("Could not serialize config patch.".to_string()))?;
        let args = vec![
            "config".to_string(),
            "set".to_string(),
            "--stdin".to_string(),
            "--json".to_string(),
        ];
        let out = run_node_cli_with_stdin(
            &cli,
            &self.rocky_home,
            &self.rocky_home,
            &args,
            Some(&payload),
            self.action_timeout,
        )?;
        if out.code != Some(0) {
            return Err(CliRunError::Exit(
                out.code,
                summarize_cli_stderr(&out.stderr),
            ));
        }
        let line = last_non_empty_line(&out.stdout)?;
        serde_json::from_str::<PublicDeskConfig>(line)
            .map_err(|err| CliRunError::BadOutput(err.to_string()))
    }

    fn pack_list(&self) -> Result<Vec<PackSummary>, CliRunError> {
        let cli = read_cli(&self.rocky_home).ok_or(CliRunError::NoCli)?;
        let args = vec!["pack".to_string(), "list".to_string(), "--json".to_string()];
        let out = run_node_cli_with_stdin(
            &cli,
            &self.rocky_home,
            &self.rocky_home,
            &args,
            None,
            self.query_timeout,
        )?;
        if out.code != Some(0) {
            return Err(CliRunError::Exit(
                out.code,
                summarize_cli_stderr(&out.stderr),
            ));
        }
        let line = last_non_empty_line(&out.stdout)?;
        let parsed = serde_json::from_str::<PackListJson>(line)
            .map_err(|err| CliRunError::BadOutput(err.to_string()))?;
        Ok(parsed.packs)
    }

    fn pack_act(&self, pack_id: &str, action: PackAction) -> Result<Vec<PackSummary>, CliRunError> {
        if !is_safe_pack_id(pack_id) {
            return Err(CliRunError::BadOutput(
                "Invalid pack identifier.".to_string(),
            ));
        }
        let cli = read_cli(&self.rocky_home).ok_or(CliRunError::NoCli)?;
        let verb = match action {
            PackAction::Add => "add",
            PackAction::Remove => "remove",
        };
        let args = vec![
            "pack".to_string(),
            verb.to_string(),
            pack_id.to_string(),
            "--json".to_string(),
        ];
        let out = run_node_cli_with_stdin(
            &cli,
            &self.rocky_home,
            &self.rocky_home,
            &args,
            None,
            self.action_timeout,
        )?;
        if out.code != Some(0) {
            return Err(CliRunError::Exit(
                out.code,
                summarize_cli_stderr(&out.stderr),
            ));
        }
        let line = last_non_empty_line(&out.stdout)?;
        let parsed = serde_json::from_str::<PackListJson>(line)
            .map_err(|err| CliRunError::BadOutput(err.to_string()))?;
        Ok(parsed.packs)
    }
}

fn ack_ok(id: u64) -> ServerMsg {
    ServerMsg::Ack {
        id,
        ok: true,
        error: None,
        cleanup_errors: 0,
        notes: Vec::new(),
    }
}

fn ack_err(id: u64, message: &str) -> ServerMsg {
    ServerMsg::Ack {
        id,
        ok: false,
        error: Some(message.to_string()),
        cleanup_errors: 0,
        notes: Vec::new(),
    }
}

#[derive(Debug, Clone)]
pub enum ConfigPackUpdate {
    Config(PublicDeskConfig),
    Packs(Vec<PackSummary>),
}

pub struct ConfigPackRouter<C: ConfigPackCli = NodeConfigPackCli> {
    cli: C,
}

impl ConfigPackRouter<NodeConfigPackCli> {
    pub fn new(rocky_home: PathBuf) -> Self {
        Self::with_cli(NodeConfigPackCli::new(rocky_home))
    }
}

impl<C: ConfigPackCli> ConfigPackRouter<C> {
    pub fn with_cli(cli: C) -> Self {
        Self { cli }
    }

    pub fn config_get(&self, id: u64) -> ServerMsg {
        match self.cli.config_get() {
            Ok(config) => ServerMsg::ConfigState {
                id: Some(id),
                config,
            },
            Err(err) => ack_err(id, &err.to_string()),
        }
    }

    pub fn config_set(
        &self,
        id: u64,
        patch: &ConfigPatch,
    ) -> (ServerMsg, Option<ConfigPackUpdate>) {
        match self.cli.config_set(patch) {
            Ok(config) => (ack_ok(id), Some(ConfigPackUpdate::Config(config))),
            Err(err) => (ack_err(id, &err.to_string()), None),
        }
    }

    pub fn pack_list(&self, id: u64) -> ServerMsg {
        match self.cli.pack_list() {
            Ok(packs) => ServerMsg::PackList {
                id: Some(id),
                packs,
            },
            Err(err) => ack_err(id, &err.to_string()),
        }
    }

    pub fn pack_act(
        &self,
        id: u64,
        pack_id: &str,
        action: PackAction,
    ) -> (ServerMsg, Option<ConfigPackUpdate>) {
        if !is_safe_pack_id(pack_id) {
            return (ack_err(id, "Invalid pack identifier."), None);
        }
        match self.cli.pack_act(pack_id, action) {
            Ok(packs) => (ack_ok(id), Some(ConfigPackUpdate::Packs(packs))),
            Err(err) => (ack_err(id, &err.to_string()), None),
        }
    }
}

enum Work {
    ConfigGet {
        id: u64,
        reply: SyncSender<ServerMsg>,
    },
    ConfigSet {
        id: u64,
        patch: Box<ConfigPatch>,
        reply: SyncSender<ServerMsg>,
    },
    PackList {
        id: u64,
        reply: SyncSender<ServerMsg>,
    },
    PackAct {
        id: u64,
        pack_id: String,
        action: PackAction,
        reply: SyncSender<ServerMsg>,
    },
}

/// Non-blocking worker handle owned by the daemon main loop.
pub struct ConfigPackWorker {
    tx: Sender<Work>,
    updates: Receiver<ConfigPackUpdate>,
}

impl ConfigPackWorker {
    pub fn new(rocky_home: PathBuf) -> Self {
        let (tx, rx) = mpsc::channel::<Work>();
        let (upd_tx, updates) = mpsc::channel::<ConfigPackUpdate>();

        let _ = thread::Builder::new()
            .name("rocky-config-pack-worker".into())
            .spawn(move || {
                let router = ConfigPackRouter::new(rocky_home);
                while let Ok(work) = rx.recv() {
                    match work {
                        Work::ConfigGet { id, reply } => {
                            let _ = reply.send(router.config_get(id));
                        }
                        Work::ConfigSet { id, patch, reply } => {
                            let (msg, upd) = router.config_set(id, &patch);
                            let _ = reply.send(msg);
                            if let Some(update) = upd {
                                let _ = upd_tx.send(update);
                            }
                        }
                        Work::PackList { id, reply } => {
                            let _ = reply.send(router.pack_list(id));
                        }
                        Work::PackAct {
                            id,
                            pack_id,
                            action,
                            reply,
                        } => {
                            let (msg, upd) = router.pack_act(id, &pack_id, action);
                            let _ = reply.send(msg);
                            if let Some(update) = upd {
                                let _ = upd_tx.send(update);
                            }
                        }
                    }
                }
            });

        Self { tx, updates }
    }

    pub fn config_get(&self, id: u64, reply: SyncSender<ServerMsg>) {
        let _ = self.tx.send(Work::ConfigGet { id, reply });
    }

    pub fn config_set(&self, id: u64, patch: ConfigPatch, reply: SyncSender<ServerMsg>) {
        let _ = self.tx.send(Work::ConfigSet {
            id,
            patch: Box::new(patch),
            reply,
        });
    }

    pub fn pack_list(&self, id: u64, reply: SyncSender<ServerMsg>) {
        let _ = self.tx.send(Work::PackList { id, reply });
    }

    pub fn pack_act(
        &self,
        id: u64,
        pack_id: String,
        action: PackAction,
        reply: SyncSender<ServerMsg>,
    ) {
        let _ = self.tx.send(Work::PackAct {
            id,
            pack_id,
            action,
            reply,
        });
    }

    pub fn drain_updates(&self) -> Vec<ConfigPackUpdate> {
        let mut out = Vec::new();
        while let Ok(upd) = self.updates.try_recv() {
            out.push(upd);
        }
        out
    }
}
