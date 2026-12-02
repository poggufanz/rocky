//! Local append-only log of syntax notes Desk actually showed.
//!
//! One JSON object per line records what the desk drew: a `shown` line for a rendered note, a
//! `revealed` line when the answer to a recall question was opened, and a `closed` line when
//! the note went away. The log holds the schema version, wire concept ids, the served pack
//! label, the mode, and the event time only: no code text, file paths, symbol names, card ids,
//! or note ids.
//!
//! Startup reads at most the last [`EXPOSURE_TAIL_BYTES`], so a log that grows for months stays
//! bounded. A torn line from a crash, a partial line at the read boundary, and a malformed line
//! are skipped without hiding the complete lines around them. Writing is append-only: a torn
//! final record is terminated before the next record, so it can never swallow the next append.

// ponytail: append-only, no rotation; bounded by Desk caps (≤8 notes/hour)

use std::collections::HashMap;
use std::fs::{self, File, OpenOptions};
use std::io::{ErrorKind, Read as _, Seek as _, SeekFrom, Write as _};
use std::path::{Path, PathBuf};

use rocky_proto::syntax::NoteMode;
use serde::{Deserialize, Serialize};

/// Most bytes read from the end of the log at startup.
pub const EXPOSURE_TAIL_BYTES: u64 = 1_048_576;

/// The only log schema this build accepts when reading, and the one it writes.
pub(crate) const EXPOSURE_VERSION: u32 = 1;

/// What the desk did with one note.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExposureKind {
    /// Desk drew the note.
    Shown,
    /// Desk opened the answer to a recall question.
    Revealed,
    /// Desk closed the note.
    Closed,
}

/// One line of the exposure log. Every field is required.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExposureLine {
    /// Log schema version.
    pub v: u32,
    /// When the event happened, in Unix milliseconds.
    pub ts: u64,
    pub kind: ExposureKind,
    /// The mode the desk drew.
    pub mode: NoteMode,
    /// Served pack label, for example `rust@1.2.0`.
    pub pack: String,
    /// Wire concept ids the note drew.
    pub concepts: Vec<u8>,
}

/// The log file and the latest `shown` time of every concept in its bounded tail.
pub struct ExposureLog {
    path: PathBuf,
    last_shown: HashMap<u8, u64>,
}

impl ExposureLog {
    /// Opens `<rocky_home>/syntax/exposure.jsonl` and loads the tail. Returns log lines to report
    /// (skipped malformed lines counted once, read errors).
    pub fn open(rocky_home: &Path) -> (ExposureLog, Vec<String>) {
        let path = rocky_home.join("syntax").join("exposure.jsonl");
        let (last_shown, report) = match load_tail(&path) {
            Ok(loaded) => loaded,
            Err(error) => (HashMap::new(), vec![format!("syntax-exposure: {error}")]),
        };
        (ExposureLog { path, last_shown }, report)
    }

    /// Latest `shown` time for a concept.
    pub fn last_shown(&self, concept: u8) -> Option<u64> {
        self.last_shown.get(&concept).copied()
    }

    /// Appends one line (creating `syntax/`), then updates `last_shown` for `Shown`.
    pub fn record(&mut self, line: &ExposureLine) -> Result<(), String> {
        if let Some(dir) = self.path.parent() {
            fs::create_dir_all(dir).map_err(|error| {
                format!(
                    "create directory failed path={} error={error}",
                    dir.display()
                )
            })?;
        }
        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .read(true)
            .open(&self.path)
            .map_err(|error| format!("open failed path={} error={error}", self.path.display()))?;
        let mut encoded =
            serde_json::to_vec(line).map_err(|error| format!("encode failed error={error}"))?;
        // A crash can leave the previous record unterminated. Start this record on its own
        // line, so the damaged line cannot swallow it.
        let torn = ends_without_newline(&mut file)
            .map_err(|error| format!("read failed path={} error={error}", self.path.display()))?;
        if torn {
            file.write_all(b"\n").map_err(|error| {
                format!("write failed path={} error={error}", self.path.display())
            })?;
        }
        encoded.push(b'\n');
        file.write_all(&encoded)
            .map_err(|error| format!("write failed path={} error={error}", self.path.display()))?;
        if line.kind == ExposureKind::Shown {
            for &concept in &line.concepts {
                let latest = self.last_shown.entry(concept).or_insert(line.ts);
                *latest = (*latest).max(line.ts);
            }
        }
        Ok(())
    }
}

