//! Harness identity: which agent tool a session runs in, and its icon.

use gpui::prelude::*;
use gpui::{AnyElement, Div, FontWeight, Pixels, div, px, rgb, svg};
use rocky_proto::pipe::Status;

use crate::ui::status::dot_el;
use crate::ui::theme::{ThemeMode, ThemePalette};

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

/// The harness mark at `size`. Known harnesses draw an SVG mask; others a letter circle.
pub fn harness_icon(kind: &HarnessKind, size: Pixels) -> AnyElement {
    harness_icon_with_theme(ThemeMode::default().palette(), kind, size)
}

pub fn harness_icon_with_theme(
    theme: &ThemePalette,
    kind: &HarnessKind,
    size: Pixels,
) -> AnyElement {
    match kind {
        HarnessKind::ClaudeCode => svg()
            .path("icons/claude.svg")
            .size(size)
            .flex_shrink_0()
            .text_color(rgb(CLAUDE_COLOR))
            .into_any_element(),
        HarnessKind::Codex => svg()
            .path("icons/codex.svg")
            .size(size)
            .flex_shrink_0()
            .text_color(rgb(theme.text_primary))
            .into_any_element(),
        HarnessKind::GeminiCli => svg()
            .path("icons/gemini.svg")
            .size(size)
            .flex_shrink_0()
            .text_color(rgb(theme.text_primary))
            .into_any_element(),
        HarnessKind::Antigravity => svg()
            .path("icons/antigravity.svg")
            .size(size)
            .flex_shrink_0()
            .text_color(rgb(theme.text_primary))
            .into_any_element(),
        HarnessKind::Cursor => svg()
            .path("icons/cursor.svg")
            .size(size)
            .flex_shrink_0()
            .text_color(rgb(theme.text_primary))
            .into_any_element(),
        HarnessKind::CopilotCli | HarnessKind::VsCode => svg()
            .path("icons/copilot.svg")
            .size(size)
            .flex_shrink_0()
            .text_color(rgb(theme.text_primary))
            .into_any_element(),
        HarnessKind::OpenCode => svg()
            .path("icons/opencode.svg")
            .size(size)
            .flex_shrink_0()
            .text_color(rgb(theme.text_primary))
            .into_any_element(),
        HarnessKind::Pi | HarnessKind::Omp => svg()
            .path("icons/pi.svg")
            .size(size)
            .flex_shrink_0()
            .text_color(rgb(theme.text_primary))
            .into_any_element(),
        HarnessKind::Other(id) => {
            let letter = id
                .chars()
                .next()
                .map(|c| c.to_uppercase().to_string())
                .unwrap_or_else(|| "A".to_string());
            div()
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
                .into_any_element()
        }
    }
}

/// A 22 px box holding the harness icon with a status dot at its corner.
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
            dot_el(theme.status_colors(status).fg)
                .absolute()
                .bottom_0()
                .right_0()
                .size(px(BADGE_DOT)),
        )
}

#[cfg(test)]
mod tests {
    use super::*;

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
    }

    #[test]
    fn generic_uses_the_letter_circle_and_a_friendly_name() {
        let kind = HarnessKind::from_id(Some("generic"));
        assert_eq!(kind, HarnessKind::Other("generic".into()));
        assert_eq!(kind.display_name(), "Generic CLI");
    }
}
