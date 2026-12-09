//! Tests for the installed syntax dictionary pack loader and its per-file coverage.

use std::fs;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::Duration;

use rocky_facts::{Lang, PackLanguage, SyntaxConceptId};
use rocky_proto::cards::{
    Block, BlockVia, CARD_VERSION, Card, CardStatus, Coverage, CoverageState, Importance,
};
use rocky_proto::pipe::{LocalizedText, PackInfo, ServerMsg};
use serde_json::{Value, json};

use super::{InstalledPacks, MAX_PACK_JSON_BYTES, validate_concepts};
use crate::cards::detail::build_block_diff_with;
use crate::cards::store::ObjectRead;

fn repo_version(id: &str, version: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../packs")
        .join(id)
        .join(version)
}

fn repo_pack(id: &str) -> PathBuf {
    repo_version(id, "1.0.0")
}

fn copy_pack(source: &Path, destination: &Path) {
    fs::create_dir_all(destination).unwrap();
    for name in ["manifest.json", "concepts.json"] {
        fs::copy(source.join(name), destination.join(name)).unwrap();
    }
}

/// Copies one bundled pack into `<home>/packs/<id>/<dir>`.
fn install(home: &Path, id: &str, dir: &str) {
    copy_pack(&repo_pack(id), &home.join("packs").join(id).join(dir));
}

/// Copies one released bundle into `<home>/packs/<id>/<version>`.
fn install_release(home: &Path, id: &str, version: &str) {
    copy_pack(
        &repo_version(id, version),
        &home.join("packs").join(id).join(version),
    );
}

fn marker_path(home: &Path) -> PathBuf {
    home.join("packs").join("installed.json")
}

fn write_marker(home: &Path, marker: &Value) {
    fs::create_dir_all(home.join("packs")).unwrap();
    fs::write(marker_path(home), marker.to_string()).unwrap();
}

fn pinned_marker(id: &str, version: &str) -> Value {
    json!({"schema": 1, "packs": {id: {"version": version, "pinned": true}}})
}

fn unpinned_marker(id: &str) -> Value {
    json!({"schema": 1, "packs": {id: {"version": "dev", "pinned": false}}})
}

fn concepts_path(home: &Path, id: &str, dir: &str) -> PathBuf {
    home.join("packs").join(id).join(dir).join("concepts.json")
}

fn entry(key: &str) -> Value {
    json!({
        "key": key,
        "title": {"en": "Optional property", "id": "Properti opsional"},
        "summary": {
            "en": "A property marked with ? may be absent from an object.",
            "id": "Properti bertanda ? boleh tidak ada pada objek.",
        },
        "best_practice": {
            "en": "Handle the missing value before using the property.",
            "id": "Tangani nilai yang tidak tersedia sebelum memakai properti.",
        },
        "link": "https://www.typescriptlang.org/docs/handbook/2/objects.html#optional-properties",
    })
}

fn concepts(entries: Vec<Value>) -> String {
    json!({"schema": 1, "entries": entries}).to_string()
}

#[test]
fn no_installed_json_means_no_packs() {
    let home = tempfile::tempdir().unwrap();
    let (packs, logs) = InstalledPacks::load(home.path());
    assert!(logs.is_empty(), "{logs:?}");
    assert!(!packs.covers(Lang::Rust));
    assert!(packs.glossary().entries.is_empty());
    assert!(packs.glossary().packs.is_empty());
}

#[test]
fn pinned_pack_loads_and_covers_its_languages() {
    let home = tempfile::tempdir().unwrap();
    install(home.path(), "typescript", "1.0.0");
    write_marker(home.path(), &pinned_marker("typescript", "1.0.0"));

    let (packs, logs) = InstalledPacks::load(home.path());
    assert!(logs.is_empty(), "{logs:?}");
    assert!(packs.covers(Lang::Typescript));
    assert!(packs.covers(Lang::Tsx));
    assert!(packs.covers(Lang::Javascript));
    assert!(!packs.covers(Lang::Rust));

    let glossary = packs.glossary();
    assert_eq!(
        glossary.packs,
        [PackInfo {
            id: "typescript".to_string(),
            version: "1.0.0".to_string(),
            pinned: true,
        }]
    );
    assert_eq!(glossary.entries.len(), 20);
    assert!(
        glossary
            .entries
            .iter()
            .all(|entry| entry.pack == "typescript@1.0.0")
    );
    assert!(
        glossary
            .entries
            .iter()
            .all(|entry| entry.concept < SyntaxConceptId::TryOperator.wire_id())
    );
}