/// Reads the bounded tail of `path` and rebuilds the latest `shown` time of every concept.
fn load_tail(path: &Path) -> Result<(HashMap<u8, u64>, Vec<String>), String> {
    let mut file = match File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == ErrorKind::NotFound => {
            return Ok((HashMap::new(), Vec::new()));
        }
        Err(error) => return Err(format!("open failed path={} error={error}", path.display())),
    };
    let len = file
        .metadata()
        .map_err(|error| format!("stat failed path={} error={error}", path.display()))?
        .len();
    let offset = len.saturating_sub(EXPOSURE_TAIL_BYTES);
    file.seek(SeekFrom::Start(offset))
        .map_err(|error| format!("seek failed path={} error={error}", path.display()))?;
    let mut bytes = Vec::new();
    // Stop at the budget even when the file keeps growing during the read.
    file.take(EXPOSURE_TAIL_BYTES)
        .read_to_end(&mut bytes)
        .map_err(|error| format!("read failed path={} error={error}", path.display()))?;
    Ok(parse_tail(&bytes, offset > 0))
}

/// Rebuilds the latest `shown` time from one tail read.
fn parse_tail(bytes: &[u8], bounded: bool) -> (HashMap<u8, u64>, Vec<String>) {
    let mut last_shown = HashMap::new();
    let mut malformed = 0usize;
    let mut lines = bytes.split(|byte| *byte == b'\n');
    // A bounded read starts mid-record unless the offset happens to land exactly on a line
    // start. Keep that first line only when it parses whole; a partial one is discarded
    // without counting it as corruption, because every bounded read cuts one.
    if bounded
        && let Some(first) = lines.next()
        && let Some(line) = parse_line(first)
    {
        apply_shown(&mut last_shown, &line);
    }
    for line in lines {
        if line.is_empty() {
            continue;
        }
        match parse_line(line) {
            Some(line) => apply_shown(&mut last_shown, &line),
            None => malformed = malformed.saturating_add(1),
        }
    }
    let mut report = Vec::new();
    if malformed > 0 {
        report.push(format!(
            "syntax-exposure: lines skipped malformed={malformed}"
        ));
    }
    (last_shown, report)
}

/// One complete line, only when it is the schema this build understands.
fn parse_line(bytes: &[u8]) -> Option<ExposureLine> {
    let line: ExposureLine = serde_json::from_slice(bytes).ok()?;
    (line.v == EXPOSURE_VERSION).then_some(line)
}

/// Charges one `shown` line to every concept it drew, keeping the latest timestamp.
fn apply_shown(last_shown: &mut HashMap<u8, u64>, line: &ExposureLine) {
    if line.kind != ExposureKind::Shown {
        return;
    }
    for &concept in &line.concepts {
        let latest = last_shown.entry(concept).or_insert(line.ts);
        *latest = (*latest).max(line.ts);
    }
}

