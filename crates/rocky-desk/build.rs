//! Resource 1 is the window and taskbar icon; gpui loads it from the exe.
//! `assets/rocky.ico` is generated from `assets/rocky-mark.png` with
//! `cargo run -p rocky-desk --example make_icon`.
//!
//! Also embeds the workspace root `CHANGELOG.md` (when present) into `OUT_DIR`
//! for the offline, deterministic Dynamic What's New parser.

use std::env;
use std::fs;
use std::path::PathBuf;

fn main() {
    println!("cargo:rerun-if-changed=assets/rocky-desk.rc");
    println!("cargo:rerun-if-changed=assets/rocky.ico");

    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap());
    let changelog_path = manifest_dir.join("../../CHANGELOG.md");
    println!("cargo:rerun-if-changed={}", changelog_path.display());

    let out_dir = PathBuf::from(env::var("OUT_DIR").unwrap());
    let dest = out_dir.join("changelog_embedded.rs");
    let generated = if changelog_path.is_file() {
        let canonical = fs::canonicalize(&changelog_path).unwrap_or(changelog_path);
        let escaped = canonical
            .to_string_lossy()
            .replace('\\', "\\\\")
            .replace('"', "\\\"");
        format!("pub const EMBEDDED_CHANGELOG: Option<&str> = Some(include_str!(\"{escaped}\"));\n")
    } else {
        println!(
            "cargo:warning=CHANGELOG.md not found at {}; What's New will show fallback copy",
            changelog_path.display()
        );
        "pub const EMBEDDED_CHANGELOG: Option<&str> = None;\n".to_string()
    };
    fs::write(dest, generated).expect("write changelog_embedded.rs");

    if env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        embed_resource::compile("assets/rocky-desk.rc", embed_resource::NONE)
            .manifest_optional()
            .unwrap();
    }
}
