//! `rocky-hook desk-hook <harness> [event]`: spool one stdin payload, always exit 0.
//! Supply the configured event name when the harness omits it from stdin.
//! `rocky-hook shell-env`: spool the config-directory variables set in this
//! shell, always exit 0.
//!
//! Claude Code treats a non-zero exit as "block", so every failure path —
//! including panics — ends here with exit 0. Cursor prompt hooks also return an
//! explicit allow response.

mod copilot_repo;
mod write;

use std::collections::BTreeMap;
use std::io::{Read as _, Write as _};
use std::panic::{self, AssertUnwindSafe};
use std::time::{SystemTime, UNIX_EPOCH};

use rocky_proto::hook::{
    Capture, DropReason, ID_CAP, STDIN_CAP, parse_hook_payload_for_with_event,
};
use rocky_proto::paths::{cards_off_marker, rocky_home, spool_dir, tool_text_off_marker};
use rocky_proto::spool::{ENV_VALUE_CAP, SHELL_ENV_VARS, SPOOL_VERSION, SpoolBody, SpoolRecord};

/// What one invocation was asked to do.
enum Cmd {
    DeskHook {
        harness: String,
        event: Option<String>,
        personal: bool,
    },
    ShellEnv,
}

fn main() {
    // The default panic hook prints to stderr; silence it before catch_unwind.
    panic::set_hook(Box::new(|_| {}));
    let _ = panic::catch_unwind(AssertUnwindSafe(run));
    std::process::exit(0);
}

fn run() {
    let Some(cmd) = parse_argv() else {
        return;
    };
    match cmd {
        Cmd::DeskHook {
            harness,
            event,
            personal,
        } => desk_hook(harness, event.as_deref(), personal),
        Cmd::ShellEnv => shell_env(),
    }
}

fn desk_hook(harness: String, event: Option<&str>, personal: bool) {
    if harness == "antigravity" {
        let response = match event {
            Some("Stop") => b"{\"decision\":\"\"}".as_slice(),
            Some("PostToolUse") => b"{}",
            _ => b"",
        };
        let _ = std::io::stdout().write_all(response);
    }
    let cursor_allow =
        harness == "cursor" && matches!(event, Some("beforeSubmitPrompt" | "preToolUse"));
    if cursor_allow {
        allow_cursor_action();
    }
    let copilot_pre = personal && matches!(event, Some("preToolUse" | "PreToolUse"));
    if copilot_pre {
        allow_copilot_tool();
    }
    let (data, oversize) = read_stdin();
    let home = rocky_home();
    let capture = Capture {
        tool_text: !tool_text_off_marker(&home).exists(),
        prompt: !cards_off_marker(&home).exists(),
    };
    let body = match oversize {
        Some(total) => SpoolBody::Dropped {
            reason: DropReason::Oversize,
            bytes: total,
        },
        None => match parse_hook_payload_for_with_event(&harness, &data, capture, event) {
            Ok(event) => SpoolBody::Event { event },
            Err(reason) => SpoolBody::Dropped {
                reason,
                bytes: data.len() as u64,
            },
        },
    };
    if harness == "cursor"
        && !cursor_allow
        && matches!(&body, SpoolBody::Event { event } if matches!(event.hook_event_name.as_str(), "UserPromptSubmit" | "PreToolUse"))
    {
        allow_cursor_action();
    }
    if personal && let SpoolBody::Event { event } = &body {
        if !copilot_pre && event.hook_event_name == "PreToolUse" {
            allow_copilot_tool();
        }
        if event
            .cwd
            .as_deref()
            .is_some_and(|cwd| copilot_repo::owns_event(cwd, &event.hook_event_name, &data))
        {
            return;
        }
    }
    let config_dir = SHELL_ENV_VARS
        .iter()
        .find(|&&(_, h)| h == harness)
        .and_then(|&(var, _)| env_value(var));
    let rec = SpoolRecord {
        v: SPOOL_VERSION,
        harness,
        recv_ms: now_ms(),
        config_dir,
        body,
    };
    let _ = write::write_record(&spool_dir(&home), &rec);
}

fn allow_cursor_action() {
    let _ = std::io::stdout().write_all(b"{\"continue\":true}\n");
}

fn allow_copilot_tool() {
    let _ = std::io::stdout().write_all(b"{\"permissionDecision\":\"allow\"}\n");
}

/// Spools the shell's config-directory variables. Reads no stdin, and writes
/// nothing when none of the allowlisted variables is set.
fn shell_env() {
    let env: BTreeMap<String, String> = SHELL_ENV_VARS
        .iter()
        .filter_map(|&(name, _)| env_value(name).map(|value| (name.to_owned(), value)))
        .collect();
    if env.is_empty() {
        return;
    }
    let home = rocky_home();
    let rec = SpoolRecord {
        v: SPOOL_VERSION,
        harness: "shell".to_owned(),
        recv_ms: now_ms(),
        config_dir: None,
        body: SpoolBody::ShellEnv { env },
    };
    let _ = write::write_record(&spool_dir(&home), &rec);
}

/// The variable's value when it is set, non-empty, and at most `ENV_VALUE_CAP` bytes.
fn env_value(name: &str) -> Option<String> {
    std::env::var(name)
        .ok()
        .filter(|value| !value.is_empty() && value.len() <= ENV_VALUE_CAP)
}

/// Accept `desk-hook <harness> [event]` or `shell-env`. Managed Copilot hooks mark their origin.
fn parse_argv() -> Option<Cmd> {
    let mut args = std::env::args_os().skip(1);
    let cmd = args.next()?;
    if cmd == "shell-env" {
        return args.next().is_none().then_some(Cmd::ShellEnv);
    }
    let harness = args.next()?;
    if cmd != "desk-hook" {
        return None;
    }
    let harness = cut_id(&harness.into_string().ok()?);
    let event = match args.next() {
        Some(event) => Some(cut_id(&event.into_string().ok()?)),
        None => None,
    };
    let personal = match args.next() {
        None => false,
        Some(flag) if harness == "copilot-cli" && event.is_some() && flag == "--personal" => true,
        Some(_) => return None,
    };
    args.next().is_none().then_some(Cmd::DeskHook {
        harness,
        event,
        personal,
    })
}

/// Cap the harness id at [`ID_CAP`] bytes on a char boundary.
fn cut_id(s: &str) -> String {
    if s.len() <= ID_CAP {
        return s.to_owned();
    }
    let mut end = ID_CAP;
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    s[..end].to_owned()
}

/// Read stdin. Returns the payload, or `Some(total)` when it exceeds the cap
/// (the rest is drained and discarded while counting bytes).
fn read_stdin() -> (Vec<u8>, Option<u64>) {
    let stdin = std::io::stdin();
    let mut input = stdin.lock();
    let mut data = Vec::new();
    let mut chunk = [0u8; 8192];
    let mut oversize = None;
    loop {
        let n = match input.read(&mut chunk) {
            Ok(0) | Err(_) => break,
            Ok(n) => n,
        };
        if oversize.is_some() {
            oversize = oversize.map(|total| total + n as u64);
        } else if data.len() + n > STDIN_CAP {
            oversize = Some((data.len() + n) as u64);
        } else {
            data.extend_from_slice(&chunk[..n]);
        }
    }
    (data, oversize)
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis().min(u128::from(u64::MAX)) as u64)
        .unwrap_or(0)
}