/// Whether `file` holds at least one byte and does not end with a newline.
fn ends_without_newline(file: &mut File) -> std::io::Result<bool> {
    let len = file.metadata()?.len();
    if len == 0 {
        return Ok(false);
    }
    file.seek(SeekFrom::Start(len - 1))?;
    let mut last = [0u8; 1];
    file.read_exact(&mut last)?;
    Ok(last[0] != b'\n')
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::{Path, PathBuf};

    use rocky_proto::syntax::NoteMode;

    use super::{EXPOSURE_TAIL_BYTES, ExposureKind, ExposureLine, ExposureLog};

    fn line(
        ts: u64,
        kind: ExposureKind,
        mode: NoteMode,
        pack: &str,
        concepts: &[u8],
    ) -> ExposureLine {
        ExposureLine {
            v: 1,
            ts,
            kind,
            mode,
            pack: pack.to_string(),
            concepts: concepts.to_vec(),
        }
    }

    fn shown(ts: u64, concept: u8) -> ExposureLine {
        line(
            ts,
            ExposureKind::Shown,
            NoteMode::Explain,
            "rust@1.2.0",
            &[concept],
        )
    }

    fn log_path(home: &Path) -> PathBuf {
        home.join("syntax").join("exposure.jsonl")
    }

    fn write_log(home: &Path, bytes: &[u8]) {
        let path = log_path(home);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, bytes).unwrap();
    }

    fn json(line: &ExposureLine) -> String {
        serde_json::to_string(line).unwrap()
    }

    /// One JSON line padded with trailing spaces to exactly `bytes` long, newline included.
    fn padded_line(record: &ExposureLine, bytes: usize) -> Vec<u8> {
        let mut out = json(record).into_bytes();
        assert!(out.len() < bytes, "record does not fit");
        out.resize(bytes - 1, b' ');
        out.push(b'\n');
        out
    }

    #[test]
    fn line_serializes_exactly() {
        let line = ExposureLine {
            v: 1,
            ts: 5,
            kind: ExposureKind::Shown,
            mode: NoteMode::Recall,
            pack: "rust@1.2.0".to_string(),
            concepts: vec![35],
        };
        assert_eq!(
            json(&line),
            r#"{"v":1,"ts":5,"kind":"shown","mode":"recall","pack":"rust@1.2.0","concepts":[35]}"#
        );
    }

    #[test]
    fn open_missing_file_is_empty() {
        let home = tempfile::tempdir().unwrap();
        let (log, report) = ExposureLog::open(home.path());
        assert!(report.is_empty(), "{report:?}");
        assert_eq!(log.last_shown(35), None);
        assert!(!log_path(home.path()).exists());
    }

    #[test]
    fn record_creates_dir_and_appends() {
        let home = tempfile::tempdir().unwrap();
        let (mut log, report) = ExposureLog::open(home.path());
        assert!(report.is_empty(), "{report:?}");
        let first = shown(5, 35);
        let second = line(
            6,
            ExposureKind::Revealed,
            NoteMode::Recall,
            "rust@1.2.0",
            &[35],
        );
        log.record(&first).unwrap();
        log.record(&second).unwrap();
        assert_eq!(log.last_shown(35), Some(5));
        let text = fs::read_to_string(log_path(home.path())).unwrap();
        assert_eq!(text, format!("{}\n{}\n", json(&first), json(&second)));
    }

    #[test]
    fn reopen_restores_last_shown() {
        let home = tempfile::tempdir().unwrap();
        let (mut log, _) = ExposureLog::open(home.path());
        log.record(&shown(10, 0)).unwrap();
        log.record(&line(
            30,
            ExposureKind::Shown,
            NoteMode::Explain,
            "rust@1.2.0",
            &[34, 35],
        ))
        .unwrap();
        drop(log);
        let (log, report) = ExposureLog::open(home.path());
        assert!(report.is_empty(), "{report:?}");
        assert_eq!(log.last_shown(0), Some(10));
        assert_eq!(log.last_shown(34), Some(30));
        assert_eq!(log.last_shown(35), Some(30));
    }

    #[test]
    fn last_shown_keeps_the_maximum() {
        let home = tempfile::tempdir().unwrap();
        let later = shown(9, 35);
        let earlier = shown(4, 35);
        write_log(
            home.path(),
            format!("{}\n{}\n", json(&later), json(&earlier)).as_bytes(),
        );
        let (mut log, _) = ExposureLog::open(home.path());
        assert_eq!(log.last_shown(35), Some(9));
        let newer_reveal = line(
            99,
            ExposureKind::Revealed,
            NoteMode::Recall,
            "rust@1.2.0",
            &[35],
        );
        log.record(&newer_reveal).unwrap();
        assert_eq!(log.last_shown(35), Some(9));
        log.record(&shown(4, 35)).unwrap();
        assert_eq!(log.last_shown(35), Some(9));
    }

    #[test]
    fn truncated_last_line_and_garbage_are_skipped() {
        let home = tempfile::tempdir().unwrap();
        let first = shown(7, 1);
        let second = shown(8, 2);
        let torn =
            r#"{"v":1,"ts":9,"kind":"shown","mode":"explain","pack":"rust@1.2.0","concepts":[3]"#;
        let mut bytes = Vec::new();
        bytes.extend_from_slice(format!("{}\n", json(&first)).as_bytes());
        bytes.extend_from_slice(b"\xff\xfe not utf8 or json\n");
        bytes.extend_from_slice(format!("{}\n", json(&second)).as_bytes());
        bytes.extend_from_slice(torn.as_bytes());
        write_log(home.path(), &bytes);
        let (log, report) = ExposureLog::open(home.path());
        assert_eq!(log.last_shown(1), Some(7));
        assert_eq!(log.last_shown(2), Some(8));
        assert_eq!(log.last_shown(3), None);
        assert_eq!(report.len(), 1, "{report:?}");
        assert!(report[0].contains("malformed=2"), "{report:?}");
    }

    #[test]
    fn unsupported_version_is_not_read_as_schema_one() {
        let home = tempfile::tempdir().unwrap();
        let mut future = shown(8, 35);
        future.v = 2;
        write_log(home.path(), format!("{}\n", json(&future)).as_bytes());
        let (log, report) = ExposureLog::open(home.path());
        assert_eq!(log.last_shown(35), None);
        assert_eq!(report.len(), 1, "{report:?}");
        assert!(report[0].contains("malformed=1"), "{report:?}");
    }

    #[test]
    fn only_tail_is_read() {
        let home = tempfile::tempdir().unwrap();
        let old = shown(2, 21);
        let filler = shown(1, 7);
        let newest = shown(9_000_000, 20);
        let mut text = String::new();
        text.push_str(&json(&old));
        text.push('\n');
        text.push_str(&(format!("{}\n", json(&filler))).repeat(30_000));
        text.push_str(&json(&newest));
        text.push('\n');
        assert!(text.len() as u64 > EXPOSURE_TAIL_BYTES * 2);
        write_log(home.path(), text.as_bytes());
        let (log, report) = ExposureLog::open(home.path());
        assert_eq!(log.last_shown(20), Some(9_000_000));
        // The older concept sits in the first line, outside the bounded tail.
        assert_eq!(log.last_shown(21), None);
        assert!(report.is_empty(), "{report:?}");
    }

    #[test]
    fn tail_boundary_keeps_an_aligned_line() {
        let home = tempfile::tempdir().unwrap();
        let outside = shown(3, 23);
        let boundary = shown(4_242, 22);
        // The head is exactly 1000 bytes, so the tail starts exactly at the boundary line.
        let mut bytes = padded_line(&outside, 1000);
        bytes.extend_from_slice(&padded_line(&boundary, EXPOSURE_TAIL_BYTES as usize));
        write_log(home.path(), &bytes);
        let (log, report) = ExposureLog::open(home.path());
        assert_eq!(log.last_shown(22), Some(4_242));
        assert_eq!(log.last_shown(23), None);
        assert!(report.is_empty(), "{report:?}");
    }

    #[test]
    fn torn_final_record_does_not_swallow_the_next_append() {
        let home = tempfile::tempdir().unwrap();
        let complete = shown(5, 30);
        let torn =
            r#"{"v":1,"ts":6,"kind":"shown","mode":"explain","pack":"rust@1.2.0","concepts":[31]"#;
        write_log(
            home.path(),
            format!("{}\n{}", json(&complete), torn).as_bytes(),
        );
        let (mut log, _) = ExposureLog::open(home.path());
        assert_eq!(log.last_shown(30), Some(5));
        assert_eq!(log.last_shown(31), None);
        log.record(&shown(7, 32)).unwrap();
        assert_eq!(log.last_shown(32), Some(7));
        let (reopened, _) = ExposureLog::open(home.path());
        assert_eq!(reopened.last_shown(30), Some(5));
        assert_eq!(reopened.last_shown(31), None);
        assert_eq!(reopened.last_shown(32), Some(7));
        assert!(
            fs::read_to_string(log_path(home.path()))
                .unwrap()
                .ends_with(&format!("{}\n", json(&shown(7, 32))))
        );
    }

    #[test]
    fn record_failure_returns_err() {
        let home = tempfile::tempdir().unwrap();
        fs::create_dir_all(log_path(home.path())).unwrap();
        let (mut log, report) = ExposureLog::open(home.path());
        // A directory where the log file belongs is a read error, reported once.
        assert_eq!(report.len(), 1, "{report:?}");
        let error = log.record(&shown(5, 35)).unwrap_err();
        assert!(!error.is_empty());
        assert_eq!(log.last_shown(35), None);
    }
}
