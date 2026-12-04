//! Render tree for the first-use consent screen and the Settings install row.

use std::rc::Rc;

use gpui::prelude::*;
use gpui::{
    App, ClickEvent, Context, Div, EntityId, FontWeight, IntoElement, PathBuilder, ScrollHandle,
    SharedString, Stateful, Window, canvas, div, img, point, px, relative, rgb, svg,
};

use crate::cards_model::TooltipLine;
use crate::consent_view::{
    ConsentModel, PlanFailure, PlanRow, Stage, consent_notes, plan_failure_msg,
};
use crate::i18n::{CardMsg, Msg, SetupMsg, UiLang, card_text, tr};
use crate::setup_settings::home_short;
use crate::ui::dither_bg::{DitherMode, DitherSlotBounds, dither_backdrop, dither_slot_probe};
use crate::ui::harness::{HarnessKind, harness_icon_with_theme};
use crate::ui::settings_kit::{self as kit, toggle_row};
use crate::ui::sidebar::SidebarNavigation;
use crate::ui::status::dot_el;
use crate::ui::theme::{HairlineExt, ThemePalette};
use crate::ui::title_bar::mark;
use crate::ui::tooltip::{live_tooltip, mono_font};

/// Window width below which the consent screen hides the right-hand example panel.
pub const CONSENT_SPLIT_BELOW: f32 = 820.0;

const EDITORIAL_MAX_W: f32 = 520.0;
const EXAMPLE_CARD_MAX_W: f32 = 360.0;
const BRAND_MARK_SIZE: f32 = 30.0;
const CTA_HEIGHT: f32 = 40.0;
const CTA_RADIUS: f32 = 8.0;
const STEP_MARKER_SIZE: f32 = 14.0;
const FAILED_CROSS_BAR_W: f32 = 1.5;
const PLAN_PATH_MIN_CHARS: usize = 16;
const MONO_CHAR_ADVANCE_PX: f32 = 7.2;
/// Group border (2) + row horizontal padding (24) + harness icon (16) + gap (10) + scrollbar reserve (12).
const PLAN_ROW_CHROME_PX: f32 = 64.0;
const FILENAME_TAIL_STEM_CHARS: usize = 4;

/// Reuses the workspace sidebar's focus-and-bounds reveal tracker for the editorial scroll.
pub(crate) type ConsentNavigation = SidebarNavigation;

/// Actions the consent screen's interactive controls invoke.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConsentAction {
    ToggleAutostart,
    Agree,
    Later,
    Done,
    Retry,
}

pub type OnConsentAction<T> = fn(&mut T, ConsentAction, &mut Context<T>);

/// True when the consent screen shows the 52/48 split with the example evidence panel.
pub fn consent_split(width: f32) -> bool {
    width >= CONSENT_SPLIT_BELOW
}

