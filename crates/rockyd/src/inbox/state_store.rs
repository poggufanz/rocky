//! Append-only local state store for desktop inbox dismissals, snoozes, and feedback.
//!
//! Writes strictly to `<ROCKY_HOME>/inbox-state.jsonl` and never touches `memory.jsonl`.
//! Validates the full `ROCKY_HOME` ancestor chain against symlinks before every read or write.

use std::collections::HashMap;
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufRead, BufReader, BufWriter, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use rocky_proto::inbox::{InboxAction, InboxLane};
use rocky_proto::paths::inbox_state_path;
use serde::{Deserialize, Serialize};

/// Schema version for lines in `inbox-state.jsonl`.
pub const INBOX_STATE_VERSION: u32 = 1;

/// Maximum tail bytes read from `inbox-state.jsonl` (2 MiB).
pub const MAX_INBOX_STATE_BYTES: u64 = 2 * 1024 * 1024;

/// File size threshold (1.5 MiB) that triggers compaction before hitting [`MAX_INBOX_STATE_BYTES`].
const COMPACT_INBOX_STATE_BYTES: u64 = (MAX_INBOX_STATE_BYTES * 3) / 4;

static INBOX_TMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Default snooze duration when the client omits `snooze_ms` (4 hours).
pub const DEFAULT_SNOOZE_MS: u64 = 4 * 60 * 60 * 1000;

/// Minimum allowed snooze duration (5 minutes).
pub const MIN_SNOOZE_MS: u64 = 5 * 60 * 1000;

/// Maximum allowed snooze duration (7 days).
pub const MAX_SNOOZE_MS: u64 = 7 * 24 * 60 * 60 * 1000;

/// Maximum UTF-8 byte length stored for an optional user feedback reason.
pub const MAX_REASON_BYTES: usize = 256;

/// One append-only record stored in `<ROCKY_HOME>/inbox-state.jsonl`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InboxStateRecord {
    pub v: u32,
    pub ts_ms: u64,
    pub item_id: String,
    pub lane: InboxLane,
    pub action: InboxAction,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason_code: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snoozed_until_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// Latest folded state for one `(lane, item_id)` pair.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FoldedItemState {
    Acknowledged,
    NotUseful,
    Snoozed(u64),
}

/// Folded view of `<ROCKY_HOME>/inbox-state.jsonl`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FoldedInboxState {
    items: HashMap<(InboxLane, String), FoldedItemState>,
    not_useful_counts: HashMap<(InboxLane, String), u32>,
}

impl FoldedInboxState {
    /// Applies one state record in append order.
    pub fn apply(&mut self, record: &InboxStateRecord) {
        if record.v != INBOX_STATE_VERSION || record.item_id.is_empty() {
            return;
        }
        let key = (record.lane, record.item_id.clone());
        match record.action {
            InboxAction::Acknowledge => {
                self.items.insert(key, FoldedItemState::Acknowledged);
            }
            InboxAction::NotUseful => {
                let already_not_useful =
                    matches!(self.items.get(&key), Some(FoldedItemState::NotUseful));
                self.items.insert(key, FoldedItemState::NotUseful);
                if !already_not_useful {
                    let reason_key = record
                        .reason_code
                        .as_deref()
                        .filter(|s| !s.is_empty())
                        .unwrap_or("unspecified")
                        .to_string();
                    *self
                        .not_useful_counts
                        .entry((record.lane, reason_key))
                        .or_insert(0) += 1;
                }
            }
            InboxAction::Snooze => {
                if let Some(until) = record.snoozed_until_ms {
                    self.items.insert(key, FoldedItemState::Snoozed(until));
                }
            }
            InboxAction::Accept | InboxAction::Promote | InboxAction::Retire => {}
        }
    }

    /// Returns the folded state for `(lane, item_id)`.
    pub fn item_state(&self, lane: InboxLane, item_id: &str) -> Option<FoldedItemState> {
        self.items.get(&(lane, item_id.to_string())).copied()
    }

