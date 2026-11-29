use std::fs::{self, File};
use std::io::Read as _;
use std::path::{Component, Path};

use serde_json::Value;

const MAX_CONFIG_BYTES: u64 = 1024 * 1024;
const MAX_HOOK_FILES: usize = 128;

pub(super) fn owns_event(cwd: &str, event: &str, data: &[u8]) -> bool {
    let Some(cwd) = local_path(cwd) else {
        return false;
    };
    let root = cwd
        .ancestors()
        .find(|dir| fs::symlink_metadata(dir.join(".git")).is_ok())
        .unwrap_or(cwd);
    let hooks = root.join(".github").join("hooks");
    if hooks
        .ancestors()
        .any(|dir| !fs::symlink_metadata(dir).is_ok_and(|metadata| metadata.is_dir()))
    {
        return false;
    }
    let Ok(entries) = fs::read_dir(hooks) else {
        return false;
    };
    let paths = entries
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "json"))
        .take(MAX_HOOK_FILES + 1)
        .collect::<Vec<_>>();
    // The projected event aliases tool names for Desk. Match the vendor name.
    let payload = serde_json::from_slice::<Value>(data).ok();
    let tool_name = payload.as_ref().and_then(|payload| {
        ["tool_name", "toolName", "tool"]
            .into_iter()
            .filter_map(|key| payload[key].as_str())
            .find(|name| !name.trim().is_empty() && name.encode_utf16().take(257).count() <= 256)
    });
    paths.len() <= MAX_HOOK_FILES
        && paths
            .iter()
            .filter_map(|path| read_json(path))
            .any(|config| config_owns_event(&config, event, tool_name))
}

fn local_path(value: &str) -> Option<&Path> {
    let path = Path::new(value);
    (path.is_absolute()
        && value
            .bytes()
            .take(2)
            .filter(|b| matches!(b, b'/' | b'\\'))
            .count()
            < 2
        && !value.chars().any(char::is_control)
        && !path.components().any(|part| part == Component::ParentDir))
    .then_some(path)
}