fn text(lang: UiLang, m: SetupMsg) -> String {
    tr(lang, &Msg::Setup(m))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ConsentControls {
    pub show_retry: bool,
    pub show_done: bool,
    pub show_autostart: bool,
    pub show_agree: bool,
    pub agree_enabled: bool,
    pub show_later: bool,
    pub later_enabled: bool,
}

/// Which consent controls are shown and enabled for the current model state.
pub(crate) fn consent_controls(model: &ConsentModel) -> ConsentControls {
    let result = model.stage == Stage::Result;
    ConsentControls {
        show_retry: model.plan_failure == Some(PlanFailure::TimedOut),
        show_done: result,
        show_autostart: !result,
        show_agree: !result,
        agree_enabled: !result && model.can_agree(),
        show_later: !result,
        later_enabled: !result && model.can_later(),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ControlKind {
    Retry,
    Autostart,
    PrimaryCta,
    Secondary,
}

/// One interactive control rendered in the consent editorial panel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RenderedControl {
    pub id: &'static str,
    pub label: String,
    pub action: ConsentAction,
    pub enabled: bool,
    pub kind: ControlKind,
}

/// Exact list of interactive controls rendered for `model` and `lang`.
pub(crate) fn rendered_consent_controls(
    model: &ConsentModel,
    lang: UiLang,
) -> Vec<RenderedControl> {
    let controls = consent_controls(model);
    let mut out = Vec::new();
    if controls.show_retry {
        out.push(RenderedControl {
            id: "consent-retry",
            label: text(lang, SetupMsg::RemoveRetry),
            action: ConsentAction::Retry,
            enabled: true,
            kind: ControlKind::Retry,
        });
    }
    if controls.show_autostart {
        out.push(RenderedControl {
            id: "consent-autostart",
            label: text(lang, SetupMsg::ConsentAutostart),
            action: ConsentAction::ToggleAutostart,
            enabled: controls.agree_enabled,
            kind: ControlKind::Autostart,
        });
    }
    if controls.show_done {
        out.push(RenderedControl {
            id: "consent-done",
            label: text(lang, SetupMsg::ConsentDone),
            action: ConsentAction::Done,
            enabled: true,
            kind: ControlKind::PrimaryCta,
        });
    }
    if controls.show_agree {
        out.push(RenderedControl {
            id: "consent-agree",
            label: text(lang, SetupMsg::ConsentAgree),
            action: ConsentAction::Agree,
            enabled: controls.agree_enabled,
            kind: ControlKind::PrimaryCta,
        });
    }
    if controls.show_later {
        out.push(RenderedControl {
            id: "consent-later",
            label: text(lang, SetupMsg::ConsentLater),
            action: ConsentAction::Later,
            enabled: controls.later_enabled,
            kind: ControlKind::Secondary,
        });
    }
    out
}

/// One-line display text (preserving the filename) and full tooltip path for a plan row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ConsentPathDisplay {
    pub display: String,
    pub tooltip: String,
}

/// Derives the plan-row monospace character budget from the window width so the row fits without
/// end-clipping the filename at both 480 px unsplit and 820+ px split layouts.
pub(crate) fn plan_path_budget(window_width: f32) -> usize {
    if !window_width.is_finite() || window_width <= 0.0 {
        return PLAN_PATH_MIN_CHARS;
    }
    let split = consent_split(window_width);
    let panel_w = if split {
        window_width * 0.52
    } else {
        window_width
    };
    let pad_x = if split { 64.0 } else { 40.0 };
    let content_w = (panel_w - pad_x).min(EDITORIAL_MAX_W);
    let avail_w = (content_w - PLAN_ROW_CHROME_PX).max(0.0);
    ((avail_w / MONO_CHAR_ADVANCE_PX).floor() as usize).max(PLAN_PATH_MIN_CHARS)
}

/// Monospace cells one character occupies in the plan row. ASCII and `…` take one advance
/// (`MONO_CHAR_ADVANCE_PX`). Combining marks, the zero-width joiner and variation selectors
/// take none. Emoji and pictographs count as three, which covers their ~19 px fallback glyphs.
/// Every other character counts as two, which covers an 11.5 px full-width (CJK) glyph.
// ponytail: a char-class heuristic, not shaping; non-ASCII Latin (é, ü) counts as two cells and
// truncates a little early. Measure with the text system if that ever matters.
fn cell_width(c: char) -> usize {
    match c {
        _ if c.is_ascii() || c == '\u{2026}' => 1,
        '\u{0300}'..='\u{036F}' | '\u{200D}' | '\u{20E3}' | '\u{FE00}'..='\u{FE0F}' => 0,
        '\u{2600}'..='\u{27BF}' | '\u{1F000}'.. => 3,
        _ => 2,
    }
}

fn text_cells(s: &str) -> usize {
    s.chars().map(cell_width).sum()
}

/// Middle-truncates `name` to at most `budget` cells, keeping the extension and trailing stem
/// characters (e.g. `very-long-na…tail.json`).
fn middle_truncate_filename(name: &str, budget: usize) -> String {
    let chars: Vec<char> = name.chars().collect();
    let cells = text_cells(name);
    if cells <= budget {
        return name.to_string();
    }
    if budget == 0 {
        return String::new();
    }
    if budget == 1 {
        return "\u{2026}".to_string();
    }

    let available = budget - 1; // reserve 1 cell for '…'
    let ext_cells = chars
        .iter()
        .rposition(|&c| c == '.')
        .filter(|&dot| dot > 0 && dot + 1 < chars.len())
        .map(|dot| chars[dot..].iter().copied().map(cell_width).sum())
        .unwrap_or(0);

    let tail_target = if ext_cells > 0 && ext_cells <= available {
        let min_head = (available - ext_cells).min(FILENAME_TAIL_STEM_CHARS);
        (ext_cells + FILENAME_TAIL_STEM_CHARS).min(available - min_head)
    } else if ext_cells > available {
        available
    } else {
        (available / 3).max(FILENAME_TAIL_STEM_CHARS).min(available)
    };

    let mut tail_len = 0;
    let mut tail_used = 0;
    for &c in chars.iter().rev() {
        if tail_used + cell_width(c) > tail_target {
            break;
        }
        tail_used += cell_width(c);
        tail_len += 1;
    }
    let mut head_len = 0;
    let mut head_used = 0;
    for &c in &chars[..chars.len() - tail_len] {
        if head_used + cell_width(c) > available - tail_used {
            break;
        }
        head_used += cell_width(c);
        head_len += 1;
    }
    // Never cut inside a displayed character: a cut may not sit next to a mark, joiner or
    // selector, or after a joiner, so a joined emoji (👩‍💻) or a decomposed accent stays whole
    // or goes whole.
    let splits = |i: usize| {
        i > 0 && i < chars.len() && (cell_width(chars[i]) == 0 || chars[i - 1] == '\u{200D}')
    };
    while tail_len > 0 && splits(chars.len() - tail_len) {
        tail_len -= 1;
    }
    while head_len > 0 && splits(head_len) {
        head_len -= 1;
    }

    let mut out = String::with_capacity(name.len());
    out.extend(&chars[..head_len]);
    out.push('\u{2026}');
    out.extend(&chars[chars.len() - tail_len..]);
    out
}

/// Formats a setup target path for one-line display within `budget` characters while preserving the
/// full original path for tooltips.
///
/// Replaces the home prefix via [`home_short`], then start-truncates long directory prefixes with
/// `…` so the trailing filename (and immediate parent directory when it fits) stays visible. If
/// the filename itself exceeds the remaining budget, middle-truncates it while keeping its
/// extension and trailing characters.
pub(crate) fn format_plan_path(
    path: &str,
    home: Option<&str>,
    budget: usize,
) -> ConsentPathDisplay {
    let tooltip = path.to_string();
    let short = home_short(path, home);
    if text_cells(&short) <= budget {
        return ConsentPathDisplay {
            display: short,
            tooltip,
        };
    }

    let sep = if short.contains('\\') { '\\' } else { '/' };
    let segments: Vec<&str> = short.split(['/', '\\']).filter(|s| !s.is_empty()).collect();
    if segments.is_empty() {
        return ConsentPathDisplay {
            display: middle_truncate_filename(&short, budget),
            tooltip,
        };
    }
    if segments.len() == 1 {
        return ConsentPathDisplay {
            display: middle_truncate_filename(segments[0], budget),
            tooltip,
        };
    }

    let filename = *segments.last().unwrap();
    let prefix_len = 2; // '…' + separator
    if prefix_len + text_cells(filename) > budget {
        let display = if budget > prefix_len + 2 {
            let truncated = middle_truncate_filename(filename, budget - prefix_len);
            if filename.contains('.') && !truncated.contains('.') {
                // The `…/` prefix would cost the extension its dot; the filename alone wins.
                middle_truncate_filename(filename, budget)
            } else {
                format!("\u{2026}{sep}{truncated}")
            }
        } else {
            middle_truncate_filename(filename, budget)
        };
        return ConsentPathDisplay { display, tooltip };
    }

    // Include the filename; add parent segments from the right while within budget.
    let mut kept = vec![filename];
    let mut used = prefix_len + text_cells(filename);
    for segment in segments[..segments.len() - 1].iter().rev() {
        let added = 1 + text_cells(segment);
        if used + added > budget {
            break;
        }
        kept.push(*segment);
        used += added;
    }
    kept.reverse();
    let mut display = String::from("\u{2026}");
    display.push(sep);
    display.push_str(&kept.join(&sep.to_string()));
    ConsentPathDisplay { display, tooltip }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ConsentPlanRowView {
    pub harness_id: String,
    pub title: String,
    pub installed_label: Option<String>,
    pub path: ConsentPathDisplay,
    pub failure: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct EditorialView {
    pub plan_failure: Option<String>,
    pub stage_notice: Option<(String, bool)>,
    pub rows: Vec<ConsentPlanRowView>,
    pub setup_notes: Vec<String>,
    pub consent_notes: Vec<String>,
    pub autostart: bool,
    pub controls: Vec<RenderedControl>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ExampleStepKind {
    Edit,
    Failed,
    Fix,
    Pass,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ExampleStep {
    pub kind: ExampleStepKind,
    pub label: String,
}

/// Static illustrative evidence shown beside consent setup; never reads real memory or daemon state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ExampleEvidence {
    pub tag: String,
    pub steps: [ExampleStep; 4],
    pub recorded_label: String,
    pub recorded_text: String,
    pub agent_said_label: String,
    pub agent_said_text: String,
}

pub(crate) fn example_evidence(lang: UiLang) -> ExampleEvidence {
    ExampleEvidence {
        tag: text(lang, SetupMsg::ConsentExampleTag),
        steps: [
            ExampleStep {
                kind: ExampleStepKind::Edit,
                label: text(lang, SetupMsg::ConsentExampleStepEdit),
            },
            ExampleStep {
                kind: ExampleStepKind::Failed,
                label: text(lang, SetupMsg::ConsentExampleStepFail),
            },
            ExampleStep {
                kind: ExampleStepKind::Fix,
                label: text(lang, SetupMsg::ConsentExampleStepFix),
            },
            ExampleStep {
                kind: ExampleStepKind::Pass,
                label: text(lang, SetupMsg::ConsentExampleStepPass),
            },
        ],
        recorded_label: text(lang, SetupMsg::ConsentExampleRecordedLabel),
        recorded_text: text(lang, SetupMsg::ConsentExampleRecordedDetail),
        agent_said_label: card_text(lang, &CardMsg::AgentSaid),
        agent_said_text: text(lang, SetupMsg::ConsentExampleAgentQuote),
    }
}

/// Complete view-model rendered by [`consent_screen`], keeping real setup data strictly in `editorial`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ConsentScreenView {
    pub split: bool,
    pub editorial: EditorialView,
    pub preview: Option<ExampleEvidence>,
}

pub(crate) fn build_consent_view(
    model: &ConsentModel,
    lang: UiLang,
    width: f32,
    home: Option<&str>,
) -> ConsentScreenView {
    let split = consent_split(width);
    let controls = rendered_consent_controls(model, lang);
    let is_result = model.stage == Stage::Result;
    let stage_notice = match &model.stage {
        Stage::Loading => Some((text(lang, SetupMsg::ConsentLoading), false)),
        Stage::Applying => Some((text(lang, SetupMsg::ConsentApplying), false)),
        Stage::Failed(error) => Some((
            text(
                lang,
                SetupMsg::ConsentFailed {
                    error: error.clone(),
                },
            ),
            true,
        )),
        Stage::Ready | Stage::Result => None,
    };
    let path_budget = plan_path_budget(width);
    let rows = model
        .rows
        .iter()
        .map(|row| plan_row_view(row, lang, home, path_budget))
        .collect();
    let consent_notes = if is_result {
        Vec::new()
    } else {
        consent_notes(lang).into_iter().collect()
    };
    ConsentScreenView {
        split,
        editorial: EditorialView {
            plan_failure: model
                .plan_failure
                .map(|why| text(lang, plan_failure_msg(why))),
            stage_notice,
            rows,
            setup_notes: model.setup_notes.clone(),
            consent_notes,
            autostart: model.autostart,
            controls,
        },
        preview: split.then(|| example_evidence(lang)),
    }
}

fn plan_row_view(
    row: &PlanRow,
    lang: UiLang,
    home: Option<&str>,
    path_budget: usize,
) -> ConsentPlanRowView {
    let kind = HarnessKind::from_id(Some(row.harness.as_str()));
    ConsentPlanRowView {
        harness_id: row.harness.clone(),
        title: format!("{} \u{00b7} {}", kind.display_name(), row.kind),
        installed_label: row
            .installed
            .then(|| text(lang, SetupMsg::ConsentInstalled)),
        path: format_plan_path(&row.path, home, path_budget),
        failure: row.failure.as_ref().map(|f| tr(lang, f)),
    }
}

/// Two 45-degree diagonals for the failed step marker in box coordinates.
fn failed_cross_segments(size: f32) -> [((f32, f32), (f32, f32)); 2] {
    let center = size / 2.0;
    let half = size * 0.22;
    let near = center - half;
    let far = center + half;
    [((near, near), (far, far)), ((near, far), (far, near))]
}

fn cta_button(
    theme: &ThemePalette,
    id: &'static str,
    label: String,
    enabled: bool,
    handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    let mut b = div()
        .id(SharedString::from(id))
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .h(px(CTA_HEIGHT))
        .min_w(px(24.0))
        .px(px(16.0))
        .rounded(px(CTA_RADIUS))
        .border_hairline()
        .border_color(gpui::transparent_black())
        .bg(rgb(theme.cta_bg))
        .text_color(rgb(theme.cta_fg))
        .text_size(px(13.5))
        .font_weight(FontWeight::MEDIUM)
        .whitespace_nowrap()
        .focus(|s| theme.focus_style(s))
        .child(label);
    if enabled {
        b = b
            .tab_index(0)
            .cursor_pointer()
            .hover(|s| s.opacity(0.9))
            .on_click(handler);
    } else {
        b = b.opacity(0.5);
    }
    b
}

fn secondary_button(
    theme: &ThemePalette,
    id: &'static str,
    label: String,
    enabled: bool,
    handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    let mut b = div()
        .id(SharedString::from(id))
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .h(px(CTA_HEIGHT))
        .min_w(px(24.0))
        .px(px(14.0))
        .rounded(px(CTA_RADIUS))
        .border_hairline()
        .border_color(theme.border_control_rest)
        .bg(rgb(theme.bg_surface))
        .text_color(rgb(theme.text_primary))
        .text_size(px(13.5))
        .font_weight(FontWeight::MEDIUM)
        .whitespace_nowrap()
        .focus(|s| theme.focus_style(s))
        .child(label);
    if enabled {
        b = b
            .tab_index(0)
            .cursor_pointer()
            .hover(|s| {
                s.bg(rgb(theme.bg_surface_hover))
                    .border_color(theme.border_control_hover)
            })
            .on_click(handler);
    } else {
        b = b.opacity(0.5);
    }
    b
}

fn plan_row(theme: &'static ThemePalette, idx: usize, row: &ConsentPlanRowView) -> Div {
    let kind = HarnessKind::from_id(Some(row.harness_id.as_str()));
    let mut head = div().flex().flex_wrap().items_center().gap(px(6.0)).child(
        div()
            .text_size(px(13.5))
            .font_weight(FontWeight::MEDIUM)
            .text_color(rgb(theme.text_primary))
            .child(row.title.clone()),
    );
    if let Some(installed) = &row.installed_label {
        head = head.child(
            div()
                .flex_none()
                .text_size(px(12.0))
                .text_color(rgb(theme.status_done.fg))
                .child(installed.clone()),
        );
    }
    let path_cell = live_tooltip(
        format!("consent-plan-path:{idx}:tooltip"),
        theme,
        vec![TooltipLine::text(&row.path.tooltip)],
        div()
            .id(SharedString::from(format!("consent-plan-path:{idx}")))
            .w_full()
            .min_w_0()
            .child(kit::mono_line(theme, row.path.display.clone())),
    );
    let mut body = div()
        .flex()
        .flex_col()
        .flex_1()
        .min_w_0()
        .gap(px(3.0))
        .child(head)
        .child(path_cell);
    if let Some(failure) = &row.failure {
        body = body.child(kit::error_text(theme, failure.clone()));
    }
    div()
        .flex()
        .items_start()
        .gap(px(10.0))
        .px(px(12.0))
        .py(px(10.0))
        .min_w_0()
        .child(
            div()
                .pt(px(2.0))
                .flex_none()
                .child(harness_icon_with_theme(theme, &kind, px(16.0))),
        )
        .child(body)
}

fn brand_header(theme: &ThemePalette, lang: UiLang) -> Div {
    let pill = div()
        .flex()
        .flex_none()
        .items_center()
        .gap(px(6.0))
        .px(px(8.0))
        .py(px(2.0))
        .rounded_full()
        .bg(rgb(theme.bg_surface))
        .border_hairline()
        .border_color(theme.border_subtle)
        .child(dot_el(theme.status_done.dot).size(px(6.0)))
        .child(
            div()
                .text_size(px(11.5))
                .text_color(rgb(theme.text_secondary))
                .whitespace_nowrap()
                .child(text(lang, SetupMsg::ConsentLocalOnly)),
        );
    div()
        .flex()
        .flex_wrap()
        .items_center()
        .gap(px(10.0))
        .child(
            div()
                .flex()
                .flex_none()
                .items_center()
                .gap(px(8.0))
                .child(img(mark()).size(px(BRAND_MARK_SIZE)).flex_none())
                .child(
                    div()
                        .text_size(px(15.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(theme.text_primary))
                        .child("rocky"),
                ),
        )
        .child(pill)
}

fn editorial_panel_shell(
    theme: &ThemePalette,
    split: bool,
    scroll: Option<&ScrollHandle>,
    content: Div,
) -> Stateful<Div> {
    let mut panel = div()
        .id(SharedString::from("consent-editorial"))
        .flex()
        .flex_col()
        .items_start()
        .h_full()
        .min_h_0()
        .min_w_0()
        .overflow_y_scroll()
        .bg(rgb(theme.bg_canvas))
        .px(px(if split { 32.0 } else { 20.0 }))
        .py(px(if split { 28.0 } else { 14.0 }))
        .child(content);
    if let Some(scroll) = scroll {
        panel = panel.track_scroll(scroll);
    }
    if split {
        panel.w(relative(0.52)).flex_none()
    } else {
        panel.w_full().flex_1()
    }
}

fn consent_screen_shell(theme: &ThemePalette) -> Stateful<Div> {
    div()
        .id(SharedString::from("consent"))
        .flex()
        .flex_row()
        .flex_1()
        .min_h_0()
        .min_w_0()
        .size_full()
        .bg(rgb(theme.bg_canvas))
        .text_color(rgb(theme.text_primary))
}

type SharedClickHandler = Rc<dyn Fn(&ClickEvent, &mut Window, &mut App)>;

fn shared_click_handler<T: 'static>(
    control: &RenderedControl,
    cx: &mut Context<T>,
    on_action: OnConsentAction<T>,
) -> SharedClickHandler {
    let action = control.action;
    Rc::new(cx.listener(move |this, _, _, cx| on_action(this, action, cx)))
}

fn invoke_shared(
    handler: &SharedClickHandler,
) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static {
    let handler = Rc::clone(handler);
    move |ev, window, cx| handler(ev, window, cx)
}

fn track_control(
    control: &RenderedControl,
    full_width: bool,
    element: Stateful<Div>,
    click: SharedClickHandler,
    nav: &mut ConsentNavigation,
    window: &mut Window,
    cx: &mut App,
) -> gpui::AnyElement {
    if !control.enabled {
        let _ = click;
        return element.into_any_element();
    }
    let key = SharedString::from(format!("consent-focus:{}", control.id));
    let (index, focus) = nav.register_keyed(key, window, cx);
    #[cfg(test)]
    nav.record_click(index, click);
    #[cfg(not(test))]
    let _ = click;
    nav.capture_item(index, full_width, element.track_focus(&focus))
        .into_any_element()
}

#[allow(clippy::too_many_arguments)]
fn editorial_panel<T: 'static>(
    theme: &'static ThemePalette,
    view: &EditorialView,
    lang: UiLang,
    split: bool,
    scroll: &ScrollHandle,
    nav: &mut ConsentNavigation,
    window: &mut Window,
    cx: &mut Context<T>,
    on_action: OnConsentAction<T>,
) -> Stateful<Div> {
    let mut content = div()
        .flex()
        .flex_col()
        .flex_none()
        .w_full()
        .max_w(px(EDITORIAL_MAX_W))
        .gap(px(14.0))
        .child(brand_header(theme, lang))
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(6.0))
                .child(
                    div()
                        .text_size(px(27.0))
                        .font_weight(FontWeight::MEDIUM)
                        .line_height(relative(1.22))
                        .text_color(rgb(theme.text_primary))
                        .child(text(lang, SetupMsg::ConsentHeading)),
                )
                .child(
                    div()
                        .text_size(px(13.5))
                        .line_height(relative(1.5))
                        .text_color(rgb(theme.text_secondary))
                        .child(text(lang, SetupMsg::ConsentSubtitle)),
                ),
        );

    if let Some(failure) = &view.plan_failure {
        let mut fail = div().flex().flex_wrap().items_center().gap_2().child(
            div()
                .text_size(px(13.5))
                .text_color(rgb(theme.status_failed.fg))
                .child(failure.clone()),
        );
        for control in view
            .controls
            .iter()
            .filter(|c| c.kind == ControlKind::Retry)
        {
            let click = shared_click_handler(control, cx, on_action);
            let btn = kit::button(
                theme,
                SharedString::from(control.id),
                control.label.clone(),
                kit::Weight::Normal,
                control.enabled,
                invoke_shared(&click),
            )
            .min_h(px(28.0))
            .min_w(px(24.0));
            fail = fail.child(track_control(control, false, btn, click, nav, window, cx));
        }
        content = content.child(fail);
    }

    if let Some((notice, is_error)) = &view.stage_notice {
        content = content.child(
            div()
                .text_size(px(13.5))
                .text_color(rgb(if *is_error {
                    theme.status_failed.fg
                } else {
                    theme.text_secondary
                }))
                .child(notice.clone()),
        );
    }

    let mut scope = div().flex().flex_col().flex_shrink_0().gap(px(8.0)).child(
        div()
            .text_size(px(12.0))
            .font_weight(FontWeight::MEDIUM)
            .text_color(rgb(theme.text_secondary))
            .child(text(lang, SetupMsg::ConsentScopeHeading)),
    );
    if !view.rows.is_empty() {
        let rows = view
            .rows
            .iter()
            .enumerate()
            .map(|(idx, row)| plan_row(theme, idx, row).into_any_element())
            .collect();
        scope = scope.child(kit::group(theme, rows));
    }
    content = content.child(scope);

    if !view.setup_notes.is_empty() || !view.consent_notes.is_empty() {
        let mut notes = div().flex().flex_col().flex_shrink_0().gap(px(4.0));
        for note in view.setup_notes.iter().chain(&view.consent_notes) {
            notes = notes.child(
                div()
                    .text_size(px(12.0))
                    .text_color(rgb(theme.text_secondary))
                    .child(note.clone()),
            );
        }
        content = content.child(notes);
    }

    for control in view
        .controls
        .iter()
        .filter(|c| c.kind == ControlKind::Autostart)
    {
        let click = shared_click_handler(control, cx, on_action);
        let row = toggle_row(
            theme,
            SharedString::from(control.id),
            control.label.clone(),
            None,
            view.autostart,
            control.enabled,
            invoke_shared(&click),
        );
        content = content.child(
            kit::group(
                theme,
                vec![track_control(control, true, row, click, nav, window, cx)],
            )
            .flex_shrink_0(),
        );
    }

    let mut actions = div()
        .flex()
        .flex_wrap()
        .flex_shrink_0()
        .items_center()
        .gap(px(10.0));
    for control in view
        .controls
        .iter()
        .filter(|c| matches!(c.kind, ControlKind::PrimaryCta | ControlKind::Secondary))
    {
        let click = shared_click_handler(control, cx, on_action);
        let btn = match control.kind {
            ControlKind::PrimaryCta => cta_button(
                theme,
                control.id,
                control.label.clone(),
                control.enabled,
                invoke_shared(&click),
            ),
            ControlKind::Secondary => secondary_button(
                theme,
                control.id,
                control.label.clone(),
                control.enabled,
                invoke_shared(&click),
            ),
            ControlKind::Retry | ControlKind::Autostart => unreachable!(),
        };
        actions = actions.child(track_control(control, false, btn, click, nav, window, cx));
    }
    content = content.child(actions);

    editorial_panel_shell(theme, split, Some(scroll), content)
}

