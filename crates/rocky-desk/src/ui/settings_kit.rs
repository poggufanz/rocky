//! Building blocks of the Settings page: a section title, a group card
//! with divided rows, a switch, a status chip, and three button weights.

use gpui::prelude::*;
use gpui::{
    AnyElement, App, Bounds, ClickEvent, Div, Element, ElementId, FontWeight, GlobalElementId,
    InspectorElementId, LayoutId, Pixels, ShapedLine, SharedString, Stateful, Style, TextStyle,
    Window, div, px, rgb, size,
};

use crate::setup_settings::Tone;
use crate::ui::theme::{HairlineExt, ThemePalette, keyboard_focus_visible};
use crate::ui::tooltip::mono_font;

/// Narrowest a row's text gets before its controls wrap below it.
const TEXT_MIN_W: f32 = 260.0;

/// A section title with an optional one-line note after it.
pub fn section(theme: &ThemePalette, title: String, note: Option<String>) -> Div {
    let mut head = div()
        .flex()
        .flex_wrap()
        .items_baseline()
        .gap_x(px(8.0))
        .mt(px(14.0))
        .px(px(2.0))
        .child(
            div()
                .text_size(px(13.0))
                .font_weight(FontWeight::MEDIUM)
                .text_color(rgb(theme.text_primary))
                .child(title),
        );
    if let Some(note) = note {
        head = head.child(
            div()
                .text_size(px(12.0))
                .text_color(rgb(theme.text_secondary))
                .child(note),
        );
    }
    head
}

/// A card whose rows are split by thin dividers.
pub fn group(theme: &ThemePalette, rows: Vec<AnyElement>) -> Div {
    group_with_border(theme, rows, theme.border_subtle)
}

/// The card that holds Remove: same shape, red border.
pub fn danger_group(theme: &ThemePalette, rows: Vec<AnyElement>) -> Div {
    group_with_border(theme, rows, rgb(theme.border_danger))
}

fn group_with_border(theme: &ThemePalette, rows: Vec<AnyElement>, border: gpui::Rgba) -> Div {
    let mut card = div()
        .flex()
        .flex_col()
        .flex_shrink_0()
        .rounded(px(8.0))
        .overflow_hidden()
        .bg(rgb(theme.bg_surface))
        .border_hairline()
        .border_color(border);
    for (i, row) in rows.into_iter().enumerate() {
        let mut cell = div().flex_shrink_0();
        if i > 0 {
            cell = cell.border_t_hairline().border_color(theme.border_subtle);
        }
        card = card.child(cell.child(row));
    }
    card
}

