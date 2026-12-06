//! Bespoke GPUI tooltip component and shared monospace font / snippet line helpers.

use std::sync::atomic::{AtomicU64, Ordering};

use gpui::prelude::*;
use gpui::{
    AnyView, App, Context, Div, FontWeight, HighlightStyle, Pixels, Rgba, SharedString, Stateful,
    StyledText, Window, div, px, relative, rgb,
};
use rocky_proto::pipe::Status;

use crate::cards_model::TooltipLine;
use crate::i18n::{CardMsg, UiLang, card_text};
use crate::ui::motion;
use crate::ui::theme::{HairlineExt, ThemeMode, ThemePalette, hairline, keyboard_focus_visible};

/// Monospace family name for diffs, code snippets, symbols, and timeline numbers.
pub(crate) fn mono_font() -> &'static str {
    #[cfg(target_os = "windows")]
    {
        "Cascadia Mono"
    }
    #[cfg(target_os = "macos")]
    {
        "Menlo"
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        "DejaVu Sans Mono"
    }
}

static NEXT_TOOLTIP_INSTANCE_ID: AtomicU64 = AtomicU64::new(1);

fn next_tooltip_instance_id() -> u64 {
    NEXT_TOOLTIP_INSTANCE_ID.fetch_add(1, Ordering::Relaxed)
}

fn rgba_from_hex(hex: u32, alpha: f32) -> Rgba {
    Rgba {
        r: ((hex >> 16) & 0xFF) as f32 / 255.0,
        g: ((hex >> 8) & 0xFF) as f32 / 255.0,
        b: (hex & 0xFF) as f32 / 255.0,
        a: alpha,
    }
}

/// Optional semantic accent for status tooltips.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum TooltipTone {
    #[default]
    Neutral,
    Ok,
    Live,
    Fail,
    Accent,
}

impl TooltipTone {
    pub(crate) const fn from_status(status: Status) -> Self {
        match status {
            Status::Done => Self::Ok,
            Status::Working => Self::Accent,
            Status::NeedsYou => Self::Live,
            Status::Failed => Self::Fail,
            Status::Idle | Status::Ended => Self::Neutral,
        }
    }

    pub(crate) const fn dot_color(self, theme: &ThemePalette) -> Option<u32> {
        match self {
            Self::Neutral => None,
            Self::Ok => Some(theme.status_done.dot),
            Self::Live => Some(theme.status_attention.dot),
            Self::Fail => Some(theme.status_failed.dot),
            Self::Accent => Some(theme.brand),
        }
    }
}

/// One content row inside a [`TooltipSpec`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TooltipRow {
    Text { text: String, code: Option<String> },
    Mono(String),
}

impl From<TooltipLine> for TooltipRow {
    fn from(line: TooltipLine) -> Self {
        Self::Text {
            text: line.text,
            code: line.code,
        }
    }
}

/// Structured content and visual tone for a [`RockyTooltip`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TooltipSpec {
    pub tone: TooltipTone,
    pub shortcut: Option<String>,
    pub rows: Vec<TooltipRow>,
}

impl TooltipSpec {
    pub fn from_lines(lines: Vec<TooltipLine>) -> Self {
        Self {
            tone: TooltipTone::Neutral,
            shortcut: None,
            rows: lines.into_iter().map(TooltipRow::from).collect(),
        }
    }

    pub fn text(title: impl Into<String>) -> Self {
        Self {
            tone: TooltipTone::Neutral,
            shortcut: None,
            rows: vec![TooltipRow::Text {
                text: title.into(),
                code: None,
            }],
        }
    }

    pub fn mono(text: impl Into<String>) -> Self {
        Self {
            tone: TooltipTone::Neutral,
            shortcut: None,
            rows: vec![TooltipRow::Mono(text.into())],
        }
    }

    pub fn with_tone(mut self, tone: TooltipTone) -> Self {
        self.tone = tone;
        self
    }

    pub fn with_shortcut(mut self, key: impl Into<String>) -> Self {
        let key = key.into();
        if !key.trim().is_empty() {
            self.shortcut = Some(key);
        }
        self
    }

    pub fn with_line(mut self, text: impl Into<String>) -> Self {
        self.rows.push(TooltipRow::Text {
            text: text.into(),
            code: None,
        });
        self
    }