fn step_marker(theme: &ThemePalette, kind: ExampleStepKind) -> Div {
    match kind {
        ExampleStepKind::Edit | ExampleStepKind::Fix => div()
            .size(px(STEP_MARKER_SIZE))
            .rounded_full()
            .flex()
            .items_center()
            .justify_center()
            .flex_none()
            .bg(rgb(theme.bg_surface))
            .border_hairline()
            .border_color(rgb(theme.border_strong))
            .child(
                div()
                    .size(px(4.0))
                    .rounded_full()
                    .bg(rgb(theme.text_secondary)),
            ),
        ExampleStepKind::Failed => {
            let color = rgb(theme.status_failed.fg);
            div()
                .relative()
                .size(px(STEP_MARKER_SIZE))
                .rounded_full()
                .flex_none()
                .bg(rgb(theme.bg_surface))
                .border(px(1.5))
                .border_color(color)
                .child(
                    canvas(
                        |_, _, _| (),
                        move |bounds, (), window, _| {
                            let at =
                                |(x, y)| point(bounds.origin.x + px(x), bounds.origin.y + px(y));
                            for (a, b) in failed_cross_segments(STEP_MARKER_SIZE) {
                                let mut path = PathBuilder::stroke(px(FAILED_CROSS_BAR_W));
                                path.move_to(at(a));
                                path.line_to(at(b));
                                if let Ok(path) = path.build() {
                                    window.paint_path(path, color);
                                }
                            }
                        },
                    )
                    .absolute()
                    .top_0()
                    .left_0()
                    .size(px(STEP_MARKER_SIZE)),
                )
        }
        ExampleStepKind::Pass => div()
            .size(px(STEP_MARKER_SIZE))
            .rounded_full()
            .flex()
            .items_center()
            .justify_center()
            .flex_none()
            .bg(rgb(theme.status_done.bg))
            .border_hairline()
            .border_color(rgb(theme.status_done.dot))
            .text_size(px(9.0))
            .line_height(relative(1.0))
            .font_weight(FontWeight::MEDIUM)
            .text_color(rgb(theme.status_done.fg))
            .child("\u{2713}"),
    }
}