/// One row: label and optional note on the left, `trailing` on the right.
pub fn row(
    theme: &ThemePalette,
    label: impl IntoElement,
    note: Option<String>,
    trailing: Option<AnyElement>,
) -> Div {
    // The text keeps at least TEXT_MIN_W; below that the trailing controls
    // wrap under it instead of squeezing a path down to a few letters.
    let mut text = div()
        .flex()
        .flex_col()
        .flex_1()
        .min_w(px(TEXT_MIN_W))
        .gap(px(2.0))
        .child(
            div()
                .w_full()
                .text_size(px(13.0))
                .text_color(rgb(theme.text_primary))
                .child(label),
        );
    if let Some(note) = note {
        text = text.child(note_line(theme, note));
    }
    let mut out = div()
        .flex()
        .flex_wrap()
        .items_center()
        .gap(px(12.0))
        .px(px(14.0))
        .py(px(10.0))
        .child(text);
    if let Some(trailing) = trailing {
        out = out.child(
            div()
                .flex()
                .flex_none()
                .items_center()
                .gap(px(6.0))
                .child(trailing),
        );
    }
    out
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum NoteSegment<'a> {
    Text(&'a str),
    Code(&'a str),
}

/// Splits a note string into plain text and backtick-delimited inline-code segments,
/// stripping matched surrounding backticks while preserving unmatched backticks verbatim.
pub(crate) fn parse_inline_code_segments(text: &str) -> Vec<NoteSegment<'_>> {
    let mut segments = Vec::new();
    let mut cursor = 0;
    let mut plain_start = 0;

    while let Some(rel_open) = text[cursor..].find('`') {
        let open = cursor + rel_open;
        let after_open = open + 1;
        let Some(rel_close) = text[after_open..].find('`') else {
            break;
        };
        let close = after_open + rel_close;
        if close == after_open {
            // Empty `` — leave as plain text and keep scanning after the pair.
            cursor = close + 1;
            continue;
        }
        if plain_start < open {
            segments.push(NoteSegment::Text(&text[plain_start..open]));
        }
        segments.push(NoteSegment::Code(&text[after_open..close]));
        cursor = close + 1;
        plain_start = cursor;
    }

    if plain_start < text.len() {
        segments.push(NoteSegment::Text(&text[plain_start..]));
    } else if segments.is_empty() {
        segments.push(NoteSegment::Text(""));
    }

    segments
}

/// Secondary text under a row label. Renders backtick-delimited spans as subtle
/// monospace inline-code chips without literal backticks.
pub fn note_line(theme: &ThemePalette, text: String) -> Div {
    let segments = parse_inline_code_segments(&text);
    if !segments
        .iter()
        .any(|segment| matches!(segment, NoteSegment::Code(_)))
    {
        return div()
            .text_size(px(12.0))
            .text_color(rgb(theme.text_secondary))
            .child(text);
    }

    let mut line = div()
        .flex()
        .flex_wrap()
        .items_center()
        .gap_y(px(2.0))
        .text_size(px(12.0))
        .text_color(rgb(theme.text_secondary));
    for segment in segments {
        match segment {
            NoteSegment::Text(plain) => {
                line = line.child(plain.to_string());
            }
            NoteSegment::Code(code) => {
                line = line.child(
                    div()
                        .font_family(mono_font())
                        .text_size(px(12.0))
                        .px(px(5.0))
                        .py(px(1.0))
                        .rounded(px(4.0))
                        .bg(rgb(theme.bg_tooltip_kbd))
                        .border_hairline()
                        .border_color(theme.border_tooltip_kbd)
                        .text_color(rgb(theme.text_tooltip_kbd))
                        .child(code.to_string()),
                );
            }
        }
    }
    line
}

/// Lay out at the natural text width, then fit the painted line to the resolved width.
pub fn one_line(text: impl Into<SharedString>, style: Div) -> Div {
    let mut text = text.into();
    if text.contains(['\r', '\n']) {
        text = text.replace("\r\n", " ").replace(['\r', '\n'], " ").into();
    }
    div()
        .flex()
        .w_full()
        .min_w_0()
        .child(style.min_w_0().overflow_hidden().child(OneLine(text)))
}

struct OneLine(SharedString);

#[derive(Clone, PartialEq)]
struct OneLineCacheKey {
    width_bits: u32,
    rem_bits: u32,
    scale_bits: u32,
    text: SharedString,
    text_style: TextStyle,
}

struct OneLineCache {
    key: OneLineCacheKey,
    line: Option<ShapedLine>,
}

/// Finds the longest non-empty UTF-8 prefix up to `max_end` accepted by `try_fit`,
/// checking `max_end` first and falling back to O(log N) binary search over char boundaries.
fn binary_search_fit_prefix<T>(
    text: &str,
    max_end: usize,
    mut try_fit: impl FnMut(&str) -> Option<T>,
) -> Option<T> {
    let limit = text.floor_char_boundary(max_end.min(text.len()));
    if limit == 0 {
        return None;
    }
    if let Some(val) = try_fit(&text[..limit]) {
        return Some(val);
    }
    let boundaries: Vec<usize> = text[..limit]
        .char_indices()
        .skip(1)
        .map(|(idx, _)| idx)
        .collect();
    if boundaries.is_empty() {
        return None;
    }
    let mut lo = 0usize;
    let mut hi = boundaries.len();
    let mut best = None;
    while lo < hi {
        let mid = lo + (hi - lo) / 2;
        if let Some(val) = try_fit(&text[..boundaries[mid]]) {
            best = Some(val);
            lo = mid + 1;
        } else {
            hi = mid;
        }
    }
    best
}

impl IntoElement for OneLine {
    type Element = Self;

    fn into_element(self) -> Self {
        self
    }
}

impl Element for OneLine {
    type RequestLayoutState = ShapedLine;
    type PrepaintState = Option<ShapedLine>;

    fn id(&self) -> Option<ElementId> {
        Some(ElementId::Name(self.0.clone()))
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        _: &mut App,
    ) -> (LayoutId, ShapedLine) {
        let line = Self::shape(self.0.clone(), window);
        // Snap the intrinsic width to device pixels so rounding both edges keeps short text intact.
        let scale = window.scale_factor();
        let natural_width = (line.width * scale).ceil() / scale;
        let natural_size = size(natural_width, Self::line_height(window));
        let id = window.request_measured_layout(Style::default(), move |_, _, _, _| natural_size);
        (id, line)
    }

    fn prepaint(
        &mut self,
        global_id: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        line: &mut ShapedLine,
        window: &mut Window,
        _: &mut App,
    ) -> Option<ShapedLine> {
        // GPUI 0.2.2 can cache its nowrap text before the flex width is known.
        let width = bounds.size.width;
        if line.width <= width {
            return Some(line.clone());
        }
        let cache_key = OneLineCacheKey {
            width_bits: f32::from(width).to_bits(),
            rem_bits: f32::from(window.rem_size()).to_bits(),
            scale_bits: window.scale_factor().to_bits(),
            text: self.0.clone(),
            text_style: window.text_style(),
        };
        if let Some(global_id) = global_id {
            let text = self.0.clone();
            return window.with_element_state::<OneLineCache, _>(global_id, |state, window| {
                if let Some(cached) = state
                    && cached.key == cache_key
                {
                    let out = cached.line.clone();
                    return (out, cached);
                }
                let computed = Self::truncate_to_width(&text, line, width, window);
                let out = computed.clone();
                (
                    out,
                    OneLineCache {
                        key: cache_key,
                        line: computed,
                    },
                )
            });
        }
        Self::truncate_to_width(&self.0, line, width, window)
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut ShapedLine,
        line: &mut Option<ShapedLine>,
        window: &mut Window,
        cx: &mut App,
    ) {
        if let Some(line) = line {
            #[cfg(all(test, target_os = "windows"))]
            tests::record_line(&line.text, bounds.size.width, line.width);
            let _ = line.paint(bounds.origin, Self::line_height(window), window, cx);
        }
    }
}

impl OneLine {
    fn truncate_to_width(
        text: &str,
        line: &ShapedLine,
        width: Pixels,
        window: &Window,
    ) -> Option<ShapedLine> {
        let ellipsis = Self::shape("…".into(), window);
        if ellipsis.width > width {
            return None;
        }
        let end = line.index_for_x(width - ellipsis.width).unwrap_or_default();
        let mut buf = String::with_capacity(end.saturating_add('…'.len_utf8()));
        binary_search_fit_prefix(text, end, |prefix| {
            buf.clear();
            buf.push_str(prefix);
            buf.push('…');
            let candidate = Self::shape(SharedString::from(buf.as_str().to_owned()), window);
            (candidate.width <= width).then_some(candidate)
        })
        .or(Some(ellipsis))
    }

    fn shape(text: SharedString, window: &Window) -> ShapedLine {
        let style = window.text_style();
        let size = style.font_size.to_pixels(window.rem_size());
        let run = style.to_run(text.len());
        window.text_system().shape_line(text, size, &[run], None)
    }

    fn line_height(window: &Window) -> Pixels {
        let style = window.text_style();
        style
            .line_height
            .to_pixels(style.font_size, window.rem_size())
    }
}

/// A path or other machine text under a row label, cut to one line.
pub fn mono_line(theme: &ThemePalette, text: String) -> Div {
    one_line(
        text,
        div()
            .font_family(mono_font())
            .text_size(px(11.5))
            .text_color(rgb(theme.text_secondary)),
    )
}

/// Failure text under a row label.
pub fn error_text(theme: &ThemePalette, text: String) -> Div {
    div()
        .text_size(px(12.0))
        .text_color(rgb(theme.status_failed.fg))
        .child(text)
}

/// A switch drawn from `on`; the row around it takes the click.
pub fn switch(theme: &ThemePalette, on: bool, enabled: bool) -> Div {
    let knob = div()
        .size(px(14.0))
        .rounded_full()
        .bg(rgb(theme.bg_surface));
    let mut track = div()
        .flex()
        .flex_none()
        .items_center()
        .w(px(30.0))
        .h(px(18.0))
        .px(px(2.0))
        .rounded_full()
        .bg(rgb(if on { theme.accent } else { theme.text_muted }))
        .child(knob);
    if on {
        track = track.justify_end();
    }
    if !enabled {
        track = track.opacity(0.5);
    }
    track
}

/// A whole row that flips a switch when clicked.
pub fn toggle_row(
    theme: &ThemePalette,
    id: SharedString,
    label: String,
    note: Option<String>,
    on: bool,
    enabled: bool,
    handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    let mut out = row(
        theme,
        label,
        note,
        Some(switch(theme, on, enabled).into_any_element()),
    )
    .id(id)
    .border_hairline()
    .border_color(gpui::transparent_black())
    .focus(|s| {
        if keyboard_focus_visible() {
            theme.focus_style(s).bg(rgb(theme.bg_surface_hover))
        } else {
            s
        }
    });
    if enabled {
        out = out
            .tab_index(0)
            .cursor_pointer()
            .hover(|s| s.bg(rgb(theme.bg_surface_hover)))
            .on_click(handler);
    }
    out
}

/// A small status label whose color says how much it needs attention.
pub fn chip(theme: &ThemePalette, text: String, tone: Tone) -> Div {
    let (bg, fg) = match tone {
        Tone::Ok => (theme.status_done.bg, theme.status_done.fg),
        Tone::Warn => (theme.status_attention.bg, theme.status_attention.fg),
        Tone::Bad => (theme.status_failed.bg, theme.status_failed.fg),
        Tone::Neutral => (theme.bg_surface_hover, theme.text_secondary),
    };
    div()
        .flex_none()
        .px(px(7.0))
        .rounded_full()
        .bg(rgb(bg))
        .text_color(rgb(fg))
        .text_size(px(11.5))
        .whitespace_nowrap()
        .child(text)
}

/// How loud a button is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Weight {
    /// Outlined: the normal action of a row.
    Normal,
    /// Text only, for a secondary action next to a normal one.
    Quiet,
    /// Text only in red, for an action that deletes.
    QuietDanger,
    /// Outlined in red, for Remove.
    Danger,
}