#[test]
fn tampered_pinned_pack_is_refused() {
    let home = tempfile::tempdir().unwrap();
    install(home.path(), "typescript", "1.0.0");
    write_marker(home.path(), &pinned_marker("typescript", "1.0.0"));
    let path = concepts_path(home.path(), "typescript", "1.0.0");
    let mut text = fs::read_to_string(&path).unwrap();
    text.push(' ');
    fs::write(&path, text).unwrap();

    let (packs, logs) = InstalledPacks::load(home.path());
    assert!(!packs.covers(Lang::Typescript));
    assert!(packs.glossary().entries.is_empty());
    assert_eq!(logs.len(), 1, "{logs:?}");
    assert!(
        logs[0].contains("syntax-pack: typescript@1.0.0 refused"),
        "{logs:?}"
    );
    assert!(!logs[0].contains('\n'));
}

#[test]
fn malformed_installed_json_is_no_packs_with_log() {
    let home = tempfile::tempdir().unwrap();
    fs::create_dir_all(home.path().join("packs")).unwrap();
    fs::write(marker_path(home.path()), "{\"schema\":1,").unwrap();

    let (packs, logs) = InstalledPacks::load(home.path());
    assert!(!packs.covers(Lang::Typescript));
    assert!(packs.glossary().entries.is_empty());
    assert!(
        logs.iter()
            .any(|line| line.contains("syntax-pack: installed.json refused")),
        "{logs:?}"
    );
}

#[test]
fn unpinned_pack_is_validated_and_labelled_dev() {
    let home = tempfile::tempdir().unwrap();
    install(home.path(), "rust", "dev");
    write_marker(home.path(), &unpinned_marker("rust"));

    let (packs, logs) = InstalledPacks::load(home.path());
    assert!(logs.is_empty(), "{logs:?}");
    assert!(packs.covers(Lang::Rust));
    let glossary = packs.glossary();
    assert_eq!(glossary.entries.len(), 15);
    assert!(
        glossary
            .entries
            .iter()
            .all(|entry| entry.pack == "rust@dev")
    );
    assert_eq!(
        glossary.packs,
        [PackInfo {
            id: "rust".to_string(),
            version: "dev".to_string(),
            pinned: false,
        }]
    );

    let path = concepts_path(home.path(), "rust", "dev");
    let mut content: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
    content["entries"][0]["best_practice"]["id"] = json!("Because the pack says so.");
    fs::write(&path, content.to_string()).unwrap();

    let (packs, logs) = InstalledPacks::load(home.path());
    assert!(!packs.covers(Lang::Rust));
    assert!(
        logs.iter()
            .any(|line| line.contains("syntax-pack: rust@dev refused")),
        "{logs:?}"
    );
}

