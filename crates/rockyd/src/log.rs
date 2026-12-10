//! Rotating file log: `rockyd.log` plus one `.1` backup, counts/errors/lifecycle only.

use std::fs::{self, OpenOptions};
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const ROTATE_AT: u64 = 1024 * 1024;
const ROTATE_COOLDOWN: Duration = Duration::from_secs(5);

struct LogState {
    file: Option<fs::File>,
    rotate_cooldown_until: Option<Instant>,
    #[cfg(test)]
    rotate_attempts: u64,
}

/// Append-only log with rotation: once the file reaches 1 MiB, the next line
/// moves it to `<name>.1` (replacing any previous backup) and starts fresh.
/// Only two files are ever kept. All failures are silent: logging must never
/// crash or block the daemon.
pub struct RotatingLog {
    path: PathBuf,
    // The panic hook also writes through here; a poisoned mutex still logs.
    // `file` is `None` when the file could not be opened: lines are dropped
    // and the open is retried on the next `line()`, so an unwritable log never
    // panics the daemon.
    state: Mutex<LogState>,
    rotate_cooldown: Duration,
}

fn open_append(path: &Path) -> Option<fs::File> {
    OpenOptions::new().create(true).append(true).open(path).ok()
}

impl RotatingLog {
    pub fn new(path: &Path) -> Self {
        Self::new_with_cooldown(path, ROTATE_COOLDOWN)
    }

    fn new_with_cooldown(path: &Path, rotate_cooldown: Duration) -> Self {
        if let Some(parent) = path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        let file = open_append(path);
        RotatingLog {
            path: path.to_path_buf(),
            state: Mutex::new(LogState {
                file,
                rotate_cooldown_until: None,
                #[cfg(test)]
                rotate_attempts: 0,
            }),
            rotate_cooldown,
        }
    }

    pub fn line(&self, msg: &str) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let needs_rotate = state
            .file
            .as_ref()
            .is_some_and(|f| f.metadata().is_ok_and(|m| m.len() >= ROTATE_AT));
        if needs_rotate {
            let now = Instant::now();
            if state.rotate_cooldown_until.is_none_or(|until| now >= until) {
                self.rotate_locked(&mut state, now);
            }
        }
        if state.file.is_none() {
            state.file = open_append(&self.path);
        }
        if let Some(file) = state.file.as_mut() {
            let _ = writeln!(file, "{msg}");
            let _ = file.flush();
        }
    }

    fn rotate_locked(&self, state: &mut LogState, now: Instant) {
        #[cfg(test)]
        {
            state.rotate_attempts += 1;
        }
        // Drop the open handle before renaming so Windows can move the file.
        state.file = None;
        let backup = self.path.with_extension("log.1");
        let _ = fs::remove_file(&backup);
        match fs::rename(&self.path, &backup) {
            Ok(()) => {
                state.rotate_cooldown_until = None;
            }
            Err(_) => {
                state.rotate_cooldown_until = Some(now + self.rotate_cooldown);
            }
        }
        state.file = open_append(&self.path);
    }
}

/// Returns true iff `name` matches a card-engine worker thread (`rocky-card-worker-<digits>`).
pub fn is_card_worker_thread_name(name: Option<&str>) -> bool {
    name.and_then(|n| n.strip_prefix(crate::cards::CARD_WORKER_THREAD_PREFIX))
        .is_some_and(|rest| !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit()))
}

/// The log line for a worker thread whose panic the daemon may contain, if any.
///
/// Containment is by exact thread name: card-engine workers keep their existing line, the
/// syntax-note worker (`rockyd-syntax-notes`) gets its own. Every other thread, including the
/// main thread, still takes the default hook and the abort. The line names no path or content.
fn containment_line(name: Option<&str>) -> Option<&'static str> {
    if is_card_worker_thread_name(name) {
        return Some("cards: 1 worker panic");
    }
    if name == Some(crate::syntax_notes::WORKER_THREAD_NAME) {
        return Some("syntax-note: worker panic");
    }
    None
}