pub fn button(
    theme: &ThemePalette,
    id: SharedString,
    label: String,
    weight: Weight,
    enabled: bool,
    handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    let (fg, border, hover_border) = match weight {
        Weight::Normal => (
            theme.text_primary,
            Some(theme.border_control_rest),
            Some(theme.border_control_hover),
        ),
        Weight::Quiet => (theme.text_secondary, None, None),
        Weight::QuietDanger => (theme.status_failed.fg, None, None),
        Weight::Danger => (
            theme.status_failed.fg,
            Some(rgb(theme.border_danger)),
            Some(rgb(theme.border_danger)),
        ),
    };
    let mut b = div()
        .id(id)
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .min_h(px(24.0))
        .px(px(10.0))
        .py(px(3.0))
        .rounded(px(6.0))
        .border_hairline()
        .border_color(gpui::transparent_black())
        .text_size(px(12.5))
        .whitespace_nowrap()
        .text_color(rgb(fg))
        .focus(|s| theme.focus_style(s))
        .child(label);
    if let Some(border) = border {
        b = b.bg(rgb(theme.bg_surface)).border_color(border);
    }
    if enabled {
        b = b
            .tab_index(0)
            .cursor_pointer()
            .hover(move |s| {
                let s = s.bg(rgb(theme.bg_surface_hover));
                if let Some(hb) = hover_border {
                    s.border_color(hb)
                } else {
                    s
                }
            })
            .on_click(handler);
    } else {
        b = b.opacity(0.5);
    }
    b
}

