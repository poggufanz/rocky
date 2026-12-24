//! Render tree for the onboarding, upgrade verification, interactive tour,
//! and Settings install/guide controls.

use std::rc::Rc;

use gpui::prelude::*;
use gpui::{
    AnyElement, App, ClickEvent, Context, Div, FontWeight, IntoElement, ScrollHandle, SharedString,
    Stateful, Window, div, img, px, relative, rgb, svg,
};

use crate::i18n::{CardMsg, Msg, SetupMsg, UiLang, card_text, tr, workspace_text};
use crate::onboarding_view::{
    CheckRetryAction, CheckRow, CheckStatus, GuidedTourState, LegacyHookRow, OnboardingMode,
    OnboardingModel, OnboardingStep, PlanFailure, PlanRow, Stage, TourApprovalState, TourTab,
    checklist_has_partial_issue, consent_notes, legacy_hook_label, plan_failure_msg_for_conn,
    target_kind_label,
};
use crate::setup_settings::{Tone, harness_name, home_short};
use crate::ui::harness::{HarnessKind, harness_icon_with_theme};
use crate::ui::motion;
use crate::ui::settings_kit::{self as kit, toggle_row};
use crate::ui::sidebar::SidebarNavigation;
use crate::ui::status::dot_el;
use crate::ui::theme::{HairlineExt, ThemeMode, ThemePalette};
use crate::ui::title_bar::{mark, theme_toggle};
use crate::ui::tooltip::{TooltipSpec, live_tooltip_spec, mono_font};
use crate::view::Conn;
use crate::whats_new::{ParsedChangelog, ReleaseCategory, ReleaseSection};

/// Window width below which the onboarding screen hides the right-hand preview panel.
pub const ONBOARDING_SPLIT_BELOW: f32 = 820.0;

const EDITORIAL_MAX_W: f32 = 540.0;
const EXAMPLE_CARD_MAX_W: f32 = 380.0;
const BRAND_MARK_SIZE: f32 = 30.0;
const CTA_HEIGHT: f32 = 40.0;
const CTA_RADIUS: f32 = 8.0;
/// Odd pixel geometry keeps the marker circle, inner dot/SVG icon, and 1 px vertical
/// connector centered on the exact same integer pixel axis without half-pixel drift.
const STEP_RAIL_W: f32 = 15.0;
const STEP_MARKER_SIZE: f32 = 15.0;
const STEP_DOT_SIZE: f32 = 3.0;
const STEP_ICON_SIZE: f32 = 9.0;
const STEP_CONNECTOR_W: f32 = 1.0;
const PLAN_PATH_MIN_CHARS: usize = 16;
const MONO_CHAR_ADVANCE_PX: f32 = 7.2;
/// Group border (2) + row horizontal padding (24) + harness icon (16) + gap (10) + scrollbar reserve (12).
const PLAN_ROW_CHROME_PX: f32 = 64.0;
const FILENAME_TAIL_STEM_CHARS: usize = 4;

/// Reuses the workspace sidebar's focus-and-bounds reveal tracker for the editorial scroll.
pub(crate) type OnboardingNavigation = SidebarNavigation;

/// Window chrome and connection context passed into [`onboarding_screen`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct OnboardingChrome {
    pub conn: Conn,
    pub theme_mode: ThemeMode,
    pub keyboard_nav: bool,
    pub has_outer_title_bar: bool,
}

/// Where Onboarding places the theme toggle button depending on platform chrome and split width.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum OnboardingThemeTogglePlacement {
    /// Already rendered in the outer custom title bar (Windows).
    TitleBar,
    /// Anchored in the top-right corner of the split preview pane (Linux/macOS >= 820 px).
    PreviewCorner,
    /// Aligned on the right side of the brand header when unsplit (Linux/macOS < 820 px).
    HeaderInline,
}

pub(crate) const fn onboarding_theme_toggle_placement(
    has_outer_title_bar: bool,
    split: bool,
) -> OnboardingThemeTogglePlacement {
    if has_outer_title_bar {
        OnboardingThemeTogglePlacement::TitleBar
    } else if split {
        OnboardingThemeTogglePlacement::PreviewCorner
    } else {
        OnboardingThemeTogglePlacement::HeaderInline
    }
}

/// Actions the onboarding screen's interactive controls invoke.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OnboardingAction {
    ToggleAutostart,
    ToggleProposeRule,
    ToggleTheme,
    ToggleHarness { harness: String, enabled: bool },
    Agree,
    UpgradeApply,
    Later,
    RetryPlan,
    RetryCheck(CheckRetryAction),
    GoStep(OnboardingStep),
    SelectTourTab(TourTab),
    TourNext,
    TourBack,
    TourToggleSample,
    TourToggleHistory,
    TourTryApproval,
    TourConfirmSampleApproval,
    TourCancelSampleApproval,
    ToggleWhatsNewEarlier,
    CompleteToWorkspace,
    CloseReopen,
}

pub type OnOnboardingAction<T> = fn(&mut T, OnboardingAction, &mut Context<T>);

/// True when the onboarding screen shows the 52/48 split with the right-hand preview panel.
pub fn onboarding_split(width: f32) -> bool {
    width >= ONBOARDING_SPLIT_BELOW
}

fn text(lang: UiLang, m: SetupMsg) -> String {
    tr(lang, &Msg::Setup(m))
}

/// One-line display text (preserving the filename) and full tooltip path for a config path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct OnboardingPathDisplay {
    pub display: String,
    pub tooltip: String,
}

/// Derives the plan-row monospace character budget from the window width so the row fits without
/// end-clipping the filename at both 480 px unsplit and 820+ px split layouts.
pub(crate) fn plan_path_budget(window_width: f32) -> usize {
    if !window_width.is_finite() || window_width <= 0.0 {
        return PLAN_PATH_MIN_CHARS;
    }
    let split = onboarding_split(window_width);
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

    let available = budget - 1;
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

/// Formats a setup target or legacy hook path for one-line display while preserving the full
/// original path for bespoke Rocky tooltips.
pub(crate) fn format_plan_path(
    path: &str,
    home: Option<&str>,
    budget: usize,
) -> OnboardingPathDisplay {
    let tooltip = path.to_string();
    let short = home_short(path, home);
    if text_cells(&short) <= budget {
        return OnboardingPathDisplay {
            display: short,
            tooltip,
        };
    }

    let sep = if short.contains('\\') { '\\' } else { '/' };
    let segments: Vec<&str> = short.split(['/', '\\']).filter(|s| !s.is_empty()).collect();
    if segments.is_empty() {
        return OnboardingPathDisplay {
            display: middle_truncate_filename(&short, budget),
            tooltip,
        };
    }
    if segments.len() == 1 {
        return OnboardingPathDisplay {
            display: middle_truncate_filename(segments[0], budget),
            tooltip,
        };
    }

    let filename = *segments.last().unwrap();
    let prefix_len = 2;
    if prefix_len + text_cells(filename) > budget {
        let display = if budget > prefix_len + 2 {
            let truncated = middle_truncate_filename(filename, budget - prefix_len);
            if filename.contains('.') && !truncated.contains('.') {
                middle_truncate_filename(filename, budget)
            } else {
                format!("\u{2026}{sep}{truncated}")
            }
        } else {
            middle_truncate_filename(filename, budget)
        };
        return OnboardingPathDisplay { display, tooltip };
    }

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
    OnboardingPathDisplay { display, tooltip }
}

/// Localized note explaining the current `propose_rule` toggle state.
pub fn propose_rule_note(lang: UiLang, env_override: Option<bool>) -> String {
    match env_override {
        Some(true) => text(lang, SetupMsg::OnboardingProposeRuleLockedOn),
        Some(false) => text(lang, SetupMsg::OnboardingProposeRuleLockedOff),
        None => text(lang, SetupMsg::OnboardingProposeRuleNote),
    }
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

pub(crate) const fn step_icon_path(kind: ExampleStepKind) -> Option<&'static str> {
    match kind {
        ExampleStepKind::Edit | ExampleStepKind::Fix => None,
        ExampleStepKind::Failed => Some("icons/x.svg"),
        ExampleStepKind::Pass => Some("icons/check.svg"),
    }
}

fn cta_button(
    theme: &ThemePalette,
    id: impl Into<SharedString>,
    label: String,
    enabled: bool,
    handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    let mut b = div()
        .id(id.into())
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
    id: impl Into<SharedString>,
    label: String,
    enabled: bool,
    handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    let mut b = div()
        .id(id.into())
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

type SharedClickHandler = Rc<dyn Fn(&ClickEvent, &mut Window, &mut App)>;

fn make_click<T: 'static>(
    action: OnboardingAction,
    cx: &mut Context<T>,
    on_action: OnOnboardingAction<T>,
) -> SharedClickHandler {
    Rc::new(cx.listener(move |this, _, _, cx| on_action(this, action.clone(), cx)))
}

fn invoke_shared(
    handler: &SharedClickHandler,
) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static {
    let handler = Rc::clone(handler);
    move |ev, window, cx| handler(ev, window, cx)
}

#[allow(clippy::too_many_arguments)]
fn track_control(
    id: &str,
    enabled: bool,
    full_width: bool,
    element: Stateful<Div>,
    click: SharedClickHandler,
    nav: &mut OnboardingNavigation,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    if !enabled {
        let _ = click;
        return element.into_any_element();
    }
    let key = SharedString::from(format!("onboarding-focus:{id}"));
    let (index, focus) = nav.register_keyed(key, window, cx);
    #[cfg(test)]
    nav.record_click(index, click);
    #[cfg(not(test))]
    let _ = click;
    nav.capture_item(index, full_width, element.track_focus(&focus))
        .into_any_element()
}

fn brand_header(theme: &ThemePalette, lang: UiLang, trailing: Option<AnyElement>) -> Div {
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
    let left = div()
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
                        .child(crate::ui::title_bar::BRAND_WORDMARK),
                ),
        )
        .child(pill);
    let mut row = div()
        .flex()
        .items_center()
        .justify_between()
        .gap(px(10.0))
        .w_full()
        .child(left);
    if let Some(trailing) = trailing {
        row = row.child(div().flex_none().child(trailing));
    }
    row
}