/// Installs the daemon process panic hook: contains card and syntax worker panics and aborts
/// all others.
pub fn install_panic_hook(log: Arc<RotatingLog>) {
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let current = std::thread::current();
        if let Some(line) = containment_line(current.name()) {
            log.line(line);
            return;
        }
        default_hook(info);
        let at = info
            .location()
            .map(|l| format!("{}:{}:{}", l.file(), l.line(), l.column()))
            .unwrap_or_else(|| "unknown location".into());
        log.line(&format!("panic, aborting: {at}"));
        std::process::abort();
    }));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rotates_at_one_mib_keeping_two_files() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("rockyd.log");
        let log = RotatingLog::new(&path);
        log.line(&"x".repeat(1024 * 1024));
        log.line("after rotation");
        let backup = path.with_extension("log.1");
        assert!(backup.exists(), "rotation backup missing");
        let backup_text = fs::read_to_string(&backup).unwrap();
        assert!(backup_text.len() >= 1024 * 1024, "backup too small");
        assert_eq!(fs::read_to_string(&path).unwrap(), "after rotation\n");
        // Second rotation replaces the backup instead of adding a third file.
        log.line(&"y".repeat(1024 * 1024));
        log.line("third");
        assert!(fs::read_to_string(&backup).unwrap().contains('y'));
        assert_eq!(fs::read_to_string(&path).unwrap(), "third\n");
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 2);
    }

    #[test]
    fn appends_and_creates_parent_dirs() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sub").join("rockyd.log");
        let log = RotatingLog::new(&path);
        log.line("one");
        log.line("two");
        assert_eq!(fs::read_to_string(&path).unwrap(), "one\ntwo\n");
    }
    #[test]
    fn unwritable_path_never_panics_and_recovers() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("rockyd.log");
        // Block the log path with a directory: open fails, lines drop silently.
        fs::create_dir(&path).unwrap();
        let log = RotatingLog::new(&path);
        log.line("dropped");
        // Once the path clears, the next line reopens and writes.
        fs::remove_dir(&path).unwrap();
        log.line("recovered");
        assert_eq!(fs::read_to_string(&path).unwrap(), "recovered\n");
    }

    #[test]
    fn worker_thread_name_matcher_only_matches_card_workers() {
        assert!(is_card_worker_thread_name(Some("rocky-card-worker-0")));
        assert!(is_card_worker_thread_name(Some("rocky-card-worker-12")));
        assert!(!is_card_worker_thread_name(None));
        assert!(!is_card_worker_thread_name(Some("")));
        assert!(!is_card_worker_thread_name(Some("rocky-card-worker-")));
        assert!(!is_card_worker_thread_name(Some("rocky-card-worker-a")));
        assert!(!is_card_worker_thread_name(Some("rockyd-cards-0")));
        assert!(!is_card_worker_thread_name(Some("main")));
    }

    #[test]
    fn panic_routing_contains_card_and_syntax_workers_only() {
        assert_eq!(
            containment_line(Some("rocky-card-worker-0")),
            Some("cards: 1 worker panic")
        );
        assert_eq!(
            containment_line(Some(crate::syntax_notes::WORKER_THREAD_NAME)),
            Some("syntax-note: worker panic")
        );
        // The syntax worker is contained by its exact name, never by a prefix or a case fold.
        assert_eq!(containment_line(Some("rockyd-syntax-notes-0")), None);
        assert_eq!(containment_line(Some("Rockyd-syntax-notes")), None);
        assert_eq!(containment_line(Some("rockyd-syntax-note")), None);
        assert_eq!(containment_line(Some("rocky-card-worker-")), None);
        assert_eq!(containment_line(Some("main")), None);
        assert_eq!(containment_line(None), None);
    }

    #[test]
    fn failed_rotation_backs_off_during_cooldown_and_recovers() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("rockyd.log");
        let backup = path.with_extension("log.1");
        let log = RotatingLog::new_with_cooldown(&path, Duration::from_secs(60));

        // Fill past ROTATE_AT and block backup path with a non-empty directory so rename fails.
        log.line(&"x".repeat(1024 * 1024));
        fs::create_dir(&backup).unwrap();
        fs::write(backup.join("blocker"), b"busy").unwrap();

        log.line("first-while-blocked");
        log.line("second-while-blocked");
        log.line("third-while-blocked");

        {
            let state = log.state.lock().unwrap();
            assert_eq!(
                state.rotate_attempts, 1,
                "cooldown should prevent retrying rotation on every line"
            );
            assert!(state.rotate_cooldown_until.is_some());
        }
        let contents = fs::read_to_string(&path).unwrap();
        assert!(contents.contains("first-while-blocked\n"));
        assert!(contents.contains("third-while-blocked\n"));

        // Clear the blocker and expire the cooldown; next line rotates cleanly.
        fs::remove_dir_all(&backup).unwrap();
        {
            let mut state = log.state.lock().unwrap();
            state.rotate_cooldown_until = Some(Instant::now() - Duration::from_secs(1));
        }

        log.line("after-recovery");
        {
            let state = log.state.lock().unwrap();
            assert_eq!(state.rotate_attempts, 2);
            assert!(state.rotate_cooldown_until.is_none());
        }
        assert!(backup.is_file());
        assert_eq!(fs::read_to_string(&path).unwrap(), "after-recovery\n");
    }
}