#[test]
fn validate_concepts_rules() {
    let label = "typescript@1.0.0";
    let valid = validate_concepts(
        PackLanguage::Typescript,
        label,
        &concepts(vec![entry("typescript.optional_property")]),
    )
    .unwrap();
    assert_eq!(valid.len(), 1);
    assert_eq!(valid[0].pack, label);
    assert_eq!(
        valid[0].concept,
        SyntaxConceptId::OptionalProperty.wire_id()
    );
    assert_eq!(valid[0].link, entry("x")["link"].as_str().unwrap());

    // Every entry carries EN and ID text in each localized field.
    let mut missing_id = entry("typescript.optional_property");
    missing_id["title"] = json!({"en": "Optional property"});
    assert!(
        validate_concepts(PackLanguage::Typescript, label, &concepts(vec![missing_id])).is_err()
    );
    let mut blank_id = entry("typescript.optional_property");
    blank_id["summary"]["id"] = json!("   ");
    assert!(validate_concepts(PackLanguage::Typescript, label, &concepts(vec![blank_id])).is_err());

    // A summary is at most 160 characters per language.
    let mut long_summary = entry("typescript.optional_property");
    long_summary["summary"]["en"] = json!("x".repeat(161));
    assert!(
        validate_concepts(
            PackLanguage::Typescript,
            label,
            &concepts(vec![long_summary])
        )
        .is_err()
    );
    let mut long_summary_id = entry("typescript.optional_property");
    long_summary_id["summary"]["id"] = json!("x".repeat(161));
    assert!(
        validate_concepts(
            PackLanguage::Typescript,
            label,
            &concepts(vec![long_summary_id])
        )
        .is_err()
    );

    // Causal wording is refused in any text, case-insensitively.
    for word in ["fixed by", "Caused", "BECAUSE"] {
        let mut causal = entry("typescript.optional_property");
        causal["best_practice"]["en"] = json!(format!("This is {word} the change."));
        assert!(
            validate_concepts(PackLanguage::Typescript, label, &concepts(vec![causal])).is_err(),
            "{word}"
        );
    }

    // Links are HTTPS only.
    let mut insecure = entry("typescript.optional_property");
    insecure["link"] = json!("http://example.com/optional");
    assert!(validate_concepts(PackLanguage::Typescript, label, &concepts(vec![insecure])).is_err());

    // Keys are known and belong to the pack's language.
    assert!(
        validate_concepts(
            PackLanguage::Typescript,
            label,
            &concepts(vec![entry("typescript.not_a_concept")])
        )
        .is_err()
    );
    assert!(
        validate_concepts(
            PackLanguage::Typescript,
            label,
            &concepts(vec![entry("rust.try_operator")])
        )
        .is_err()
    );

    // Keys are unique.
    assert!(
        validate_concepts(
            PackLanguage::Typescript,
            label,
            &concepts(vec![
                entry("typescript.optional_property"),
                entry("typescript.optional_property"),
            ])
        )
        .is_err()
    );

    // The file schema is fixed.
    let wrong_schema = json!({"schema": 2, "entries": [entry("typescript.optional_property")]});
    assert!(validate_concepts(PackLanguage::Typescript, label, &wrong_schema.to_string()).is_err());
}

#[test]
fn recall_needs_both_languages_and_question_mark() {
    let label = "typescript@1.0.0";
    let with_recall = |recall: Value| {
        concepts(vec![{
            let mut entry = entry("typescript.optional_property");
            entry["recall"] = recall;
            entry
        }])
    };

    let valid = validate_concepts(
        PackLanguage::Typescript,
        label,
        &with_recall(json!({
            "en": "What does ? mean after a property name?",
            "id": "Apa arti ? setelah nama properti?",
        })),
    )
    .unwrap();
    assert_eq!(
        valid[0].recall,
        Some(LocalizedText {
            en: "What does ? mean after a property name?".to_string(),
            id: "Apa arti ? setelah nama properti?".to_string(),
        })
    );

    let cases = [
        (
            "missing id",
            json!({"en": "What does ? mean after a property name?"}),
        ),
        (
            "missing en",
            json!({"id": "Apa arti ? setelah nama properti?"}),
        ),
        (
            "en has no question mark",
            json!({
                "en": "What does ? mean after a property name",
                "id": "Apa arti ? setelah nama properti?",
            }),
        ),
        (
            "id has no question mark",
            json!({
                "en": "What does ? mean after a property name?",
                "id": "Apa arti ? setelah nama properti",
            }),
        ),
        (
            "blank id",
            json!({
                "en": "What does ? mean after a property name?",
                "id": "   ",
            }),
        ),
        (
            "long en",
            json!({
                "en": format!("{}?", "x".repeat(164)),
                "id": "Apa arti ? setelah nama properti?",
            }),
        ),
        (
            "causal wording",
            json!({
                "en": "What does ? do when the value is fixed by the caller?",
                "id": "Apa fungsi ? saat nilai diperbaiki pemanggil?",
            }),
        ),
    ];
    for (case, recall) in cases {
        assert!(
            validate_concepts(PackLanguage::Typescript, label, &with_recall(recall)).is_err(),
            "{case}"
        );
    }
}

#[test]
fn pack_without_recall_still_loads() {
    let home = tempfile::tempdir().unwrap();
    install_release(home.path(), "rust", "1.0.0");
    write_marker(home.path(), &pinned_marker("rust", "1.0.0"));

    let (packs, logs) = InstalledPacks::load(home.path());
    assert!(logs.is_empty(), "{logs:?}");
    let glossary = packs.glossary();
    assert_eq!(glossary.entries.len(), 15);
    assert!(
        glossary.entries.iter().all(|entry| entry.recall.is_none()),
        "a pack without recall questions must load with none"
    );
    let coverage = packs.coverage();
    for entry in &glossary.entries {
        assert!(
            !coverage.has_recall(entry.concept),
            "concept {} has no recall question",
            entry.concept
        );
    }
}

