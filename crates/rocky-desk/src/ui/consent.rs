//! Render tree for the first-use consent screen and the Settings install row.

use gpui::prelude::*;
use gpui::{
    App, ClickEvent, Div, FontWeight, IntoElement, PathBuilder, SharedString, Stateful, Window,
    canvas, div, img, point, px, relative, rgb, svg,
};

use crate::consent_view::{
    ConsentModel, PlanFailure, PlanRow, Stage, consent_notes, plan_failure_msg,
};
use crate::i18n::{CardMsg, Msg, SetupMsg, UiLang, card_text, tr};
use crate::ui::dither_bg::{DitherMode, dither_backdrop};
use crate::ui::harness::{HarnessKind, harness_icon_with_theme};
use crate::ui::settings_kit::{self as kit, toggle_row};
use crate::ui::status::dot_el;
use crate::ui::theme::ThemePalette;
use crate::ui::title_bar::mark;
use crate::ui::tooltip::mono_font;

/// Window width below which the consent screen hides the right-hand example panel.
pub const CONSENT_SPLIT_BELOW: f32 = 820.0;

const EDITORIAL_MAX_W: f32 = 520.0;
const EXAMPLE_CARD_MAX_W: f32 = 360.0;
const BRAND_MARK_SIZE: f32 = 30.0;
const CTA_HEIGHT: f32 = 40.0;
const CTA_RADIUS: f32 = 8.0;
const STEP_MARKER_SIZE: f32 = 14.0;
const FAILED_CROSS_BAR_W: f32 = 1.5;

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
        .border_1()
        .border_color(gpui::transparent_black())
        .bg(rgb(theme.cta_bg))
        .text_color(rgb(theme.cta_fg))
        .text_size(px(13.5))
        .font_weight(FontWeight::MEDIUM)
        .whitespace_nowrap()
        .focus(|s| {
            s.border_color(rgb(theme.accent))
                .shadow(vec![theme.focus_ring()])
        })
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
        .border_1()
        .border_color(rgb(theme.border_control))
        .bg(rgb(theme.bg_surface))
        .text_color(rgb(theme.text_primary))
        .text_size(px(13.5))
        .font_weight(FontWeight::MEDIUM)
        .whitespace_nowrap()
        .focus(|s| {
            s.border_color(rgb(theme.accent))
                .shadow(vec![theme.focus_ring()])
        })
        .child(label);
    if enabled {
        b = b
            .tab_index(0)
            .cursor_pointer()
            .hover(|s| s.bg(rgb(theme.bg_surface_hover)))
            .on_click(handler);
    } else {
        b = b.opacity(0.5);
    }
    b
}