fn plan_row(
    theme: &'static ThemePalette,
    idx: usize,
    row: &PlanRow,
    lang: UiLang,
    home: Option<&str>,
    path_budget: usize,
) -> Div {
    let kind = HarnessKind::from_id(Some(row.harness.as_str()));
    let path = format_plan_path(&row.path, home, path_budget);
    let mut head = div().flex().flex_wrap().items_center().gap(px(6.0)).child(
        div()
            .text_size(px(13.5))
            .font_weight(FontWeight::MEDIUM)
            .text_color(rgb(theme.text_primary))
            .child(format!(
                "{} \u{00b7} {}",
                kind.display_name(),
                target_kind_label(lang, &row.kind)
            )),
    );
    if row.installed {
        head = head.child(
            div()
                .flex_none()
                .text_size(px(12.0))
                .text_color(rgb(theme.status_done.fg))
                .child(text(lang, SetupMsg::ConsentInstalled)),
        );
    }
    let path_cell = live_tooltip_spec(
        format!("onboarding-plan-path:{idx}:tooltip"),
        theme,
        TooltipSpec::mono(&path.tooltip),
        div()
            .id(SharedString::from(format!("onboarding-plan-path:{idx}")))
            .w_full()
            .min_w_0()
            .child(kit::mono_line(theme, path.display)),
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
        body = body.child(kit::error_text(theme, tr(lang, failure)));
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

fn legacy_hook_row(
    theme: &'static ThemePalette,
    idx: usize,
    hook: &LegacyHookRow,
    lang: UiLang,
    home: Option<&str>,
    path_budget: usize,
) -> Div {
    let path = format_plan_path(&hook.path, home, path_budget);
    let (chip_label, chip_tone) = if hook.cleaned {
        (text(lang, SetupMsg::OnboardingLegacyCleaned), Tone::Ok)
    } else {
        (text(lang, SetupMsg::OnboardingLegacyPending), Tone::Warn)
    };
    let head = div()
        .flex()
        .flex_wrap()
        .items_center()
        .justify_between()
        .gap(px(8.0))
        .child(
            div()
                .text_size(px(13.0))
                .font_weight(FontWeight::MEDIUM)
                .text_color(rgb(theme.text_primary))
                .child(text(lang, legacy_hook_label(&hook.kind))),
        )
        .child(kit::chip(theme, chip_label, chip_tone));
    let path_cell = live_tooltip_spec(
        format!("onboarding-legacy-path:{idx}:tooltip"),
        theme,
        TooltipSpec::mono(&path.tooltip),
        div()
            .id(SharedString::from(format!("onboarding-legacy-path:{idx}")))
            .w_full()
            .min_w_0()
            .child(kit::mono_line(theme, path.display)),
    );
    div()
        .flex()
        .flex_col()
        .gap(px(4.0))
        .px(px(12.0))
        .py(px(10.0))
        .min_w_0()
        .child(head)
        .child(path_cell)
}

fn check_status_chip(theme: &ThemePalette, lang: UiLang, status: CheckStatus) -> Div {
    let (msg, tone) = match status {
        CheckStatus::Pending => (SetupMsg::OnboardingStatusPending, Tone::Neutral),
        CheckStatus::Checking => (SetupMsg::OnboardingStatusChecking, Tone::Neutral),
        CheckStatus::Ok => (SetupMsg::OnboardingStatusOk, Tone::Ok),
        CheckStatus::Warning => (SetupMsg::OnboardingStatusWarning, Tone::Warn),
        CheckStatus::Failed => (SetupMsg::OnboardingStatusFailed, Tone::Bad),
    };
    kit::chip(theme, text(lang, msg), tone)
}

fn check_dot_color(theme: &ThemePalette, status: CheckStatus) -> u32 {
    match status {
        CheckStatus::Ok => theme.status_done.dot,
        CheckStatus::Warning => theme.status_attention.dot,
        CheckStatus::Failed => theme.status_failed.dot,
        CheckStatus::Checking => theme.status_running.dot,
        CheckStatus::Pending => theme.text_muted,
    }
}

#[allow(clippy::too_many_arguments)]
fn checklist_section<T: 'static>(
    theme: &'static ThemePalette,
    rows: &[CheckRow; 4],
    lang: UiLang,
    nav: &mut OnboardingNavigation,
    window: &mut Window,
    cx: &mut Context<T>,
    on_action: OnOnboardingAction<T>,
) -> Div {
    let mut rendered: Vec<AnyElement> = Vec::with_capacity(4);
    for row in rows {
        let mut title_line = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(6.0))
            .child(dot_el(check_dot_color(theme, row.status)).size(px(7.0)))
            .child(
                div()
                    .text_size(px(13.0))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(rgb(theme.text_primary))
                    .child(text(lang, row.title.clone())),
            );
        if !row.blocking {
            title_line = title_line.child(kit::chip(
                theme,
                text(lang, SetupMsg::OnboardingCheckOptional),
                Tone::Neutral,
            ));
        }

        let left = div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .gap(px(2.0))
            .child(title_line)
            .child(kit::note_line(theme, text(lang, row.detail.clone())));

        let mut right = div()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(6.0))
            .child(check_status_chip(theme, lang, row.status));

        if let Some(retry_action) = &row.retry {
            let btn_id = format!("onboarding-retry-{}", row.id.id());
            let click = make_click(
                OnboardingAction::RetryCheck(retry_action.clone()),
                cx,
                on_action,
            );
            let btn = kit::button(
                theme,
                SharedString::from(btn_id.clone()),
                text(lang, SetupMsg::RemoveRetry),
                kit::Weight::Normal,
                true,
                invoke_shared(&click),
            );
            right = right.child(track_control(
                &btn_id, true, false, btn, click, nav, window, cx,
            ));
        }

        rendered.push(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap(px(10.0))
                .px(px(12.0))
                .py(px(10.0))
                .child(left)
                .child(right)
                .into_any_element(),
        );
    }

    let mut section = div()
        .flex()
        .flex_col()
        .flex_shrink_0()
        .gap(px(8.0))
        .child(
            div()
                .text_size(px(12.0))
                .font_weight(FontWeight::MEDIUM)
                .text_color(rgb(theme.text_secondary))
                .child(text(lang, SetupMsg::OnboardingChecklistHeading)),
        )
        .child(kit::group(theme, rendered));

    if checklist_has_partial_issue(rows) {
        section = section.child(kit::note_line(
            theme,
            text(lang, SetupMsg::OnboardingPartialFailureNote),
        ));
    }
    section
}

#[allow(clippy::too_many_arguments)]
fn propose_rule_group<T: 'static>(
    theme: &'static ThemePalette,
    model: &OnboardingModel,
    lang: UiLang,
    nav: &mut OnboardingNavigation,
    window: &mut Window,
    cx: &mut Context<T>,
    on_action: OnOnboardingAction<T>,
) -> Div {
    let enabled = model.can_toggle_propose_rule();
    let click = make_click(OnboardingAction::ToggleProposeRule, cx, on_action);
    let row = toggle_row(
        theme,
        SharedString::from("onboarding-propose-rule"),
        text(lang, SetupMsg::OnboardingProposeRuleLabel),
        Some(propose_rule_note(lang, model.propose_rule_env_override)),
        model.propose_rule_enabled,
        enabled,
        invoke_shared(&click),
    );
    kit::group(
        theme,
        vec![track_control(
            "onboarding-propose-rule",
            enabled,
            true,
            row,
            click,
            nav,
            window,
            cx,
        )],
    )
    .flex_shrink_0()
}

