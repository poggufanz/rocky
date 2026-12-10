//! Desk settings store tests: missing, broken, newer, and roundtrip files.

use std::fs;
use std::path::Path;

use rocky_proto::paths::{cards_off_marker, settings_path, tool_text_off_marker};
use rocky_proto::settings::{Lang, Settings};
use rockyd::settings::{apply_set, load, save, sync_markers};
use serde_json::json;
use tempfile::TempDir;

fn home() -> TempDir {
    tempfile::tempdir().unwrap()
}

fn write(path: &Path, bytes: &[u8]) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, bytes).unwrap();
}

#[test]
fn missing_file_gives_defaults() {
    let tmp = home();
    let l = load(&settings_path(tmp.path()));
    assert_eq!(l.settings, Settings::default());
    assert!(!l.unreadable);
}

#[test]
fn missing_key_gives_default_for_that_key() {
    let tmp = home();
    let path = settings_path(tmp.path());
    write(&path, br#"{"v":1,"tool_text":false}"#);
    let l = load(&path);
    assert!(!l.settings.tool_text);
    assert!(l.settings.history);
    assert!(!l.unreadable);
}

#[test]
fn broken_file_is_unreadable_and_untouched() {
    let tmp = home();
    let path = settings_path(tmp.path());
    write(&path, b"{not json");
    let l = load(&path);
    assert_eq!(l.settings, Settings::default());
    assert!(l.unreadable);
    assert_eq!(fs::read(&path).unwrap(), b"{not json");
}

#[test]
fn newer_or_mistyped_file_is_unreadable_and_untouched() {
    let tmp = home();
    let path = settings_path(tmp.path());
    let cases: [&[u8]; 2] = [b"{\"v\":2}", br#"{"v":1,"history":"yes"}"#];
    for bytes in cases {
        write(&path, bytes);
        let l = load(&path);
        assert_eq!(l.settings, Settings::default());
        assert!(l.unreadable);
        assert_eq!(fs::read(&path).unwrap(), bytes);
    }
}

#[test]
fn save_then_load_roundtrips() {
    let tmp = home();
    let path = settings_path(tmp.path());
    let next = apply_set(&Settings::default(), "history", &json!(false)).unwrap();
    save(&path, &next).unwrap();
    let l = load(&path);
    assert_eq!(l.settings, next);
    assert!(!l.unreadable);
    let names: Vec<String> = fs::read_dir(path.parent().unwrap())
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(names, vec!["settings.json"]);
}

#[test]
fn set_validates_name_and_value() {
    let d = Settings::default();
    assert_eq!(apply_set(&d, "nope", &json!(true)), Err("unknown setting"));
    assert_eq!(apply_set(&d, "v", &json!(2)), Err("unknown setting"));
    assert_eq!(apply_set(&d, "history", &json!("no")), Err("invalid value"));
    assert_eq!(apply_set(&d, "lang", &json!("fr")), Err("invalid value"));
    assert_eq!(apply_set(&d, "lang", &json!("id")).unwrap().lang, Lang::Id);
}

#[test]
fn every_bool_setting_is_settable() {
    let d = Settings::default();
    for name in [
        "subagent_tree",
        "history",
        "tool_text",
        "cards",
        "notify_needs_you",
        "notify_failed",
        "notify_done",
        "autostart_asked",
    ] {
        let next = apply_set(&d, name, &json!(false)).unwrap();
        let wire = serde_json::to_value(&next).unwrap();
        assert_eq!(wire[name], json!(false), "{name}");
    }
}

#[test]
fn marker_follows_tool_text() {
    let tmp = home();
    let marker = tool_text_off_marker(tmp.path());
    sync_markers(
        tmp.path(),
        &Settings {
            tool_text: false,
            ..Settings::default()
        },
    )
    .unwrap();
    assert!(marker.exists());
    sync_markers(
        tmp.path(),
        &Settings {
            tool_text: true,
            ..Settings::default()
        },
    )
    .unwrap();
    assert!(!marker.exists());
    sync_markers(
        tmp.path(),
        &Settings {
            tool_text: true,
            ..Settings::default()
        },
    )
    .unwrap();
}

#[test]
fn cards_setting_round_trip() {
    let tmp = home();
    let path = settings_path(tmp.path());
    let d = Settings::default();
    assert!(d.cards);
    let next = apply_set(&d, "cards", &json!(false)).unwrap();
    assert!(!next.cards);
    save(&path, &next).unwrap();
    let loaded = load(&path);
    assert_eq!(loaded.settings, next);
    assert!(!loaded.unreadable);
    assert_eq!(apply_set(&d, "cards", &json!("no")), Err("invalid value"));
    assert_eq!(apply_set(&d, "cards", &json!(1)), Err("invalid value"));
}

#[test]
fn sync_markers_tracks_cards() {
    let tmp = home();
    let cards_off = cards_off_marker(tmp.path());
    let tool_off = tool_text_off_marker(tmp.path());

    sync_markers(
        tmp.path(),
        &Settings {
            cards: false,
            ..Settings::default()
        },
    )
    .unwrap();
    assert!(cards_off.exists());
    assert!(!tool_off.exists());

    sync_markers(
        tmp.path(),
        &Settings {
            tool_text: false,
            cards: false,
            ..Settings::default()
        },
    )
    .unwrap();
    assert!(cards_off.exists());
    assert!(tool_off.exists());

    sync_markers(
        tmp.path(),
        &Settings {
            tool_text: false,
            cards: true,
            ..Settings::default()
        },
    )
    .unwrap();
    assert!(!cards_off.exists());
    assert!(tool_off.exists());

    sync_markers(
        tmp.path(),
        &Settings {
            tool_text: false,
            cards: false,
            ..Settings::default()
        },
    )
    .unwrap();
    sync_markers(
        tmp.path(),
        &Settings {
            tool_text: true,
            cards: false,
            ..Settings::default()
        },
    )
    .unwrap();
    assert!(cards_off.exists());
    assert!(!tool_off.exists());

    sync_markers(tmp.path(), &Settings::default()).unwrap();
    assert!(!cards_off.exists());
    assert!(!tool_off.exists());
    sync_markers(tmp.path(), &Settings::default()).unwrap();
}

#[test]
fn settings_without_cards_default_on() {
    let tmp = home();
    let path = settings_path(tmp.path());
    write(
        &path,
        br#"{"v":1,"subagent_tree":true,"history":true,"tool_text":true,"notify_needs_you":true,"notify_failed":true,"notify_done":true,"lang":"auto","autostart_asked":false}"#,
    );
    let l = load(&path);
    assert!(l.settings.cards);
    assert!(!l.unreadable);
}

#[test]
fn translate_quotes_defaults_false_and_validates() {
    let tmp = home();
    let path = settings_path(tmp.path());
    write(
        &path,
        br#"{"v":1,"subagent_tree":true,"history":true,"tool_text":true,"cards":true,"notify_needs_you":true,"notify_failed":true,"notify_done":true,"lang":"auto","autostart_asked":false}"#,
    );
    let l = load(&path);
    assert!(!l.settings.translate_quotes);
    assert!(!l.unreadable);

    let d = Settings::default();
    assert!(!d.translate_quotes);
    let next = apply_set(&d, "translate_quotes", &json!(true)).unwrap();
    assert!(next.translate_quotes);
    assert_eq!(
        apply_set(&d, "translate_quotes", &json!("yes")),
        Err("invalid value")
    );
    assert_eq!(
        apply_set(&d, "translate_quotes", &json!(1)),
        Err("invalid value")
    );
}

#[test]
fn syntax_notes_setting_defaults_on_and_persists_off() {
    let tmp = home();
    let path = settings_path(tmp.path());
    write(&path, br#"{"v":1,"history":false}"#);
    let legacy = load(&path);
    assert!(legacy.settings.syntax_notes_in_diff);
    let off = apply_set(&legacy.settings, "syntax_notes_in_diff", &json!(false)).unwrap();
    save(&path, &off).unwrap();
    assert_eq!(load(&path).settings, off);
    assert!(!load(&path).settings.syntax_notes_in_diff);
    assert_eq!(
        apply_set(&off, "syntax_notes_in_diff", &json!("false")),
        Err("invalid value")
    );
}

#[test]
fn syntax_notes_live_defaults_on_and_persists_off() {
    let tmp = home();
    let path = settings_path(tmp.path());
    write(&path, br#"{"v":1,"history":false}"#);
    let legacy = load(&path);
    assert!(legacy.settings.syntax_notes_live);
    let off = apply_set(&legacy.settings, "syntax_notes_live", &json!(false)).unwrap();
    save(&path, &off).unwrap();
    assert_eq!(load(&path).settings, off);
    assert!(!load(&path).settings.syntax_notes_live);
    assert_eq!(
        apply_set(&off, "syntax_notes_live", &json!("false")),
        Err("invalid value")
    );
}

#[test]
fn onboarding_versions_default_zero_validate_strictly_and_persist() {
    let tmp = home();
    let path = settings_path(tmp.path());
    write(&path, br#"{"v":1,"history":false}"#);
    let legacy = load(&path);
    assert!(!legacy.unreadable);
    assert_eq!(legacy.settings.onboarding_version, 0);
    assert_eq!(legacy.settings.onboarding_dismissed_version, 0);

    for name in ["onboarding_version", "onboarding_dismissed_version"] {
        for bad in [
            json!(-1),
            json!(1.0),
            json!(1.5),
            json!("1"),
            json!(true),
            json!(null),
            json!(u64::from(u32::MAX) + 1),
        ] {
            assert_eq!(
                apply_set(&legacy.settings, name, &bad),
                Err("invalid value"),
                "{name} should reject {bad}"
            );
        }
    }

    let updated = apply_set(&legacy.settings, "onboarding_version", &json!(1)).unwrap();
    let updated = apply_set(&updated, "onboarding_dismissed_version", &json!(u32::MAX)).unwrap();
    save(&path, &updated).unwrap();
    let loaded = load(&path);
    assert!(!loaded.unreadable);
    assert_eq!(loaded.settings.onboarding_version, 1);
    assert_eq!(loaded.settings.onboarding_dismissed_version, u32::MAX);
}

#[test]
fn save_uses_unique_private_temp_file_and_cleans_up_on_error() {
    let tmp = home();
    let path = settings_path(tmp.path());
    fs::create_dir_all(path.parent().unwrap()).unwrap();

    // A pre-existing directory at the legacy fixed `.tmp` path must not block saving.
    let legacy_tmp = path.with_file_name("settings.json.tmp");
    fs::create_dir(&legacy_tmp).unwrap();

    let next = apply_set(&Settings::default(), "history", &json!(false)).unwrap();
    save(&path, &next).unwrap();
    assert_eq!(load(&path).settings, next);
    assert!(legacy_tmp.is_dir());

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600, "settings file should be created with 0o600");
    }

    // If the target path is a directory, rename fails and leaves no stray `.tmp.*` file behind.
    let bad_dir = tmp.path().join("bad-target");
    fs::create_dir(&bad_dir).unwrap();
    assert!(save(&bad_dir, &next).is_err());
    let leftovers: Vec<_> = fs::read_dir(tmp.path())
        .unwrap()
        .filter_map(Result::ok)
        .filter(|e| e.file_name().to_string_lossy().contains("bad-target.tmp"))
        .collect();
    assert!(leftovers.is_empty(), "leftover tmp files: {leftovers:?}");
}
