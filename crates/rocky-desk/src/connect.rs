//! Bounded connect/spawn/retry for rocky-desk, run off the UI thread.

use std::io;
use std::path::Path;
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};

use rocky_proto::pipe::{PROTOCOL_VERSION, ServerMsg};

use crate::client::{self, HELLO_TIMEOUT, Outbox};
use crate::conn::ConnectOutcome;
use crate::spawn::{SpawnInfo, spawn_daemon};

/// Wall-clock budget for one connect attempt, handshake included.
pub const CONNECT_BUDGET: Duration = Duration::from_secs(5);

/// Result of one background connect attempt, delivered to the foreground.
pub struct ConnectDone {
    pub outcome: ConnectOutcome,
    /// Present on `Connected`: the live outbox + inbox.
    pub live: Option<(Outbox, Receiver<Option<ServerMsg>>)>,
    /// Daemon version reported in `ServerMsg::Hello`, when connected.
    pub daemon_version: Option<String>,
    /// True when the daemon was spawned without breakaway (sticky warning).
    pub tied_to_job: bool,
}

impl ConnectDone {
    fn failed(outcome: ConnectOutcome) -> Self {
        ConnectDone {
            outcome,
            live: None,
            daemon_version: None,
            tied_to_job: false,
        }
    }
}

/// One connect attempt: probe the pipe; on absence spawn the daemon and retry
/// with backoff (100 ms doubling, capped at 1 s). If a verified same-user
/// daemon speaks an older wire protocol (`< PROTOCOL_VERSION`) and a replacement
/// `daemon_exe` is available, request a graceful stop once, wait for the old
/// endpoint to clear, and then spawn the upgraded daemon. Never stops a newer
/// or equal daemon, never retries foreign daemons, and never spawns after a
/// hello timeout. The whole attempt is bounded by `budget` of wall clock,
/// handshake included. Blocking is fine: runs on a worker thread (or pre-loop
/// at startup).
pub fn connect_attempt(
    rocky_home: &Path,
    daemon_exe: Option<&Path>,
    budget: Duration,
) -> ConnectDone {
    connect_attempt_with(rocky_home, daemon_exe, budget, spawn_daemon)
}

#[doc(hidden)]
pub fn connect_attempt_with<F>(
    rocky_home: &Path,
    daemon_exe: Option<&Path>,
    budget: Duration,
    mut spawn: F,
) -> ConnectDone
where
    F: FnMut(&Path) -> io::Result<SpawnInfo>,
{
    let deadline = Instant::now() + budget;
    let mut first = true;
    let mut tied = false;
    let mut stopped_older = false;
    let mut waiting_for_old_exit = false;
    let mut wait = Duration::from_millis(100);
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            // A try never starts after the deadline.
            let outcome = if waiting_for_old_exit {
                ConnectOutcome::VersionMismatch
            } else {
                ConnectOutcome::NoDaemon
            };
            return ConnectDone::failed(outcome);
        }
        // The 1 s floor keeps a late try from failing on a zero wait, and
        // keeps the total within one second of the budget.
        let hello_timeout = remaining.max(Duration::from_secs(1)).min(HELLO_TIMEOUT);
        let (tx, rx) = mpsc::channel();
        match client::connect_and_subscribe_with_version(rocky_home, tx, hello_timeout) {
            Ok((outbox, daemon_version)) => {
                return ConnectDone {
                    outcome: ConnectOutcome::Connected,
                    live: Some((outbox, rx)),
                    daemon_version: Some(daemon_version),
                    tied_to_job: tied,
                };
            }
            Err(client::ConnectError::Unverified) => {
                return ConnectDone::failed(ConnectOutcome::Unverified);
            }
            Err(client::ConnectError::VersionMismatch(Some(peer_v)))
                if peer_v > 0 && peer_v < PROTOCOL_VERSION && daemon_exe.is_some() =>
            {
                if !stopped_older {
                    stopped_older = true;
                    let stop_budget = deadline
                        .saturating_duration_since(Instant::now())
                        .min(hello_timeout);
                    if stop_budget.is_zero()
                        || !client::request_stop_older_daemon(rocky_home, peer_v, stop_budget)
                    {
                        return ConnectDone::failed(ConnectOutcome::VersionMismatch);
                    }
                    waiting_for_old_exit = true;
                    // Wait for a subsequent iteration to observe `ConnectError::Io`
                    // (socket/pipe released) before spawning `daemon_exe`.
                } else if !waiting_for_old_exit {
                    // Already stopped an older daemon and spawned `daemon_exe`,
                    // yet the peer still reports an incompatible version.
                    return ConnectDone::failed(ConnectOutcome::VersionMismatch);
                }
            }
            Err(client::ConnectError::VersionMismatch(_)) => {
                return ConnectDone::failed(ConnectOutcome::VersionMismatch);
            }
            Err(client::ConnectError::Unresponsive) => {
                return ConnectDone::failed(ConnectOutcome::Unresponsive);
            }
            Err(client::ConnectError::Io(_)) => {
                if waiting_for_old_exit {
                    waiting_for_old_exit = false;
                    // Reset backoff so connecting to the newly spawned daemon is prompt.
                    wait = Duration::from_millis(100);
                }
            }
        }
        if !waiting_for_old_exit && first {
            first = false;
            if let Some(exe) = daemon_exe {
                match spawn(exe) {
                    Ok(info) => tied = info.tied_to_job,
                    Err(_) => return ConnectDone::failed(ConnectOutcome::SpawnFailed),
                }
            }
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            let outcome = if waiting_for_old_exit {
                ConnectOutcome::VersionMismatch
            } else {
                ConnectOutcome::NoDaemon
            };
            return ConnectDone::failed(outcome);
        }
        std::thread::sleep(wait.min(remaining));
        wait = (wait * 2).min(Duration::from_secs(1));
    }
}