fn step_marker(theme: &ThemePalette, kind: ExampleStepKind) -> Div {
    let base = div()
        .size(px(STEP_MARKER_SIZE))
        .rounded_full()
        .flex()
        .items_center()
        .justify_center()
        .flex_none()
        .border_hairline();
    match kind {
        ExampleStepKind::Edit | ExampleStepKind::Fix => base
            .bg(rgb(theme.bg_surface))
            .border_color(rgb(theme.border_strong))
            .child(
                div()
                    .size(px(STEP_DOT_SIZE))
                    .rounded_full()
                    .bg(rgb(theme.text_secondary)),
            ),
        ExampleStepKind::Failed => base
            .bg(rgb(theme.status_failed.bg))
            .border_color(rgb(theme.status_failed.dot))
            .child(
                svg()
                    .path(step_icon_path(kind).expect("failed step has SVG icon"))
                    .size(px(STEP_ICON_SIZE))
                    .flex_none()
                    .text_color(rgb(theme.status_failed.fg)),
            ),
        ExampleStepKind::Pass => base
            .bg(rgb(theme.status_done.bg))
            .border_color(rgb(theme.status_done.dot))
            .child(
                svg()
                    .path(step_icon_path(kind).expect("pass step has SVG icon"))
                    .size(px(STEP_ICON_SIZE))
                    .flex_none()
                    .text_color(rgb(theme.status_done.fg)),
            ),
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
            .w(px(STEP_RAIL_W))
            .flex_none()
            .flex()
            .flex_col()
            .items_center()
            .child(step_marker(theme, step.kind));
        if has_line {
            rail = rail.child(
                div()
                    .w(px(STEP_CONNECTOR_W))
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
                .line_height(px(STEP_MARKER_SIZE))
                .text_color(rgb(label_color)),
        ));
        if has_line {
            text_cell = text_cell.pb(px(10.0));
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

fn preview_card_shell(theme: &ThemePalette, icon_path: &'static str, tag: String) -> Div {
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
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(8.0))
                .child(
                    svg()
                        .path(icon_path)
                        .size(px(15.0))
                        .flex_none()
                        .text_color(rgb(theme.text_secondary)),
                )
                .child(
                    div()
                        .text_size(px(12.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(rgb(theme.text_primary))
                        .child(tag),
                ),
        )
}

fn preview_turns_chip(lang: UiLang) -> String {
    workspace_text(lang, "4 turns", "4 putaran").into()
}

fn preview_result_chip(lang: UiLang) -> String {
    workspace_text(lang, "Result / ?", "Hasil / ?").into()
}

fn preview_tier_chip(lang: UiLang) -> String {
    workspace_text(lang, "Test anchored", "Terikat tes").into()
}

fn preview_local_chip(lang: UiLang) -> String {
    workspace_text(lang, "Local only", "Hanya lokal").into()
}

/// Structured, quiet visual preview for each Tour tab (minimal/no emoji, hairline borders).
pub(crate) fn tour_preview_card(theme: &ThemePalette, lang: UiLang, tab: TourTab) -> Div {
    let title = text(lang, tab.title());
    match tab {
        TourTab::ActivityCards => example_card(theme, &example_evidence(lang)),
        TourTab::TimelineAtlas => preview_card_shell(theme, "icons/timeline.svg", title)
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .px(px(10.0))
                    .py(px(8.0))
                    .rounded(px(6.0))
                    .bg(rgb(theme.bg_surface))
                    .border_hairline()
                    .border_color(theme.border_subtle)
                    .child(
                        div()
                            .font_family(mono_font())
                            .text_size(px(11.5))
                            .text_color(rgb(theme.text_secondary))
                            .child(workspace_text(
                                lang,
                                "rocky \u{00b7} 30m",
                                "rocky \u{00b7} 30mnt",
                            )),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .child(dot_el(theme.status_running.dot).size(px(7.0)))
                            .child(dot_el(theme.status_failed.dot).size(px(7.0)))
                            .child(dot_el(theme.status_done.dot).size(px(7.0)))
                            .child(dot_el(theme.status_done.dot).size(px(7.0))),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.0))
                    .pt(px(8.0))
                    .border_t_hairline()
                    .border_color(theme.border_subtle)
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(kit::note_line(
                                theme,
                                crate::i18n::atlas_text(lang, &crate::i18n::AtlasMsg::SkyChart),
                            ))
                            .child(kit::chip(
                                theme,
                                crate::i18n::workspace_text(lang, "Live", "Langsung").into(),
                                Tone::Ok,
                            )),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(kit::note_line(
                                theme,
                                crate::i18n::atlas_text(
                                    lang,
                                    &crate::i18n::AtlasMsg::Constellation,
                                ),
                            ))
                            .child(kit::chip(theme, preview_turns_chip(lang), Tone::Neutral)),
                    ),
            ),
        TourTab::LiveSyntaxNotes => preview_card_shell(theme, "icons/book.svg", title)
            .child(
                div()
                    .px(px(10.0))
                    .py(px(8.0))
                    .rounded(px(6.0))
                    .bg(rgb(theme.bg_surface))
                    .border_hairline()
                    .border_color(theme.border_subtle)
                    .font_family(mono_font())
                    .text_size(px(11.5))
                    .text_color(rgb(theme.text_primary))
                    .child("let value = map.get(&key)?;"),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.0))
                    .pt(px(8.0))
                    .border_t_hairline()
                    .border_color(theme.border_subtle)
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .child(kit::chip(theme, preview_result_chip(lang), Tone::Neutral))
                            .child(kit::note_line(theme, "src/guard.rs:42".into())),
                    )
                    .child(kit::note_line(
                        theme,
                        crate::i18n::workspace_text(
                            lang,
                            "Returns early on None or Err without nesting.",
                            "Mengembalikan lebih awal saat None atau Err tanpa bersarang.",
                        )
                        .into(),
                    )),
            ),
        TourTab::AttentionRules => preview_card_shell(theme, "icons/shield.svg", title)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.0))
                    .px(px(10.0))
                    .py(px(8.0))
                    .rounded(px(6.0))
                    .bg(rgb(theme.bg_surface))
                    .border_hairline()
                    .border_color(theme.border_subtle)
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .text_size(px(12.0))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(rgb(theme.text_primary))
                                    .child(workspace_text(lang, "Rule proposal", "Usulan aturan")),
                            )
                            .child(kit::chip(theme, preview_tier_chip(lang), Tone::Ok)),
                    )
                    .child(kit::note_line(
                        theme,
                        crate::i18n::workspace_text(
                            lang,
                            "Keep pipe writes non-blocking before subscribing.",
                            "Jaga tulis pipe tetap non-blocking sebelum subscribe.",
                        )
                        .into(),
                    )),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .child(kit::chip(
                        theme,
                        crate::i18n::workspace_text(lang, "Review required", "Perlu tinjauan")
                            .into(),
                        Tone::Warn,
                    ))
                    .child(kit::chip(theme, preview_local_chip(lang), Tone::Neutral)),
            ),
    }
}

fn preview_panel(
    theme: &ThemePalette,
    model: &OnboardingModel,
    lang: UiLang,
    corner_control: Option<AnyElement>,
) -> Div {
    let card = match model.step {
        OnboardingStep::Tour => guided_tour_preview_card(theme, model, lang),
        OnboardingStep::WhatsNew => whats_new_earlier_card(theme, lang),
        OnboardingStep::Setup | OnboardingStep::Verify => {
            example_card(theme, &example_evidence(lang))
        }
    };
    let card = motion::evidence_fade(
        card,
        SharedString::from(format!(
            "onboarding-preview:{:?}:{}",
            model.step, model.tour.step
        )),
    );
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
        .bg(rgb(theme.bg_shell))
        .border_l_hairline()
        .border_color(theme.border_subtle)
        .child(card);
    if let Some(control) = corner_control {
        panel = panel.child(
            div()
                .absolute()
                .top(px(12.0))
                .right(px(12.0))
                .child(control),
        );
    }
    panel
}

fn editorial_panel_shell(
    theme: &ThemePalette,
    split: bool,
    scroll: Option<&ScrollHandle>,
    content: Div,
) -> Stateful<Div> {
    let mut panel = div()
        .id(SharedString::from("onboarding-editorial"))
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

fn onboarding_screen_shell(theme: &ThemePalette) -> Stateful<Div> {
    div()
        .id(SharedString::from("onboarding"))
        .flex()
        .flex_row()
        .flex_1()
        .min_h_0()
        .min_w_0()
        .size_full()
        .bg(rgb(theme.bg_canvas))
        .text_color(rgb(theme.text_primary))
}

fn heading_block(theme: &ThemePalette, title: String, subtitle: String) -> Div {
    div()
        .flex()
        .flex_col()
        .gap(px(6.0))
        .child(
            div()
                .text_size(px(26.0))
                .font_weight(FontWeight::MEDIUM)
                .line_height(relative(1.22))
                .text_color(rgb(theme.text_primary))
                .child(title),
        )
        .child(
            div()
                .text_size(px(13.5))
                .line_height(relative(1.5))
                .text_color(rgb(theme.text_secondary))
                .child(subtitle),
        )
}

#[allow(clippy::too_many_arguments)]
fn plan_failure_banner<T: 'static>(
    theme: &'static ThemePalette,
    model: &OnboardingModel,
    conn: Conn,
    lang: UiLang,
    nav: &mut OnboardingNavigation,
    window: &mut Window,
    cx: &mut Context<T>,
    on_action: OnOnboardingAction<T>,
) -> Option<Div> {
    // Local-only tabs (What's New and Guided Tour) never wait on the daemon or show daemon errors.
    if matches!(model.step, OnboardingStep::WhatsNew | OnboardingStep::Tour) {
        return None;
    }
    let failure = model.plan_failure?;
    let mut row = div()
        .flex()
        .flex_wrap()
        .w_full()
        .min_w_0()
        .items_center()
        .gap_2()
        .child(
            div()
                .w_full()
                .min_w_0()
                .text_size(px(13.5))
                .text_color(rgb(theme.status_failed.fg))
                .child(text(lang, plan_failure_msg_for_conn(failure, conn))),
        );
    let banner_retry = if failure == PlanFailure::TimedOut {
        Some(("onboarding-retry-plan", OnboardingAction::RetryPlan))
    } else if failure == PlanFailure::NotConnected
        && conn.is_inactive()
        && model.mode == OnboardingMode::Fresh
        && model.step == OnboardingStep::Setup
    {
        // Fresh Step 1 has no checklist rows yet, so offer Retry directly beside the error copy.
        Some((
            "onboarding-retry-connect",
            OnboardingAction::RetryCheck(CheckRetryAction::Reconnect),
        ))
    } else {
        None
    };
    if let Some((btn_id, action)) = banner_retry {
        let click = make_click(action, cx, on_action);
        let btn = kit::button(
            theme,
            SharedString::from(btn_id),
            text(lang, SetupMsg::RemoveRetry),
            kit::Weight::Normal,
            true,
            invoke_shared(&click),
        )
        .min_h(px(28.0))
        .min_w(px(24.0));
        row = row.child(track_control(
            btn_id, true, false, btn, click, nav, window, cx,
        ));
    }
    Some(row)
}

fn stage_notice_el(theme: &ThemePalette, stage: &Stage, lang: UiLang) -> Option<Div> {
    let (msg, is_error) = match stage {
        Stage::Loading => (text(lang, SetupMsg::ConsentLoading), false),
        Stage::Applying => (text(lang, SetupMsg::ConsentApplying), false),
        Stage::Failed(error) => (
            text(
                lang,
                SetupMsg::ConsentFailed {
                    error: error.clone(),
                },
            ),
            true,
        ),
        Stage::Ready | Stage::Result => return None,
    };
    Some(
        div()
            .text_size(px(13.5))
            .text_color(rgb(if is_error {
                theme.status_failed.fg
            } else {
                theme.text_secondary
            }))
            .child(msg),
    )
}

#[allow(clippy::too_many_arguments)]
fn render_reopen_tabs<T: 'static>(
    theme: &'static ThemePalette,
    active: OnboardingStep,
    lang: UiLang,
    nav: &mut OnboardingNavigation,
    window: &mut Window,
    cx: &mut Context<T>,
    on_action: OnOnboardingAction<T>,
) -> Div {
    let tabs = [
        (
            "reopen-tab-verify",
            OnboardingStep::Verify,
            SetupMsg::OnboardingTabVerify,
        ),
        (
            "reopen-tab-tour",
            OnboardingStep::Tour,
            SetupMsg::OnboardingTabTour,
        ),
        (
            "reopen-tab-whatsnew",
            OnboardingStep::WhatsNew,
            SetupMsg::OnboardingTabWhatsNew,
        ),
    ];
    let items: Vec<AnyElement> = tabs
        .into_iter()
        .map(|(id, step, label)| {
            let selected = active == step;
            let click = make_click(OnboardingAction::GoStep(step), cx, on_action);
            let seg = kit::segment(
                theme,
                SharedString::from(id),
                text(lang, label),
                selected,
                true,
                invoke_shared(&click),
            );
            track_control(id, true, false, seg, click, nav, window, cx)
        })
        .collect();
    div().flex().child(kit::segments(theme, items))
}