fn example_card(theme: &ThemePalette, example: &ExampleEvidence) -> Div {
    let tag = div().flex().items_start().child(
        div()
            .flex_none()
            .px(px(8.0))
            .py(px(2.0))
            .rounded(px(6.0))
            .bg(rgb(theme.bg_surface_hover))
            .border_hairline()
            .border_color(theme.border_subtle)
            .text_size(px(11.5))
            .font_weight(FontWeight::MEDIUM)
            .text_color(rgb(theme.text_secondary))
            .whitespace_nowrap()
            .child(example.tag.clone()),
    );

    let last = example.steps.len().saturating_sub(1);
    let mut steps = div().flex().flex_col();
    for (idx, step) in example.steps.iter().enumerate() {
        let has_line = idx < last;
        let label_color = match step.kind {
            ExampleStepKind::Failed => theme.status_failed.fg,
            ExampleStepKind::Pass => theme.status_done.fg,
            ExampleStepKind::Edit | ExampleStepKind::Fix => theme.text_primary,
        };
        let mut rail = div()
            .w(px(16.0))
            .flex_none()
            .flex()
            .flex_col()
            .items_center()
            .child(step_marker(theme, step.kind));
        if has_line {
            rail = rail.child(
                div()
                    .w(px(1.0))
                    .flex_1()
                    .min_h(px(10.0))
                    .bg(rgb(theme.border_strong)),
            );
        }
        let mut text_cell = div().flex_1().min_w_0().child(kit::one_line(
            step.label.clone(),
            div()
                .font_family(mono_font())
                .text_size(px(11.5))
                .text_color(rgb(label_color)),
        ));
        if has_line {
            text_cell = text_cell.pb(px(8.0));
        }
        steps = steps.child(div().flex().gap(px(8.0)).child(rail).child(text_cell));
    }

    let recorded = div()
        .flex()
        .flex_col()
        .gap(px(4.0))
        .pt(px(10.0))
        .border_t_hairline()
        .border_color(theme.border_subtle)
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(6.0))
                .child(
                    svg()
                        .path("icons/shield.svg")
                        .size(px(14.0))
                        .flex_none()
                        .text_color(rgb(theme.text_secondary)),
                )
                .child(
                    div()
                        .text_size(px(12.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(rgb(theme.text_primary))
                        .child(example.recorded_label.clone()),
                ),
        )
        .child(kit::one_line(
            example.recorded_text.clone(),
            div()
                .font_family(mono_font())
                .text_size(px(11.5))
                .text_color(rgb(theme.text_secondary)),
        ));

    let agent_said = div()
        .flex()
        .flex_col()
        .gap(px(4.0))
        .pt(px(10.0))
        .border_t_hairline()
        .border_color(theme.border_subtle)
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(6.0))
                .child(
                    svg()
                        .path("icons/quote.svg")
                        .size(px(14.0))
                        .flex_none()
                        .text_color(rgb(theme.text_secondary)),
                )
                .child(
                    div()
                        .text_size(px(12.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(rgb(theme.text_primary))
                        .child(example.agent_said_label.clone()),
                ),
        )
        .child(
            div()
                .pl(px(8.0))
                .border_l_2()
                .border_color(rgb(theme.border_strong))
                .text_size(px(12.0))
                .italic()
                .text_color(rgb(theme.text_secondary))
                .child(example.agent_said_text.clone()),
        );

    div()
        .relative()
        .flex()
        .flex_col()
        .w_full()
        .max_w(px(EXAMPLE_CARD_MAX_W))
        .gap(px(12.0))
        .p(px(16.0))
        .rounded(px(9.0))
        .bg(rgb(theme.bg_elevated))
        .border_hairline()
        .border_color(theme.border_subtle)
        .shadow(vec![theme.float_shadow()])
        .child(tag)
        .child(steps)
        .child(recorded)
        .child(agent_said)
}

