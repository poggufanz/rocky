//! Bounded loader for installed syntax dictionary packs.
//!
//! The daemon reads `~/.rocky/packs/installed.json` and the two data files of
//! each pack named there. Every read is capped, every path component is checked
//! before it is joined, and pinned packs are verified against the lock embedded
//! at build time before their bytes are parsed. A pack that fails any check is
//! dropped with one bounded log line; the daemon keeps running with the packs
//! that still pass.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use rocky_facts::{Lang, PackLanguage, SyntaxConceptId, pack_language_for};
use rocky_proto::pipe::{GlossaryEntry, LocalizedText, PackInfo, SyntaxGlossary};
use serde::Deserialize;
use sha2::{Digest, Sha256};

/// The bundled lock pinning every released pack file.
pub const PACK_LOCK: &str = include_str!("../../../packs/packs.lock.json");

/// One pack JSON file is read at most this many bytes.
pub const MAX_PACK_JSON_BYTES: u64 = 64 * 1024;

const MARKER_FILE: &str = "installed.json";
const MANIFEST_FILE: &str = "manifest.json";
const CONCEPTS_FILE: &str = "concepts.json";
const DEV_VERSION: &str = "dev";
const MAX_LOG_LABEL_CHARS: usize = 96;
const MAX_LOG_REASON_CHARS: usize = 200;
const CAUSAL_WORDS: [&str; 3] = ["fixed by", "caused", "because"];

/// The pack languages the daemon can annotate right now.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct PackCoverage {
    typescript: bool,
    rust: bool,
    /// Bit per supported syntax concept wire id, so a pack release that predates a concept
    /// never selects a line or note that release cannot explain.
    concepts: u128,
    /// Bit per concept whose installed pack carries a recall question.
    recall: u128,
}

impl PackCoverage {
    /// Coverage of both bundled pack languages, for callers that gate elsewhere.
    pub const fn all() -> Self {
        Self {
            typescript: true,
            rust: true,
            concepts: u128::MAX,
            recall: u128::MAX,
        }
    }

    /// Whether a file of `lang` has an installed pack.
    pub fn covers(self, lang: Lang) -> bool {
        match pack_language_for(lang) {
            Some(PackLanguage::Typescript) => self.typescript,
            Some(PackLanguage::Rust) => self.rust,
            None => false,
        }
    }

    /// Whether an installed pack carries the concept with this wire id.
    pub fn covers_concept(self, wire: u8) -> bool {
        u32::from(wire) < u128::BITS && (self.concepts & (1u128 << wire)) != 0
    }

    /// Whether the installed pack carries a recall question for this wire id.
    pub fn has_recall(self, wire: u8) -> bool {
        u32::from(wire) < u128::BITS && (self.recall & (1u128 << wire)) != 0
    }

    fn with(self, pack: PackLanguage) -> Self {
        match pack {
            PackLanguage::Typescript => Self {
                typescript: true,
                ..self
            },
            PackLanguage::Rust => Self { rust: true, ..self },
        }
    }

    /// Marks `pack` covered and records exactly the concepts its loaded entries carry.
    fn with_entries(self, pack: PackLanguage, entries: &[GlossaryEntry]) -> Self {
        let mut coverage = self.with(pack);
        for entry in entries {
            if entry.concept < u128::BITS as u8 {
                coverage.concepts |= 1u128 << entry.concept;
                if entry.recall.is_some() {
                    coverage.recall |= 1u128 << entry.concept;
                }
            }
        }
        coverage
    }
}

/// The installed packs and the glossary they serve.
#[derive(Debug, Clone, Default)]
pub struct InstalledPacks {
    coverage: PackCoverage,
    glossary: SyntaxGlossary,
    marker: Option<MarkerStamp>,
}

/// Identity of `installed.json` at load time, so a tick can notice a rewrite.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct MarkerStamp {
    modified: Option<SystemTime>,
    len: u64,
}

