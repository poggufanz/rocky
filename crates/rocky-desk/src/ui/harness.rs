//! Harness identity: which agent tool a session runs in, and its icon.

use gpui::prelude::*;
use gpui::{AnyElement, Div, FontWeight, Pixels, SharedString, Stateful, div, img, px, rgb, svg};
use rocky_proto::pipe::Status;

use crate::cards_model::TooltipLine;
use crate::i18n::{Msg, UiLang, tr, workspace_text};
use crate::ui::status::dot_el;
use crate::ui::theme::{ThemeMode, ThemePalette};
use crate::ui::tooltip::tooltip_view;

const CLAUDE_COLOR: u32 = 0xD97757;
const BADGE_BOX: f32 = 22.0;
const BADGE_DOT: f32 = 9.0;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HarnessKind {
    ClaudeCode,
    Codex,
    GeminiCli,
    Antigravity,
    Cursor,
    CopilotCli,
    VsCode,
    OpenCode,
    Pi,
    Omp,
    Other(String),
}

impl HarnessKind {
    pub fn from_id(id: Option<&str>) -> HarnessKind {
        match id {
            Some("claude-code") => HarnessKind::ClaudeCode,
            Some("codex") => HarnessKind::Codex,
            Some("gemini-cli") => HarnessKind::GeminiCli,
            Some("antigravity") => HarnessKind::Antigravity,
            Some("cursor") => HarnessKind::Cursor,
            Some("copilot-cli") => HarnessKind::CopilotCli,
            Some("vscode") => HarnessKind::VsCode,
            Some("opencode") => HarnessKind::OpenCode,
            Some("pi") => HarnessKind::Pi,
            Some("omp") => HarnessKind::Omp,
            other => HarnessKind::Other(other.unwrap_or_default().to_string()),
        }
    }

    fn icon_path(&self) -> Option<&'static str> {
        Some(match self {
            Self::ClaudeCode => "icons/claude.svg",
            Self::Codex => "icons/codex.svg",
            Self::GeminiCli => "icons/gemini.svg",
            Self::Antigravity => "icons/antigravity.svg",
            Self::Cursor => "icons/cursor.svg",
            Self::CopilotCli => "icons/copilot.svg",
            Self::VsCode => "icons/vscode.svg",
            Self::OpenCode => "icons/opencode.svg",
            Self::Pi => "icons/pi.svg",
            Self::Omp => "icons/omp.svg",
            Self::Other(_) => return None,
        })
    }

    pub fn display_name(&self) -> String {
        match self {
            HarnessKind::ClaudeCode => "Claude Code".to_string(),
            HarnessKind::Codex => "Codex".to_string(),
            HarnessKind::GeminiCli => "Gemini CLI".to_string(),
            HarnessKind::Antigravity => "Antigravity".to_string(),
            HarnessKind::Cursor => "Cursor".to_string(),
            HarnessKind::CopilotCli => "Copilot CLI".to_string(),
            HarnessKind::VsCode => "VS Code Local".to_string(),
            HarnessKind::OpenCode => "OpenCode".to_string(),
            HarnessKind::Pi => "Pi".to_string(),
            HarnessKind::Omp => "OMP".to_string(),
            HarnessKind::Other(id) if id == "generic" => "Generic CLI".to_string(),
            HarnessKind::Other(id) if id.is_empty() => "Agent".to_string(),
            HarnessKind::Other(id) => id.clone(),
        }
    }
}

/// The harness mark at `size`, with a letter circle for unknown agents.
pub fn harness_icon(kind: &HarnessKind, size: Pixels) -> AnyElement {
    harness_icon_with_theme(ThemeMode::default().palette(), kind, size)
}

pub fn harness_icon_with_theme(
    theme: &ThemePalette,
    kind: &HarnessKind,
    size: Pixels,
) -> AnyElement {
    let Some(path) = kind.icon_path() else {
        let letter = kind
            .display_name()
            .chars()
            .next()
            .map(|c| c.to_uppercase().to_string())
            .unwrap_or_else(|| "A".to_string());
        return div()
            .size(size)
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_center()
            .rounded_full()
            .border_1()
            .border_color(rgb(theme.border_strong))
            .text_color(rgb(theme.text_secondary))
            .text_size(size * 0.55)
            .font_weight(FontWeight::SEMIBOLD)
            .child(letter)
            .into_any_element();
    };
    let Some(tint) = icon_tint(theme, kind) else {
        return img(path).size(size).flex_shrink_0().into_any_element();
    };
    svg()
        .path(path)
        .size(size)
        .flex_shrink_0()
        .text_color(rgb(tint))
        .into_any_element()
}