fn example_panel(
    theme: &ThemePalette,
    example: &ExampleEvidence,
    dither_phase: f32,
    dither_slot: Option<(DitherSlotBounds, EntityId)>,
) -> Div {
    let mut panel = div()
        .relative()
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .w(relative(0.48))
        .h_full()
        .min_h_0()
        .min_w_0()
        .p(px(24.0))
        .overflow_hidden()
        .border_l_hairline()
        .border_color(theme.border_subtle);
    panel = if let Some((slot, dither_id)) = dither_slot {
        panel.child(dither_slot_probe(slot, Some(dither_id)))
    } else {
        panel.bg(rgb(theme.bg_canvas)).child(dither_backdrop(
            DitherMode::SplitStrata,
            theme.mode(),
            dither_phase,
        ))
    };
    panel.child(example_card(theme, example))
}

/// The whole consent screen: a 52/48 setup + example split at wide widths,
/// collapsing to a scrollable editorial panel on narrow windows.
#[allow(clippy::too_many_arguments)]
pub(crate) fn consent_screen<T: 'static>(
    theme: &'static ThemePalette,
    model: &ConsentModel,
    lang: UiLang,
    width: f32,
    dither_phase: f32,
    dither_slot: Option<(DitherSlotBounds, EntityId)>,
    home: Option<&str>,
    scroll: &ScrollHandle,
    window: &mut Window,
    cx: &mut Context<T>,
    on_action: OnConsentAction<T>,
) -> (Stateful<Div>, ConsentNavigation) {
    let view = build_consent_view(model, lang, width, home);
    let mut nav = ConsentNavigation::default();
    let mut root = consent_screen_shell(theme);
    if dither_slot.is_some() && view.preview.is_some() {
        root.style().background = None;
    }
    root = root.child(editorial_panel(
        theme,
        &view.editorial,
        lang,
        view.split,
        scroll,
        &mut nav,
        window,
        cx,
        on_action,
    ));
    if let Some(example) = &view.preview {
        root = root.child(example_panel(theme, example, dither_phase, dither_slot));
    }
    (root, nav)
}

/// The Settings row that opens the consent screen.
pub fn install_row(
    theme: &ThemePalette,
    lang: UiLang,
    handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    kit::button(
        theme,
        SharedString::from("settings-install"),
        text(lang, SetupMsg::ConsentInstall),
        kit::Weight::Normal,
        true,
        handler,
    )
    .min_h(px(24.0))
    .min_w(px(24.0))
}

#[cfg(test)]
mod tests {
    use gpui::{Overflow, Styled};
    use rocky_proto::pipe::{SetupTarget, TargetState};

    use super::*;
    use crate::requests::{Outcome, RequestKind};
    use crate::ui::sidebar::reveal_focused_offset;
    use crate::ui::theme::ThemeMode;

