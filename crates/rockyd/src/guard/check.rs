//! Pure checks over the setup records: which guarded files lost a snippet,
//! which directories to watch, and when a burst of change events may run one
//! check. File bytes arrive through an injected reader; nothing here writes one.

use std::collections::BTreeSet;
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};

use rocky_proto::paths::{bin_dir, setup_dir};
use serde_json::Value;

use super::records::{Expected, ExpectedFile};

const CODEX_HOOKS_CAP: usize = 8 * 1024 * 1024;
// Keep in sync with CODEX_DESK_EVENTS in src/setup/desk-hooks.ts.
const CODEX_DESK_EVENTS: [&str; 9] = [
    "SessionStart",
    "UserPromptSubmit",
    "PreToolUse",
    "PermissionRequest",
    "PostToolUse",
    "SubagentStart",
    "SubagentStop",
    "Stop",
    "Interrupt",
];

fn is_hooks_file(path: &Path) -> bool {
    path.file_name().is_some_and(|name| name == "hooks.json")
}

pub fn read_guarded_file(path: &Path) -> Option<Vec<u8>> {
    if !is_hooks_file(path) {
        return std::fs::read(path).ok();
    }
    if !std::fs::symlink_metadata(path).ok()?.is_file() {
        return None;
    }
    let file = File::open(path).ok()?;
    let mut bytes = Vec::new();
    file.take(CODEX_HOOKS_CAP as u64 + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    (bytes.len() <= CODEX_HOOKS_CAP).then_some(bytes)
}

/// Expected files that `read` cannot return, or whose bytes lack at least one
/// snippet, in `expected` order. `read` is injected so tests can supply bytes.
pub fn missing_paths(
    expected: &Expected,
    read: &mut dyn FnMut(&Path) -> Option<Vec<u8>>,
) -> Vec<PathBuf> {
    expected
        .files
        .iter()
        .filter(|file| is_missing(file, read))
        .map(|file| file.path.clone())
        .collect()
}

fn is_missing(file: &ExpectedFile, read: &mut dyn FnMut(&Path) -> Option<Vec<u8>>) -> bool {
    let Some(bytes) = read(&file.path) else {
        return true;
    };
    let mut hooks = None;
    for snippet in &file.snippets {
        // Existing expected.json records store the JSON-encoded command once.
        let command = is_hooks_file(&file.path)
            .then(|| serde_json::from_str::<String>(snippet).ok())
            .flatten()
            .filter(|command| command.ends_with(" desk-hook codex"));
        let present = match command {
            Some(command) => hooks
                .get_or_insert_with(|| {
                    (bytes.len() <= CODEX_HOOKS_CAP)
                        .then(|| serde_json::from_slice::<Value>(&bytes).ok())
                        .flatten()
                })
                .as_ref()
                .is_some_and(|root| all_codex_events_match(root, &command)),
            None => contains(&bytes, snippet.as_bytes()),
        };
        if !present {
            return true;
        }
    }
    false
}

fn all_codex_events_match(root: &Value, command: &str) -> bool {
    CODEX_DESK_EVENTS.iter().all(|event| {
        root["hooks"][*event].as_array().is_some_and(|groups| {
            groups.iter().any(|group| {
                if group.get("matcher").is_some() {
                    return false;
                }
                group["hooks"].as_array().is_some_and(|handlers| {
                    handlers.iter().any(|handler| {
                        handler["type"] == "command"
                            && handler["command"] == command
                            && handler.get("async").is_none()
                            && handler.get("commandWindows").is_none()
                            && handler.get("command_windows").is_none()
                    })
                })
            })
        })
    })
}

// ponytail: naive byte search; guarded files are a few KiB.
fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    needle.is_empty()
        || haystack
            .windows(needle.len())
            .any(|window| window == needle)
}

/// Directories whose changes can break a guarded file: the parent of every
/// expected file, plus the setup and bin directories. Only existing
/// directories are kept.
pub fn watch_dirs(expected: &Expected, home: &Path) -> BTreeSet<PathBuf> {
    expected
        .files
        .iter()
        .filter_map(|file| file.path.parent().map(Path::to_path_buf))
        .chain([setup_dir(home), bin_dir(home)])
        .filter(|dir| dir.is_dir())
        .collect()
}

/// Turns a burst of change events into one due check. The first poke after a
/// quiet period sets the due time; later pokes leave it alone until it is taken.
#[derive(Debug)]
pub struct Debounce {
    window_ms: u64,
    due: Option<u64>,
}

impl Debounce {
    pub fn new(window_ms: u64) -> Self {
        Self {
            window_ms,
            due: None,
        }
    }

    pub fn poke(&mut self, now_ms: u64) {
        if self.due.is_none() {
            self.due = Some(now_ms.saturating_add(self.window_ms));
        }
    }