    pub fn with_mono(mut self, text: impl Into<String>) -> Self {
        self.rows.push(TooltipRow::Mono(text.into()));
        self
    }

    #[allow(dead_code)]
    pub fn with_code_line(mut self, text: impl Into<String>, code: impl Into<String>) -> Self {
        self.rows.push(TooltipRow::Text {
            text: text.into(),
            code: Some(code.into()),
        });
        self
    }
}

fn is_key_atom(token: &str) -> bool {
    if token.is_empty() || token.chars().any(char::is_whitespace) {
        return false;
    }
    if token.len() == 1 {
        let ch = token.as_bytes()[0];
        return ch.is_ascii_graphic() && ch != b'(' && ch != b')';
    }
    if let Some(rest) = token.strip_prefix('F').or_else(|| token.strip_prefix('f'))
        && !rest.is_empty()
        && rest.bytes().all(|b| b.is_ascii_digit())
        && let Ok(num) = rest.parse::<u8>()
    {
        return (1..=12).contains(&num);
    }
    matches!(
        token.to_ascii_lowercase().as_str(),
        "esc"
            | "tab"
            | "enter"
            | "return"
            | "space"
            | "del"
            | "ins"
            | "home"
            | "end"
            | "pgup"
            | "pgdn"
            | "up"
            | "down"
            | "left"
            | "right"
            | "bksp"
            | "backspace"
    )
}

fn is_modifier_token(token: &str) -> bool {
    matches!(
        token.to_ascii_lowercase().as_str(),
        "ctrl" | "alt" | "shift" | "cmd" | "meta" | "super" | "win" | "opt"
    )
}

fn is_shortcut_token(token: &str) -> bool {
    if token.is_empty() || token.chars().any(char::is_whitespace) {
        return false;
    }
    if token.contains('+') {
        let mut parts = token.split('+').peekable();
        let mut count = 0usize;
        while let Some(part) = parts.next() {
            count += 1;
            if parts.peek().is_some() {
                if !is_modifier_token(part) {
                    return false;
                }
            } else if !is_key_atom(part) {
                return false;
            }
        }
        return count >= 2;
    }
    is_key_atom(token)
}

/// Strictly splits a trailing keyboard shortcut hint such as `"Use light theme (t)"`
/// into `("Use light theme", Some("t"))`, leaving parenthetical prose untouched.
pub(crate) fn extract_trailing_shortcut(text: &str) -> (&str, Option<&str>) {
    let Some(without_close) = text.strip_suffix(')') else {
        return (text, None);
    };
    let Some(open_idx) = without_close.rfind('(') else {
        return (text, None);
    };
    let prefix = &without_close[..open_idx];
    let Some(label) = prefix.strip_suffix(|c: char| c.is_ascii_whitespace()) else {
        return (text, None);
    };
    let label = label.trim_end();
    if label.is_empty() {
        return (text, None);
    }
    let token = &without_close[open_idx + 1..];
    if !is_shortcut_token(token) {
        return (text, None);
    }
    (label, Some(token))
}

fn kbd_pill(theme: &ThemePalette, border_w: Pixels, key: String) -> Div {
    div()
        .flex_none()
        .whitespace_nowrap()
        .font_family(mono_font())
        .text_size(px(10.5))
        .font_weight(FontWeight::MEDIUM)
        .line_height(relative(1.2))
        .px(px(5.0))
        .py(px(1.0))
        .rounded(px(4.0))
        .bg(rgb(theme.bg_tooltip_kbd))
        .border(border_w)
        .border_color(theme.border_tooltip_kbd)
        .text_color(rgb(theme.text_tooltip_kbd))
        .child(key)
}

fn inline_code_chip(theme: &ThemePalette, border_w: Pixels, code: String) -> Div {
    div()
        .font_family(mono_font())
        .text_size(px(11.0))
        .line_height(relative(1.3))
        .px(px(5.0))
        .py(px(1.0))
        .rounded(px(4.0))
        .bg(rgb(theme.bg_tooltip_kbd))
        .border(border_w)
        .border_color(theme.border_tooltip_kbd)
        .text_color(rgb(theme.text_tooltip_kbd))
        .child(code)
}

fn tone_dot(color: u32) -> Div {
    div()
        .flex_none()
        .size(px(6.0))
        .rounded_full()
        .bg(rgb(color))
}