fn plan_row(theme: &ThemePalette, lang: UiLang, row: &PlanRow) -> Div {
    let kind = HarnessKind::from_id(Some(row.harness.as_str()));
    let mut head = div().flex().flex_wrap().items_center().gap(px(6.0)).child(
        div()
            .text_size(px(13.5))
            .font_weight(FontWeight::MEDIUM)
            .text_color(rgb(theme.text_primary))
            .child(format!("{} \u{00b7} {}", kind.display_name(), row.kind)),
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
    let mut body = div()
        .flex()
        .flex_col()
        .flex_1()
        .min_w_0()
        .gap(px(3.0))
        .child(head)
        .child(kit::mono_line(theme, row.path.clone()));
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
        .border_1()
        .border_color(rgb(theme.border_subtle))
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

#[allow(clippy::too_many_arguments)]
fn editorial_panel(
    theme: &ThemePalette,
    model: &ConsentModel,
    lang: UiLang,
    split: bool,
    toggle_autostart: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    agree: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    later: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    done: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    retry: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    let controls = consent_controls(model);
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

    if let Some(why) = model.plan_failure {
        let mut fail = div().flex().flex_wrap().items_center().gap_2().child(
            div()
                .text_size(px(13.5))
                .text_color(rgb(theme.status_failed.fg))
                .child(text(lang, plan_failure_msg(why))),
        );
        if controls.show_retry {
            fail = fail.child(
                kit::button(
                    theme,
                    SharedString::from("consent-retry"),
                    text(lang, SetupMsg::RemoveRetry),
                    kit::Weight::Normal,
                    true,
                    retry,
                )
                .min_h(px(28.0))
                .min_w(px(24.0)),
            );
        }
        content = content.child(fail);
    }

    match &model.stage {
        Stage::Loading => {
            content = content.child(
                div()
                    .text_size(px(13.5))
                    .text_color(rgb(theme.text_secondary))
                    .child(text(lang, SetupMsg::ConsentLoading)),
            );
        }
        Stage::Applying => {
            content = content.child(
                div()
                    .text_size(px(13.5))
                    .text_color(rgb(theme.text_secondary))
                    .child(text(lang, SetupMsg::ConsentApplying)),
            );
        }
        Stage::Failed(error) => {
            content = content.child(
                div()
                    .text_size(px(13.5))
                    .text_color(rgb(theme.status_failed.fg))
                    .child(text(
                        lang,
                        SetupMsg::ConsentFailed {
                            error: error.clone(),
                        },
                    )),
            );
        }
        Stage::Ready | Stage::Result => {}
    }

    let mut scope = div().flex().flex_col().gap(px(8.0)).child(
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
            .map(|row| plan_row(theme, lang, row).into_any_element())
            .collect();
        scope = scope.child(kit::group(theme, rows));
    }
    content = content.child(scope);

    if !model.setup_notes.is_empty() || !controls.show_done {
        let mut notes = div().flex().flex_col().gap(px(4.0));
        for note in &model.setup_notes {
            notes = notes.child(
                div()
                    .text_size(px(12.0))
                    .text_color(rgb(theme.text_secondary))
                    .child(note.clone()),
            );
        }
        if !controls.show_done {
            for note in consent_notes(lang) {
                notes = notes.child(
                    div()
                        .text_size(px(12.0))
                        .text_color(rgb(theme.text_secondary))
                        .child(note),
                );
            }
        }
        content = content.child(notes);
    }

    if controls.show_autostart {
        content = content.child(kit::group(
            theme,
            vec![
                toggle_row(
                    theme,
                    SharedString::from("consent-autostart"),
                    text(lang, SetupMsg::ConsentAutostart),
                    None,
                    model.autostart,
                    controls.agree_enabled,
                    toggle_autostart,
                )
                .into_any_element(),
            ],
        ));
    }

    let actions = if controls.show_done {
        div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(10.0))
            .child(cta_button(
                theme,
                "consent-done",
                text(lang, SetupMsg::ConsentDone),
                true,
                done,
            ))
    } else {
        div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(10.0))
            .child(cta_button(
                theme,
                "consent-agree",
                text(lang, SetupMsg::ConsentAgree),
                controls.agree_enabled,
                agree,
            ))
            .child(secondary_button(
                theme,
                "consent-later",
                text(lang, SetupMsg::ConsentLater),
                controls.later_enabled,
                later,
            ))
    };
    content = content.child(actions);

    let panel = div()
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
        .py(px(if split { 28.0 } else { 20.0 }))
        .child(content);
    if split {
        panel.w(relative(0.52)).flex_none()
    } else {
        panel.w_full().flex_1()
    }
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
            .border_1()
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
            .border_1()
            .border_color(rgb(theme.status_done.dot))
            .text_size(px(9.0))
            .line_height(relative(1.0))
            .font_weight(FontWeight::MEDIUM)
            .text_color(rgb(theme.status_done.fg))
            .child("\u{2713}"),
    }
}