    /// True once when the due time has passed, then clears it.
    pub fn take_due(&mut self, now_ms: u64) -> bool {
        match self.due {
            Some(due) if now_ms >= due => {
                self.due = None;
                true
            }
            _ => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::fs;

    use rocky_proto::paths::bin_dir;
    use tempfile::TempDir;

    use super::*;

    #[test]
    fn missing_paths_checks_every_snippet() {
        let expected = Expected {
            files: vec![
                ExpectedFile {
                    path: PathBuf::from("/unreadable"),
                    snippets: vec!["alpha".to_string()],
                },
                ExpectedFile {
                    path: PathBuf::from("/only-a"),
                    snippets: vec!["alpha".to_string(), "beta".to_string()],
                },
                ExpectedFile {
                    path: PathBuf::from("/both"),
                    snippets: vec!["alpha".to_string(), "beta".to_string()],
                },
            ],
        };
        let contents: HashMap<PathBuf, Vec<u8>> = HashMap::from([
            (PathBuf::from("/only-a"), b"alpha only".to_vec()),
            (PathBuf::from("/both"), b"alpha and beta".to_vec()),
        ]);
        let mut read = |path: &Path| contents.get(path).cloned();

        assert_eq!(
            missing_paths(&expected, &mut read),
            vec![PathBuf::from("/unreadable"), PathBuf::from("/only-a")]
        );
    }

    fn codex_hook_fixture() -> (Expected, Value) {
        let path = PathBuf::from("profile/hooks.json");
        let command = "\"/opt/Rocky Desk/rocky-hook\" desk-hook codex";
        let expected = Expected {
            files: vec![ExpectedFile {
                path,
                snippets: vec![serde_json::to_string(command).unwrap()],
            }],
        };
        let group = serde_json::json!([{"hooks": [{"type": "command", "command": command}]}]);
        let hooks: serde_json::Map<_, _> = CODEX_DESK_EVENTS
            .into_iter()
            .map(|event| (event.to_string(), group.clone()))
            .collect();
        (expected, serde_json::json!({"hooks": hooks}))
    }

    #[test]
    fn codex_hook_drift_requires_every_event_to_have_the_expected_command_without_overrides() {
        let (expected, complete) = codex_hook_fixture();
        let path = &expected.files[0].path;
        let mut partial = complete.clone();
        partial["hooks"] = serde_json::json!({"Stop": complete["hooks"]["Stop"]});
        assert!(missing_paths(&expected, &mut |_| serde_json::to_vec(&complete).ok()).is_empty());
        assert_eq!(
            missing_paths(&expected, &mut |_| serde_json::to_vec(&partial).ok()).as_slice(),
            std::slice::from_ref(path)
        );
        for field in ["commandWindows", "command_windows"] {
            let mut overridden = complete.clone();
            overridden["hooks"]["PreToolUse"][0]["hooks"][0][field] = serde_json::json!("other");
            assert_eq!(
                missing_paths(&expected, &mut |_| serde_json::to_vec(&overridden).ok()).as_slice(),
                std::slice::from_ref(path),
                "{field}"
            );
        }
    }

    #[test]
    fn codex_hook_drift_flags_a_legacy_wildcard_matcher() {
        let (expected, mut hooks_file) = codex_hook_fixture();
        hooks_file["hooks"]["PostToolUse"][0]["matcher"] = serde_json::json!("*");

        assert_eq!(
            missing_paths(&expected, &mut |_| serde_json::to_vec(&hooks_file).ok()).as_slice(),
            std::slice::from_ref(&expected.files[0].path)
        );
    }

    #[test]
    fn codex_hook_drift_flags_an_asynchronous_stop_handler() {
        let (expected, mut hooks_file) = codex_hook_fixture();
        hooks_file["hooks"]["Stop"][0]["hooks"][0]["async"] = serde_json::json!(true);

        assert_eq!(
            missing_paths(&expected, &mut |_| serde_json::to_vec(&hooks_file).ok()).as_slice(),
            std::slice::from_ref(&expected.files[0].path)
        );
    }

    #[test]
    fn watch_dirs_are_existing_parents_plus_setup_and_bin() {
        let home = TempDir::new().unwrap();
        let config = home.path().join("config");
        fs::create_dir_all(&config).unwrap();
        fs::create_dir_all(bin_dir(home.path())).unwrap();
        let expected = Expected {
            files: vec![
                ExpectedFile {
                    path: config.join("settings.json"),
                    snippets: Vec::new(),
                },
                ExpectedFile {
                    path: config.join("rules.toml"),
                    snippets: Vec::new(),
                },
                ExpectedFile {
                    path: home.path().join("absent").join("rules.md"),
                    snippets: Vec::new(),
                },
            ],
        };

        assert_eq!(
            watch_dirs(&expected, home.path()),
            BTreeSet::from([config, bin_dir(home.path())])
        );
    }

    #[test]
    fn debounce_storm_runs_one_check_per_window() {
        let mut debounce = Debounce::new(1000);
        for now in (0..1000).step_by(10) {
            debounce.poke(now);
        }
        assert!(!debounce.take_due(999));
        assert!(debounce.take_due(1000));
        assert!(!debounce.take_due(1000));

        debounce.poke(1500);
        assert!(!debounce.take_due(2499));
        assert!(debounce.take_due(2500));
        assert!(!debounce.take_due(2500));
    }
}