/// Bespoke elevated tooltip component for Rocky with semantic tone accents,
/// primary/secondary/monospace hierarchy, inline `<kbd>` keycaps, and one-shot entrance motion.
pub struct RockyTooltip {
    instance_id: u64,
    theme: &'static ThemePalette,
    spec: TooltipSpec,
}

/// Compatibility alias for existing call sites and tests.
pub type CardTooltip = RockyTooltip;

impl RockyTooltip {
    pub(crate) fn new(theme: &'static ThemePalette, lines: Vec<TooltipLine>) -> Self {
        Self::from_spec(theme, TooltipSpec::from_lines(lines))
    }

    pub(crate) fn from_spec(theme: &'static ThemePalette, spec: TooltipSpec) -> Self {
        Self {
            instance_id: next_tooltip_instance_id(),
            theme,
            spec,
        }
    }

    /// Updates the theme and lines in place only when either changed.
    #[cfg(test)]
    pub(crate) fn sync(&mut self, theme: &'static ThemePalette, lines: &[TooltipLine]) -> bool {
        let spec = TooltipSpec::from_lines(lines.to_vec());
        self.sync_spec(theme, &spec)
    }

    /// Updates the active theme and structured tooltip spec in place only when changed.
    pub(crate) fn sync_spec(&mut self, theme: &'static ThemePalette, spec: &TooltipSpec) -> bool {
        if std::ptr::eq(self.theme, theme) && &self.spec == spec {
            return false;
        }
        self.theme = theme;
        self.spec = spec.clone();
        true
    }
}

impl Render for RockyTooltip {
    fn render(&mut self, window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme;
        let border_w = hairline(window);
        let is_multiline = self.spec.rows.len() > 1;
        let py_val = if is_multiline { px(6.5) } else { px(5.5) };
        let tone_hex = self.spec.tone.dot_color(theme);

        let mut content = div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .gap(px(2.5))
            .py(py_val);
        content = if tone_hex.is_some() {
            content.pl(px(11.0)).pr(px(10.0))
        } else {
            content.px(px(10.0))
        };

        for (index, row) in self.spec.rows.iter().enumerate() {
            if index == 0 {
                match row {
                    TooltipRow::Text { text, code } => {
                        let (label, shortcut) = if let Some(explicit) = &self.spec.shortcut {
                            (text.as_str(), Some(explicit.as_str()))
                        } else if code.is_none() {
                            extract_trailing_shortcut(text)
                        } else {
                            (text.as_str(), None)
                        };
                        let mut left = div().flex().items_center().gap(px(6.5)).min_w_0();
                        if let Some(dot_color) = tone_hex {
                            left = left.child(tone_dot(dot_color));
                        }
                        left = left.child(
                            div()
                                .min_w_0()
                                .text_size(px(12.0))
                                .font_weight(FontWeight::MEDIUM)
                                .line_height(relative(1.38))
                                .text_color(rgb(theme.text_tooltip_primary))
                                .child(label.to_string()),
                        );
                        let mut primary = div().flex().items_center().gap(px(8.0));
                        if code.is_some() {
                            primary = primary.flex_wrap();
                        } else {
                            primary = primary.justify_between();
                        }
                        primary = primary.child(left);
                        if let Some(code) = code {
                            primary =
                                primary.child(inline_code_chip(theme, border_w, code.clone()));
                        }
                        if let Some(key) = shortcut {
                            primary = primary.child(kbd_pill(theme, border_w, key.to_string()));
                        }
                        content = content.child(primary);
                    }
                    TooltipRow::Mono(mono) => {
                        let mut left = div().flex().items_center().gap(px(6.5)).min_w_0();
                        if let Some(dot_color) = tone_hex {
                            left = left.child(tone_dot(dot_color));
                        }
                        left = left.child(
                            div()
                                .min_w_0()
                                .font_family(mono_font())
                                .text_size(px(11.5))
                                .line_height(relative(1.38))
                                .text_color(rgb(theme.text_tooltip_primary))
                                .child(mono.clone()),
                        );
                        let mut primary = div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(8.0))
                            .child(left);
                        if let Some(key) = &self.spec.shortcut {
                            primary = primary.child(kbd_pill(theme, border_w, key.clone()));
                        }
                        content = content.child(primary);
                    }
                }
            } else {
                match row {
                    TooltipRow::Text { text, code } => {
                        if let Some(code) = code {
                            content = content.child(
                                div()
                                    .flex()
                                    .flex_wrap()
                                    .items_center()
                                    .gap(px(6.0))
                                    .text_size(px(11.5))
                                    .font_weight(FontWeight::NORMAL)
                                    .line_height(relative(1.38))
                                    .text_color(rgb(theme.text_tooltip_secondary))
                                    .child(div().min_w_0().child(text.clone()))
                                    .child(inline_code_chip(theme, border_w, code.clone())),
                            );
                        } else {
                            content = content.child(
                                div()
                                    .min_w_0()
                                    .text_size(px(11.5))
                                    .font_weight(FontWeight::NORMAL)
                                    .line_height(relative(1.38))
                                    .text_color(rgb(theme.text_tooltip_secondary))
                                    .child(text.clone()),
                            );
                        }
                    }
                    TooltipRow::Mono(mono) => {
                        content = content.child(
                            div()
                                .min_w_0()
                                .mt(px(2.0))
                                .font_family(mono_font())
                                .text_size(px(11.0))
                                .line_height(relative(1.38))
                                .text_color(rgb(theme.text_tooltip_secondary))
                                .child(mono.clone()),
                        );
                    }
                }
            }
        }