fn example_card(theme: &ThemePalette, lang: UiLang) -> Div {
    let example = example_evidence(lang);
    let tag = div().flex().items_start().child(
        div()
            .flex_none()
            .px(px(8.0))
            .py(px(2.0))
            .rounded(px(6.0))
            .bg(rgb(theme.bg_surface_hover))
            .border_1()
            .border_color(rgb(theme.border_subtle))
            .text_size(px(11.5))
            .font_weight(FontWeight::MEDIUM)
            .text_color(rgb(theme.text_secondary))
            .whitespace_nowrap()
            .child(example.tag),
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
        .border_t_1()
        .border_color(rgb(theme.border_subtle))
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
                        .child(example.recorded_label),
                ),
        )
        .child(kit::one_line(
            example.recorded_text,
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
        .border_t_1()
        .border_color(rgb(theme.border_subtle))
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
                        .child(example.agent_said_label),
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
                .child(example.agent_said_text),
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
        .border_1()
        .border_color(rgb(theme.border_subtle))
        .shadow(vec![theme.float_shadow()])
        .child(tag)
        .child(steps)
        .child(recorded)
        .child(agent_said)
}

fn example_panel(theme: &ThemePalette, lang: UiLang, dither_phase: f32) -> Div {
    div()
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
        .border_l_1()
        .border_color(rgb(theme.border_subtle))
        .bg(rgb(theme.bg_canvas))
        .child(dither_backdrop(
            DitherMode::SplitStrata,
            theme.mode(),
            dither_phase,
        ))
        .child(example_card(theme, lang))
}

/// The whole consent screen: a 52/48 setup + example split at wide widths,
/// collapsing to a scrollable editorial panel on narrow windows.
#[allow(clippy::too_many_arguments)]
pub fn consent_screen(
    theme: &ThemePalette,
    model: &ConsentModel,
    lang: UiLang,
    width: f32,
    dither_phase: f32,
    toggle_autostart: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    agree: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    later: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    done: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    retry: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    let split = consent_split(width);
    let mut root = div()
        .id(SharedString::from("consent"))
        .flex()
        .flex_row()
        .flex_1()
        .min_h_0()
        .min_w_0()
        .size_full()
        .bg(rgb(theme.bg_canvas))
        .text_color(rgb(theme.text_primary))
        .child(editorial_panel(
            theme,
            model,
            lang,
            split,
            toggle_autostart,
            agree,
            later,
            done,
            retry,
        ));
    if split {
        root = root.child(example_panel(theme, lang, dither_phase));
    }
    root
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
    use crate::ui::theme::ThemeMode;

    fn noop(_: &ClickEvent, _: &mut Window, _: &mut App) {}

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
        assert!(consent_split(CONSENT_SPLIT_BELOW));
        assert!(!consent_split(819.0));
    }

    #[test]
    fn consent_stages_preserve_retry_result_and_options() {
        // Loading: options stay visible, Agree waits for plan, Later stays enabled.
        let mut model = ConsentModel::default();
        model.open();
        assert_eq!(
            consent_controls(&model),
            ConsentControls {
                show_retry: false,
                show_done: false,
                show_autostart: true,
                show_agree: true,
                agree_enabled: false,
                show_later: true,
                later_enabled: true,
            }
        );

        // TimedOut plan failure exposes Retry while keeping autostart and Later options.
        model.route(RequestKind::Plan, Outcome::Expired, "late");
        assert_eq!(model.plan_failure, Some(PlanFailure::TimedOut));
        assert_eq!(
            consent_controls(&model),
            ConsentControls {
                show_retry: true,
                show_done: false,
                show_autostart: true,
                show_agree: true,
                agree_enabled: false,
                show_later: true,
                later_enabled: true,
            }
        );

        // Ready with plan rows enables Agree, autostart, and Later; hides Retry.
        assert!(model.retry_plan());
        model.on_plan(&[sample_target("claude-code", TargetState::Missing)]);
        assert_eq!(
            consent_controls(&model),
            ConsentControls {
                show_retry: false,
                show_done: false,
                show_autostart: true,
                show_agree: true,
                agree_enabled: true,
                show_later: true,
                later_enabled: true,
            }
        );

        // Applying disables both Agree and Later.
        model.begin_agree(&mut || Ok(()));
        assert_eq!(
            consent_controls(&model),
            ConsentControls {
                show_retry: false,
                show_done: false,
                show_autostart: true,
                show_agree: true,
                agree_enabled: false,
                show_later: true,
                later_enabled: false,
            }
        );

        // Failed approve allows retrying via Agree and keeps Later and autostart.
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
            consent_controls(&model),
            ConsentControls {
                show_retry: false,
                show_done: false,
                show_autostart: true,
                show_agree: true,
                agree_enabled: true,
                show_later: true,
                later_enabled: true,
            }
        );

        // Result stage shows Done and hides consent options (autostart/Agree/Later).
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
        assert_eq!(model.stage, Stage::Result);
        assert_eq!(
            consent_controls(&model),
            ConsentControls {
                show_retry: false,
                show_done: true,
                show_autostart: false,
                show_agree: false,
                agree_enabled: false,
                show_later: false,
                later_enabled: false,
            }
        );

        // Post-approve plan timeout stays in Result (Done visible) and also shows Retry.
        model.route(RequestKind::Plan, Outcome::Expired, "late");
        assert_eq!(model.stage, Stage::Result);
        assert_eq!(
            consent_controls(&model),
            ConsentControls {
                show_retry: true,
                show_done: true,
                show_autostart: false,
                show_agree: false,
                agree_enabled: false,
                show_later: false,
                later_enabled: false,
            }
        );
    }

    #[test]
    fn consent_editorial_panel_scrolls_at_small_widths() {
        let mut model = ConsentModel::default();
        model.open();
        model.on_plan(&[
            sample_target("claude-code", TargetState::Missing),
            sample_target("codex", TargetState::Ok),
        ]);
        for mode in [ThemeMode::Dark, ThemeMode::Light] {
            let theme = mode.palette();
            // Narrow (480 px): editorial panel fills width and scrolls vertically.
            let mut narrow = editorial_panel(
                theme,
                &model,
                UiLang::En,
                false,
                noop,
                noop,
                noop,
                noop,
                noop,
            );
            let style = narrow.style();
            assert_eq!(style.overflow.y, Some(Overflow::Scroll));
            assert_eq!(style.min_size.height, Some(px(0.0).into()));
            assert_eq!(style.size.width, Some(relative(1.0).into()));

            // Split (1120 px): editorial panel stays 52% and scrollable.
            let mut split = editorial_panel(
                theme,
                &model,
                UiLang::Id,
                true,
                noop,
                noop,
                noop,
                noop,
                noop,
            );
            let split_style = split.style();
            assert_eq!(split_style.overflow.y, Some(Overflow::Scroll));
            assert_eq!(split_style.min_size.height, Some(px(0.0).into()));
            assert_eq!(split_style.size.width, Some(relative(0.52).into()));

            // Outer consent_screen constrains height so the inner scroll container can scroll.
            let mut root = consent_screen(
                theme,
                &model,
                UiLang::En,
                480.0,
                0.5,
                noop,
                noop,
                noop,
                noop,
                noop,
            );
            let root_style = root.style();
            assert_eq!(root_style.flex_grow, Some(1.0));
            assert_eq!(root_style.min_size.height, Some(px(0.0).into()));
        }
    }

    #[test]
    fn consent_example_is_tagged_and_isolated_from_memory() {
        let en = example_evidence(UiLang::En);
        let id = example_evidence(UiLang::Id);

        assert_eq!(en.tag, "Example");
        assert_eq!(id.tag, "Contoh");
        assert_eq!(
            en.steps.each_ref().map(|s| s.kind),
            [
                ExampleStepKind::Edit,
                ExampleStepKind::Failed,
                ExampleStepKind::Fix,
                ExampleStepKind::Pass,
            ]
        );
        assert_eq!(en.steps[0].label, "Edit src/pad.js");
        assert_eq!(en.steps[1].label, "Test \u{00b7} exit 1");
        assert_eq!(en.steps[2].label, "Fix src/pad.js +1 \u{2212}1");
        assert_eq!(en.steps[3].label, "Test \u{00b7} pass");
        assert_eq!(en.recorded_label, "Recorded");
        assert_eq!(id.recorded_label, "Terekam");
        assert_eq!(en.agent_said_label, "Agent said");
        assert_eq!(id.agent_said_label, "Kata agen");

        // Isolated from ConsentModel / real memory: mutating a model with real repo paths never alters the example.
        let mut model = ConsentModel::default();
        model.open();
        model.on_plan(&[SetupTarget {
            harness: "claude-code".into(),
            kind: "hooks".into(),
            path: "/secret/real-repo/.claude/settings.json".into(),
            state: TargetState::Missing,
            detail: None,
        }]);
        model.setup_notes.push("real-memory-note-xyz".into());

        let en_again = example_evidence(UiLang::En);
        assert_eq!(en, en_again);
        let rendered_all = format!(
            "{} {:?} {} {} {} {}",
            en_again.tag,
            en_again.steps,
            en_again.recorded_label,
            en_again.recorded_text,
            en_again.agent_said_label,
            en_again.agent_said_text
        );
        assert!(!rendered_all.contains("real-repo"));
        assert!(!rendered_all.contains("real-memory-note-xyz"));
    }

    #[test]
    fn consent_failed_cross_is_two_diagonals() {
        let segments = failed_cross_segments(STEP_MARKER_SIZE);
        for ((ax, ay), (bx, by)) in segments {
            assert!((bx - ax).abs() > 0.0 && (by - ay).abs() > 0.0);
            assert!(((bx - ax).abs() - (by - ay).abs()).abs() < 1e-4);
        }
        let [first, second] = segments.map(|((ax, ay), (bx, by))| (bx - ax) * (by - ay));
        assert!(first * second < 0.0, "diagonals must have opposite slopes");
    }
}