    /// Whether the item is permanently dismissed (`acknowledge` or `not_useful`).
    pub fn is_dismissed(&self, lane: InboxLane, item_id: &str) -> bool {
        matches!(
            self.item_state(lane, item_id),
            Some(FoldedItemState::Acknowledged | FoldedItemState::NotUseful)
        )
    }

    /// Returns `Some(until_ms)` when the item is snoozed past `now_ms`.
    /// Expired snoozes (`until_ms <= now_ms`) return `None` so items resurface automatically.
    pub fn active_snooze_until(&self, lane: InboxLane, item_id: &str, now_ms: u64) -> Option<u64> {
        match self.item_state(lane, item_id) {
            Some(FoldedItemState::Snoozed(until)) if until > now_ms => Some(until),
            _ => None,
        }
    }

    /// Local count of `not_useful` feedback entries recorded for `(lane, reason_code)`.
    pub fn not_useful_count(&self, lane: InboxLane, reason_code: &str) -> u32 {
        self.not_useful_counts
            .get(&(lane, reason_code.to_string()))
            .copied()
            .unwrap_or(0)
    }
}

/// Clamps an optional snooze duration to `[MIN_SNOOZE_MS, MAX_SNOOZE_MS]`, defaulting to 4 hours.
pub fn clamp_snooze_ms(snooze_ms: Option<u64>) -> u64 {
    snooze_ms
        .unwrap_or(DEFAULT_SNOOZE_MS)
        .clamp(MIN_SNOOZE_MS, MAX_SNOOZE_MS)
}

/// Sanitizes an optional user feedback reason to a single bounded UTF-8 line.
pub fn sanitize_reason(reason: Option<&str>) -> Option<String> {
    let raw = reason?;
    let mut cleaned = String::with_capacity(raw.len().min(MAX_REASON_BYTES));
    let mut prev_space = false;
    for ch in raw.chars() {
        let mapped = if ch.is_control() || ch.is_whitespace() {
            ' '
        } else {
            ch
        };
        if mapped == ' ' {
            if !cleaned.is_empty() && !prev_space {
                if cleaned.len() + 1 > MAX_REASON_BYTES {
                    break;
                }
                cleaned.push(' ');
                prev_space = true;
            }
        } else {
            if cleaned.len() + mapped.len_utf8() > MAX_REASON_BYTES {
                break;
            }
            cleaned.push(mapped);
            prev_space = false;
        }
    }
    let trimmed = cleaned.trim().to_string();
    (!trimmed.is_empty()).then_some(trimmed)
}

fn is_symlink_or_reparse(meta: &fs::Metadata) -> bool {
    if meta.file_type().is_symlink() {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
        if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return true;
        }
    }
    false
}

/// Validates the full `ROCKY_HOME` ancestor chain from root down to `rocky_home`
/// against symlinks, reparse points, and non-directory components.
///
/// Returns `Ok(true)` if `rocky_home` exists as a real directory, or `Ok(false)`
/// if `rocky_home` (or trailing descendants under an existing real ancestor) does
/// not exist yet.
pub fn validate_rocky_home_ancestors(rocky_home: &Path) -> io::Result<bool> {
    let resolved = std::path::absolute(rocky_home)?;
    let mut chain: Vec<PathBuf> = resolved.ancestors().map(Path::to_path_buf).collect();
    chain.reverse();

    let mut missing_started = false;
    let mut existing_count = 0usize;
    for dir in chain {
        match fs::symlink_metadata(&dir) {
            Err(err) if err.kind() == io::ErrorKind::NotFound => {
                if existing_count == 0 {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "Rocky home path must be a real directory",
                    ));
                }
                missing_started = true;
            }
            Err(err) => return Err(err),
            Ok(meta) => {
                if missing_started || is_symlink_or_reparse(&meta) || !meta.file_type().is_dir() {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "Rocky home path must not traverse symbolic links",
                    ));
                }
                existing_count += 1;
            }
        }
    }
    Ok(!missing_started)
}

