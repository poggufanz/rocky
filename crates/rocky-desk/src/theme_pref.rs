//! Persisted theme preference (`auto`, `dark`, `light`) and OS appearance mapping.

use std::io::{self, Write};
use std::path::{Path, PathBuf};

use gpui::WindowAppearance;
use rocky_proto::settings::Lang;

use crate::ui::theme::ThemeMode;

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum ThemePreference {
    #[default]
    Auto,
    Dark,
    Light,
}

impl ThemePreference {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Dark => "dark",
            Self::Light => "light",
        }
    }
}

pub fn resolve(pref: ThemePreference, os: ThemeMode) -> ThemeMode {
    match pref {
        ThemePreference::Auto => os,
        ThemePreference::Dark => ThemeMode::Dark,
        ThemePreference::Light => ThemeMode::Light,
    }
}

pub fn os_mode(appearance: WindowAppearance) -> ThemeMode {
    match appearance {
        WindowAppearance::Light | WindowAppearance::VibrantLight => ThemeMode::Light,
        WindowAppearance::Dark | WindowAppearance::VibrantDark => ThemeMode::Dark,
    }
}

pub fn explicit(mode: ThemeMode) -> ThemePreference {
    match mode {
        ThemeMode::Dark => ThemePreference::Dark,
        ThemeMode::Light => ThemePreference::Light,
    }
}

pub fn load(path: &Path) -> ThemePreference {
    let Ok(text) = std::fs::read_to_string(path) else {
        return ThemePreference::Auto;
    };
    match text.trim().to_ascii_lowercase().as_str() {
        "dark" => ThemePreference::Dark,
        "light" => ThemePreference::Light,
        _ => ThemePreference::Auto,
    }
}

pub fn save(path: &Path, pref: ThemePreference) -> io::Result<()> {
    if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
        std::fs::create_dir_all(dir)?;
    }
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(".tmp");
    let tmp = PathBuf::from(tmp);
    let written = std::fs::File::create(&tmp)?.write_all(pref.as_str().as_bytes());
    written
        .and_then(|()| std::fs::rename(&tmp, path))
        .inspect_err(|_| {
            let _ = std::fs::remove_file(&tmp);
        })
}

pub fn load_lang(path: &Path) -> Lang {
    let Ok(text) = std::fs::read_to_string(path) else {
        return Lang::Auto;
    };
    match text.trim().to_ascii_lowercase().as_str() {
        "en" => Lang::En,
        "id" => Lang::Id,
        _ => Lang::Auto,
    }
}

pub fn save_lang(path: &Path, lang: Lang) -> io::Result<()> {
    if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
        std::fs::create_dir_all(dir)?;
    }
    let word = match lang {
        Lang::Auto => "auto",
        Lang::En => "en",
        Lang::Id => "id",
    };
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(".tmp");
    let tmp = PathBuf::from(tmp);
    let written = std::fs::File::create(&tmp)?.write_all(word.as_bytes());
    written
        .and_then(|()| std::fs::rename(&tmp, path))
        .inspect_err(|_| {
            let _ = std::fs::remove_file(&tmp);
        })
}

#[cfg(test)]
mod tests {
    use gpui::WindowAppearance;
    use tempfile::TempDir;

    use super::*;
    use crate::ui::theme::ThemeMode;

    #[test]
    fn auto_follows_os_and_explicit_ignores_it() {
        assert_eq!(
            resolve(ThemePreference::Auto, ThemeMode::Light),
            ThemeMode::Light
        );
        assert_eq!(
            resolve(ThemePreference::Auto, ThemeMode::Dark),
            ThemeMode::Dark
        );
        assert_eq!(
            resolve(ThemePreference::Dark, ThemeMode::Light),
            ThemeMode::Dark
        );
        assert_eq!(
            resolve(ThemePreference::Light, ThemeMode::Dark),
            ThemeMode::Light
        );
    }

    #[test]
    fn os_appearance_maps_vibrant_variants() {
        assert_eq!(os_mode(WindowAppearance::Light), ThemeMode::Light);
        assert_eq!(os_mode(WindowAppearance::Dark), ThemeMode::Dark);
        assert_eq!(os_mode(WindowAppearance::VibrantLight), ThemeMode::Light);
        assert_eq!(os_mode(WindowAppearance::VibrantDark), ThemeMode::Dark);
    }

    #[test]
    fn explicit_maps_theme_modes() {
        assert_eq!(ThemePreference::default(), ThemePreference::Auto);
        assert_eq!(explicit(ThemeMode::Dark), ThemePreference::Dark);
        assert_eq!(explicit(ThemeMode::Light), ThemePreference::Light);
    }

    #[test]
    fn load_falls_back_to_auto() {
        let dir = TempDir::new().unwrap();
        assert_eq!(load(&dir.path().join("missing")), ThemePreference::Auto);
        std::fs::write(dir.path().join("theme"), "purple\n").unwrap();
        assert_eq!(load(&dir.path().join("theme")), ThemePreference::Auto);
        assert_eq!(load(dir.path()), ThemePreference::Auto);
    }

    #[test]
    fn load_trims_and_lowercases_stored_value() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("theme");
        std::fs::write(&path, "  DARK \r\n").unwrap();
        assert_eq!(load(&path), ThemePreference::Dark);
        std::fs::write(&path, "\tLight\n").unwrap();
        assert_eq!(load(&path), ThemePreference::Light);
        std::fs::write(&path, " AUTO ").unwrap();
        assert_eq!(load(&path), ThemePreference::Auto);
    }

    #[test]
    fn save_then_load_round_trips() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("desk").join("theme");
        for (pref, word) in [
            (ThemePreference::Auto, "auto"),
            (ThemePreference::Dark, "dark"),
            (ThemePreference::Light, "light"),
        ] {
            save(&path, pref).unwrap();
            assert_eq!(std::fs::read_to_string(&path).unwrap(), word);
            assert_eq!(load(&path), pref);
        }
    }

    #[test]
    fn save_reports_unwritable_path() {
        let dir = TempDir::new().unwrap();
        std::fs::write(dir.path().join("file"), "").unwrap();
        assert!(
            save(
                &dir.path().join("file").join("theme"),
                ThemePreference::Dark
            )
            .is_err()
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn failed_write_removes_temp_and_preserves_previous_preference() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("theme");
        let temp = dir.path().join("theme.tmp");
        save(&path, ThemePreference::Light).unwrap();
        // /dev/full opens successfully and fails on write with ENOSPC.
        std::os::unix::fs::symlink("/dev/full", &temp).unwrap();

        let error = save(&path, ThemePreference::Dark).unwrap_err();
        assert_eq!(error.raw_os_error(), Some(libc::ENOSPC));
        assert!(!temp.try_exists().unwrap());
        assert_eq!(load(&path), ThemePreference::Light);
    }

    #[test]
    fn failed_rename_removes_temp_and_preserves_destination() {
        let dir = TempDir::new().unwrap();
        let destination = dir.path().join("theme");
        std::fs::create_dir(&destination).unwrap();

        assert!(save(&destination, ThemePreference::Dark).is_err());
        assert!(destination.is_dir());
        assert!(!dir.path().join("theme.tmp").try_exists().unwrap());
    }

    #[test]
    fn lang_preference_saves_and_loads_locally() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("desk").join("lang");
        assert_eq!(load_lang(&path), Lang::Auto);
        for lang in [Lang::En, Lang::Id, Lang::Auto] {
            save_lang(&path, lang).unwrap();
            assert_eq!(load_lang(&path), lang);
        }
    }
}
