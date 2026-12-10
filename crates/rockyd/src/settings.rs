//! The desk settings file: load, save, `set` validation, and the hook markers
//! the hook side reads.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use rocky_proto::paths::{cards_off_marker, tool_text_off_marker};
use rocky_proto::settings::{Lang, SETTINGS_VERSION, Settings};
use serde_json::Value;

static SETTINGS_TMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// What `load` found: settings to use, and whether the file was there but
/// unusable. An unreadable file is left byte-identical for a later `set`.
#[derive(Debug)]
pub struct Loaded {
    pub settings: Settings,
    pub unreadable: bool,
}

/// Reads the settings file. A missing file means defaults; any other read
/// error, parse error, wrong type, or unknown version means defaults with
/// `unreadable` set. Never writes.
pub fn load(path: &Path) -> Loaded {
    let broken = Loaded {
        settings: Settings::default(),
        unreadable: true,
    };
    match fs::read(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Loaded {
            settings: Settings::default(),
            unreadable: false,
        },
        Err(_) => broken,
        Ok(bytes) => match serde_json::from_slice::<Settings>(&bytes) {
            Ok(s) if s.v == SETTINGS_VERSION => Loaded {
                settings: s,
                unreadable: false,
            },
            _ => broken,
        },
    }
}

fn create_unique_tmp_file(path: &Path) -> io::Result<(PathBuf, File)> {
    const MAX_ATTEMPTS: usize = 64;
    for _ in 0..MAX_ATTEMPTS {
        let seq = SETTINGS_TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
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
                if !meta.file_type().is_file() {
                    drop(file);
                    let _ = fs::remove_file(&tmp_path);
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "temporary settings file is not a regular file",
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
        "failed to allocate unique temporary settings file",
    ))
}

/// Writes the settings file via a unique synced sibling temporary file and a
/// rename, creating the parent directory on first use.
pub fn save(path: &Path, s: &Settings) -> io::Result<()> {
    let bytes = serde_json::to_vec(s).map_err(io::Error::other)?;
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let (tmp, mut file) = create_unique_tmp_file(path)?;
    let write_res = (|| -> io::Result<()> {
        file.write_all(&bytes)?;
        file.flush()?;
        file.sync_all()
    })();
    drop(file);
    if let Err(err) = write_res {
        let _ = fs::remove_file(&tmp);
        return Err(err);
    }
    if let Err(err) = fs::rename(&tmp, path) {
        let _ = fs::remove_file(&tmp);
        return Err(err);
    }
    Ok(())
}

/// Applies one `set` request, returning the new settings or the wire error
/// string. `v` is not settable.
pub fn apply_set(s: &Settings, name: &str, value: &Value) -> Result<Settings, &'static str> {
    let mut next = s.clone();
    let b = |v: &Value| v.as_bool().ok_or("invalid value");
    let u = |v: &Value| {
        v.as_u64()
            .and_then(|n| u32::try_from(n).ok())
            .ok_or("invalid value")
    };
    match name {
        "subagent_tree" => next.subagent_tree = b(value)?,
        "history" => next.history = b(value)?,
        "tool_text" => next.tool_text = b(value)?,
        "cards" => next.cards = b(value)?,
        "notify_needs_you" => next.notify_needs_you = b(value)?,
        "notify_failed" => next.notify_failed = b(value)?,
        "notify_done" => next.notify_done = b(value)?,
        "autostart_asked" => next.autostart_asked = b(value)?,
        "translate_quotes" => next.translate_quotes = b(value)?,
        "syntax_notes_in_diff" => next.syntax_notes_in_diff = b(value)?,
        "syntax_notes_live" => next.syntax_notes_live = b(value)?,
        "onboarding_version" => next.onboarding_version = u(value)?,
        "onboarding_dismissed_version" => next.onboarding_dismissed_version = u(value)?,
        "lang" => {
            next.lang =
                serde_json::from_value::<Lang>(value.clone()).map_err(|_| "invalid value")?
        }
        _ => return Err("unknown setting"),
    }
    Ok(next)
}

/// Keeps `<home>/desk/tool-text-off` and `<home>/desk/cards-off` in step with
/// the settings: present while each setting is off, absent otherwise. Removing
/// a missing marker is fine.
pub fn sync_markers(home: &Path, s: &Settings) -> io::Result<()> {
    for (marker, on) in [
        (tool_text_off_marker(home), s.tool_text),
        (cards_off_marker(home), s.cards),
    ] {
        sync_off_marker(&marker, on)?;
    }
    Ok(())
}

fn sync_off_marker(marker: &Path, on: bool) -> io::Result<()> {
    if on {
        match fs::remove_file(marker) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        }
    } else {
        if let Some(parent) = marker.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(marker, [])
    }
}