        let mut card = div()
            .relative()
            .flex()
            .max_w(px(300.0))
            .rounded(px(7.0))
            .bg(rgb(theme.bg_tooltip))
            .border(border_w)
            .border_color(theme.border_tooltip)
            .shadow(theme.tooltip_shadow());

        if let Some(hex) = tone_hex {
            let bar_alpha = if theme.mode() == ThemeMode::Dark {
                0.78
            } else {
                0.82
            };
            card = card.child(
                div()
                    .absolute()
                    .left(px(3.0))
                    .top(px(5.0))
                    .bottom(px(5.0))
                    .w(px(2.0))
                    .rounded_full()
                    .bg(rgba_from_hex(hex, bar_alpha)),
            );
        }

        card = card.child(content);

        let animated = motion::tooltip_enter(
            card,
            SharedString::from(format!("rocky-tooltip-enter:{}", self.instance_id)),
        );

        // GPUI 0.2.2 anchors tooltips at `mouse_position + (1px, 1px)` and flips across
        // the cursor near viewport edges; transparent padding clears the pointer on all sides.
        div()
            .pt(px(12.0))
            .pl(px(10.0))
            .pr(px(8.0))
            .pb(px(8.0))
            .child(animated)
    }
}

/// Builds a GPUI [`AnyView`] tooltip from [`TooltipLine`] entries.
pub fn tooltip_view(
    theme: &'static ThemePalette,
    lines: Vec<TooltipLine>,
    _window: &mut Window,
    cx: &mut App,
) -> AnyView {
    cx.new(|_| RockyTooltip::new(theme, lines)).into()
}

/// Builds a GPUI [`AnyView`] tooltip from a structured [`TooltipSpec`].
pub fn tooltip_spec_view(
    theme: &'static ThemePalette,
    spec: TooltipSpec,
    _window: &mut Window,
    cx: &mut App,
) -> AnyView {
    cx.new(|_| RockyTooltip::from_spec(theme, spec)).into()
}

/// Attaches a live-updating, theme-aware [`RockyTooltip`] to `target` without
/// changing `target`'s element ID. Keeping the owner stable preserves focus
/// and avoids GPUI's stale/leaked `ActiveTooltip` cycle across status updates.
pub(crate) fn live_tooltip(
    key: impl Into<SharedString>,
    theme: &'static ThemePalette,
    lines: Vec<TooltipLine>,
    target: Stateful<Div>,
) -> impl IntoElement {
    live_tooltip_spec(key, theme, TooltipSpec::from_lines(lines), target)
}

/// Attaches a live-updating, theme-aware [`RockyTooltip`] with a structured [`TooltipSpec`].
pub(crate) fn live_tooltip_spec(
    key: impl Into<SharedString>,
    theme: &'static ThemePalette,
    spec: TooltipSpec,
    target: Stateful<Div>,
) -> impl IntoElement {
    LiveTooltip {
        key: key.into(),
        theme,
        spec,
        target,
    }
}