#[allow(clippy::too_many_arguments)]
fn render_tour_body<T: 'static>(
    theme: &'static ThemePalette,
    model: &OnboardingModel,
    lang: UiLang,
    split: bool,
    nav: &mut OnboardingNavigation,
    window: &mut Window,
    cx: &mut Context<T>,
    on_action: OnOnboardingAction<T>,
) -> Div {
    let tour = &model.tour;
    let step_num = tour.step + 1;
    let total = GuidedTourState::TOTAL_STEPS;
    let step_label = match lang {
        UiLang::En => format!("Step {step_num} of {total}"),
        UiLang::Id => format!("Langkah {step_num} dari {total}"),
    };
    let sample_badge = workspace_text(lang, "Sample project", "Proyek contoh");

    let mut dots = div().flex().items_center().gap(px(4.0));
    for i in 0..total {
        let active = i == tour.step;
        let done = i < tour.step;
        let fill = if active {
            theme.brand
        } else if done {
            theme.status_done.dot
        } else {
            theme.border_strong
        };
        dots = dots.child(
            div()
                .w(px(if active { 22.0 } else { 10.0 }))
                .h(px(4.0))
                .rounded_full()
                .bg(rgb(fill)),
        );
    }

    let progress_header = div()
        .flex()
        .flex_wrap()
        .items_center()
        .justify_between()
        .gap(px(8.0))
        .w_full()
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(8.0))
                .child(
                    div()
                        .text_size(px(12.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(theme.text_primary))
                        .child(step_label),
                )
                .child(dots),
        )
        .child(kit::chip(theme, sample_badge.to_string(), Tone::Neutral));

    let (title, intro, task_el): (&str, &str, AnyElement) = match tour.step {
        0 => {
            let toggle_click = make_click(OnboardingAction::TourToggleSample, cx, on_action);
            let btn_label = if tour.step1_fix_revealed {
                workspace_text(lang, "Hide sample fix", "Sembunyikan perbaikan contoh")
            } else {
                workspace_text(lang, "Show the fix", "Lihat perbaikan")
            };
            let btn = kit::button(
                theme,
                SharedString::from("tour-step1-action"),
                btn_label.to_string(),
                kit::Weight::Normal,
                true,
                invoke_shared(&toggle_click),
            );
            let mut box_el = div()
                .flex()
                .flex_col()
                .gap(px(8.0))
                .w_full()
                .min_w_0()
                .child(div().flex().child(track_control(
                    "tour-step1-action",
                    true,
                    false,
                    btn,
                    toggle_click,
                    nav,
                    window,
                    cx,
                )));
            if tour.step1_fix_revealed {
                box_el = box_el.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(4.0))
                        .p(px(10.0))
                        .rounded(px(6.0))
                        .bg(rgb(theme.bg_canvas))
                        .border_hairline()
                        .border_color(theme.border_subtle)
                        .child(kit::note_line(
                            theme,
                            workspace_text(
                                lang,
                                "Recorded: filename_truncation_test failed (dropped final character without extension).",
                                "Terekam: filename_truncation_test gagal (karakter terakhir terpotong saat tanpa ekstensi).",
                            )
                            .to_string(),
                        ))
                        .child(kit::note_line(
                            theme,
                            workspace_text(
                                lang,
                                "Agent's explanation: keep the full file name when there is no extension, then rerun tests (passed).",
                                "Penjelasan agen: pertahankan nama berkas lengkap bila tidak ada ekstensi, lalu jalankan ulang tes (lulus).",
                            )
                            .to_string(),
                        )),
                );
            }
            (
                workspace_text(
                    lang,
                    "Find a previous fix.",
                    "Temukan perbaikan sebelumnya.",
                ),
                workspace_text(
                    lang,
                    "Rocky keeps failures, fixes, and explanations on this device. It can flag when a change may conflict with a rule.",
                    "Rocky menyimpan kegagalan, perbaikan, dan alasan perubahan di perangkat ini. Rocky bisa menandai perubahan yang mungkin melanggar aturan.",
                ),
                box_el.into_any_element(),
            )
        }
        1 => {
            let toggle_click = make_click(OnboardingAction::TourToggleSample, cx, on_action);
            let btn = kit::button(
                theme,
                SharedString::from("tour-step2-action"),
                workspace_text(lang, "Inspect hook flow", "Lihat cara kerja hook").to_string(),
                kit::Weight::Normal,
                true,
                invoke_shared(&toggle_click),
            );
            let mut box_el = div()
                .flex()
                .flex_col()
                .gap(px(8.0))
                .w_full()
                .min_w_0()
                .child(div().flex().child(track_control(
                    "tour-step2-action",
                    true,
                    false,
                    btn,
                    toggle_click,
                    nav,
                    window,
                    cx,
                )));
            if tour.step2_hook_preview {
                box_el = box_el.child(
                    div()
                        .p(px(10.0))
                        .rounded(px(6.0))
                        .bg(rgb(theme.bg_canvas))
                        .border_hairline()
                        .border_color(theme.border_subtle)
                        .child(kit::note_line(
                            theme,
                            workspace_text(
                                lang,
                                "No connection was created. Hooks notify Rocky locally when an agent edits files or runs tests; real connections always ask your approval in Connections.",
                                "Belum ada koneksi baru yang dibuat. Hook memberi tahu Rocky secara lokal saat agen mengubah berkas atau menjalankan tes; koneksi nyata selalu meminta persetujuanmu di Koneksi.",
                            )
                            .to_string(),
                        )),
                );
            }
            (
                workspace_text(lang, "Choose a coding agent.", "Pilih agen pemrograman."),
                workspace_text(
                    lang,
                    "Check which events Rocky can receive before changing your setup. You can finish this tour without connecting any agent.",
                    "Periksa aktivitas yang bisa diterima Rocky sebelum mengubah pengaturan. Kamu bisa menyelesaikan tur ini tanpa menghubungkan agen.",
                ),
                box_el.into_any_element(),
            )
        }
        2 => {
            let changes_click = make_click(OnboardingAction::TourToggleSample, cx, on_action);
            let hist_click = make_click(OnboardingAction::TourToggleHistory, cx, on_action);
            let changes_btn = kit::button(
                theme,
                SharedString::from("tour-step3-changes"),
                workspace_text(lang, "Show changes", "Lihat perubahan").to_string(),
                kit::Weight::Normal,
                true,
                invoke_shared(&changes_click),
            );
            let hist_btn = kit::button(
                theme,
                SharedString::from("tour-step3-history"),
                workspace_text(lang, "Show history", "Lihat riwayat").to_string(),
                kit::Weight::Quiet,
                true,
                invoke_shared(&hist_click),
            );
            let mut box_el = div()
                .flex()
                .flex_col()
                .gap(px(8.0))
                .w_full()
                .min_w_0()
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .gap(px(6.0))
                        .child(track_control(
                            "tour-step3-changes",
                            true,
                            false,
                            changes_btn,
                            changes_click,
                            nav,
                            window,
                            cx,
                        ))
                        .child(track_control(
                            "tour-step3-history",
                            true,
                            false,
                            hist_btn,
                            hist_click,
                            nav,
                            window,
                            cx,
                        )),
                );
            if tour.step3_changes_shown {
                box_el =
                    box_el.child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(3.0))
                            .p(px(10.0))
                            .rounded(px(6.0))
                            .bg(rgb(theme.bg_canvas))
                            .border_hairline()
                            .border_color(theme.border_subtle)
                            .font_family(mono_font())
                            .text_size(px(11.5))
                            .child(
                                div()
                                    .text_color(rgb(theme.diff_del_fg))
                                    .child("- let stem = name[..name.len() - 1];"),
                            )
                            .child(div().text_color(rgb(theme.diff_add_fg)).child(
                                "+ let stem = name.rsplit_once('.').map_or(name, |(s, _)| s);",
                            )),
                    );
            }
            if tour.step3_history_shown {
                box_el = box_el.child(kit::note_line(
                    theme,
                    workspace_text(
                        lang,
                        "2 attempts recorded: 1 failed test run -> 1 edit -> passing test. Rocky records order, not cause.",
                        "2 percobaan terekam: 1 tes gagal -> 1 edit -> tes lulus. Rocky mencatat urutan, bukan sebab.",
                    )
                    .to_string(),
                ));
            }
            (
                workspace_text(lang, "Read a change card.", "Baca kartu perubahan."),
                workspace_text(
                    lang,
                    "Compare what changed with the agent's explanation and the test result in one place.",
                    "Bandingkan perubahan kode dengan penjelasan agen dan hasil tes di satu tempat.",
                ),
                box_el.into_any_element(),
            )
        }
        3 => {
            let mut box_el = div().flex().flex_col().gap(px(8.0)).w_full().min_w_0();
            match tour.step4_approval {
                TourApprovalState::Idle => {
                    let try_click = make_click(OnboardingAction::TourTryApproval, cx, on_action);
                    let try_btn = kit::button(
                        theme,
                        SharedString::from("tour-step4-try"),
                        workspace_text(lang, "Try approval", "Coba setujui").to_string(),
                        kit::Weight::Normal,
                        true,
                        invoke_shared(&try_click),
                    );
                    box_el = box_el.child(div().flex().child(track_control(
                        "tour-step4-try",
                        true,
                        false,
                        try_btn,
                        try_click,
                        nav,
                        window,
                        cx,
                    )));
                }
                TourApprovalState::Confirming => {
                    let cancel_click =
                        make_click(OnboardingAction::TourCancelSampleApproval, cx, on_action);
                    let confirm_click =
                        make_click(OnboardingAction::TourConfirmSampleApproval, cx, on_action);
                    let cancel_btn = kit::button(
                        theme,
                        SharedString::from("tour-step4-cancel"),
                        workspace_text(lang, "Cancel", "Batal").to_string(),
                        kit::Weight::Normal,
                        true,
                        invoke_shared(&cancel_click),
                    );
                    let confirm_btn = kit::button(
                        theme,
                        SharedString::from("tour-step4-confirm"),
                        workspace_text(lang, "Approve sample rule", "Setujui aturan contoh")
                            .to_string(),
                        kit::Weight::Primary,
                        true,
                        invoke_shared(&confirm_click),
                    );
                    box_el = box_el
                        .child(kit::note_line(
                            theme,
                            workspace_text(
                                lang,
                                "Simulation only: approving adds this rule to Sample project -> Knowledge -> Rules. Your real repos are never touched.",
                                "Simulasi saja: menyetujui akan menambahkan aturan ini ke Proyek contoh -> Pengetahuan -> Aturan. Repo aslimu tidak disentuh.",
                            )
                            .to_string(),
                        ))
                        .child(
                            div()
                                .flex()
                                .flex_wrap()
                                .gap(px(6.0))
                                .child(track_control(
                                    "tour-step4-cancel",
                                    true,
                                    false,
                                    cancel_btn,
                                    cancel_click,
                                    nav,
                                    window,
                                    cx,
                                ))
                                .child(track_control(
                                    "tour-step4-confirm",
                                    true,
                                    false,
                                    confirm_btn,
                                    confirm_click,
                                    nav,
                                    window,
                                    cx,
                                )),
                        );
                }
                TourApprovalState::ApprovedSample => {
                    box_el = box_el.child(
                        div()
                            .p(px(10.0))
                            .rounded(px(6.0))
                            .bg(rgb(theme.status_done.bg))
                            .child(
                                div()
                                    .text_size(px(12.5))
                                    .text_color(rgb(theme.status_done.fg))
                                    .child(workspace_text(
                                        lang,
                                        "Sample rule approved in simulation. Real rules appear under Knowledge -> Rules.",
                                        "Aturan contoh disetujui dalam simulasi. Aturan nyata tampil di Pengetahuan -> Aturan.",
                                    )),
                            ),
                    );
                }
            }
            (
                workspace_text(lang, "Review a proposed rule.", "Tinjau usulan aturan."),
                workspace_text(
                    lang,
                    "Check the supporting test before deciding whether a rule belongs in this project.",
                    "Periksa tes pendukung sebelum memutuskan apakah aturan ini cocok untuk proyek.",
                ),
                box_el.into_any_element(),
            )
        }
        _ => {
            let toggle_click = make_click(OnboardingAction::TourToggleSample, cx, on_action);
            let search_btn = kit::button(
                theme,
                SharedString::from("tour-step5-search"),
                workspace_text(lang, "Try sample search (/)", "Coba pencarian contoh (/)")
                    .to_string(),
                kit::Weight::Normal,
                true,
                invoke_shared(&toggle_click),
            );
            let mut box_el = div()
                .flex()
                .flex_col()
                .gap(px(8.0))
                .w_full()
                .min_w_0()
                .child(div().flex().child(track_control(
                    "tour-step5-search",
                    true,
                    false,
                    search_btn,
                    toggle_click,
                    nav,
                    window,
                    cx,
                )));
            if tour.step5_search_active {
                box_el = box_el.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(3.0))
                        .p(px(10.0))
                        .rounded(px(6.0))
                        .bg(rgb(theme.bg_canvas))
                        .border_hairline()
                        .border_color(theme.border_subtle)
                        .child(kit::note_line(
                            theme,
                            workspace_text(
                                lang,
                                "Match: src/filename.rs · tests/filename_truncation.rs (linked to 1 fix card)",
                                "Cocok: src/filename.rs · tests/filename_truncation.rs (terkait 1 kartu perbaikan)",
                            )
                            .to_string(),
                        ))
                        .child(kit::note_line(
                            theme,
                            workspace_text(
                                lang,
                                "Shortcuts: press / to search, j/k to browse Activity, t to switch theme, Esc to close.",
                                "Pintasan: tekan / untuk mencari, j/k untuk menelusuri Aktivitas, t untuk ganti tema, Esc untuk menutup.",
                            )
                            .to_string(),
                        )),
                );
            }
            (
                workspace_text(lang, "Find it again.", "Temukan lagi."),
                workspace_text(
                    lang,
                    "Explore related files in Timeline, use / to search, and choose your theme and language in Settings.",
                    "Lihat berkas terkait di Linimasa, gunakan / untuk mencari, lalu pilih tema dan bahasa di Pengaturan.",
                ),
                box_el.into_any_element(),
            )
        }
    };

    let step_card = div()
        .flex()
        .flex_col()
        .gap(px(10.0))
        .w_full()
        .min_w_0()
        .p(px(14.0))
        .rounded(px(8.0))
        .bg(rgb(theme.bg_surface))
        .border_hairline()
        .border_color(theme.border_subtle)
        .child(
            div()
                .w_full()
                .min_w_0()
                .text_size(px(16.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(rgb(theme.text_primary))
                .child(title),
        )
        .child(kit::note_line(theme, intro.to_string()))
        .child(task_el);

    let animated_card = motion::step_transition(
        step_card,
        SharedString::from(format!("guided-tour-step:{}", tour.step)),
        tour.direction_forward,
    );

    let mut body = div()
        .flex()
        .flex_col()
        .flex_shrink_0()
        .w_full()
        .min_w_0()
        .gap(px(12.0))
        .child(progress_header)
        .child(animated_card);
    if !split {
        body = body.child(guided_tour_preview_card(theme, model, lang));
    }
    body
}

fn guided_tour_preview_card(theme: &ThemePalette, model: &OnboardingModel, lang: UiLang) -> Div {
    let mapped_tab = match model.tour.step {
        0 | 2 => TourTab::ActivityCards,
        1 => TourTab::LiveSyntaxNotes,
        3 => TourTab::AttentionRules,
        _ => TourTab::TimelineAtlas,
    };
    tour_preview_card(theme, lang, mapped_tab)
}

fn render_release_section(theme: &ThemePalette, section: &ReleaseSection, lang: UiLang) -> Div {
    let mut card = div()
        .flex()
        .flex_col()
        .gap(px(10.0))
        .w_full()
        .min_w_0()
        .p(px(14.0))
        .rounded(px(8.0))
        .bg(rgb(theme.bg_surface))
        .border_hairline()
        .border_color(theme.border_subtle);

    let mut header = div()
        .flex()
        .flex_wrap()
        .items_center()
        .justify_between()
        .gap(px(8.0))
        .w_full()
        .min_w_0()
        .child(
            div()
                .text_size(px(15.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(rgb(theme.text_primary))
                .child(if section.version.is_none() {
                    workspace_text(lang, "Unreleased", "Belum dirilis").to_string()
                } else {
                    section.title.clone()
                }),
        );
    if let Some(date) = &section.date {
        header = header.child(
            div()
                .text_size(px(12.0))
                .text_color(rgb(theme.text_secondary))
                .child(date.clone()),
        );
    }
    card = card.child(header);

    for cat in ReleaseCategory::ALL {
        let items = section.items_for(cat);
        if items.is_empty() {
            continue;
        }
        let mut group = div()
            .flex()
            .flex_col()
            .gap(px(4.0))
            .w_full()
            .min_w_0()
            .child(
                div()
                    .text_size(px(12.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(theme.text_secondary))
                    .child(cat.label(lang)),
            );
        for item in items.into_iter().take(6) {
            let mut row = div()
                .flex()
                .flex_col()
                .gap(px(2.0))
                .w_full()
                .min_w_0()
                .pl(px(8.0));
            if item.breaking {
                row = row.child(kit::chip(
                    theme,
                    workspace_text(lang, "Action required", "Perlu tindakan").to_string(),
                    Tone::Warn,
                ));
            }
            row = row.child(
                div()
                    .w_full()
                    .min_w_0()
                    .text_size(px(12.5))
                    .text_color(rgb(theme.text_primary))
                    .child(item.text.clone()),
            );
            group = group.child(row);
        }
        card = card.child(group);
    }
    card
}

fn whats_new_earlier_card(theme: &ThemePalette, lang: UiLang) -> Div {
    let installed = env!("CARGO_PKG_VERSION");
    let parsed = ParsedChangelog::embedded();
    let visible = parsed.visible_releases(installed);
    let earlier: Vec<&ReleaseSection> = visible
        .into_iter()
        .filter(|r| {
            parsed
                .matching_release(installed)
                .is_none_or(|m| m.title != r.title)
        })
        .take(4)
        .collect();

    let mut card = div()
        .flex()
        .flex_col()
        .gap(px(10.0))
        .w_full()
        .max_w(px(EXAMPLE_CARD_MAX_W))
        .min_w_0()
        .p(px(16.0))
        .rounded(px(10.0))
        .bg(rgb(theme.bg_elevated))
        .border_hairline()
        .border_color(theme.border_subtle)
        .child(
            div()
                .text_size(px(14.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(rgb(theme.text_primary))
                .child(workspace_text(lang, "Earlier releases", "Rilis sebelumnya")),
        );

    if earlier.is_empty() {
        card = card.child(kit::note_line(
            theme,
            workspace_text(
                lang,
                "No earlier versioned releases were included with this build.",
                "Belum ada riwayat rilis versi sebelumnya pada build ini.",
            )
            .to_string(),
        ));
    } else {
        for rel in earlier {
            let count = rel.items.len();
            let meta = match (&rel.date, lang) {
                (Some(d), UiLang::En) => format!("{d} · {count} changes"),
                (Some(d), UiLang::Id) => format!("{d} · {count} perubahan"),
                (None, UiLang::En) => format!("{count} changes"),
                (None, UiLang::Id) => format!("{count} perubahan"),
            };
            card = card.child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(2.0))
                    .p(px(10.0))
                    .rounded(px(6.0))
                    .bg(rgb(theme.bg_surface))
                    .border_hairline()
                    .border_color(theme.border_subtle)
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(6.0))
                            .child(
                                div()
                                    .text_size(px(13.0))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(rgb(theme.text_primary))
                                    .child(rel.title.clone()),
                            )
                            .child(
                                div()
                                    .text_size(px(11.5))
                                    .text_color(rgb(theme.text_secondary))
                                    .child(meta),
                            ),
                    )
                    .when_some(rel.items.first(), |el, first| {
                        el.child(kit::note_line(theme, first.text.clone()))
                    }),
            );
        }
    }
    card
}

fn render_whats_new_body(theme: &ThemePalette, _model: &OnboardingModel, lang: UiLang) -> Div {
    let installed = env!("CARGO_PKG_VERSION");
    let parsed = ParsedChangelog::embedded();
    let mut body = div()
        .flex()
        .flex_col()
        .flex_shrink_0()
        .w_full()
        .min_w_0()
        .gap(px(10.0))
        .child(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap(px(8.0))
                .child(kit::chip(
                    theme,
                    format!("Rocky v{installed}"),
                    Tone::Neutral,
                ))
                .child(kit::note_line(
                    theme,
                    workspace_text(
                        lang,
                        "Loaded locally from bundled release notes.",
                        "Dimuat lokal dari catatan rilis yang disertakan.",
                    )
                    .to_string(),
                )),
        );

    if let Some(matched) = parsed.matching_release(installed)
        && !matched.items.is_empty()
    {
        body = body.child(render_release_section(theme, matched, lang));
    } else if let Some(unreleased) = parsed.unreleased.as_ref()
        && !unreleased.items.is_empty()
    {
        body = body.child(render_release_section(theme, unreleased, lang));
    } else if let Some(latest) = parsed.releases.first() {
        body = body
            .child(kit::note_line(
                theme,
                workspace_text(
                    lang,
                    "Notes for this version aren't available yet. Showing the latest included release.",
                    "Catatan untuk versi ini belum tersedia. Menampilkan rilis terbaru yang disertakan.",
                )
                .to_string(),
            ))
            .child(render_release_section(theme, latest, lang));
    } else {
        body = body.child(
            div()
                .p(px(14.0))
                .rounded(px(8.0))
                .bg(rgb(theme.bg_surface))
                .border_hairline()
                .border_color(theme.border_subtle)
                .child(kit::note_line(
                    theme,
                    workspace_text(
                        lang,
                        "No release notes were included with this build.",
                        "Versi ini belum menyertakan catatan rilis.",
                    )
                    .to_string(),
                )),
        );
    }
    body
}

/// The complete onboarding screen: 52/48 editorial + preview split at >= 820 px,
/// collapsing cleanly to a scrollable editorial panel on narrower windows.
#[allow(clippy::too_many_arguments)]
pub(crate) fn onboarding_screen<T: 'static>(
    theme: &'static ThemePalette,
    model: &OnboardingModel,
    checklist: &[CheckRow; 4],
    chrome: OnboardingChrome,
    lang: UiLang,
    width: f32,
    home: Option<&str>,
    scroll: &ScrollHandle,
    window: &mut Window,
    cx: &mut Context<T>,
    on_action: OnOnboardingAction<T>,
) -> (Stateful<Div>, OnboardingNavigation) {
    let split = onboarding_split(width);
    let path_budget = plan_path_budget(width);
    let mut nav = OnboardingNavigation::default();
    let toggle_placement = onboarding_theme_toggle_placement(chrome.has_outer_title_bar, split);
    let make_theme_toggle = |cx: &mut Context<T>| {
        theme_toggle(
            lang,
            chrome.theme_mode,
            chrome.keyboard_nav,
            cx.listener(move |this, _, _, cx| on_action(this, OnboardingAction::ToggleTheme, cx)),
        )
        .into_any_element()
    };
    let header_trailing = (toggle_placement == OnboardingThemeTogglePlacement::HeaderInline)
        .then(|| make_theme_toggle(cx));

    let mut content = div()
        .flex()
        .flex_col()
        .flex_none()
        .w_full()
        .max_w(px(EDITORIAL_MAX_W))
        .gap(px(14.0))
        .child(brand_header(theme, lang, header_trailing));

    if model.mode == OnboardingMode::Reopen {
        content = content
            .child(heading_block(
                theme,
                text(lang, SetupMsg::OnboardingReopenHeading),
                text(lang, SetupMsg::OnboardingReopenSubtitle),
            ))
            .child(render_reopen_tabs(
                theme, model.step, lang, &mut nav, window, cx, on_action,
            ));
    } else {
        let (heading, subtitle) = match (model.mode, model.step) {
            (OnboardingMode::Fresh, OnboardingStep::Setup | OnboardingStep::Verify) => (
                text(lang, SetupMsg::ConsentHeading),
                text(lang, SetupMsg::ConsentSubtitle),
            ),
            (OnboardingMode::Upgrade, OnboardingStep::Setup | OnboardingStep::Verify) => (
                text(lang, SetupMsg::OnboardingUpgradeHeading),
                text(lang, SetupMsg::OnboardingUpgradeSubtitle),
            ),
            (OnboardingMode::Reopen, OnboardingStep::Setup | OnboardingStep::Verify) => (
                text(lang, SetupMsg::OnboardingReopenHeading),
                text(lang, SetupMsg::OnboardingReopenSubtitle),
            ),
            (_, OnboardingStep::WhatsNew) => (
                text(lang, SetupMsg::OnboardingWhatsNewHeading),
                text(lang, SetupMsg::OnboardingWhatsNewSubtitle),
            ),
            (_, OnboardingStep::Tour) => (
                text(lang, SetupMsg::OnboardingTourHeading),
                text(lang, SetupMsg::OnboardingTourSubtitle),
            ),
        };
        content = content.child(heading_block(theme, heading, subtitle));
    }

    if let Some(fail) = plan_failure_banner(
        theme,
        model,
        chrome.conn,
        lang,
        &mut nav,
        window,
        cx,
        on_action,
    ) {
        content = content.child(fail);
    }
    if matches!(model.step, OnboardingStep::Setup | OnboardingStep::Verify)
        && let Some(notice) = stage_notice_el(theme, &model.stage, lang)
    {
        content = content.child(notice);
    }

    match (model.mode, model.step) {
        // Fresh Step 1: Setup & Consent
        (OnboardingMode::Fresh, OnboardingStep::Setup) => {
            let mut scope = div().flex().flex_col().flex_shrink_0().gap(px(8.0)).child(
                div()
                    .text_size(px(12.0))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(rgb(theme.text_secondary))
                    .child(text(lang, SetupMsg::ConsentScopeHeading)),
            );
            if !model.rows.is_empty() {
                let rows = model
                    .rows
                    .iter()
                    .enumerate()
                    .map(|(idx, row)| {
                        plan_row(theme, idx, row, lang, home, path_budget).into_any_element()
                    })
                    .collect();
                scope = scope.child(kit::group(theme, rows));
            }
            content = content.child(scope);

            content = content.child(propose_rule_group(
                theme, model, lang, &mut nav, window, cx, on_action,
            ));

            let auto_enabled = model.can_agree();
            let auto_click = make_click(OnboardingAction::ToggleAutostart, cx, on_action);
            let auto_row = toggle_row(
                theme,
                SharedString::from("onboarding-autostart"),
                text(lang, SetupMsg::ConsentAutostart),
                None,
                model.autostart,
                auto_enabled,
                invoke_shared(&auto_click),
            );
            content = content.child(
                kit::group(
                    theme,
                    vec![track_control(
                        "onboarding-autostart",
                        auto_enabled,
                        true,
                        auto_row,
                        auto_click,
                        &mut nav,
                        window,
                        cx,
                    )],
                )
                .flex_shrink_0(),
            );

            let notes_list: Vec<String> = model
                .setup_notes
                .iter()
                .cloned()
                .chain(consent_notes(lang))
                .collect();
            if !notes_list.is_empty() {
                let mut notes = div().flex().flex_col().flex_shrink_0().gap(px(4.0));
                for note in notes_list {
                    notes = notes.child(kit::note_line(theme, note));
                }
                content = content.child(notes);
            }

            let install_enabled = model.can_agree();
            let install_click = make_click(OnboardingAction::Agree, cx, on_action);
            let install_btn = cta_button(
                theme,
                "onboarding-install-verify",
                text(lang, SetupMsg::OnboardingInstallVerify),
                install_enabled,
                invoke_shared(&install_click),
            );
            let later_enabled = model.can_later();
            let later_click = make_click(OnboardingAction::Later, cx, on_action);
            let later_btn = secondary_button(
                theme,
                "onboarding-later",
                text(lang, SetupMsg::OnboardingLater),
                later_enabled,
                invoke_shared(&later_click),
            );
            content = content.child(
                div()
                    .flex()
                    .flex_wrap()
                    .flex_shrink_0()
                    .items_center()
                    .gap(px(10.0))
                    .child(track_control(
                        "onboarding-install-verify",
                        install_enabled,
                        false,
                        install_btn,
                        install_click,
                        &mut nav,
                        window,
                        cx,
                    ))
                    .child(track_control(
                        "onboarding-later",
                        later_enabled,
                        false,
                        later_btn,
                        later_click,
                        &mut nav,
                        window,
                        cx,
                    )),
            );
        }

        // Fresh Step 2: Live Verification Checklist
        (OnboardingMode::Fresh, OnboardingStep::Verify) => {
            content = content.child(checklist_section(
                theme, checklist, lang, &mut nav, window, cx, on_action,
            ));

            if !model.setup_notes.is_empty() {
                let mut notes = div().flex().flex_col().flex_shrink_0().gap(px(4.0));
                for note in &model.setup_notes {
                    notes = notes.child(kit::note_line(theme, note.clone()));
                }
                content = content.child(notes);
            }

            let ready = model.stage != Stage::Applying;
            let tour_click = make_click(
                OnboardingAction::GoStep(OnboardingStep::Tour),
                cx,
                on_action,
            );
            let tour_btn = cta_button(
                theme,
                "onboarding-quick-tour",
                text(lang, SetupMsg::OnboardingQuickTour),
                ready,
                invoke_shared(&tour_click),
            );
            let ws_click = make_click(OnboardingAction::CompleteToWorkspace, cx, on_action);
            let ws_btn = secondary_button(
                theme,
                "onboarding-go-workspace",
                text(lang, SetupMsg::OnboardingGoToWorkspace),
                ready,
                invoke_shared(&ws_click),
            );
            content = content.child(
                div()
                    .flex()
                    .flex_wrap()
                    .flex_shrink_0()
                    .items_center()
                    .gap(px(10.0))
                    .child(track_control(
                        "onboarding-quick-tour",
                        ready,
                        false,
                        tour_btn,
                        tour_click,
                        &mut nav,
                        window,
                        cx,
                    ))
                    .child(track_control(
                        "onboarding-go-workspace",
                        ready,
                        false,
                        ws_btn,
                        ws_click,
                        &mut nav,
                        window,
                        cx,
                    )),
            );
        }

        // Upgrade Step 1: Upgrade Verification & Cleanup
        (OnboardingMode::Upgrade, OnboardingStep::Setup | OnboardingStep::Verify) => {
            let legacy_rows = model.legacy_hook_rows();
            if !legacy_rows.is_empty() {
                let rendered: Vec<AnyElement> = legacy_rows
                    .iter()
                    .enumerate()
                    .map(|(idx, hook)| {
                        legacy_hook_row(theme, idx, hook, lang, home, path_budget)
                            .into_any_element()
                    })
                    .collect();
                content = content.child(
                    div()
                        .flex()
                        .flex_col()
                        .flex_shrink_0()
                        .gap(px(8.0))
                        .child(
                            div()
                                .text_size(px(12.0))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(rgb(theme.text_secondary))
                                .child(text(lang, SetupMsg::OnboardingLegacyHeading)),
                        )
                        .child(kit::group(theme, rendered)),
                );
            }

            let harnesses = model.upgrade_harnesses();
            if !harnesses.is_empty() {
                let busy = model.stage == Stage::Applying;
                let rows: Vec<AnyElement> = harnesses
                    .into_iter()
                    .map(|h| {
                        let id = format!("onboarding-harness:{}", h.harness);
                        let click = make_click(
                            OnboardingAction::ToggleHarness {
                                harness: h.harness.clone(),
                                enabled: h.enabled,
                            },
                            cx,
                            on_action,
                        );
                        let note = if !h.enabled {
                            text(lang, SetupMsg::HarnessOff)
                        } else if h.installed {
                            text(lang, SetupMsg::HarnessOk)
                        } else {
                            text(lang, SetupMsg::HarnessNotInstalled)
                        };
                        let row = toggle_row(
                            theme,
                            SharedString::from(id.clone()),
                            harness_name(&h.harness),
                            Some(note),
                            h.enabled,
                            !busy,
                            invoke_shared(&click),
                        );
                        track_control(&id, !busy, true, row, click, &mut nav, window, cx)
                    })
                    .collect();
                content = content.child(
                    div()
                        .flex()
                        .flex_col()
                        .flex_shrink_0()
                        .gap(px(8.0))
                        .child(
                            div()
                                .text_size(px(12.0))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(rgb(theme.text_secondary))
                                .child(text(lang, SetupMsg::OnboardingHarnessesHeading)),
                        )
                        .child(kit::group(theme, rows)),
                );
            }

            content = content.child(propose_rule_group(
                theme, model, lang, &mut nav, window, cx, on_action,
            ));
            content = content.child(checklist_section(
                theme, checklist, lang, &mut nav, window, cx, on_action,
            ));

            let mut actions = div()
                .flex()
                .flex_wrap()
                .flex_shrink_0()
                .items_center()
                .gap(px(10.0));
            if !model.applied_this_pass {
                let can_update = model.can_agree();
                let update_click = make_click(OnboardingAction::UpgradeApply, cx, on_action);
                let update_btn = cta_button(
                    theme,
                    "onboarding-update-verify",
                    text(lang, SetupMsg::OnboardingUpdateVerify),
                    can_update,
                    invoke_shared(&update_click),
                );
                let can_later = model.can_later();
                let later_click = make_click(OnboardingAction::Later, cx, on_action);
                let later_btn = secondary_button(
                    theme,
                    "onboarding-later",
                    text(lang, SetupMsg::OnboardingLater),
                    can_later,
                    invoke_shared(&later_click),
                );
                actions = actions
                    .child(track_control(
                        "onboarding-update-verify",
                        can_update,
                        false,
                        update_btn,
                        update_click,
                        &mut nav,
                        window,
                        cx,
                    ))
                    .child(track_control(
                        "onboarding-later",
                        can_later,
                        false,
                        later_btn,
                        later_click,
                        &mut nav,
                        window,
                        cx,
                    ));
            } else {
                let ready = model.stage != Stage::Applying;
                let whats_click = make_click(
                    OnboardingAction::GoStep(OnboardingStep::WhatsNew),
                    cx,
                    on_action,
                );
                let whats_btn = cta_button(
                    theme,
                    "onboarding-see-whats-new",
                    text(lang, SetupMsg::OnboardingSeeWhatsNew),
                    ready,
                    invoke_shared(&whats_click),
                );
                let cont_click = make_click(OnboardingAction::CompleteToWorkspace, cx, on_action);
                let cont_btn = secondary_button(
                    theme,
                    "onboarding-continue-workspace",
                    text(lang, SetupMsg::OnboardingContinueWorkspace),
                    ready,
                    invoke_shared(&cont_click),
                );
                actions = actions
                    .child(track_control(
                        "onboarding-see-whats-new",
                        ready,
                        false,
                        whats_btn,
                        whats_click,
                        &mut nav,
                        window,
                        cx,
                    ))
                    .child(track_control(
                        "onboarding-continue-workspace",
                        ready,
                        false,
                        cont_btn,
                        cont_click,
                        &mut nav,
                        window,
                        cx,
                    ));
            }
            content = content.child(actions);
        }

        // What's New (Upgrade Step 2 or Reopen tab)
        (mode, OnboardingStep::WhatsNew) => {
            content = content.child(render_whats_new_body(theme, model, lang));
            if mode == OnboardingMode::Reopen {
                let close_click = make_click(OnboardingAction::CloseReopen, cx, on_action);
                let close_btn = secondary_button(
                    theme,
                    "onboarding-close",
                    text(lang, SetupMsg::RemovedClose),
                    true,
                    invoke_shared(&close_click),
                );
                content = content.child(div().flex().child(track_control(
                    "onboarding-close",
                    true,
                    false,
                    close_btn,
                    close_click,
                    &mut nav,
                    window,
                    cx,
                )));
            } else {
                let cont_click = make_click(OnboardingAction::CompleteToWorkspace, cx, on_action);
                let cont_btn = cta_button(
                    theme,
                    "onboarding-continue-workspace",
                    text(lang, SetupMsg::OnboardingContinueWorkspace),
                    true,
                    invoke_shared(&cont_click),
                );
                let tour_click = make_click(
                    OnboardingAction::GoStep(OnboardingStep::Tour),
                    cx,
                    on_action,
                );
                let tour_btn = secondary_button(
                    theme,
                    "onboarding-open-quick-tour",
                    text(lang, SetupMsg::OnboardingOpenQuickTour),
                    true,
                    invoke_shared(&tour_click),
                );
                content = content.child(
                    div()
                        .flex()
                        .flex_wrap()
                        .flex_shrink_0()
                        .items_center()
                        .gap(px(10.0))
                        .child(track_control(
                            "onboarding-continue-workspace",
                            true,
                            false,
                            cont_btn,
                            cont_click,
                            &mut nav,
                            window,
                            cx,
                        ))
                        .child(track_control(
                            "onboarding-open-quick-tour",
                            true,
                            false,
                            tour_btn,
                            tour_click,
                            &mut nav,
                            window,
                            cx,
                        )),
                );
            }
        }

        // Interactive 5-Step Guided Tour (Fresh, Upgrade optional, Reopen tab)
        (mode, OnboardingStep::Tour) => {
            content = content.child(render_tour_body(
                theme, model, lang, split, &mut nav, window, cx, on_action,
            ));
            let is_first = model.tour.step == 0;
            let is_last = model.tour.step + 1 >= GuidedTourState::TOTAL_STEPS;
            let skip_action = if mode == OnboardingMode::Reopen {
                OnboardingAction::CloseReopen
            } else {
                OnboardingAction::CompleteToWorkspace
            };
            let skip_click = make_click(skip_action.clone(), cx, on_action);
            let skip_btn = kit::button(
                theme,
                SharedString::from("tour-skip"),
                workspace_text(lang, "Skip tour", "Lewati tur").to_string(),
                kit::Weight::Quiet,
                true,
                invoke_shared(&skip_click),
            );
            let mut footer = div()
                .flex()
                .flex_wrap()
                .flex_shrink_0()
                .items_center()
                .justify_between()
                .gap(px(8.0))
                .w_full()
                .child(track_control(
                    "tour-skip",
                    true,
                    false,
                    skip_btn,
                    skip_click,
                    &mut nav,
                    window,
                    cx,
                ));

            let mut nav_btns = div().flex().flex_wrap().items_center().gap(px(8.0));
            if !is_first {
                let back_click = make_click(OnboardingAction::TourBack, cx, on_action);
                let back_btn = kit::button(
                    theme,
                    SharedString::from("tour-back"),
                    workspace_text(lang, "Back", "Kembali").to_string(),
                    kit::Weight::Normal,
                    true,
                    invoke_shared(&back_click),
                );
                nav_btns = nav_btns.child(track_control(
                    "tour-back",
                    true,
                    false,
                    back_btn,
                    back_click,
                    &mut nav,
                    window,
                    cx,
                ));
            }
            if is_last {
                let finish_click = make_click(skip_action, cx, on_action);
                let finish_btn = kit::button(
                    theme,
                    SharedString::from("tour-finish"),
                    workspace_text(lang, "Finish", "Selesai").to_string(),
                    kit::Weight::Primary,
                    true,
                    invoke_shared(&finish_click),
                );
                nav_btns = nav_btns.child(track_control(
                    "tour-finish",
                    true,
                    false,
                    finish_btn,
                    finish_click,
                    &mut nav,
                    window,
                    cx,
                ));
            } else {
                let next_click = make_click(OnboardingAction::TourNext, cx, on_action);
                let next_btn = kit::button(
                    theme,
                    SharedString::from("tour-next"),
                    workspace_text(lang, "Next", "Lanjut").to_string(),
                    kit::Weight::Primary,
                    true,
                    invoke_shared(&next_click),
                );
                nav_btns = nav_btns.child(track_control(
                    "tour-next",
                    true,
                    false,
                    next_btn,
                    next_click,
                    &mut nav,
                    window,
                    cx,
                ));
            }
            footer = footer.child(nav_btns);
            content = content.child(footer);
        }

        // Reopen Verify tab (non-destructive live verification)
        (OnboardingMode::Reopen, OnboardingStep::Setup | OnboardingStep::Verify) => {
            let legacy_rows = model.legacy_hook_rows();
            if !legacy_rows.is_empty() {
                let rendered: Vec<AnyElement> = legacy_rows
                    .iter()
                    .enumerate()
                    .map(|(idx, hook)| {
                        legacy_hook_row(theme, idx, hook, lang, home, path_budget)
                            .into_any_element()
                    })
                    .collect();
                content = content.child(
                    div()
                        .flex()
                        .flex_col()
                        .flex_shrink_0()
                        .gap(px(8.0))
                        .child(
                            div()
                                .text_size(px(12.0))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(rgb(theme.text_secondary))
                                .child(text(lang, SetupMsg::OnboardingLegacyHeading)),
                        )
                        .child(kit::group(theme, rendered)),
                );
            }
            content = content.child(checklist_section(
                theme, checklist, lang, &mut nav, window, cx, on_action,
            ));
            content = content.child(propose_rule_group(
                theme, model, lang, &mut nav, window, cx, on_action,
            ));
            let close_click = make_click(OnboardingAction::CloseReopen, cx, on_action);
            let close_btn = secondary_button(
                theme,
                "onboarding-close",
                text(lang, SetupMsg::RemovedClose),
                true,
                invoke_shared(&close_click),
            );
            content = content.child(div().flex().child(track_control(
                "onboarding-close",
                true,
                false,
                close_btn,
                close_click,
                &mut nav,
                window,
                cx,
            )));
        }
    }

    let mut root = onboarding_screen_shell(theme).child(editorial_panel_shell(
        theme,
        split,
        Some(scroll),
        content,
    ));
    if split {
        let corner_control = (toggle_placement == OnboardingThemeTogglePlacement::PreviewCorner)
            .then(|| make_theme_toggle(cx));
        root = root.child(preview_panel(theme, model, lang, corner_control));
    }
    (root, nav)
}

/// The Settings row that opens the fresh setup onboarding screen.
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

    use super::*;
    use crate::ui::theme::ThemeMode;

    #[test]
    fn onboarding_preview_hides_on_narrow_windows() {
        assert!(onboarding_split(1120.0));
        assert!(onboarding_split(820.0));
        assert!(!onboarding_split(819.0));
    }

    #[test]
    fn onboarding_editorial_panel_scrolls_at_small_widths() {
        for mode in [ThemeMode::Dark, ThemeMode::Light] {
            let theme = mode.palette();
            let mut narrow = editorial_panel_shell(theme, false, None, div());
            let style = narrow.style();
            assert_eq!(style.overflow.y, Some(Overflow::Scroll));
            assert_eq!(style.min_size.height, Some(px(0.0).into()));
            assert_eq!(style.size.width, Some(relative(1.0).into()));

            let mut split = editorial_panel_shell(theme, true, None, div());
            let split_style = split.style();
            assert_eq!(split_style.overflow.y, Some(Overflow::Scroll));
            assert_eq!(split_style.size.width, Some(relative(0.52).into()));

            let mut root = onboarding_screen_shell(theme);
            let root_style = root.style();
            assert_eq!(root_style.flex_grow, Some(1.0));
            assert_eq!(root_style.min_size.height, Some(px(0.0).into()));
        }
    }

    #[test]
    fn onboarding_plan_path_preserves_full_tooltip_and_truncates_cleanly() {
        let budget_820 = plan_path_budget(820.0);
        let short_win = format_plan_path(
            r"C:\Users\me\.claude\settings.json",
            Some(r"C:\Users\me"),
            budget_820,
        );
        assert_eq!(short_win.display, r"~\.claude\settings.json");
        assert_eq!(short_win.tooltip, r"C:\Users\me\.claude\settings.json");

        let long_unix = "/Users/developer-with-a-very-long-account-name/Library/Application Support/Code/User/settings.json";
        let unix_display = format_plan_path(long_unix, None, budget_820);
        assert_eq!(unix_display.tooltip, long_unix);
        assert!(unix_display.display.starts_with("\u{2026}/"));
        assert!(unix_display.display.ends_with("/settings.json"));
        assert!(text_cells(&unix_display.display) <= budget_820);
    }

    #[test]
    fn propose_rule_note_explains_env_override_in_both_languages() {
        for lang in [UiLang::En, UiLang::Id] {
            let editable = propose_rule_note(lang, None);
            let locked_on = propose_rule_note(lang, Some(true));
            let locked_off = propose_rule_note(lang, Some(false));
            assert_ne!(editable, locked_on);
            assert_ne!(editable, locked_off);
            assert_ne!(locked_on, locked_off);
            assert!(locked_on.contains("ROCKY_PROPOSE_RULE"));
            assert!(locked_off.contains("ROCKY_MCP_WRITE"));
        }
    }

    #[test]
    fn tour_preview_chips_read_in_both_languages() {
        assert_eq!(preview_turns_chip(UiLang::En), "4 turns");
        assert_eq!(preview_turns_chip(UiLang::Id), "4 putaran");
        assert_eq!(preview_result_chip(UiLang::En), "Result / ?");
        assert_eq!(preview_result_chip(UiLang::Id), "Hasil / ?");
        assert_eq!(preview_tier_chip(UiLang::En), "Test anchored");
        assert_eq!(preview_tier_chip(UiLang::Id), "Terikat tes");
        assert_eq!(preview_local_chip(UiLang::En), "Local only");
        assert_eq!(preview_local_chip(UiLang::Id), "Hanya lokal");
        for chip in [
            preview_turns_chip(UiLang::Id),
            preview_result_chip(UiLang::Id),
            preview_tier_chip(UiLang::Id),
            preview_local_chip(UiLang::Id),
        ] {
            assert!(!chip.contains('_'), "{chip} leaked a slug separator");
        }
    }

    #[test]
    fn tour_preview_builds_for_every_tab_and_theme() {
        for mode in [ThemeMode::Dark, ThemeMode::Light] {
            let theme = mode.palette();
            for lang in [UiLang::En, UiLang::Id] {
                for tab in TourTab::ALL {
                    let _ = tour_preview_card(theme, lang, tab);
                }
            }
        }
    }

    #[test]
    fn onboarding_theme_toggle_placement_covers_native_and_custom_titlebars() {
        // Linux / macOS (native OS title bar -> no outer custom title bar strip on Onboarding).
        assert_eq!(
            onboarding_theme_toggle_placement(false, true),
            OnboardingThemeTogglePlacement::PreviewCorner
        );
        assert_eq!(
            onboarding_theme_toggle_placement(false, false),
            OnboardingThemeTogglePlacement::HeaderInline
        );
        // Windows (custom title bar owns the theme toggle alongside window buttons).
        assert_eq!(
            onboarding_theme_toggle_placement(true, true),
            OnboardingThemeTogglePlacement::TitleBar
        );
        assert_eq!(
            onboarding_theme_toggle_placement(true, false),
            OnboardingThemeTogglePlacement::TitleBar
        );
    }

    #[test]
    fn example_card_markers_and_connector_share_exact_integer_center_axis() {
        use gpui::AssetSource;

        // Odd-width geometry guarantees exact integer offsets around one shared center pixel.
        assert_eq!(STEP_RAIL_W, STEP_MARKER_SIZE);
        let marker_offset = (STEP_RAIL_W - STEP_MARKER_SIZE) / 2.0;
        let connector_offset = (STEP_RAIL_W - STEP_CONNECTOR_W) / 2.0;
        let inner_box = STEP_MARKER_SIZE - 2.0;
        let dot_offset = (inner_box - STEP_DOT_SIZE) / 2.0;
        let icon_offset = (inner_box - STEP_ICON_SIZE) / 2.0;

        assert_eq!(marker_offset.fract(), 0.0);
        assert_eq!(connector_offset.fract(), 0.0);
        assert_eq!(dot_offset.fract(), 0.0);
        assert_eq!(icon_offset.fract(), 0.0);

        let axis = STEP_RAIL_W / 2.0;
        assert_eq!(marker_offset + STEP_MARKER_SIZE / 2.0, axis);
        assert_eq!(connector_offset + STEP_CONNECTOR_W / 2.0, axis);
        assert_eq!(1.0 + dot_offset + STEP_DOT_SIZE / 2.0, axis);
        assert_eq!(1.0 + icon_offset + STEP_ICON_SIZE / 2.0, axis);

        // Failed and Pass steps use crisp embedded SVGs instead of clipped canvas paths or font glyphs.
        for (kind, expected_path) in [
            (ExampleStepKind::Edit, None),
            (ExampleStepKind::Fix, None),
            (ExampleStepKind::Failed, Some("icons/x.svg")),
            (ExampleStepKind::Pass, Some("icons/check.svg")),
        ] {
            assert_eq!(step_icon_path(kind), expected_path);
            if let Some(path) = expected_path {
                let bytes = crate::assets::DeskAssets
                    .load(path)
                    .unwrap()
                    .unwrap_or_else(|| panic!("missing embedded asset {path}"));
                let svg_src = std::str::from_utf8(&bytes).unwrap();
                assert!(svg_src.contains("<svg"), "{path} must be valid SVG");
                assert!(svg_src.contains("viewBox=\"0 0 24 24\""));
            }
            for mode in [ThemeMode::Dark, ThemeMode::Light] {
                let mut marker = step_marker(mode.palette(), kind);
                let style = marker.style();
                assert_eq!(style.size.width, Some(px(STEP_MARKER_SIZE).into()));
                assert_eq!(style.size.height, Some(px(STEP_MARKER_SIZE).into()));
            }
        }
    }
}