#[test]
fn latest_packs_have_recall_for_every_entry() {
    let cases = [
        ("typescript", PackLanguage::Typescript, "1.1.0", 20),
        ("rust", PackLanguage::Rust, "1.2.0", 18),
    ];
    for (id, _pack, version, expected) in cases {
        let home = tempfile::tempdir().unwrap();
        install_release(home.path(), id, version);
        write_marker(home.path(), &pinned_marker(id, version));

        let (packs, logs) = InstalledPacks::load(home.path());
        assert!(logs.is_empty(), "{id}@{version}: {logs:?}");
        let glossary = packs.glossary();
        assert_eq!(glossary.entries.len(), expected, "{id}@{version}");
        let coverage = packs.coverage();
        for entry in &glossary.entries {
            let recall = entry.recall.as_ref().unwrap_or_else(|| {
                panic!(
                    "{id}@{version} concept {} has no recall question",
                    entry.concept
                )
            });
            assert!(recall.en.ends_with('?'), "{id}@{version} en: {recall:?}");
            assert!(recall.id.ends_with('?'), "{id}@{version} id: {recall:?}");
            assert!(
                coverage.has_recall(entry.concept),
                "{id}@{version} concept {} is not covered for recall",
                entry.concept
            );
        }
    }
}

#[test]
fn repo_packs_pass_validation() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../packs");
    let cases = [
        ("typescript", PackLanguage::Typescript, "1.0.0", 20),
        ("typescript", PackLanguage::Typescript, "1.1.0", 20),
        ("rust", PackLanguage::Rust, "1.0.0", 15),
        ("rust", PackLanguage::Rust, "1.1.0", 18),
        ("rust", PackLanguage::Rust, "1.2.0", 18),
    ];
    for (id, pack, version, expected) in cases {
        let json = fs::read_to_string(root.join(id).join(version).join("concepts.json")).unwrap();
        let entries = validate_concepts(pack, &format!("{id}@{version}"), &json)
            .unwrap_or_else(|reason| panic!("{id}@{version}: {reason}"));
        assert_eq!(entries.len(), expected, "{id}@{version}");
    }
}

#[test]
fn bundled_rust_releases_load_from_their_original_pins() {
    for (version, expected) in [("1.0.0", 15), ("1.1.0", 18)] {
        let home = tempfile::tempdir().unwrap();
        install_release(home.path(), "rust", version);
        write_marker(home.path(), &pinned_marker("rust", version));

        let (packs, logs) = InstalledPacks::load(home.path());
        assert!(logs.is_empty(), "{version}: {logs:?}");
        assert!(packs.covers(Lang::Rust), "{version}");
        let glossary = packs.glossary();
        assert_eq!(glossary.entries.len(), expected, "{version}");
        assert!(
            glossary
                .entries
                .iter()
                .all(|entry| entry.pack == format!("rust@{version}")),
            "{version}"
        );
        assert_eq!(
            glossary.packs,
            [PackInfo {
                id: "rust".to_string(),
                version: version.to_string(),
                pinned: true,
            }],
            "{version}"
        );
    }
}

#[test]
fn unpinned_pack_must_match_its_manifest_and_layout() {
    let mismatched = tempfile::tempdir().unwrap();
    install(mismatched.path(), "rust", "dev");
    let manifest_path = mismatched.path().join("packs/rust/dev/manifest.json");
    let mut manifest: Value =
        serde_json::from_str(&fs::read_to_string(&manifest_path).unwrap()).unwrap();
    manifest["id"] = json!("typescript");
    fs::write(&manifest_path, manifest.to_string()).unwrap();
    write_marker(mismatched.path(), &unpinned_marker("rust"));
    let (packs, logs) = InstalledPacks::load(mismatched.path());
    assert!(!packs.covers(Lang::Rust));
    assert!(
        logs.iter()
            .any(|line| line.contains("syntax-pack: rust@dev refused")),
        "{logs:?}"
    );

    let extra = tempfile::tempdir().unwrap();
    install(extra.path(), "rust", "dev");
    fs::write(extra.path().join("packs/rust/dev/notes.txt"), "hello").unwrap();
    write_marker(extra.path(), &unpinned_marker("rust"));
    let (packs, logs) = InstalledPacks::load(extra.path());
    assert!(!packs.covers(Lang::Rust));
    assert!(
        logs.iter()
            .any(|line| line.contains("syntax-pack: rust@dev refused")),
        "{logs:?}"
    );
}