#[derive(gpui::IntoElement)]
struct LiveTooltip {
    key: SharedString,
    theme: &'static ThemePalette,
    spec: TooltipSpec,
    target: Stateful<Div>,
}

impl RenderOnce for LiveTooltip {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = self.theme;
        let spec = self.spec;
        let tooltip = window.use_keyed_state(self.key, cx, |_, _| {
            RockyTooltip::from_spec(theme, spec.clone())
        });
        // Update in place during layout before `Window::prepaint_tooltip` renders
        // `RockyTooltip`; avoiding `cx.notify()` prevents redundant view re-renders.
        tooltip.update(cx, |tip, _| {
            tip.sync_spec(theme, &spec);
        });
        self.target.tooltip(move |_, _| tooltip.clone().into())
    }
}

pub(crate) fn command_edit_tooltip(
    theme: &'static ThemePalette,
    lang: UiLang,
    n: usize,
    target: Stateful<Div>,
) -> Stateful<Div> {
    target.when(n > 0, |target| {
        let text = TooltipLine::text(card_text(lang, &CardMsg::CommandEditedFiles { n }));
        target.tooltip(move |window, cx| tooltip_view(theme, vec![text.clone()], window, cx))
    })
}

pub(crate) fn back_button<T: 'static>(
    theme: &ThemePalette,
    id: &'static str,
    label: impl IntoElement,
    handler: impl Fn(&mut T, &mut Window, &mut Context<T>) + 'static,
    cx: &mut Context<T>,
) -> Stateful<Div> {
    div()
        .id(SharedString::from(id))
        .tab_index(0)
        .flex()
        .items_center()
        .min_h(px(24.0))
        .min_w_0()
        .max_w_full()
        .px_1()
        .py(px(2.0))
        .rounded(px(4.0))
        .border_hairline()
        .border_color(gpui::transparent_black())
        .text_xs()
        .font_weight(gpui::FontWeight::MEDIUM)
        .text_color(rgb(theme.text_secondary))
        .hover(|s| s.text_color(rgb(theme.text_primary)))
        .focus(|s| {
            if keyboard_focus_visible() {
                theme.focus_style(s).text_color(rgb(theme.text_primary))
            } else {
                s
            }
        })
        .cursor_pointer()
        .child(label)
        .on_click(cx.listener(move |this, _, window, cx| handler(this, window, cx)))
}

pub(crate) fn chip_badge(theme: &ThemePalette, text: String, high: bool) -> Div {
    let (bg, fg) = if high {
        (theme.status_failed.bg, theme.status_failed.fg)
    } else {
        (theme.bg_surface_hover, theme.text_secondary)
    };
    let mut badge = div()
        .flex()
        .items_center()
        .gap(px(2.0))
        .text_size(px(10.5))
        .font_weight(FontWeight::MEDIUM)
        .py(px(2.0))
        .px(px(6.0))
        .rounded(px(4.0))
        .whitespace_nowrap()
        .flex_shrink_0()
        .bg(rgb(bg))
        .text_color(rgb(fg));
    if high {
        badge = badge.child(div().text_size(px(8.0)).child("\u{25b2}"));
    }
    badge.child(text)
}

pub(crate) fn via_cmd_badge(theme: &ThemePalette, lang: UiLang) -> Div {
    chip_badge(theme, card_text(lang, &CardMsg::ViaCmd), false)
        .rounded_full()
        .border_hairline()
        .border_color(rgb(theme.border_strong))
        .px(px(4.0))
        .py_0()
}

/// Dim monospace sequence column shown at the start of edit rows and detail blocks.
pub(crate) fn seq_badge(theme: &ThemePalette, seq: u32) -> Div {
    div()
        .w(px(18.0))
        .flex_shrink_0()
        .text_size(px(11.0))
        .font_family(mono_font())
        .text_color(rgb(theme.text_secondary))
        .whitespace_nowrap()
        .child(seq.to_string())
}

/// Shared card shell container with a 10 px radius and subtle border.
pub(crate) fn card_container(theme: &ThemePalette) -> Div {
    div()
        .flex()
        .flex_col()
        .rounded(px(10.0))
        .overflow_hidden()
        .bg(rgb(theme.bg_surface))
        .border_hairline()
        .border_color(theme.border_subtle)
}

