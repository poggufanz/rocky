//! GPUI tooltip view and shared monospace font / snippet line helpers.

use gpui::prelude::*;
use gpui::{
    AnyView, App, Context, Div, FontWeight, HighlightStyle, SharedString, Stateful, StyledText,
    Window, div, px, relative, rgb,
};

use crate::cards_model::TooltipLine;
use crate::i18n::{CardMsg, UiLang, card_text};
use crate::ui::theme::{HairlineExt, ThemePalette, keyboard_focus_visible};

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

/// Tooltip view rendering each [`TooltipLine`] on its own row with monospace commands.
pub struct CardTooltip {
    theme: &'static ThemePalette,
    lines: Vec<TooltipLine>,
}

impl CardTooltip {
    pub(crate) fn new(theme: &'static ThemePalette, lines: Vec<TooltipLine>) -> Self {
        Self {
            theme: theme.inverse(),
            lines,
        }
    }

    /// Updates the inverted theme and lines in place only when either changed.
    pub(crate) fn sync(&mut self, theme: &'static ThemePalette, lines: &[TooltipLine]) -> bool {
        let inverted = theme.inverse();
        if std::ptr::eq(self.theme, inverted) && self.lines == lines {
            return false;
        }
        self.theme = inverted;
        self.lines.clear();
        self.lines.extend_from_slice(lines);
        true
    }
}

impl Render for CardTooltip {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme;
        let mut out = div()
            .flex()
            .flex_col()
            .gap_1()
            .px_2()
            .py_1()
            .max_w(px(360.0))
            .rounded_sm()
            .bg(rgb(theme.bg_elevated))
            .text_color(rgb(theme.text_primary))
            .border_hairline()
            .border_color(rgb(theme.border_strong))
            .shadow_sm();
        for line in &self.lines {
            let mut row = div().flex().flex_wrap().items_center().gap_1().text_xs();
            row = row.child(div().child(line.text.clone()));
            if let Some(code) = &line.code {
                row = row.child(
                    div()
                        .font_family(mono_font())
                        .bg(rgb(theme.bg_surface_hover))
                        .px_1()
                        .rounded_sm()
                        .child(code.clone()),
                );
            }
            out = out.child(row);
        }
        out
    }
}

/// Builds a GPUI [`AnyView`] tooltip from [`TooltipLine`] entries.
pub fn tooltip_view(
    theme: &'static ThemePalette,
    lines: Vec<TooltipLine>,
    _window: &mut Window,
    cx: &mut App,
) -> AnyView {
    cx.new(|_| CardTooltip::new(theme, lines)).into()
}

/// Attaches a live-updating, theme-aware [`CardTooltip`] to `target` without
/// changing `target`'s element ID. Keeping the owner stable preserves focus
/// and avoids GPUI's stale/leaked `ActiveTooltip` cycle across status updates.
pub(crate) fn live_tooltip(
    key: impl Into<SharedString>,
    theme: &'static ThemePalette,
    lines: Vec<TooltipLine>,
    target: Stateful<Div>,
) -> impl IntoElement {
    LiveTooltip {
        key: key.into(),
        theme,
        lines,
        target,
    }
}

#[derive(gpui::IntoElement)]
struct LiveTooltip {
    key: SharedString,
    theme: &'static ThemePalette,
    lines: Vec<TooltipLine>,
    target: Stateful<Div>,
}

impl RenderOnce for LiveTooltip {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = self.theme;
        let lines = self.lines;
        let tooltip =
            window.use_keyed_state(self.key, cx, |_, _| CardTooltip::new(theme, lines.clone()));
        // Update in place during layout before `Window::prepaint_tooltip` renders
        // `CardTooltip`; avoiding `cx.notify()` prevents redundant view re-renders.
        tooltip.update(cx, |tip, _| {
            tip.sync(theme, &lines);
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
    fn card_tooltip_sync_updates_in_place_only_when_theme_or_lines_change() {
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

        let mut tip = CardTooltip::new(dark, working.clone());
        assert!(std::ptr::eq(tip.theme, light));
        assert_eq!(tip.lines, working);

        // Identical input is a no-op.
        assert!(!tip.sync(dark, &working));

        // Repeated status transitions reuse and update the same tooltip in place.
        assert!(tip.sync(dark, &needs_you));
        assert_eq!(tip.lines, needs_you);
        assert!(!tip.sync(dark, &needs_you));

        assert!(tip.sync(dark, &done));
        assert_eq!(tip.lines, done);
        assert!(!tip.sync(dark, &done));

        assert!(tip.sync(dark, &working));
        assert_eq!(tip.lines, working);

        // Theme switch updates the inverted palette in place.
        assert!(tip.sync(light, &working));
        assert!(std::ptr::eq(tip.theme, dark));
        assert!(!tip.sync(light, &working));
    }
}