    fn sample_target(harness: &str, state: TargetState) -> SetupTarget {
        SetupTarget {
            harness: harness.into(),
            kind: "hooks".into(),
            path: format!("/home/user/.{harness}/settings.json"),
            state,
            detail: None,
        }
    }

    #[test]
    fn consent_preview_hides_on_narrow_windows() {
        assert!(consent_split(1120.0));
        assert!(consent_split(820.0));
        assert!(!consent_split(819.0));
    }

    #[test]
    fn consent_rendered_controls_and_actions_match_stage() {
        let summary = |model: &ConsentModel, lang: UiLang| {
            rendered_consent_controls(model, lang)
                .into_iter()
                .map(|c| (c.id, c.action, c.enabled, c.kind))
                .collect::<Vec<_>>()
        };

        // Loading: autostart + Agree disabled, Later enabled, no Retry or Done.
        let mut model = ConsentModel::default();
        model.open();
        assert_eq!(
            summary(&model, UiLang::En),
            vec![
                (
                    "consent-autostart",
                    ConsentAction::ToggleAutostart,
                    false,
                    ControlKind::Autostart
                ),
                (
                    "consent-agree",
                    ConsentAction::Agree,
                    false,
                    ControlKind::PrimaryCta
                ),
                (
                    "consent-later",
                    ConsentAction::Later,
                    true,
                    ControlKind::Secondary
                ),
            ]
        );

        // TimedOut plan failure adds Retry while keeping autostart, disabled Agree, and enabled Later.
        model.route(RequestKind::Plan, Outcome::Expired, "late");
        assert_eq!(
            summary(&model, UiLang::En),
            vec![
                (
                    "consent-retry",
                    ConsentAction::Retry,
                    true,
                    ControlKind::Retry
                ),
                (
                    "consent-autostart",
                    ConsentAction::ToggleAutostart,
                    false,
                    ControlKind::Autostart
                ),
                (
                    "consent-agree",
                    ConsentAction::Agree,
                    false,
                    ControlKind::PrimaryCta
                ),
                (
                    "consent-later",
                    ConsentAction::Later,
                    true,
                    ControlKind::Secondary
                ),
            ]
        );

        // Ready enables autostart, Agree, and Later; removes Retry.
        assert!(model.retry_plan());
        model.on_plan(&[sample_target("claude-code", TargetState::Missing)]);
        let ready_controls = rendered_consent_controls(&model, UiLang::Id);
        assert_eq!(
            summary(&model, UiLang::Id),
            vec![
                (
                    "consent-autostart",
                    ConsentAction::ToggleAutostart,
                    true,
                    ControlKind::Autostart
                ),
                (
                    "consent-agree",
                    ConsentAction::Agree,
                    true,
                    ControlKind::PrimaryCta
                ),
                (
                    "consent-later",
                    ConsentAction::Later,
                    true,
                    ControlKind::Secondary
                ),
            ]
        );
        assert_eq!(ready_controls[1].label, "Aktifkan hook lokal");
        assert_eq!(ready_controls[2].label, "Lewati dulu");

        // Invoking each rendered control's action triggers the exact expected state transition.
        let mut dispatched = Vec::new();
        for control in &ready_controls {
            match control.action {
                ConsentAction::ToggleAutostart => {
                    model.autostart = !model.autostart;
                    dispatched.push("toggle-autostart");
                }
                ConsentAction::Agree => dispatched.push("agree"),
                ConsentAction::Later => dispatched.push("later"),
                ConsentAction::Done => dispatched.push("done"),
                ConsentAction::Retry => dispatched.push("retry"),
            }
        }
        assert!(!model.autostart);
        assert_eq!(dispatched, vec!["toggle-autostart", "agree", "later"]);

        // Applying disables autostart, Agree, and Later.
        model.begin_agree(&mut || Ok(()));
        assert_eq!(
            summary(&model, UiLang::En),
            vec![
                (
                    "consent-autostart",
                    ConsentAction::ToggleAutostart,
                    false,
                    ControlKind::Autostart
                ),
                (
                    "consent-agree",
                    ConsentAction::Agree,
                    false,
                    ControlKind::PrimaryCta
                ),
                (
                    "consent-later",
                    ConsentAction::Later,
                    false,
                    ControlKind::Secondary
                ),
            ]
        );

        // Failed approve re-enables autostart, Agree, and Later.
        model.route(
            RequestKind::Approve,
            Outcome::Done {
                ok: false,
                error: Some("disk full".into()),
                cleanup_errors: 0,
                notes: Vec::new(),
            },
            "late",
        );
        assert_eq!(
            summary(&model, UiLang::En),
            vec![
                (
                    "consent-autostart",
                    ConsentAction::ToggleAutostart,
                    true,
                    ControlKind::Autostart
                ),
                (
                    "consent-agree",
                    ConsentAction::Agree,
                    true,
                    ControlKind::PrimaryCta
                ),
                (
                    "consent-later",
                    ConsentAction::Later,
                    true,
                    ControlKind::Secondary
                ),
            ]
        );

        // Result stage renders Done only (hides autostart, Agree, and Later).
        model.begin_agree(&mut || Ok(()));
        model.route(
            RequestKind::Approve,
            Outcome::Done {
                ok: true,
                error: None,
                cleanup_errors: 0,
                notes: Vec::new(),
            },
            "late",
        );
        model.on_plan(&[sample_target("claude-code", TargetState::Ok)]);
        assert_eq!(
            summary(&model, UiLang::En),
            vec![(
                "consent-done",
                ConsentAction::Done,
                true,
                ControlKind::PrimaryCta
            )]
        );

        // Post-approve plan timeout stays in Result (Done visible) and also renders Retry.
        model.route(RequestKind::Plan, Outcome::Expired, "late");
        assert_eq!(
            summary(&model, UiLang::En),
            vec![
                (
                    "consent-retry",
                    ConsentAction::Retry,
                    true,
                    ControlKind::Retry
                ),
                (
                    "consent-done",
                    ConsentAction::Done,
                    true,
                    ControlKind::PrimaryCta
                ),
            ]
        );
    }

    #[test]
    fn consent_editorial_panel_scrolls_at_small_widths() {
        for mode in [ThemeMode::Dark, ThemeMode::Light] {
            let theme = mode.palette();
            // Narrow (480 px): editorial panel fills width and scrolls vertically.
            let mut narrow = editorial_panel_shell(theme, false, None, div());
            let style = narrow.style();
            assert_eq!(style.overflow.y, Some(Overflow::Scroll));
            assert_eq!(style.min_size.height, Some(px(0.0).into()));
            assert_eq!(style.size.width, Some(relative(1.0).into()));

            // Split (1120 px): editorial panel stays 52% and scrollable.
            let mut split = editorial_panel_shell(theme, true, None, div());
            let split_style = split.style();
            assert_eq!(split_style.overflow.y, Some(Overflow::Scroll));
            assert_eq!(split_style.min_size.height, Some(px(0.0).into()));
            assert_eq!(split_style.size.width, Some(relative(0.52).into()));

            // Outer consent shell constrains height so the inner scroll container can scroll.
            let mut root = consent_screen_shell(theme);
            let root_style = root.style();
            assert_eq!(root_style.flex_grow, Some(1.0));
            assert_eq!(root_style.min_size.height, Some(px(0.0).into()));
        }
    }