#[test]
fn oversized_pack_json_is_refused() {
    let home = tempfile::tempdir().unwrap();
    install(home.path(), "rust", "dev");
    let path = concepts_path(home.path(), "rust", "dev");
    let mut text = fs::read_to_string(&path).unwrap();
    text.push_str(&" ".repeat(MAX_PACK_JSON_BYTES as usize));
    fs::write(&path, text).unwrap();
    write_marker(home.path(), &unpinned_marker("rust"));

    let (packs, logs) = InstalledPacks::load(home.path());
    assert!(!packs.covers(Lang::Rust));
    assert!(
        logs.iter()
            .any(|line| line.contains("syntax-pack: rust@dev refused")),
        "{logs:?}"
    );
}

#[test]
fn unsafe_components_and_entries_are_refused_with_one_line_logs() {
    let home = tempfile::tempdir().unwrap();
    write_marker(
        home.path(),
        &json!({"schema": 1, "packs": {
            "../rust": {"version": "dev", "pinned": false},
            "rust": {"version": "../1.0.0", "pinned": true},
            "typescript": {"version": "dev", "pinned": true},
        }}),
    );

    let (packs, logs) = InstalledPacks::load(home.path());
    assert!(!packs.covers(Lang::Rust));
    assert!(!packs.covers(Lang::Typescript));
    assert_eq!(logs.len(), 3, "{logs:?}");
    assert!(logs.iter().all(|line| !line.contains('\n')));
    assert!(
        logs.iter()
            .all(|line| line.starts_with("syntax-pack: ") && line.contains("refused")),
        "{logs:?}"
    );
}

/// Creates a directory link where the platform allows it, using a junction on
/// Windows when symlink privileges are unavailable. Returns false when the
/// environment refuses both, so the caller can skip instead of asserting.
fn link_directory(target: &Path, link: &Path) -> bool {
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(target, link).is_ok()
    }
    #[cfg(windows)]
    {
        if std::os::windows::fs::symlink_dir(target, link).is_ok() {
            return true;
        }
        std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(link)
            .arg(target)
            .status()
            .map(|status| status.success())
            .unwrap_or(false)
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = (target, link);
        false
    }
}

fn assert_pack_refused(home: &Path, label: &str) -> Vec<String> {
    let (packs, logs) = InstalledPacks::load(home);
    assert!(!packs.covers(Lang::Rust), "{logs:?}");
    assert!(packs.glossary().entries.is_empty());
    assert_eq!(logs.len(), 1, "{logs:?}");
    assert!(
        logs[0].contains(&format!("syntax-pack: {label} refused")),
        "{logs:?}"
    );
    assert!(!logs[0].contains('\n'), "{logs:?}");
    logs
}

#[test]
fn linked_intermediate_pack_directories_are_refused() {
    let home = tempfile::tempdir().unwrap();
    install(home.path(), "rust", "dev");
    write_marker(home.path(), &unpinned_marker("rust"));
    let real = home.path().join("packs-real");
    fs::rename(home.path().join("packs"), &real).unwrap();
    if !link_directory(&real, &home.path().join("packs")) {
        eprintln!("directory links are unavailable; skipping the packs link case");
        return;
    }
    assert_pack_refused(home.path(), "packs");

    let home = tempfile::tempdir().unwrap();
    install(home.path(), "rust", "dev");
    write_marker(home.path(), &unpinned_marker("rust"));
    let real = home.path().join("packs").join("rust-real");
    fs::rename(home.path().join("packs").join("rust"), &real).unwrap();
    if !link_directory(&real, &home.path().join("packs").join("rust")) {
        eprintln!("directory links are unavailable; skipping the pack id link case");
        return;
    }
    assert_pack_refused(home.path(), "rust@dev");

    let home = tempfile::tempdir().unwrap();
    install(home.path(), "rust", "dev");
    write_marker(home.path(), &unpinned_marker("rust"));
    let real = home.path().join("packs").join("rust").join("dev-real");
    fs::rename(home.path().join("packs").join("rust").join("dev"), &real).unwrap();
    if !link_directory(&real, &home.path().join("packs").join("rust").join("dev")) {
        eprintln!("directory links are unavailable; skipping the version link case");
        return;
    }
    assert_pack_refused(home.path(), "rust@dev");
}