/// One option of a segmented control; the control is a row of these.
pub fn segment(
    theme: &ThemePalette,
    id: SharedString,
    label: String,
    selected: bool,
    enabled: bool,
    handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    let mut s = div()
        .id(id)
        .flex()
        .items_center()
        .justify_center()
        .min_w(px(24.0))
        .min_h(px(24.0))
        .px(px(10.0))
        .py(px(2.0))
        .rounded(px(5.0))
        .border_hairline()
        .text_size(px(12.5))
        .whitespace_nowrap()
        .focus(|s| theme.focus_style(s))
        .child(label);
    s = if selected {
        s.bg(rgb(theme.bg_selected))
            .border_color(theme.border_control_rest)
            .text_color(rgb(theme.text_primary))
    } else {
        s.border_color(gpui::transparent_black())
            .text_color(rgb(theme.text_secondary))
    };
    if enabled {
        s = s.tab_index(0);
        if !selected {
            s = s
                .cursor_pointer()
                .hover(|s| {
                    s.bg(rgb(theme.bg_surface))
                        .text_color(rgb(theme.text_primary))
                })
                .on_click(handler);
        }
    } else {
        s = s.opacity(0.5);
    }
    s
}

/// The tray of a segmented control.
pub fn segments(theme: &ThemePalette, children: Vec<AnyElement>) -> Div {
    div()
        .flex()
        .flex_none()
        .p(px(2.0))
        .rounded(px(7.0))
        .bg(rgb(theme.bg_surface_hover))
        .children(children)
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{Display, Styled, relative};

    #[cfg(target_os = "windows")]
    thread_local! {
        static PAINTED_LINES: std::cell::RefCell<Option<Vec<(String, Pixels, Pixels)>>> =
            const { std::cell::RefCell::new(None) };
    }

    #[cfg(target_os = "windows")]
    pub(super) fn record_line(text: &str, width: Pixels, shaped: Pixels) {
        PAINTED_LINES.with_borrow_mut(|capture| {
            if let Some(lines) = capture {
                lines.push((text.into(), width, shaped));
            }
        });
    }

    #[test]
    fn one_line_binary_search_finds_exact_utf8_prefix_in_logarithmic_probes() {
        let ascii = "a".repeat(256);
        let mut probes = 0usize;
        let fit = binary_search_fit_prefix(&ascii, ascii.len(), |prefix| {
            probes += 1;
            (prefix.len() <= 37).then(|| prefix.to_owned())
        });
        assert_eq!(fit.as_deref(), Some(&ascii[..37]));
        assert!(
            probes <= 10,
            "expected O(log N) <= 10 probes for 256 chars, got {probes}"
        );

        // Multi-byte UTF-8 characters must stay on char boundaries and find exact max fit.
        let utf8 = "東京/ファイル/".repeat(20);
        let max_bytes = 25;
        let mut utf8_probes = 0usize;
        let fit_utf8 = binary_search_fit_prefix(&utf8, utf8.len(), |prefix| {
            utf8_probes += 1;
            (prefix.len() <= max_bytes).then(|| prefix.to_owned())
        })
        .expect("utf8 prefix fits");
        assert!(fit_utf8.len() <= max_bytes);
        assert!(utf8.is_char_boundary(fit_utf8.len()));
        let next_char_len = utf8[fit_utf8.len()..]
            .chars()
            .next()
            .map(char::len_utf8)
            .unwrap_or(0);
        assert!(fit_utf8.len() + next_char_len > max_bytes);
        assert!(utf8_probes <= 10);

        // Fast path: when `max_end` already fits, only 1 probe runs.
        let mut fast_probes = 0usize;
        let exact = binary_search_fit_prefix(&ascii, 40, |prefix| {
            fast_probes += 1;
            (prefix.len() <= 40).then_some(prefix.len())
        });
        assert_eq!(exact, Some(40));
        assert_eq!(fast_probes, 1);

        // When even 1 char exceeds width, returns None so caller falls back to ellipsis.
        let none = binary_search_fit_prefix(&ascii, 20, |_| Option::<usize>::None);
        assert_eq!(none, None);
    }

    #[test]
    fn one_line_gives_truncated_text_a_row_parent() {
        let mut el = one_line("x", div());
        let s = el.style();
        assert_eq!(s.display, Some(Display::Flex));
        assert_eq!(s.size.width, Some(relative(1.0).into()));
        assert_eq!(s.min_size.width, Some(px(0.0).into()));
    }

    #[test]
    fn group_card_refuses_to_shrink_in_constrained_flex_columns() {
        let theme = crate::ui::theme::ThemeMode::Dark.palette();
        let mut card = group(theme, vec![div().into_any_element()]);
        assert_eq!(card.style().flex_shrink, Some(0.0));
    }

    #[cfg(target_os = "windows")]
    #[test]
    #[ignore = "requires a Windows desktop and native fonts"]
    fn native_one_line_fits_resolved_width() {
        use crate::{i18n::UiLang, ui::status::status_pill};
        use gpui::{AppContext, Application, Context, Render, WindowOptions};
        use rocky_proto::pipe::Status;
        use std::{cell::RefCell, rc::Rc};

        type Rows = Rc<RefCell<Vec<Vec<Bounds<Pixels>>>>>;
        struct Probe(Rows);

        impl Render for Probe {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div()
                    .flex()
                    .flex_col()
                    .children([480.0, 800.0].map(|width| {
                        let rows = self.0.clone();
                        let clock =
                            probe_line("14:24".into(), 12.5, FontWeight::NORMAL, 0.0).w_auto();
                        // An odd starting inset puts the left edge between pixels at 150% DPI.
                        let pane = div()
                            .flex()
                            .flex_col()
                            .w(px(width))
                            .pl(px(25.0))
                            .pr(px(23.0));
                        pane.children([
                            probe_line(
                                format!("git{}", "-git-show".repeat(33)),
                                13.0,
                                FontWeight::BOLD,
                                0.0,
                            ),
                            probe_line("C:/東京/".repeat(50), 13.0, FontWeight::BOLD, 0.0),
                            probe_line("ENOENT".repeat(50), 11.0, FontWeight::NORMAL, 8.0),
                            probe_line("ls -la".into(), 13.0, FontWeight::BOLD, 0.0),
                            probe_line("14:24:05".into(), 12.5, FontWeight::NORMAL, 0.0),
                            div()
                                .flex()
                                .flex_wrap()
                                .items_center()
                                .gap(px(8.0))
                                .child(clock)
                                .child(status_pill(
                                    &ThemePalette::dark(),
                                    UiLang::En,
                                    Status::Working,
                                ))
                                .on_children_prepainted(move |bounds, _, _| {
                                    rows.borrow_mut().push(bounds)
                                }),
                        ])
                    }))
            }
        }

        fn probe_line(text: String, size: f32, weight: FontWeight, inset: f32) -> Div {
            one_line(
                text,
                div()
                    .font_family(mono_font())
                    .text_size(px(size))
                    .font_weight(weight)
                    .pl(px(inset)),
            )
        }

        PAINTED_LINES.with_borrow_mut(|capture| *capture = Some(Vec::new()));
        let rows = Rows::default();
        let capture = rows.clone();
        Application::new().run(move |cx| {
            let options = WindowOptions {
                show: false,
                focus: false,
                ..Default::default()
            };
            cx.open_window(options, |window, cx| {
                eprintln!("native scale: {}", window.scale_factor());
                cx.new(|_| Probe(capture))
            })
            .unwrap();
            cx.quit();
        });

        let samples = PAINTED_LINES.with_borrow_mut(|capture| capture.take().unwrap());
        let prefixes = ["git-git-show", "C:/東京/", "ENOENT"];
        for (text, bounds, drawn_width) in samples.iter() {
            let preview: String = text.chars().take(24).collect();
            eprintln!(
                "{bounds:?} resolved: {preview:?}, final {:?}, {} chars, {drawn_width:?} shaped",
                text.chars().last(),
                text.chars().count()
            );
        }
        assert!(samples.len() >= 12);
        for (index, (text, bounds, drawn_width)) in samples.iter().take(12).enumerate() {
            let case = index % 6;
            let viewport_width = if index < 6 { 480.0 } else { 800.0 };
            let inset = if case == 2 { 8.0 } else { 0.0 };
            if case < 3 {
                assert_eq!(*bounds, px(viewport_width - 48.0 - inset));
                assert!(text.starts_with(prefixes[case]) && text.ends_with('…'));
            } else {
                assert_eq!(text, ["ls -la", "14:24:05", "14:24"][case - 3]);
                assert!((*bounds - drawn_width.ceil()).abs() <= px(1.0));
            }
            assert!(drawn_width <= bounds);
        }
        for (narrow, wide) in samples[0..3].iter().zip(&samples[6..9]) {
            assert!(narrow.0.len() < wide.0.len());
        }
        let rows = rows.borrow();
        assert!(rows.len() >= 2);
        for bounds in rows.iter().take(2) {
            let [clock, status] = bounds.as_slice() else {
                panic!("expected timestamp and status")
            };
            eprintln!("Turn row: timestamp {clock:?}, status {status:?}");
            assert_eq!(clock.size.width, samples[5].1);
            assert!((status.left() - clock.right() - px(8.0)).abs() <= px(1.0));
            assert!((clock.center().y - status.center().y).abs() <= px(1.0));
        }
    }

    #[test]
    fn parse_inline_code_strips_backticks_for_check_registry_note_in_en_and_id() {
        use crate::i18n::{KnowledgeMsg, UiLang, knowledge_text};

        for lang in [UiLang::En, UiLang::Id] {
            let raw = knowledge_text(lang, &KnowledgeMsg::CheckRegistryNote);
            let segments = parse_inline_code_segments(&raw);
            assert!(
                segments.contains(&NoteSegment::Code("rocky check")),
                "expected inline code span for {lang:?}, got {segments:?}"
            );
            for segment in &segments {
                match segment {
                    NoteSegment::Text(t) | NoteSegment::Code(t) => {
                        assert!(
                            !t.contains('`'),
                            "rendered segment must not leak backticks: {t:?}"
                        );
                    }
                }
            }
            let _ = note_line(&ThemePalette::dark(), raw.clone());
            let _ = note_line(&ThemePalette::light(), raw);
        }
    }

    #[test]
    fn parse_inline_code_handles_plain_unmatched_and_empty_backticks() {
        assert_eq!(
            parse_inline_code_segments("Plain note without code."),
            vec![NoteSegment::Text("Plain note without code.")]
        );
        assert_eq!(
            parse_inline_code_segments("Unmatched `backtick stays intact"),
            vec![NoteSegment::Text("Unmatched `backtick stays intact")]
        );
        assert_eq!(
            parse_inline_code_segments("Empty `` ticks stay plain"),
            vec![NoteSegment::Text("Empty `` ticks stay plain")]
        );
    }
}