impl InstalledPacks {
    /// Loads every installed pack. The second value holds bounded log lines.
    pub fn load(rocky_home: &Path) -> (Self, Vec<String>) {
        let dir = packs_dir(rocky_home);
        let marker_path = dir.join(MARKER_FILE);
        let mut installed = Self::default();
        let mut logs = Vec::new();

        match require_real_optional_dir(&dir, "packs") {
            Ok(true) => {}
            Ok(false) => return (installed, logs),
            Err(reason) => {
                logs.push(refusal_line("packs", &reason));
                return (installed, logs);
            }
        }
        installed.marker = marker_stamp(&dir);

        let bytes = match read_json(&marker_path) {
            Ok(Some(bytes)) => bytes,
            Ok(None) => return (installed, logs),
            Err(reason) => {
                logs.push(refusal_line(MARKER_FILE, &reason));
                return (installed, logs);
            }
        };
        let marker = match serde_json::from_slice::<MarkerFile>(&bytes) {
            Ok(marker) if marker.schema == 1 => marker,
            Ok(_) => {
                logs.push(refusal_line(MARKER_FILE, "schema must be 1"));
                return (installed, logs);
            }
            Err(error) => {
                logs.push(refusal_line(
                    MARKER_FILE,
                    &format!("cannot parse ({error})"),
                ));
                return (installed, logs);
            }
        };

        let mut lock: Option<PackLock> = None;
        for (id, record) in marker.packs {
            let Some(pack) = pack_language(&id) else {
                logs.push(refusal_line(
                    &format!("{id}@{}", record.version),
                    "unknown pack id",
                ));
                continue;
            };
            let label = format!("{id}@{}", record.version);
            let version_ok = if record.pinned {
                is_version(&record.version)
            } else {
                record.version == DEV_VERSION
            };
            if !version_ok {
                let reason = if record.pinned {
                    "pinned packs need a released version"
                } else {
                    "unpinned packs live in the dev directory"
                };
                logs.push(refusal_line(&label, reason));
                continue;
            }

            let pack_dir = match pack_version_dir(&dir, &id, &record.version) {
                Ok(pack_dir) => pack_dir,
                Err(reason) => {
                    logs.push(refusal_line(&label, &reason));
                    continue;
                }
            };
            match load_pack(
                pack,
                &id,
                &record.version,
                record.pinned,
                &pack_dir,
                &mut lock,
            ) {
                Ok(entries) => {
                    installed.coverage = installed.coverage.with_entries(pack, &entries);
                    installed.glossary.packs.push(PackInfo {
                        id,
                        version: record.version,
                        pinned: record.pinned,
                    });
                    installed.glossary.entries.extend(entries);
                }
                Err(reason) => logs.push(refusal_line(&label, &reason)),
            }
        }
        (installed, logs)
    }

    /// Whether a file of `lang` has an installed pack.
    pub fn covers(&self, lang: Lang) -> bool {
        self.coverage.covers(lang)
    }

    /// The served dictionary: installed pack metadata and every entry.
    pub fn glossary(&self) -> SyntaxGlossary {
        self.glossary.clone()
    }

    /// The languages this load can annotate, cheap to move to a query worker.
    pub fn coverage(&self) -> PackCoverage {
        self.coverage
    }

    /// Whether the installed marker or its availability changed since this load.
    pub fn changed_since_load(&self, rocky_home: &Path) -> bool {
        marker_stamp(&packs_dir(rocky_home)) != self.marker
    }
}