#[test]
fn replacing_the_packs_root_with_a_link_triggers_one_reload() {
    let home = tempfile::tempdir().unwrap();
    install(home.path(), "rust", "dev");
    write_marker(home.path(), &unpinned_marker("rust"));
    let (loaded, logs) = InstalledPacks::load(home.path());
    assert!(logs.is_empty(), "{logs:?}");
    assert!(loaded.covers(Lang::Rust));
    assert!(!loaded.changed_since_load(home.path()));

    let packs_root = home.path().join("packs");
    let real = home.path().join("packs-real");
    fs::rename(&packs_root, &real).unwrap();
    if !link_directory(&real, &packs_root) {
        eprintln!("directory links are unavailable; skipping the packs reload case");
        return;
    }

    let (refused, logs) = InstalledPacks::load(home.path());
    assert!(!refused.covers(Lang::Rust));
    assert_eq!(logs.len(), 1, "{logs:?}");
    assert!(logs[0].contains("syntax-pack: packs refused"), "{logs:?}");
    assert_eq!(
        (
            loaded.changed_since_load(home.path()),
            refused.changed_since_load(home.path()),
        ),
        (true, false),
        "the swap must invalidate loaded packs and the refusal must settle"
    );
}

#[test]
fn non_directory_pack_components_are_refused() {
    let root_file = tempfile::tempdir().unwrap();
    fs::write(root_file.path().join("packs"), "not a directory").unwrap();
    let (packs, logs) = InstalledPacks::load(root_file.path());
    assert!(!packs.covers(Lang::Rust));
    assert_eq!(logs.len(), 1, "{logs:?}");
    assert!(logs[0].contains("syntax-pack: packs refused"), "{logs:?}");

    let id_file = tempfile::tempdir().unwrap();
    fs::create_dir_all(id_file.path().join("packs")).unwrap();
    fs::write(id_file.path().join("packs").join("rust"), "not a directory").unwrap();
    write_marker(id_file.path(), &unpinned_marker("rust"));
    let logs = assert_pack_refused(id_file.path(), "rust@dev");
    assert!(logs[0].contains("pack directory is not a regular directory"));

    let version_file = tempfile::tempdir().unwrap();
    fs::create_dir_all(version_file.path().join("packs").join("rust")).unwrap();
    fs::write(
        version_file.path().join("packs").join("rust").join("dev"),
        "not a directory",
    )
    .unwrap();
    write_marker(version_file.path(), &unpinned_marker("rust"));
    let logs = assert_pack_refused(version_file.path(), "rust@dev");
    assert!(logs[0].contains("version directory is not a regular directory"));
}

#[test]
fn rocky_home_may_be_a_link() {
    let real_home = tempfile::tempdir().unwrap();
    install(real_home.path(), "rust", "dev");
    write_marker(real_home.path(), &unpinned_marker("rust"));
    let parent = tempfile::tempdir().unwrap();
    let linked_home = parent.path().join("home");
    if !link_directory(real_home.path(), &linked_home) {
        eprintln!("directory links are unavailable; skipping the linked home case");
        return;
    }

    let (packs, logs) = InstalledPacks::load(&linked_home);
    assert!(logs.is_empty(), "{logs:?}");
    assert!(packs.covers(Lang::Rust));
    assert_eq!(packs.glossary().entries.len(), 15);
}

#[test]
fn marker_change_and_removal_are_seen() {
    let home = tempfile::tempdir().unwrap();
    let (packs, _) = InstalledPacks::load(home.path());
    assert!(!packs.changed_since_load(home.path()));

    write_marker(home.path(), &json!({"schema": 1, "packs": {}}));
    assert!(packs.changed_since_load(home.path()));

    let (packs, _) = InstalledPacks::load(home.path());
    assert!(!packs.changed_since_load(home.path()));

    thread::sleep(Duration::from_millis(30));
    write_marker(home.path(), &pinned_marker("rust", "1.0.0"));
    assert!(packs.changed_since_load(home.path()));

    let (packs, _) = InstalledPacks::load(home.path());
    fs::remove_file(marker_path(home.path())).unwrap();
    assert!(packs.changed_since_load(home.path()));
}