fn icon_tint(theme: &ThemePalette, kind: &HarnessKind) -> Option<u32> {
    match kind {
        HarnessKind::ClaudeCode => Some(CLAUDE_COLOR),
        HarnessKind::Codex
        | HarnessKind::Cursor
        | HarnessKind::CopilotCli
        | HarnessKind::OpenCode => Some(theme.text_primary),
        _ => None,
    }
}

/// A 22 px box holding the harness icon with a status dot at its corner.
/// Callers whose enclosing control does not name the session's status should use
/// [`session_badge_with_tooltip`].
pub fn session_badge(kind: &HarnessKind, status: Status, size: Pixels) -> Div {
    session_badge_with_theme(ThemeMode::default().palette(), kind, status, size)
}

pub fn session_badge_with_theme(
    theme: &ThemePalette,
    kind: &HarnessKind,
    status: Status,
    size: Pixels,
) -> Div {
    div()
        .relative()
        .size(px(BADGE_BOX))
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_center()
        .child(harness_icon_with_theme(theme, kind, size))
        .child(
            dot_el(theme.status_colors(status).dot)
                .absolute()
                .bottom_0()
                .right_0()
                .size(px(BADGE_DOT)),
        )
}

/// Localized tooltip copy naming both the harness and session status.
pub(crate) fn session_badge_tooltip(
    lang: UiLang,
    kind: &HarnessKind,
    status: Status,
) -> TooltipLine {
    let harness = match kind {
        HarnessKind::Other(id) if id.is_empty() => workspace_text(lang, "Agent", "Agen").into(),
        _ => kind.display_name(),
    };
    TooltipLine::text(format!(
        "{harness} \u{00b7} {}",
        tr(lang, &Msg::Status(status))
    ))
}

/// Dynamic element ID for a standalone badge tooltip so GPUI drops any cached
/// open tooltip whenever status, language, theme mode, or harness changes.
pub(crate) fn session_badge_tooltip_id(
    id: &str,
    mode: ThemeMode,
    lang: UiLang,
    kind: &HarnessKind,
    status: Status,
) -> SharedString {
    SharedString::from(format!(
        "{id}:{mode:?}:{lang:?}:{status:?}:{}",
        kind.display_name()
    ))
}