fn ensure_real_rocky_home(rocky_home: &Path) -> io::Result<()> {
    if validate_rocky_home_ancestors(rocky_home)? {
        return Ok(());
    }
    let resolved = std::path::absolute(rocky_home)?;
    fs::create_dir_all(&resolved)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&resolved, fs::Permissions::from_mode(0o700));
    }
    if !validate_rocky_home_ancestors(&resolved)? {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Rocky home path must be a real directory",
        ));
    }
    Ok(())
}

fn open_nofollow_readonly(path: &Path) -> io::Result<File> {
    let meta = fs::symlink_metadata(path)?;
    if is_symlink_or_reparse(&meta) || !meta.file_type().is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "inbox state file must be a regular file",
        ));
    }
    let mut opts = OpenOptions::new();
    opts.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.custom_flags(libc::O_NOFOLLOW);
    }
    let file = opts.open(path)?;
    let opened = file.metadata()?;
    if !opened.file_type().is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "inbox state file must be a regular file",
        ));
    }
    Ok(file)
}

fn open_append_private(path: &Path) -> io::Result<File> {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            if is_symlink_or_reparse(&meta) || !meta.file_type().is_file() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "inbox state file must not be a symbolic link",
                ));
            }
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => {}
        Err(err) => return Err(err),
    }
    let mut opts = OpenOptions::new();
    opts.read(true).create(true).append(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600).custom_flags(libc::O_NOFOLLOW);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
        opts.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let file = opts.open(path)?;
    let meta = file.metadata()?;
    if is_symlink_or_reparse(&meta) || !meta.file_type().is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "inbox state file must be a regular file",
        ));
    }
    Ok(file)
}

fn create_unique_tmp_file(path: &Path) -> io::Result<(PathBuf, File)> {
    const MAX_ATTEMPTS: usize = 64;
    for _ in 0..MAX_ATTEMPTS {
        let seq = INBOX_TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let mut tmp = path.as_os_str().to_os_string();
        tmp.push(format!(".tmp.{}.{seq}", std::process::id()));
        let tmp_path = PathBuf::from(tmp);

        let mut opts = OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600).custom_flags(libc::O_NOFOLLOW);
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
            opts.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
        }

        match opts.open(&tmp_path) {
            Ok(file) => {
                let meta = file.metadata()?;
                if is_symlink_or_reparse(&meta) || !meta.file_type().is_file() {
                    drop(file);
                    let _ = fs::remove_file(&tmp_path);
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "temporary inbox state file must be a regular file",
                    ));
                }
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    file.set_permissions(fs::Permissions::from_mode(0o600))?;
                }
                return Ok((tmp_path, file));
            }
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "failed to allocate unique temporary inbox state file",
    ))
}

/// Reads and folds `<ROCKY_HOME>/inbox-state.jsonl` within [`MAX_INBOX_STATE_BYTES`].
pub fn read_inbox_state(rocky_home: &Path) -> io::Result<FoldedInboxState> {
    if !validate_rocky_home_ancestors(rocky_home)? {
        return Ok(FoldedInboxState::default());
    }
    let path = inbox_state_path(rocky_home);
    let mut file = match open_nofollow_readonly(&path) {
        Ok(file) => file,
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            return Ok(FoldedInboxState::default());
        }
        Err(err) => return Err(err),
    };

    let len = file.metadata()?.len();
    let tail_cut = len > MAX_INBOX_STATE_BYTES;
    let start = len.saturating_sub(MAX_INBOX_STATE_BYTES);
    let mut skip_first_line = false;
    if tail_cut {
        file.seek(SeekFrom::Start(start.saturating_sub(1)))?;
        let mut prev = [0u8; 1];
        if file.read(&mut prev)? == 1 && prev[0] != b'\n' {
            skip_first_line = true;
        }
    } else {
        file.seek(SeekFrom::Start(0))?;
    }

    let mut buf = Vec::with_capacity(len.min(MAX_INBOX_STATE_BYTES) as usize);
    file.take(MAX_INBOX_STATE_BYTES).read_to_end(&mut buf)?;

    let slice = if skip_first_line {
        match buf.iter().position(|&b| b == b'\n') {
            Some(pos) => &buf[pos + 1..],
            None => &[],
        }
    } else {
        &buf[..]
    };

    let mut folded = FoldedInboxState::default();
    for raw_line in slice.split(|&b| b == b'\n') {
        let trimmed = raw_line.trim_ascii();
        if trimmed.is_empty() {
            continue;
        }
        if let Ok(record) = serde_json::from_slice::<InboxStateRecord>(trimmed) {
            folded.apply(&record);
        }
    }
    Ok(folded)
}