#[test]
fn typescript_only_installed_coverage_annotates_ts_and_skips_rust() {
    let home = tempfile::tempdir().unwrap();
    install(home.path(), "typescript", "1.0.0");
    write_marker(home.path(), &pinned_marker("typescript", "1.0.0"));
    let (packs, logs) = InstalledPacks::load(home.path());
    assert!(logs.is_empty(), "{logs:?}");
    let coverage = packs.coverage();

    let ts_before = "type Hooks = {\n};\n";
    let ts_after = "type Hooks = {\n    matcher?: unknown;\n};\n";
    let rust_before = "fn open() -> Result<(), Error> {\n    Ok(())\n}\n";
    let rust_after = "fn open() -> Result<(), Error> {\n    let café = read()?;\n    Ok(())\n}\n";
    let diff = |path: &str, before: &str, after: &str| {
        let card = card(path);
        build_block_diff_with(1, &card, 1, 0, true, coverage, |sha| {
            ObjectRead::Text(if sha == "old" { before } else { after }.to_string())
        })
    };

    let notes = notes_in(diff("hooks.ts", ts_before, ts_after));
    assert!(
        notes.contains(&SyntaxConceptId::OptionalProperty.wire_id()),
        "{notes:?}"
    );
    let notes = notes_in(diff("src/lib.rs", rust_before, rust_after));
    assert!(notes.is_empty(), "{notes:?}");
}

#[test]
fn rust_1_0_0_installed_coverage_skips_concepts_the_release_lacks() {
    let home = tempfile::tempdir().unwrap();
    install_release(home.path(), "rust", "1.0.0");
    write_marker(home.path(), &pinned_marker("rust", "1.0.0"));
    let (packs, logs) = InstalledPacks::load(home.path());
    assert!(logs.is_empty(), "{logs:?}");
    let coverage = packs.coverage();

    let before = "fn build() {\n    let _ = 1;\n}\n";
    let after =
        "fn build() {\n    use std::fmt::Debug;\n    let _ = theme::Palette::dark().unwrap();\n}\n";
    let card = card("src/lib.rs");
    let msg = build_block_diff_with(1, &card, 1, 0, true, coverage, |sha| {
        ObjectRead::Text(if sha == "old" { before } else { after }.to_string())
    });

    let notes = notes_in(msg);
    assert!(
        !notes.contains(&SyntaxConceptId::UseImport.wire_id()),
        "the 1.0.0 pack cannot explain a use line: {notes:?}"
    );
    assert!(
        !notes.contains(&SyntaxConceptId::TypePath.wire_id()),
        "the 1.0.0 pack cannot explain a type path: {notes:?}"
    );
    assert!(
        notes.contains(&SyntaxConceptId::Unwrap.wire_id()),
        "the supported concept still gets its chip: {notes:?}"
    );
}

fn notes_in(msg: ServerMsg) -> Vec<u8> {
    let ServerMsg::BlockDiff { lines, .. } = msg else {
        panic!("expected a block diff, got {msg:?}");
    };
    lines
        .iter()
        .flat_map(|line| line.syntax_notes.iter().map(|note| note.concept))
        .collect()
}

fn card(path: &str) -> Card {
    Card {
        v: CARD_VERSION,
        card_id: "syntax-pack".to_string(),
        rev: 1,
        repo_id: "r1".to_string(),
        root: "C:/repo".to_string(),
        main_root: None,
        branch: Some("main".to_string()),
        session_id: "s1".to_string(),
        agent_id: "a1".to_string(),
        agent_type: "claude".to_string(),
        parent_card_id: None,
        started_ms: 1_000,
        ended_ms: Some(2_000),
        status: CardStatus::Done,
        prompt: "fix".to_string(),
        prompt_truncated: false,
        importance: Importance::Medium,
        blocks: vec![Block {
            seq: 1,
            path: path.to_string(),
            symbol: None,
            labels: Vec::new(),
            importance: Importance::Medium,
            via: BlockVia::Edit,
            tool_use_ids: vec!["tu-1".to_string()],
            bash: None,
            before: Some("old".to_string()),
            after: Some("new".to_string()),
            recorded: true,
            line: Some(1),
            added: Some(1),
            removed: Some(1),
            quote: None,
        }],
        more_count: 0,
        flow: Vec::new(),
        flow_more: 0,
        outside_count: 0,
        reads: Vec::new(),
        reads_more: 0,
        sequence: None,
        cwd: None,
        coverage: Coverage {
            state: CoverageState::Full,
            reasons: Vec::new(),
        },
    }
}