/// Shared card header container with 10 px top, 12 px side, and 8 px bottom padding.
pub(crate) fn card_header() -> Div {
    div()
        .flex()
        .flex_col()
        .gap(px(2.0))
        .pt(px(10.0))
        .px(px(12.0))
        .pb(px(8.0))
}

/// Renders `path › symbol` in 12.5 px monospace with the separator and symbol muted.
pub(crate) fn path_symbol_text(theme: &ThemePalette, path: &str, symbol: Option<&str>) -> Div {
    let container = div()
        .min_w_0()
        .text_size(px(12.5))
        .font_family(mono_font())
        .text_color(rgb(theme.text_primary));
    match symbol.filter(|sym| !sym.is_empty()) {
        Some(sym) => {
            let sep = " \u{203a} ";
            let full = format!("{path}{sep}{sym}");
            let start = path.len();
            let end = full.len();
            let style = HighlightStyle {
                color: Some(rgb(theme.text_secondary).into()),
                ..Default::default()
            };
            container.child(StyledText::new(full).with_highlights([(start..end, style)]))
        }
        None => container.child(path.to_string()),
    }
}

/// Visual tone for a line inside a snippet or unified diff block.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DiffLineTone {
    Added,
    Removed,
    Context,
    Fold,
}

/// Shared surface for snippet previews and unified diff blocks.
pub(crate) fn code_block_container(theme: &ThemePalette) -> Div {
    div()
        .flex()
        .flex_col()
        .bg(rgb(theme.bg_canvas))
        .py(px(6.0))
        .text_size(px(11.5))
        .line_height(relative(1.6))
        .overflow_hidden()
}