/// The content rules every pack must pass, pinned or not.
///
/// `label` is copied into each entry's `pack`, in `"<id>@<version>"` form.
pub fn validate_concepts(
    pack: PackLanguage,
    label: &str,
    json: &str,
) -> Result<Vec<GlossaryEntry>, String> {
    let file: ConceptsFile = serde_json::from_str(json)
        .map_err(|error| format!("concepts.json cannot parse ({error})"))?;
    if file.schema != 1 {
        return Err("concepts.json schema must be 1".to_string());
    }

    let mut seen = BTreeSet::new();
    let mut entries = Vec::with_capacity(file.entries.len());
    for raw in file.entries {
        let concept = SyntaxConceptId::from_key(&raw.key)
            .ok_or_else(|| format!("unknown key {:?}", raw.key))?;
        if concept.pack_language() != pack {
            return Err(format!(
                "key {:?} belongs to the {} pack",
                raw.key,
                concept.pack_language().id()
            ));
        }
        if !seen.insert(raw.key.clone()) {
            return Err(format!("duplicate key {:?}", raw.key));
        }

        for (field, text) in [
            ("title", &raw.title),
            ("summary", &raw.summary),
            ("best_practice", &raw.best_practice),
        ] {
            for (lang, value) in [("en", &text.en), ("id", &text.id)] {
                if value.trim().is_empty() {
                    return Err(format!("{field}.{lang} needs text"));
                }
                if has_causal_word(value) {
                    return Err(format!("{field}.{lang} contains causal wording"));
                }
            }
        }
        if raw.summary.en.chars().count() > 160 {
            return Err("summary.en is longer than 160 characters".to_string());
        }
        if raw.summary.id.chars().count() > 160 {
            return Err("summary.id is longer than 160 characters".to_string());
        }
        if !raw.link.starts_with("https://") {
            return Err(format!("link for {:?} must start with https://", raw.key));
        }
        if let Some(recall) = &raw.recall {
            for (lang, value) in [("en", &recall.en), ("id", &recall.id)] {
                if value.trim().is_empty() {
                    return Err(format!("recall.{lang} needs text"));
                }
                if !value.ends_with('?') {
                    return Err(format!("recall.{lang} must end with ?"));
                }
                if has_causal_word(value) {
                    return Err(format!("recall.{lang} contains causal wording"));
                }
                if value.chars().count() > 160 {
                    return Err(format!("recall.{lang} is longer than 160 characters"));
                }
            }
        }

        entries.push(GlossaryEntry {
            concept: concept.wire_id(),
            pack: label.to_string(),
            title: raw.title,
            summary: raw.summary,
            best_practice: raw.best_practice,
            recall: raw.recall,
            link: raw.link,
        });
    }
    Ok(entries)
}

fn packs_dir(rocky_home: &Path) -> PathBuf {
    rocky_home.join("packs")
}

/// Rejects symlinks and Windows reparse points, including junctions.
fn is_symlink_or_reparse(metadata: &fs::Metadata) -> bool {
    if metadata.file_type().is_symlink() {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
        if metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return true;
        }
    }
    false
}

fn is_real_dir(metadata: &fs::Metadata) -> bool {
    !is_symlink_or_reparse(metadata) && metadata.file_type().is_dir()
}

/// A component directory must be real, and a missing one is reported separately
/// so the packs root can stay quiet when nothing is installed.
fn require_real_optional_dir(path: &Path, label: &str) -> Result<bool, String> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if is_real_dir(&metadata) => Ok(true),
        Ok(_) => Err(format!("{label} is not a regular directory")),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(format!("cannot stat {label} ({})", error.kind())),
    }
}

fn require_real_dir(path: &Path, label: &str) -> Result<(), String> {
    match require_real_optional_dir(path, label)? {
        true => Ok(()),
        false => Err(format!("{label} is missing")),
    }
}

/// Resolve `<packs>/<id>/<version>` only when every component is a real
/// directory, so a link can never redirect the reads below it.
fn pack_version_dir(packs_dir: &Path, id: &str, version: &str) -> Result<PathBuf, String> {
    let id_dir = packs_dir.join(id);
    require_real_dir(&id_dir, "pack directory")?;
    let version_dir = id_dir.join(version);
    require_real_dir(&version_dir, "version directory")?;
    Ok(version_dir)
}

fn marker_stamp(dir: &Path) -> Option<MarkerStamp> {
    if !matches!(require_real_optional_dir(dir, "packs"), Ok(true)) {
        return None;
    }
    let metadata = fs::symlink_metadata(dir.join(MARKER_FILE)).ok()?;
    Some(MarkerStamp {
        modified: metadata.modified().ok(),
        len: metadata.len(),
    })
}