    #[test]
    fn consent_reveal_focused_keeps_control_inside_480x420_viewport() {
        // 480x420 window minus 44 px title bar -> editorial viewport spans y = 44..420.
        let viewport = 44.0..420.0;
        let max_offset = 280.0;
        // Unscrolled control bounds: Retry near top, then Autostart, Agree, Later below fold.
        let controls = vec![
            Some(190.0..218.0), // consent-retry
            Some(500.0..540.0), // consent-autostart
            Some(560.0..600.0), // consent-agree
            Some(560.0..600.0), // consent-later
        ];

        // Tab forward from top (offset 0) down to Autostart, Agree, and Later brings each into view.
        let mut offset = 0.0;
        for idx in [1, 2, 3] {
            offset =
                reveal_focused_offset(Some(idx), &controls, viewport.clone(), offset, max_offset)
                    .expect("focused control should yield a scroll offset");
            let row = controls[idx].as_ref().unwrap();
            let visible_top = row.start + offset;
            let visible_bottom = row.end + offset;
            assert!(
                visible_top >= viewport.start && visible_bottom <= viewport.end,
                "control {idx} bounds {visible_top}..{visible_bottom} outside viewport {viewport:?}"
            );
        }
        assert!(
            offset < 0.0,
            "editorial panel must scroll down to reveal bottom controls"
        );

        // Shift+Tab back up to Retry reveals Retry inside the viewport.
        let back_offset =
            reveal_focused_offset(Some(0), &controls, viewport.clone(), offset, max_offset)
                .expect("Retry should yield a scroll offset");
        let retry = controls[0].as_ref().unwrap();
        assert!(retry.start + back_offset >= viewport.start);
        assert!(retry.end + back_offset <= viewport.end);
    }

    #[test]
    fn consent_plan_path_exposes_full_tooltip_and_keeps_filename_visible() {
        let budget_480 = plan_path_budget(480.0);
        let budget_820 = plan_path_budget(820.0);
        let budget_1120 = plan_path_budget(1120.0);
        assert!(budget_820 < budget_480 && budget_480 < budget_1120);

        // Home-shortened paths stay readable while tooltip exposes the full path.
        let short_win = format_plan_path(
            r"C:\Users\me\.claude\settings.json",
            Some(r"C:\Users\me"),
            budget_820,
        );
        assert_eq!(short_win.display, r"~\.claude\settings.json");
        assert_eq!(short_win.tooltip, r"C:\Users\me\.claude\settings.json");

        let short_unix = format_plan_path(
            "/home/me/.claude/settings.json",
            Some("/home/me"),
            budget_820,
        );
        assert_eq!(short_unix.display, "~/.claude/settings.json");
        assert_eq!(short_unix.tooltip, "/home/me/.claude/settings.json");

        // Long Unix path start-truncates the prefix so the filename stays visible, with full path in tooltip.
        let long_unix = "/Users/developer-with-a-very-long-account-name/Library/Application Support/Code/User/settings.json";
        let unix_display = format_plan_path(long_unix, None, budget_820);
        assert_eq!(unix_display.tooltip, long_unix);
        assert!(unix_display.display.starts_with("\u{2026}/"));
        assert!(unix_display.display.ends_with("/settings.json"));
        assert!(text_cells(&unix_display.display) <= budget_820);

        // 65-char filename (both standalone and nested) always fits the budget and keeps its extension + tail.
        let name_65 = "very-long-configuration-filename-for-local-agent-hooks-v2-tail.json";
        assert!(name_65.chars().count() >= 65);
        for candidate in [
            name_65.to_string(),
            format!("/home/developer/.config/rocky/{name_65}"),
        ] {
            for budget in [budget_820, budget_480] {
                let res = format_plan_path(&candidate, None, budget);
                assert_eq!(res.tooltip, candidate);
                assert!(
                    text_cells(&res.display) <= budget,
                    "display {:?} exceeded budget {budget}",
                    res.display
                );
                assert!(
                    res.display.ends_with("tail.json"),
                    "expected extension and tail in {:?}",
                    res.display
                );
                assert!(res.display.contains('\u{2026}'));
            }
        }

        // Multibyte (UTF-8) overlong filename fits the budget and preserves its extension without panicking.
        let utf8_name =
            "とても長いローカルエージェント用の設定ファイル名_日本語テスト確認用_末尾.json";
        let utf8_path = format!("/home/開発者/.claude/{utf8_name}");
        for candidate in [utf8_name.to_string(), utf8_path] {
            let res = format_plan_path(&candidate, None, budget_820);
            assert_eq!(res.tooltip, candidate);
            assert!(
                text_cells(&res.display) <= budget_820,
                "display {:?} exceeded budget {budget_820}",
                res.display
            );
            assert!(
                res.display.ends_with(".json"),
                "expected .json extension in {:?}",
                res.display
            );
            assert!(res.display.contains('\u{2026}'));
            // Painted width: ASCII at the mono advance, full-width glyphs at the 11.5 px font
            // size (measured in Consolas and DejaVu Sans Mono) must fit the row the budget
            // was derived from, so paint-time clipping never reaches the extension.
            let painted: f32 = res
                .display
                .chars()
                .map(|c| {
                    if c.is_ascii() || c == '\u{2026}' {
                        MONO_CHAR_ADVANCE_PX
                    } else {
                        11.5
                    }
                })
                .sum();
            assert!(
                painted <= budget_820 as f32 * MONO_CHAR_ADVANCE_PX,
                "display {:?} paints {painted} px, over the {budget_820}-cell row",
                res.display
            );
        }

        // Windows backslash path (both normal and overlong filename) keeps backslash, extension, and budget.
        let long_win = r"C:\Users\very-long-account-name\AppData\Roaming\Company\Nested\Tools\.codex\config.toml";
        let win_display = format_plan_path(long_win, None, budget_820);
        assert_eq!(win_display.tooltip, long_win);
        assert!(win_display.display.starts_with("\u{2026}\\"));
        assert!(win_display.display.ends_with(r"\config.toml"));
        assert!(text_cells(&win_display.display) <= budget_820);

        let long_win_name = r"C:\Users\developer\AppData\Roaming\Codex\very-long-windows-hook-configuration-filename-for-local-agents-tail.toml";
        let win_long_display = format_plan_path(long_win_name, None, budget_820);
        assert_eq!(win_long_display.tooltip, long_win_name);
        assert!(win_long_display.display.starts_with("\u{2026}\\"));
        assert!(win_long_display.display.ends_with("tail.toml"));
        assert!(text_cells(&win_long_display.display) <= budget_820);

        // Emoji paint near 19 px: they count three cells, so the extension survives paint.
        let emoji = format!("/p/{}.json", "\u{1F634}".repeat(16));
        let res = format_plan_path(&emoji, None, budget_820);
        assert!(res.display.ends_with(".json"), "{:?}", res.display);
        assert!(text_cells(&res.display) <= budget_820);
        let painted: f32 = res
            .display
            .chars()
            .map(|c| {
                if c.is_ascii() || c == '\u{2026}' {
                    MONO_CHAR_ADVANCE_PX
                } else {
                    19.0
                }
            })
            .sum();
        assert!(
            painted <= budget_820 as f32 * MONO_CHAR_ADVANCE_PX,
            "{painted} px"
        );

        // A wide extension that only fits without the `…/` prefix keeps its dot.
        let wide_ext = format!("/p/longstem.{}", "\u{754C}".repeat(19));
        let res = format_plan_path(&wide_ext, None, budget_820);
        assert!(res.display.contains('.'), "{:?}", res.display);
        assert!(res.display.ends_with(&"\u{754C}".repeat(19)));
        assert!(text_cells(&res.display) <= budget_820);

        // Truncation never strands a combining mark or splits at a joiner.
        let decomposed = format!("/p/{}xx.json", "e\u{0301}".repeat(40));
        let res = format_plan_path(&decomposed, None, budget_820);
        let tail = res.display.rsplit('\u{2026}').next().unwrap();
        assert!(!tail.starts_with('\u{0301}'), "{:?}", res.display);
        assert!(res.display.ends_with("xx.json"));
        // Every retained joined emoji is complete: woman, joiner and laptop counts match.
        let whole = |s: &str| {
            let n = |c| s.chars().filter(|&x| x == c).count();
            n('\u{1F469}') == n('\u{200D}') && n('\u{200D}') == n('\u{1F4BB}')
        };
        for path in [
            "/home/dev/.config/opencode/opencode-workspace-team-developer-profile-\u{1F469}\u{200D}\u{1F4BB}.json",
            "C:\\Users\\dev\\.config\\opencode\\opencode-workspace-team-developer-profile-\u{1F469}\u{200D}\u{1F4BB}.json",
        ] {
            let res = format_plan_path(path, None, budget_820);
            assert!(whole(&res.display), "{:?}", res.display);
            assert!(res.display.ends_with(".json"));
        }
        let joined = format!("/p/{}.json", "\u{1F469}\u{200D}\u{1F4BB}".repeat(12));
        let res = format_plan_path(&joined, None, budget_820);
        assert!(whole(&res.display), "{:?}", res.display);
        for part in res.display.split('\u{2026}') {
            assert!(
                !part.starts_with('\u{200D}') && !part.ends_with('\u{200D}'),
                "{:?}",
                res.display
            );
        }
        assert!(res.display.ends_with(".json"));
    }