fn read_json(path: &Path) -> Option<Value> {
    let metadata = fs::symlink_metadata(path).ok()?;
    if !metadata.is_file() || metadata.len() > MAX_CONFIG_BYTES {
        return None;
    }
    let file = File::open(path).ok()?;
    if !file.metadata().ok()?.is_file() {
        return None;
    }
    let mut bytes = Vec::new();
    file.take(MAX_CONFIG_BYTES + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() as u64 > MAX_CONFIG_BYTES {
        return None;
    }
    serde_json::from_slice(&bytes).ok()
}

fn config_owns_event(config: &Value, event: &str, tool_name: Option<&str>) -> bool {
    config["disableAllHooks"] != true
        && config
            .get("version")
            .is_none_or(|version| version.as_f64() == Some(1.0))
        && config["hooks"].as_object().is_some_and(|hooks| {
            hooks.iter().any(|(name, entries)| {
                let same_event = name.eq_ignore_ascii_case(event)
                    || (event == "UserPromptSubmit"
                        && name.eq_ignore_ascii_case("userPromptSubmitted"))
                    || (event == "Stop" && name.eq_ignore_ascii_case("agentStop"));
                same_event && is_rocky_hook(entries, tool_name)
            })
        })
}

fn is_rocky_hook(value: &Value, tool_name: Option<&str>) -> bool {
    if let Some(entries) = value.as_array() {
        return entries.iter().any(|entry| is_rocky_hook(entry, tool_name));
    }
    if !value.is_object() || value.get("type").is_some_and(|kind| kind != "command") {
        return false;
    }
    if let Some(matcher) = value.get("matcher")
        && matcher != "*"
        && !matcher
            .as_str()
            .zip(tool_name)
            .is_some_and(|(matcher, tool)| matcher.split('|').any(|name| name == tool))
    {
        return false;
    }
    let platform = if cfg!(windows) {
        ["powershell", "windows"]
    } else if cfg!(target_os = "macos") {
        ["bash", "osx"]
    } else {
        ["bash", "linux"]
    };
    let command = platform
        .into_iter()
        .chain(["command"])
        .filter_map(|key| value.get(key))
        .find(|value| !value.is_null());
    let own_command = match command {
        Some(command) => command.as_str().is_some_and(rocky_shell),
        None => value["exec"]
            .as_str()
            .zip(value["args"].as_array())
            .is_some_and(|(exe, args)| {
                args.len() <= 6
                    && args
                        .iter()
                        .map(Value::as_str)
                        .collect::<Option<Vec<_>>>()
                        .is_some_and(|args| rocky_exec(exe, &args))
            }),
    };
    own_command || is_rocky_hook(&value["hooks"], tool_name)
}

#[derive(Clone, Copy, PartialEq)]
enum Lane {
    Cli,
    Desk,
}

fn lane(args: &[&str]) -> Option<Lane> {
    match args {
        ["hook", "agent-event", "copilot-cli" | "vscode"]
        | [
            "hook",
            "listen-event",
            "copilot-cli" | "vscode",
            "--surface",
            "local",
        ] => Some(Lane::Cli),
        ["desk-hook", "copilot-cli" | "vscode"] => Some(Lane::Desk),
        [prefix @ .., event]
            if !event.is_empty() && event.bytes().all(|b| b.is_ascii_alphabetic()) =>
        {
            match prefix {
                ["hook", "agent-event", "copilot-cli" | "vscode"] => Some(Lane::Cli),
                ["desk-hook", "copilot-cli" | "vscode"] => Some(Lane::Desk),
                _ => None,
            }
        }
        _ => None,
    }
}

fn basename(path: &str) -> &str {
    path.rsplit(['/', '\\']).next().unwrap_or_default()
}

fn launcher_matches(exe: &str, lane: Lane) -> bool {
    match lane {
        Lane::Cli => matches!(basename(exe), "rocky" | "rocky.exe" | "rocky.cmd"),
        Lane::Desk => matches!(basename(exe), "rocky-hook" | "rocky-hook.exe"),
    }
}

fn rocky_exec(exe: &str, args: &[&str]) -> bool {
    lane(args).is_some_and(|lane| launcher_matches(exe, lane))
        || matches!(args, [script, rest @ ..] if lane(rest) == Some(Lane::Cli) && rocky_node_entry(exe, script))
}

fn normalize_shell_spacing(command: &str) -> String {
    let mut normalized = String::with_capacity(command.len());
    let mut quote = None;
    let mut escaped = false;
    let mut space = false;
    for ch in command.chars() {
        if quote.is_none() && matches!(ch, ' ' | '\t') {
            space = true;
            continue;
        }
        if space {
            normalized.push(' ');
            space = false;
        }
        normalized.push(ch);
        if escaped {
            escaped = false;
        } else if quote == Some(ch) {
            quote = None;
        } else if quote.is_none() && matches!(ch, '\'' | '"') {
            quote = Some(ch);
        } else if quote == Some('"') && ch == '\\' {
            escaped = true;
        }
    }
    normalized
}

fn rocky_shell(command: &str) -> bool {
    let command = command.trim();
    if command.contains(['\r', '\n']) {
        return false;
    }
    let normalized = normalize_shell_spacing(command);
    let command = normalized.as_str();
    let command = command
        .strip_prefix("try { ")
        .and_then(|body| body.strip_suffix(" } catch {}; exit 0"))
        .or_else(|| command.strip_suffix(" || true"))
        .unwrap_or(command);
    let Some((launcher, args)) = command
        .rsplit_once(" hook ")
        .or_else(|| command.rsplit_once(" desk-hook "))
        .map(|(head, _)| (head, &command[head.len() + 1..]))
    else {
        return false;
    };
    let args = args.split_ascii_whitespace().take(7).collect::<Vec<_>>();
    let Some(lane) = lane(&args) else {
        return false;
    };
    let launcher = launcher.strip_prefix("& ").unwrap_or(launcher);
    if lane == Lane::Cli {
        for (quote, separator) in [('"', "\" \""), ('\'', "' '")] {
            if let Some((node, script)) = launcher
                .strip_prefix(quote)
                .and_then(|value| value.strip_suffix(quote))
                .and_then(|value| value.split_once(separator))
            {
                return rocky_node_entry(&node.replace("''", "'"), &script.replace("''", "'"));
            }
        }
    }
    let exe = launcher
        .strip_prefix('"')
        .and_then(|path| path.strip_suffix('"'))
        .or_else(|| {
            launcher
                .strip_prefix('\'')
                .and_then(|path| path.strip_suffix('\''))
        })
        .or_else(|| (!launcher.contains(char::is_whitespace)).then_some(launcher));
    exe.is_some_and(|exe| launcher_matches(exe, lane))
}

fn rocky_node_entry(node: &str, script: &str) -> bool {
    if !matches!(basename(node), "node" | "node.exe") {
        return false;
    }
    let Some(script) = local_path(script) else {
        return false;
    };
    if !script.ends_with(Path::new("dist/index.js")) {
        return false;
    }
    let Some(package) = script.parent().and_then(Path::parent) else {
        return false;
    };
    package.ends_with(Path::new("node_modules/@poggufanz/rocky-cli"))
        || (script
            .ancestors()
            .skip(1)
            .all(|dir| fs::symlink_metadata(dir).is_ok_and(|metadata| metadata.is_dir()))
            && fs::symlink_metadata(script).is_ok_and(|metadata| metadata.is_file())
            && read_json(&package.join("package.json"))
                .is_some_and(|manifest| manifest["name"] == "@poggufanz/rocky-cli"))
}