/// A 22 px session badge with its own theme-aware status tooltip for standalone callers.
pub(crate) fn session_badge_with_tooltip(
    theme: &ThemePalette,
    lang: UiLang,
    id: impl AsRef<str>,
    kind: &HarnessKind,
    status: Status,
    size: Pixels,
) -> Stateful<Div> {
    let mode = theme.mode();
    let tooltip_theme = mode.palette();
    let line = session_badge_tooltip(lang, kind, status);
    session_badge_with_theme(theme, kind, status, size)
        .id(session_badge_tooltip_id(
            id.as_ref(),
            mode,
            lang,
            kind,
            status,
        ))
        .tooltip(move |window, cx| tooltip_view(tooltip_theme, vec![line.clone()], window, cx))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codex_icon_is_tinted_like_the_other_monochrome_marks() {
        let theme = ThemePalette::dark();
        assert_eq!(
            icon_tint(&theme, &HarnessKind::Codex),
            Some(theme.text_primary)
        );
    }

    #[test]
    fn codex_svg_has_no_opaque_backdrop() {
        let svg = include_str!("../../assets/icons/codex.svg");
        assert!(!svg.contains("fill=\"#fff\""));
    }

    #[test]
    fn harness_kind_maps_ids_and_names() {
        assert_eq!(
            HarnessKind::from_id(Some("claude-code")),
            HarnessKind::ClaudeCode
        );
        assert_eq!(HarnessKind::from_id(Some("codex")), HarnessKind::Codex);
        assert_eq!(
            HarnessKind::from_id(Some("opencode")),
            HarnessKind::OpenCode
        );
        assert_eq!(HarnessKind::from_id(None).display_name(), "Agent");
        assert_eq!(HarnessKind::ClaudeCode.display_name(), "Claude Code");
        assert_eq!(HarnessKind::Codex.display_name(), "Codex");
        assert_eq!(HarnessKind::from_id(Some("cursor")), HarnessKind::Cursor);
        assert_eq!(HarnessKind::Cursor.display_name(), "Cursor");
        assert_eq!(
            HarnessKind::from_id(Some("copilot-cli")).display_name(),
            "Copilot CLI"
        );
        assert_eq!(
            HarnessKind::from_id(Some("vscode")).display_name(),
            "VS Code Local"
        );
        assert_eq!(
            HarnessKind::from_id(Some("gemini-cli")).display_name(),
            "Gemini CLI"
        );
        assert_eq!(
            HarnessKind::from_id(Some("antigravity")).display_name(),
            "Antigravity"
        );
        assert_eq!(
            HarnessKind::from_id(Some("opencode")).display_name(),
            "OpenCode"
        );
        assert_eq!(HarnessKind::from_id(Some("pi")).display_name(), "Pi");
        assert_eq!(HarnessKind::from_id(Some("omp")).display_name(), "OMP");
        assert_eq!(
            HarnessKind::from_id(Some("pi")).icon_path(),
            Some("icons/pi.svg")
        );
        assert_eq!(
            HarnessKind::from_id(Some("omp")).icon_path(),
            Some("icons/omp.svg")
        );
    }

    #[test]
    fn each_named_harness_loads_its_own_logo() {
        use crate::assets::DeskAssets;
        use gpui::AssetSource;
        use std::collections::HashSet;

        let mut marks = HashSet::new();
        for harness in [
            "claude-code",
            "codex",
            "gemini-cli",
            "antigravity",
            "cursor",
            "copilot-cli",
            "vscode",
            "opencode",
            "pi",
            "omp",
        ] {
            let kind = HarnessKind::from_id(Some(harness));
            let path = kind.icon_path().expect(harness);
            let bytes = DeskAssets.load(path).unwrap().expect(path);
            assert!(
                marks.insert(bytes),
                "{harness} shares its logo with another harness"
            );
        }
        assert!(HarnessKind::from_id(Some("generic")).icon_path().is_none());
    }

    #[test]
    fn generic_uses_the_letter_circle_and_a_friendly_name() {
        let kind = HarnessKind::from_id(Some("generic"));
        assert_eq!(kind, HarnessKind::Other("generic".into()));
        assert_eq!(kind.display_name(), "Generic CLI");
    }

    #[test]
    fn session_badge_tooltip_includes_harness_and_localized_status_in_both_languages() {
        for status in [
            Status::Idle,
            Status::Working,
            Status::NeedsYou,
            Status::Done,
            Status::Failed,
            Status::Ended,
        ] {
            for lang in [UiLang::En, UiLang::Id] {
                let status_label = tr(lang, &Msg::Status(status));
                let claude = session_badge_tooltip(lang, &HarnessKind::ClaudeCode, status);
                assert_eq!(claude.text, format!("Claude Code \u{00b7} {status_label}"));

                let unknown = session_badge_tooltip(lang, &HarnessKind::from_id(None), status);
                let expected_agent = match lang {
                    UiLang::En => "Agent",
                    UiLang::Id => "Agen",
                };
                assert_eq!(
                    unknown.text,
                    format!("{expected_agent} \u{00b7} {status_label}")
                );
            }
        }
    }

    #[test]
    fn session_badge_with_tooltip_preserves_compact_badge_geometry() {
        for theme in [ThemeMode::Dark.palette(), ThemeMode::Light.palette()] {
            let mut badge = session_badge_with_tooltip(
                theme,
                UiLang::En,
                "badge-test-1",
                &HarnessKind::Codex,
                Status::Working,
                px(14.0),
            );
            let style = badge.style();
            assert_eq!(style.size.width, Some(px(BADGE_BOX).into()));
            assert_eq!(style.size.height, Some(px(BADGE_BOX).into()));
        }
    }

    #[test]
    fn session_badge_tooltip_id_resets_when_status_or_presentation_changes() {
        let base = "badge-session-1";
        let working = session_badge_tooltip_id(
            base,
            ThemeMode::Dark,
            UiLang::En,
            &HarnessKind::ClaudeCode,
            Status::Working,
        );
        let working_again = session_badge_tooltip_id(
            base,
            ThemeMode::Dark,
            UiLang::En,
            &HarnessKind::ClaudeCode,
            Status::Working,
        );
        assert_eq!(working, working_again);

        let needs_you = session_badge_tooltip_id(
            base,
            ThemeMode::Dark,
            UiLang::En,
            &HarnessKind::ClaudeCode,
            Status::NeedsYou,
        );
        let indonesian = session_badge_tooltip_id(
            base,
            ThemeMode::Dark,
            UiLang::Id,
            &HarnessKind::ClaudeCode,
            Status::Working,
        );
        let light = session_badge_tooltip_id(
            base,
            ThemeMode::Light,
            UiLang::En,
            &HarnessKind::ClaudeCode,
            Status::Working,
        );
        let codex = session_badge_tooltip_id(
            base,
            ThemeMode::Dark,
            UiLang::En,
            &HarnessKind::Codex,
            Status::Working,
        );
        assert_ne!(working, needs_you);
        assert_ne!(working, indonesian);
        assert_ne!(working, light);
        assert_ne!(working, codex);
    }
}