/// Appends one record to `<ROCKY_HOME>/inbox-state.jsonl`, compacting folded
/// state before the file reaches [`MAX_INBOX_STATE_BYTES`].
pub fn append_inbox_state(rocky_home: &Path, record: &InboxStateRecord) -> io::Result<()> {
    append_inbox_state_with_threshold(rocky_home, record, COMPACT_INBOX_STATE_BYTES)
}

fn append_inbox_state_with_threshold(
    rocky_home: &Path,
    record: &InboxStateRecord,
    compact_threshold: u64,
) -> io::Result<()> {
    ensure_real_rocky_home(rocky_home)?;
    let path = inbox_state_path(rocky_home);
    let mut line = serde_json::to_vec(record).map_err(io::Error::other)?;
    line.push(b'\n');

    let final_len = {
        let mut file = open_append_private(&path)?;
        let existing_len = file.metadata()?.len();
        let mut buf = Vec::with_capacity(line.len() + 1);
        if existing_len > 0 {
            file.seek(SeekFrom::Start(existing_len - 1))?;
            let mut last = [0u8; 1];
            if file.read(&mut last)? == 1 && last[0] != b'\n' {
                buf.push(b'\n');
            }
        }
        buf.extend_from_slice(&line);
        file.write_all(&buf)?;
        file.flush()?;
        file.sync_all()?;
        file.metadata()?.len()
    };

    if final_len >= compact_threshold {
        let _ = compact_inbox_state(rocky_home, &path);
    }
    Ok(())
}

