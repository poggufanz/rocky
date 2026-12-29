//! Shared bounded Node CLI runner for daemon workers.
//!
//! Spawns Node with separate argv entries, no shell, bounded stdout/stderr,
//! optional stdin bytes (for write-only secrets), timeout enforcement, and
//! agent session env vars stripped so human-only authorization is respected.

use std::fmt;
use std::io::{self, Read, Write};
use std::path::Path;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

#[cfg(windows)]
use std::os::windows::process::CommandExt;

use crate::guard::records::CliRecord;

/// Maximum stdout bytes captured from one Node CLI invocation (512 KiB).
pub const CLI_STDOUT_CAP: usize = 512 * 1024;

/// Maximum stderr bytes captured for neutral error reporting (16 KiB).
pub const CLI_STDERR_CAP: usize = 16 * 1024;

const POLL_INTERVAL: Duration = Duration::from_millis(15);
const READER_GRACE: Duration = Duration::from_secs(5);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CliRunError {
    NoCli,
    Spawn(String),
    Timeout,
    Exit(Option<i32>, String),
    BadOutput(String),
}

impl fmt::Display for CliRunError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoCli => write!(f, "Rocky CLI was not found."),
            Self::Spawn(_) => write!(f, "Rocky CLI could not start."),
            Self::Timeout => write!(f, "Rocky CLI timed out."),
            Self::Exit(Some(code), detail) if !detail.is_empty() => {
                write!(f, "{detail} (exit code {code}).")
            }
            Self::Exit(Some(code), _) => write!(f, "Rocky CLI exited with code {code}."),
            Self::Exit(None, _) => write!(f, "Rocky CLI stopped without an exit code."),
            Self::BadOutput(_) => write!(f, "Rocky CLI output could not be read."),
        }
    }
}

impl std::error::Error for CliRunError {}

#[derive(Debug, Clone)]
pub struct CliRunOutput {
    pub code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
}

struct Captured {
    bytes: Vec<u8>,
    truncated: bool,
}

fn drain_capped(mut pipe: impl Read, cap: usize) -> Captured {
    let mut bytes = Vec::new();
    let mut truncated = false;
    let mut chunk = [0_u8; 8192];
    loop {
        match pipe.read(&mut chunk) {
            Ok(0) => break,
            Ok(read) => {
                let room = cap - bytes.len();
                bytes.extend_from_slice(&chunk[..read.min(room)]);
                truncated |= read > room;
            }
            Err(err) if err.kind() == io::ErrorKind::Interrupted => {}
            Err(_) => break,
        }
    }
    Captured { bytes, truncated }
}

fn stop_child(child: &mut Child) {
    let _ = child.kill();
    let _ = child.wait();
}

fn wait_for_exit(child: &mut Child, timeout: Duration) -> Result<ExitStatus, CliRunError> {
    let started = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return Ok(status),
            Ok(None) if started.elapsed() < timeout => thread::sleep(POLL_INTERVAL),
            Ok(None) => {
                stop_child(child);
                return Err(CliRunError::Timeout);
            }
            Err(err) => {
                stop_child(child);
                return Err(CliRunError::Spawn(err.to_string()));
            }
        }
    }
}

/// Runs `node <entry> <args...>` with optional `stdin_bytes` and strict timeout.
pub fn run_node_cli_with_stdin(
    cli: &CliRecord,
    rocky_home: &Path,
    cwd: &Path,
    args: &[String],
    stdin_bytes: Option<&[u8]>,
    timeout: Duration,
) -> Result<CliRunOutput, CliRunError> {
    let mut command = Command::new(&cli.node);
    command
        .arg(&cli.entry)
        .args(args)
        .current_dir(cwd)
        .env("ROCKY_HOME", rocky_home)
        .env_remove("ROCKY_AGENT_SESSION")
        .env_remove("ROCKY_WRAPPED_AGENT")
        // No terminal here: tell the CLI a person confirmed this in Rocky Desk.
        .env("ROCKY_DESK_ACTION", "1")
        .stdin(if stdin_bytes.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    command.creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW);

    let mut child = command
        .spawn()
        .map_err(|err| CliRunError::Spawn(err.to_string()))?;

    if let Some(payload) = stdin_bytes {
        let Some(mut stdin) = child.stdin.take() else {
            stop_child(&mut child);
            return Err(CliRunError::Spawn("stdin pipe was not set up".to_string()));
        };
        let owned = payload.to_vec();
        let _writer = thread::Builder::new().spawn(move || {
            let _ = stdin.write_all(&owned);
            let _ = stdin.flush();
            drop(stdin);
        });
    }

    let Some(stdout) = child.stdout.take() else {
        stop_child(&mut child);
        return Err(CliRunError::Spawn("stdout pipe was not set up".to_string()));
    };
    let Some(stderr) = child.stderr.take() else {
        stop_child(&mut child);
        return Err(CliRunError::Spawn("stderr pipe was not set up".to_string()));
    };

    let (out_tx, out_rx) = mpsc::channel();
    if let Err(err) = thread::Builder::new().spawn(move || {
        let _ = out_tx.send(drain_capped(stdout, CLI_STDOUT_CAP));
    }) {
        stop_child(&mut child);
        return Err(CliRunError::Spawn(err.to_string()));
    }

    let (err_tx, err_rx) = mpsc::channel();
    if let Err(err) = thread::Builder::new().spawn(move || {
        let _ = err_tx.send(drain_capped(stderr, CLI_STDERR_CAP));
    }) {
        stop_child(&mut child);
        return Err(CliRunError::Spawn(err.to_string()));
    }

    let status = wait_for_exit(&mut child, timeout)?;
    let out_cap = out_rx
        .recv_timeout(READER_GRACE)
        .map_err(|_| CliRunError::BadOutput("stdout did not close".to_string()))?;
    if out_cap.truncated {
        return Err(CliRunError::BadOutput(
            "stdout passed the size cap".to_string(),
        ));
    }
    let err_cap = err_rx.recv_timeout(READER_GRACE).unwrap_or(Captured {
        bytes: Vec::new(),
        truncated: false,
    });

    Ok(CliRunOutput {
        code: status.code(),
        stdout: String::from_utf8_lossy(&out_cap.bytes).into_owned(),
        stderr: String::from_utf8_lossy(&err_cap.bytes).into_owned(),
    })
}

/// Extracts the last non-empty line from stdout (tolerant of leading blank lines).
pub fn last_non_empty_line(stdout: &str) -> Result<&str, CliRunError> {
    stdout
        .lines()
        .rev()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .ok_or_else(|| CliRunError::BadOutput("no json line".to_string()))
}

/// Neutral single-line summary of CLI stderr for IPC error replies.
pub fn summarize_cli_stderr(stderr: &str) -> String {
    let first = stderr
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or_default();
    let stripped = first.strip_prefix("rocky:").map(str::trim).unwrap_or(first);
    let mut cleaned = String::with_capacity(stripped.len().min(256));
    let mut prev_space = false;
    for ch in stripped.chars() {
        let mapped = if ch.is_control() || ch.is_whitespace() {
            ' '
        } else {
            ch
        };
        if mapped == ' ' {
            if !prev_space && !cleaned.is_empty() {
                if cleaned.len() + 1 > 256 {
                    break;
                }
                cleaned.push(' ');
                prev_space = true;
            }
        } else {
            if cleaned.len() + mapped.len_utf8() > 256 {
                break;
            }
            cleaned.push(mapped);
            prev_space = false;
        }
    }
    cleaned.trim().trim_end_matches('.').to_string()
}