/// Refuses a pack id outside the two compiled pack languages. Returns the pack
/// whose directory may then be joined, which is also the safe path component.
fn pack_language(id: &str) -> Option<PackLanguage> {
    [PackLanguage::Typescript, PackLanguage::Rust]
        .into_iter()
        .find(|pack| pack.id() == id)
}

/// A released version is exactly three numeric dot-separated components.
fn is_version(version: &str) -> bool {
    let mut parts = version.split('.');
    let (Some(major), Some(minor), Some(patch), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return false;
    };
    [major, minor, patch]
        .iter()
        .all(|part| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit()))
}

fn load_pack(
    pack: PackLanguage,
    id: &str,
    version: &str,
    pinned: bool,
    dir: &Path,
    lock: &mut Option<PackLock>,
) -> Result<Vec<GlossaryEntry>, String> {
    check_layout(dir)?;
    let manifest = read_required(&dir.join(MANIFEST_FILE))?;
    let concepts = read_required(&dir.join(CONCEPTS_FILE))?;
    if pinned {
        let lock = lock.get_or_insert_with(|| {
            serde_json::from_str(PACK_LOCK).expect("the bundled pack lock parses")
        });
        verify_pinned(lock, id, version, &manifest, &concepts)?;
    }
    validate_manifest(&manifest, id, version, pinned)?;
    let concepts = std::str::from_utf8(&concepts)
        .map_err(|_| "concepts.json is not valid UTF-8".to_string())?;
    validate_concepts(pack, &format!("{id}@{version}"), concepts)
}

/// Pack directories are data only: two regular files, nothing else.
fn check_layout(dir: &Path) -> Result<(), String> {
    require_real_dir(dir, "version directory")?;
    let entries = fs::read_dir(dir)
        .map_err(|error| format!("cannot list version directory ({})", error.kind()))?;
    let mut names = BTreeSet::new();
    for entry in entries {
        let entry =
            entry.map_err(|error| format!("cannot list version directory ({})", error.kind()))?;
        let name = entry
            .file_name()
            .into_string()
            .map_err(|_| "file name is not UTF-8".to_string())?;
        let file_type = entry
            .file_type()
            .map_err(|error| format!("cannot stat {name} ({})", error.kind()))?;
        if !file_type.is_file() {
            return Err(format!("{name} is not a regular file"));
        }
        names.insert(name);
    }
    let expected = BTreeSet::from([MANIFEST_FILE.to_string(), CONCEPTS_FILE.to_string()]);
    if names != expected {
        let found = if names.is_empty() {
            "nothing".to_string()
        } else {
            names.into_iter().collect::<Vec<_>>().join(", ")
        };
        return Err(format!(
            "version directory must contain exactly manifest.json and concepts.json; found {found}"
        ));
    }
    Ok(())
}

fn validate_manifest(bytes: &[u8], id: &str, version: &str, pinned: bool) -> Result<(), String> {
    let manifest: Manifest = serde_json::from_slice(bytes)
        .map_err(|error| format!("manifest.json cannot parse ({error})"))?;
    if manifest.schema != 1 {
        return Err("manifest.json schema must be 1".to_string());
    }
    if manifest.id != id {
        return Err(format!(
            "manifest.json id {:?} does not match the pack directory",
            manifest.id
        ));
    }
    if pinned && manifest.version != version {
        return Err(format!(
            "manifest.json version {:?} does not match the installed version",
            manifest.version
        ));
    }
    if manifest.files.len() != 1 || manifest.files[0] != CONCEPTS_FILE {
        return Err(format!(
            "manifest.json files must be exactly [\"{CONCEPTS_FILE}\"]"
        ));
    }
    Ok(())
}