/// Renders one line in a snippet or unified diff block with full-width tint and 8 px side padding.
pub(crate) fn diff_code_line(theme: &ThemePalette, tone: DiffLineTone, text: String) -> Div {
    let base = div().w_full().px(px(8.0));
    match tone {
        DiffLineTone::Added => base
            .font_family(mono_font())
            .bg(rgb(theme.diff_add_bg))
            .text_color(rgb(theme.diff_add_fg))
            .child(text),
        DiffLineTone::Removed => base
            .font_family(mono_font())
            .bg(rgb(theme.diff_del_bg))
            .text_color(rgb(theme.diff_del_fg))
            .child(text),
        DiffLineTone::Context => base
            .font_family(mono_font())
            .text_color(rgb(theme.text_secondary))
            .child(text),
        DiffLineTone::Fold => base
            .italic()
            .text_size(px(11.0))
            .text_color(rgb(theme.text_secondary))
            .child(text),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::theme::ThemeMode;

    #[test]
    fn rocky_tooltip_sync_updates_in_place_only_when_theme_or_spec_changes() {
        let dark = ThemeMode::Dark.palette();
        let light = ThemeMode::Light.palette();
        let working = vec![
            TooltipLine::text("Fix auth"),
            TooltipLine::text("Claude Code \u{00b7} working"),
        ];
        let needs_you = vec![
            TooltipLine::text("Fix auth"),
            TooltipLine::text("Claude Code \u{00b7} needs you"),
        ];
        let done = vec![
            TooltipLine::text("Fix auth"),
            TooltipLine::text("Claude Code \u{00b7} done"),
        ];

        let mut tip = RockyTooltip::new(dark, working.clone());
        let initial_id = tip.instance_id;
        assert!(std::ptr::eq(tip.theme, dark));
        assert_eq!(tip.spec, TooltipSpec::from_lines(working.clone()));

        // Identical input is a no-op.
        assert!(!tip.sync(dark, &working));

        // Repeated status transitions reuse and update the same tooltip in place.
        assert!(tip.sync(dark, &needs_you));
        assert_eq!(tip.spec, TooltipSpec::from_lines(needs_you.clone()));
        assert!(!tip.sync(dark, &needs_you));

        assert!(tip.sync(dark, &done));
        assert_eq!(tip.spec, TooltipSpec::from_lines(done.clone()));
        assert!(!tip.sync(dark, &done));

        assert!(tip.sync(dark, &working));
        assert_eq!(tip.spec, TooltipSpec::from_lines(working.clone()));

        // Live theme switch updates the active palette in place without resetting instance_id.
        assert!(tip.sync(light, &working));
        assert!(std::ptr::eq(tip.theme, light));
        assert_eq!(tip.instance_id, initial_id);
        assert!(!tip.sync(light, &working));
    }

    #[test]
    fn extract_trailing_shortcut_accepts_strict_key_tokens() {
        for (input, expected_label, expected_key) in [
            ("Switch to Light theme (t)", "Switch to Light theme", "t"),
            ("Gunakan tema terang (t)", "Gunakan tema terang", "t"),
            ("Toggle sidebar (d)", "Toggle sidebar", "d"),
            ("Search file or repo (/)", "Search file or repo", "/"),
            ("Close inspector (Esc)", "Close inspector", "Esc"),
            ("Next field (Tab)", "Next field", "Tab"),
            ("Open change (Enter)", "Open change", "Enter"),
            ("Quick search (Ctrl+K)", "Quick search", "Ctrl+K"),
            (
                "Command palette (Ctrl+Shift+P)",
                "Command palette",
                "Ctrl+Shift+P",
            ),
            ("Jump back (Alt+Left)", "Jump back", "Alt+Left"),
            ("Find (Cmd+F)", "Find", "Cmd+F"),
            ("Help (F1)", "Help", "F1"),
            ("Devtools (F12)", "Devtools", "F12"),
        ] {
            assert_eq!(
                extract_trailing_shortcut(input),
                (expected_label, Some(expected_key)),
                "expected shortcut extraction for {input:?}"
            );
        }
    }

    #[test]
    fn extract_trailing_shortcut_ignores_ordinary_parenthetical_prose() {
        for input in [
            "Changed (2 files)",
            "Draft (belum disimpan)",
            "Session (active)",
            "Label (optional)",
            "Language (EN)",
            "Schema (v2)",
            "Function (F13)",
            "Incomplete (Ctrl+)",
            "Unknown modifier (Foo+K)",
            "Empty ()",
            "Padded ( t )",
            "Attached(t)",
            "(t)",
            "Plain label without parens",
        ] {
            assert_eq!(
                extract_trailing_shortcut(input),
                (input, None),
                "must not misparse prose {input:?} as shortcut"
            );
        }
    }

    #[test]
    fn tooltip_spec_supports_multiline_mono_and_semantic_tones() {
        let spec = TooltipSpec::text("rockyd connected")
            .with_tone(TooltipTone::Ok)
            .with_shortcut("Ctrl+R")
            .with_line("2 active agents")
            .with_mono("pipe://rockyd");

        assert_eq!(spec.tone, TooltipTone::Ok);
        assert_eq!(spec.shortcut.as_deref(), Some("Ctrl+R"));
        assert_eq!(
            spec.rows,
            vec![
                TooltipRow::Text {
                    text: "rockyd connected".into(),
                    code: None,
                },
                TooltipRow::Text {
                    text: "2 active agents".into(),
                    code: None,
                },
                TooltipRow::Mono("pipe://rockyd".into()),
            ]
        );

        let dark = ThemeMode::Dark.palette();
        let light = ThemeMode::Light.palette();
        for theme in [dark, light] {
            assert_eq!(TooltipTone::Neutral.dot_color(theme), None);
            assert_eq!(
                TooltipTone::Ok.dot_color(theme),
                Some(theme.status_done.dot)
            );
            assert_eq!(
                TooltipTone::Live.dot_color(theme),
                Some(theme.status_attention.dot)
            );
            assert_eq!(
                TooltipTone::Fail.dot_color(theme),
                Some(theme.status_failed.dot)
            );
            assert_eq!(TooltipTone::Accent.dot_color(theme), Some(theme.brand));
        }

        assert_eq!(TooltipTone::from_status(Status::Done), TooltipTone::Ok);
        assert_eq!(
            TooltipTone::from_status(Status::Working),
            TooltipTone::Accent
        );
        assert_eq!(
            TooltipTone::from_status(Status::NeedsYou),
            TooltipTone::Live
        );
        assert_eq!(TooltipTone::from_status(Status::Failed), TooltipTone::Fail);
        assert_eq!(TooltipTone::from_status(Status::Idle), TooltipTone::Neutral);
        assert_eq!(
            TooltipTone::from_status(Status::Ended),
            TooltipTone::Neutral
        );
    }
}