    #[test]
    fn consent_example_is_tagged_and_isolated_from_memory() {
        let mut model = ConsentModel::default();
        model.open();
        model.on_plan(&[SetupTarget {
            harness: "claude-code".into(),
            kind: "hooks".into(),
            path: "/secret/real-repo/.claude/settings.json".into(),
            state: TargetState::Missing,
            detail: None,
        }]);
        model
            .setup_notes
            .push("SENTINEL-REAL-SETUP-NOTE-999".into());
        model.stage = Stage::Failed("SENTINEL-FAILURE-888".into());

        for (lang, expected_tag, expected_recorded, expected_agent_said) in [
            (UiLang::En, "Example", "Recorded", "Agent said"),
            (UiLang::Id, "Contoh", "Terekam", "Kata agen"),
        ] {
            let wide = build_consent_view(&model, lang, 1120.0, None);
            // Confirm distinctive setup data is actually present on the editorial side.
            assert_eq!(
                wide.editorial.rows[0].path.tooltip,
                "/secret/real-repo/.claude/settings.json"
            );
            assert!(
                wide.editorial
                    .setup_notes
                    .iter()
                    .any(|n| n.contains("SENTINEL-REAL-SETUP-NOTE-999"))
            );
            assert!(
                wide.editorial
                    .stage_notice
                    .as_ref()
                    .is_some_and(|(msg, _)| msg.contains("SENTINEL-FAILURE-888"))
            );

            // Rendered preview at wide width is explicitly tagged and leaks zero setup/memory data.
            let preview = wide
                .preview
                .expect("wide consent view must include preview");
            assert_eq!(preview.tag, expected_tag);
            assert_eq!(preview.recorded_label, expected_recorded);
            assert_eq!(preview.agent_said_label, expected_agent_said);
            assert_eq!(
                preview.steps.each_ref().map(|s| s.kind),
                [
                    ExampleStepKind::Edit,
                    ExampleStepKind::Failed,
                    ExampleStepKind::Fix,
                    ExampleStepKind::Pass,
                ]
            );
            if lang == UiLang::En {
                assert_eq!(preview.steps[0].label, "Edit src/pad.js");
                assert_eq!(preview.steps[1].label, "Test \u{00b7} exit 1");
                assert_eq!(preview.steps[2].label, "Fix src/pad.js +1 \u{2212}1");
                assert_eq!(preview.steps[3].label, "Test \u{00b7} pass");
            } else {
                assert_eq!(preview.steps[0].label, "Edit src/pad.js");
                assert_eq!(preview.steps[1].label, "Tes \u{00b7} exit 1");
                assert_eq!(preview.steps[2].label, "Perbaiki src/pad.js +1 \u{2212}1");
                assert_eq!(preview.steps[3].label, "Tes \u{00b7} lolos");
            }
            let preview_dump = format!(
                "{} {:?} {} {} {} {}",
                preview.tag,
                preview.steps,
                preview.recorded_label,
                preview.recorded_text,
                preview.agent_said_label,
                preview.agent_said_text
            );
            assert!(!preview_dump.contains("real-repo"));
            assert!(!preview_dump.contains("SENTINEL-REAL-SETUP-NOTE-999"));
            assert!(!preview_dump.contains("SENTINEL-FAILURE-888"));

            // Narrow width omits the preview completely.
            let narrow = build_consent_view(&model, lang, 819.0, None);
            assert!(narrow.preview.is_none());
        }
    }

    #[test]
    fn consent_failed_cross_is_two_diagonals() {
        let [(a1, b1), (a2, b2)] = failed_cross_segments(STEP_MARKER_SIZE);
        let center = STEP_MARKER_SIZE / 2.0;

        // Both segments must be 45-degree diagonals with opposite slopes.
        let d1 = (b1.0 - a1.0, b1.1 - a1.1);
        let d2 = (b2.0 - a2.0, b2.1 - a2.1);
        assert!(d1.0.abs() > 0.0 && (d1.0.abs() - d1.1.abs()).abs() < 1e-4);
        assert!(d2.0.abs() > 0.0 && (d2.0.abs() - d2.1.abs()).abs() < 1e-4);
        assert!((d1.1 / d1.0) * (d2.1 / d2.0) < 0.0, "opposite slopes");

        // Both diagonals must span the exact same bounding box.
        let bbox =
            |p: (f32, f32), q: (f32, f32)| (p.0.min(q.0), p.0.max(q.0), p.1.min(q.1), p.1.max(q.1));
        let box1 = bbox(a1, b1);
        let box2 = bbox(a2, b2);
        assert!((box1.0 - box2.0).abs() < 1e-4 && (box1.1 - box2.1).abs() < 1e-4);
        assert!((box1.2 - box2.2).abs() < 1e-4 && (box1.3 - box2.3).abs() < 1e-4);

        // Solve exact segment-segment intersection: a1 + t*d1 = a2 + u*d2.
        let det = d1.0 * d2.1 - d1.1 * d2.0;
        assert!(det.abs() > 1e-4, "diagonals must not be parallel");
        let diff = (a2.0 - a1.0, a2.1 - a1.1);
        let t = (diff.0 * d2.1 - diff.1 * d2.0) / det;
        let u = (diff.0 * d1.1 - diff.1 * d1.0) / det;
        assert!((t - 0.5).abs() < 1e-4 && (u - 0.5).abs() < 1e-4);
        let ix = a1.0 + t * d1.0;
        let iy = a1.1 + t * d1.1;
        assert!((ix - center).abs() < 1e-4 && (iy - center).abs() < 1e-4);

        // All endpoints stay strictly inside the marker disc.
        let radius = STEP_MARKER_SIZE / 2.0;
        for (x, y) in [a1, b1, a2, b2] {
            assert!((x - center).hypot(y - center) < radius);
        }
    }
}