fn verify_pinned(
    lock: &PackLock,
    id: &str,
    version: &str,
    manifest: &[u8],
    concepts: &[u8],
) -> Result<(), String> {
    if lock.schema != 1 {
        return Err("bundled lock schema must be 1".to_string());
    }
    let Some(pack) = lock.packs.get(id) else {
        return Err("pack is not in the bundled lock".to_string());
    };
    let Some(files) = pack.versions.get(version) else {
        return Err("version is not in the bundled lock".to_string());
    };
    let expected: BTreeSet<&str> = [MANIFEST_FILE, CONCEPTS_FILE].into_iter().collect();
    let found: BTreeSet<&str> = files.keys().map(String::as_str).collect();
    if found != expected {
        return Err("bundled lock lists unexpected files".to_string());
    }
    if sha256_hex(manifest) != files[MANIFEST_FILE] {
        return Err("manifest.json sha256 does not match the lock".to_string());
    }
    if sha256_hex(concepts) != files[CONCEPTS_FILE] {
        return Err("concepts.json sha256 does not match the lock".to_string());
    }
    Ok(())
}

fn read_required(path: &Path) -> Result<Vec<u8>, String> {
    match read_json(path)? {
        Some(bytes) => Ok(bytes),
        None => Err(format!(
            "{} is missing",
            path.file_name()
                .and_then(|name| name.to_str())
                .unwrap_or("file")
        )),
    }
}

/// Reads one JSON file as bytes, refusing non-regular files and oversized data.
fn read_json(path: &Path) -> Result<Option<Vec<u8>>, String> {
    let metadata = match fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(format!("cannot stat ({})", error.kind())),
    };
    if !metadata.is_file() {
        return Err("is not a regular file".to_string());
    }
    if metadata.len() > MAX_PACK_JSON_BYTES {
        return Err(too_large());
    }
    let file = File::open(path).map_err(|error| format!("cannot open ({})", error.kind()))?;
    let mut bytes = Vec::new();
    file.take(MAX_PACK_JSON_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| format!("cannot read ({})", error.kind()))?;
    if bytes.len() as u64 > MAX_PACK_JSON_BYTES {
        return Err(too_large());
    }
    Ok(Some(bytes))
}

fn too_large() -> String {
    format!("is larger than {MAX_PACK_JSON_BYTES} bytes")
}

fn sha256_hex(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

fn has_causal_word(text: &str) -> bool {
    let lowered = text.to_lowercase();
    CAUSAL_WORDS.iter().any(|word| lowered.contains(word))
}

fn refusal_line(label: &str, reason: &str) -> String {
    format!(
        "syntax-pack: {} refused: {}",
        bounded_one_line(label, MAX_LOG_LABEL_CHARS),
        bounded_one_line(reason, MAX_LOG_REASON_CHARS)
    )
}

/// Keeps one log line one line: control characters become spaces and the text
/// is cut at a fixed number of characters.
fn bounded_one_line(text: &str, max_chars: usize) -> String {
    text.chars()
        .map(|ch| if ch.is_control() { ' ' } else { ch })
        .take(max_chars)
        .collect()
}

#[derive(Deserialize)]
struct MarkerFile {
    schema: u32,
    #[serde(default)]
    packs: BTreeMap<String, MarkerPack>,
}

#[derive(Deserialize)]
struct MarkerPack {
    version: String,
    #[serde(default)]
    pinned: bool,
}

#[derive(Deserialize)]
struct PackLock {
    schema: u32,
    packs: BTreeMap<String, LockedPack>,
}

#[derive(Deserialize)]
struct LockedPack {
    versions: BTreeMap<String, BTreeMap<String, String>>,
}

#[derive(Deserialize)]
struct Manifest {
    schema: u32,
    id: String,
    version: String,
    files: Vec<String>,
}

#[derive(Deserialize)]
struct ConceptsFile {
    schema: u32,
    entries: Vec<ConceptEntry>,
}

#[derive(Deserialize)]
struct ConceptEntry {
    key: String,
    title: LocalizedText,
    summary: LocalizedText,
    best_practice: LocalizedText,
    #[serde(default)]
    recall: Option<LocalizedText>,
    link: String,
}

#[cfg(test)]
mod tests;