/// Folds `inbox-state.jsonl` down to the minimal set of records that reproduces
/// the exact same [`FoldedInboxState`] (latest per-item state and `not_useful`
/// counts) and replaces the file atomically via a synced unique temporary file.
fn compact_inbox_state(rocky_home: &Path, path: &Path) -> io::Result<()> {
    if !validate_rocky_home_ancestors(rocky_home)? {
        return Ok(());
    }

    let mut order: Vec<(InboxLane, String)> = Vec::new();
    let mut per_item: HashMap<(InboxLane, String), Vec<InboxStateRecord>> = HashMap::new();
    {
        let file = open_nofollow_readonly(path)?;
        let mut reader = BufReader::new(file);
        let mut buf = Vec::new();
        loop {
            buf.clear();
            let read = reader.read_until(b'\n', &mut buf)?;
            if read == 0 {
                break;
            }
            let trimmed = buf.trim_ascii();
            if trimmed.is_empty() {
                continue;
            }
            let Ok(record) = serde_json::from_slice::<InboxStateRecord>(trimmed) else {
                continue;
            };
            if record.v != INBOX_STATE_VERSION || record.item_id.is_empty() {
                continue;
            }
            let key = (record.lane, record.item_id.clone());
            match record.action {
                InboxAction::Acknowledge => {
                    let events = per_item.entry(key.clone()).or_insert_with(|| {
                        order.push(key);
                        Vec::new()
                    });
                    if matches!(
                        events.last().map(|r| r.action),
                        Some(InboxAction::Acknowledge | InboxAction::Snooze)
                    ) {
                        *events.last_mut().unwrap() = record;
                    } else {
                        events.push(record);
                    }
                }
                InboxAction::Snooze => {
                    if record.snoozed_until_ms.is_none() {
                        continue;
                    }
                    let events = per_item.entry(key.clone()).or_insert_with(|| {
                        order.push(key);
                        Vec::new()
                    });
                    if matches!(
                        events.last().map(|r| r.action),
                        Some(InboxAction::Acknowledge | InboxAction::Snooze)
                    ) {
                        *events.last_mut().unwrap() = record;
                    } else {
                        events.push(record);
                    }
                }
                InboxAction::NotUseful => {
                    let events = per_item.entry(key.clone()).or_insert_with(|| {
                        order.push(key);
                        Vec::new()
                    });
                    if matches!(
                        events.last().map(|r| r.action),
                        Some(InboxAction::NotUseful)
                    ) {
                        continue;
                    }
                    if events.len() == 1
                        && matches!(
                            events[0].action,
                            InboxAction::Acknowledge | InboxAction::Snooze
                        )
                    {
                        events[0] = record;
                    } else {
                        events.push(record);
                    }
                }
                InboxAction::Accept | InboxAction::Promote | InboxAction::Retire => {}
            }
        }
    }

    let (tmp_path, file) = create_unique_tmp_file(path)?;
    let write_res = (|| -> io::Result<()> {
        let mut writer = BufWriter::new(file);
        for key in &order {
            if let Some(events) = per_item.get(key) {
                for rec in events {
                    let bytes = serde_json::to_vec(rec).map_err(io::Error::other)?;
                    writer.write_all(&bytes)?;
                    writer.write_all(b"\n")?;
                }
            }
        }
        writer.flush()?;
        let file = writer.into_inner().map_err(|e| e.into_error())?;
        file.sync_all()
    })();
    if let Err(err) = write_res {
        let _ = fs::remove_file(&tmp_path);
        return Err(err);
    }

    let target_meta = fs::symlink_metadata(path)?;
    if is_symlink_or_reparse(&target_meta) || !target_meta.file_type().is_file() {
        let _ = fs::remove_file(&tmp_path);
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "inbox state file must be a regular file",
        ));
    }

    if let Err(err) = fs::rename(&tmp_path, path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(err);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    fn real_temp_dir() -> (TempDir, PathBuf) {
        let dir = TempDir::new().unwrap();
        let canonical = fs::canonicalize(dir.path()).unwrap();
        (dir, canonical)
    }

    #[test]
    fn snooze_clamps_bounds_and_defaults_to_four_hours() {
        assert_eq!(clamp_snooze_ms(None), DEFAULT_SNOOZE_MS);
        assert_eq!(clamp_snooze_ms(Some(1_000)), MIN_SNOOZE_MS);
        assert_eq!(clamp_snooze_ms(Some(u64::MAX)), MAX_SNOOZE_MS);
        assert_eq!(clamp_snooze_ms(Some(60 * 60 * 1000)), 60 * 60 * 1000);
    }

    #[test]
    fn snooze_expires_and_resurfaces_automatically() {
        let (_tmp, root) = real_temp_dir();
        let home = root.join("rocky-home");
        let rec = InboxStateRecord {
            v: INBOX_STATE_VERSION,
            ts_ms: 1_000,
            item_id: "risky:c1".into(),
            lane: InboxLane::RiskyChange,
            action: InboxAction::Snooze,
            reason_code: Some("error_handling_removed".into()),
            snoozed_until_ms: Some(1_000 + DEFAULT_SNOOZE_MS),
            reason: None,
        };
        append_inbox_state(&home, &rec).unwrap();

        let state = read_inbox_state(&home).unwrap();
        assert!(!state.is_dismissed(InboxLane::RiskyChange, "risky:c1"));
        assert_eq!(
            state.active_snooze_until(InboxLane::RiskyChange, "risky:c1", 1_000 + 60_000),
            Some(1_000 + DEFAULT_SNOOZE_MS)
        );
        // Once now >= snoozed_until_ms, item resurfaces automatically.
        assert_eq!(
            state.active_snooze_until(
                InboxLane::RiskyChange,
                "risky:c1",
                1_000 + DEFAULT_SNOOZE_MS
            ),
            None
        );
    }

    #[test]
    fn not_useful_persists_dismissal_and_tracks_false_positive_counts() {
        let (_tmp, root) = real_temp_dir();
        let home = root.join("rocky-home");
        for item in ["risky:c1", "risky:c2", "risky:c1"] {
            append_inbox_state(
                &home,
                &InboxStateRecord {
                    v: INBOX_STATE_VERSION,
                    ts_ms: 2_000,
                    item_id: item.into(),
                    lane: InboxLane::RiskyChange,
                    action: InboxAction::NotUseful,
                    reason_code: Some("dependency_changed".into()),
                    snoozed_until_ms: None,
                    reason: sanitize_reason(Some("Expected lockfile bump\nwith extra whitespace")),
                },
            )
            .unwrap();
        }

        let state = read_inbox_state(&home).unwrap();
        assert!(state.is_dismissed(InboxLane::RiskyChange, "risky:c1"));
        assert!(state.is_dismissed(InboxLane::RiskyChange, "risky:c2"));
        assert_eq!(
            state.not_useful_count(InboxLane::RiskyChange, "dependency_changed"),
            2
        );
        // Must never create memory.jsonl.
        assert!(!home.join("memory.jsonl").exists());
    }

    #[test]
    fn refuses_symlink_rocky_home_and_symlink_ancestor_chain() {
        let (_tmp, root) = real_temp_dir();
        let outside = root.join("outside");
        fs::create_dir(&outside).unwrap();
        let linked = root.join("linked-home");

        #[cfg(unix)]
        let link_res = std::os::unix::fs::symlink(&outside, &linked);
        #[cfg(windows)]
        let link_res = {
            // Directory junctions work without elevated privileges on Windows.
            std::process::Command::new("cmd")
                .args([
                    "/C",
                    "mklink",
                    "/J",
                    &linked.to_string_lossy(),
                    &outside.to_string_lossy(),
                ])
                .output()
                .and_then(|out| {
                    if out.status.success() {
                        Ok(())
                    } else {
                        Err(io::Error::other("mklink /J failed"))
                    }
                })
        };
        if link_res.is_err() {
            return;
        }

        let rec = InboxStateRecord {
            v: INBOX_STATE_VERSION,
            ts_ms: 1_000,
            item_id: "risky:c1".into(),
            lane: InboxLane::RiskyChange,
            action: InboxAction::Acknowledge,
            reason_code: None,
            snoozed_until_ms: None,
            reason: None,
        };
        assert!(append_inbox_state(&linked, &rec).is_err());
        assert!(!outside.join("inbox-state.jsonl").exists());

        // Symlinked ancestor directory with a real nested child must also be refused.
        let nested_real = outside.join("rocky");
        fs::create_dir(&nested_real).unwrap();
        let nested_via_link = linked.join("rocky");
        assert!(append_inbox_state(&nested_via_link, &rec).is_err());
        assert!(read_inbox_state(&nested_via_link).is_err());
        assert!(!nested_real.join("inbox-state.jsonl").exists());
    }

    #[test]
    fn sanitize_reason_strips_controls_and_bounds_bytes() {
        assert_eq!(sanitize_reason(Some("  \n\t  ")), None);
        assert_eq!(
            sanitize_reason(Some("Line 1\nLine 2\t\x1b[31mred")),
            Some("Line 1 Line 2 [31mred".to_string())
        );
        let long = "a".repeat(MAX_REASON_BYTES + 100);
        assert_eq!(
            sanitize_reason(Some(&long)).unwrap().len(),
            MAX_REASON_BYTES
        );
    }

    #[test]
    fn append_recovers_from_torn_trailing_line_without_newline() {
        let (_tmp, root) = real_temp_dir();
        let home = root.join("rocky-home");
        fs::create_dir_all(&home).unwrap();
        let path = inbox_state_path(&home);

        // Simulate a crash leaving a partial JSON line with no trailing newline.
        fs::write(
            &path,
            br#"{"v":1,"ts_ms":1000,"item_id":"torn:1","lane":"risky_change""#,
        )
        .unwrap();

        let next = InboxStateRecord {
            v: INBOX_STATE_VERSION,
            ts_ms: 2_000,
            item_id: "risky:after-torn".into(),
            lane: InboxLane::RiskyChange,
            action: InboxAction::Acknowledge,
            reason_code: None,
            snoozed_until_ms: None,
            reason: None,
        };
        append_inbox_state(&home, &next).unwrap();

        let state = read_inbox_state(&home).unwrap();
        assert!(state.is_dismissed(InboxLane::RiskyChange, "risky:after-torn"));
        assert!(!state.is_dismissed(InboxLane::RiskyChange, "torn:1"));
    }

    #[test]
    fn compaction_preserves_dismissals_and_not_useful_counts_before_two_mib() {
        let (_tmp, root) = real_temp_dir();
        let home = root.join("rocky-home");

        // Record permanent dismissals and not_useful feedback first, then flood with repeated snoozes.
        append_inbox_state_with_threshold(
            &home,
            &InboxStateRecord {
                v: INBOX_STATE_VERSION,
                ts_ms: 1_000,
                item_id: "early-ack".into(),
                lane: InboxLane::RiskyChange,
                action: InboxAction::Acknowledge,
                reason_code: None,
                snoozed_until_ms: None,
                reason: None,
            },
            4096,
        )
        .unwrap();

        for (item, reason_code) in [
            ("nu-1", "dependency_changed"),
            ("nu-1", "other_ignored_duplicate"),
            ("nu-2", "dependency_changed"),
            ("nu-then-ack", "error_handling_removed"),
        ] {
            append_inbox_state_with_threshold(
                &home,
                &InboxStateRecord {
                    v: INBOX_STATE_VERSION,
                    ts_ms: 1_500,
                    item_id: item.into(),
                    lane: InboxLane::RiskyChange,
                    action: InboxAction::NotUseful,
                    reason_code: Some(reason_code.into()),
                    snoozed_until_ms: None,
                    reason: None,
                },
                4096,
            )
            .unwrap();
        }
        // Acknowledge an item that was previously marked not_useful: count must still be preserved.
        append_inbox_state_with_threshold(
            &home,
            &InboxStateRecord {
                v: INBOX_STATE_VERSION,
                ts_ms: 1_600,
                item_id: "nu-then-ack".into(),
                lane: InboxLane::RiskyChange,
                action: InboxAction::Acknowledge,
                reason_code: None,
                snoozed_until_ms: None,
                reason: None,
            },
            4096,
        )
        .unwrap();

        // Repeatedly snooze one item so total bytes exceed the compaction threshold many times over.
        for i in 0..80u64 {
            append_inbox_state_with_threshold(
                &home,
                &InboxStateRecord {
                    v: INBOX_STATE_VERSION,
                    ts_ms: 2_000 + i,
                    item_id: "noisy-snooze".into(),
                    lane: InboxLane::RiskyChange,
                    action: InboxAction::Snooze,
                    reason_code: None,
                    snoozed_until_ms: Some(10_000 + i),
                    reason: Some("repeating snooze padding to trigger compaction".into()),
                },
                4096,
            )
            .unwrap();
        }

        let path = inbox_state_path(&home);
        let compacted_len = fs::metadata(&path).unwrap().len();
        assert!(
            compacted_len < 4096,
            "expected compacted file < 4096 bytes, got {compacted_len}"
        );

        let state = read_inbox_state(&home).unwrap();
        assert!(state.is_dismissed(InboxLane::RiskyChange, "early-ack"));
        assert!(state.is_dismissed(InboxLane::RiskyChange, "nu-1"));
        assert!(state.is_dismissed(InboxLane::RiskyChange, "nu-2"));
        assert_eq!(
            state.item_state(InboxLane::RiskyChange, "nu-then-ack"),
            Some(FoldedItemState::Acknowledged)
        );
        assert_eq!(
            state.not_useful_count(InboxLane::RiskyChange, "dependency_changed"),
            2
        );
        assert_eq!(
            state.not_useful_count(InboxLane::RiskyChange, "error_handling_removed"),
            1
        );
        assert_eq!(
            state.not_useful_count(InboxLane::RiskyChange, "other_ignored_duplicate"),
            0
        );
        assert_eq!(
            state.active_snooze_until(InboxLane::RiskyChange, "noisy-snooze", 5_000),
            Some(10_079)
        );
        assert!(!home.join("memory.jsonl").exists());
    }
}
