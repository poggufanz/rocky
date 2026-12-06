//! Detail of the selected step, and the status bar under the page.

use gpui::prelude::*;
use gpui::{Context, Div, FontWeight, SharedString, Stateful, div, px, rgb};

use super::sky_view::card_shell;
use super::{AtlasAction, OnAtlasAction};
use crate::atlas_model::detail::{StepDetail, StepOutcome};
use crate::card_detail_model::format_step_dur;
use crate::cards_model::TooltipLine;
use crate::clock::{local_hhmm, local_hhmmss};
use crate::i18n::{AtlasMsg, Msg, UiLang, atlas_text, tr, workspace_text};
use crate::ui::harness::{HarnessKind, harness_icon_with_theme};
use crate::ui::settings_kit::one_line;
use crate::ui::status::status_pill;
use crate::ui::theme::{HairlineExt, StatusColors, ThemePalette};
use crate::ui::tooltip::{TooltipPlacement, mono_font, rocky_tooltip};
use crate::view::{age_secs, short8};
use rocky_proto::pipe::{Outcome, Status};

const HARNESS_ICON: f32 = 14.0;
const SUB_SECOND_DECIMAL_MS: u64 = 10_000;

/// A duration with one decimal below ten seconds ("0.4s"), else "12s" or "1m 5s".
fn dur_text(ms: u64) -> String {
    if ms < SUB_SECOND_DECIMAL_MS {
        format!("{:.1}s", ms as f64 / 1000.0)
    } else {
        format_step_dur(ms)
    }
}

fn chip(text: String, bg: u32, fg: u32) -> Div {
    div()
        .flex_shrink_0()
        .whitespace_nowrap()
        .py(px(2.0))
        .px(px(8.0))
        .rounded(px(99.0))
        .text_size(px(11.5))
        .font_weight(FontWeight::MEDIUM)
        .bg(rgb(bg))
        .text_color(rgb(fg))
        .child(text)
}

/// Chip copy for a step outcome. A step with no recorded duration says only
/// whether it failed or finished, never a duration phrase with the time missing.
fn outcome_text(lang: UiLang, outcome: &StepOutcome, now_ms: u64) -> String {
    let since = |since_ms: &u64| dur_text(now_ms.saturating_sub(*since_ms));
    match outcome {
        StepOutcome::Failed { dur_ms: Some(ms) } => {
            atlas_text(lang, &AtlasMsg::FailedAfter { dur: dur_text(*ms) })
        }
        StepOutcome::Failed { dur_ms: None } => tr(lang, &Msg::Outcome(Outcome::Failed)),
        StepOutcome::Running { since_ms } => atlas_text(
            lang,
            &AtlasMsg::RunningFor {
                dur: since(since_ms),
            },
        ),
        StepOutcome::Waiting { since_ms } => atlas_text(
            lang,
            &AtlasMsg::NeedsYouFor {
                dur: since(since_ms),
            },
        ),
        StepOutcome::Done { dur_ms: Some(ms) } => {
            atlas_text(lang, &AtlasMsg::Took { dur: dur_text(*ms) })
        }
        StepOutcome::Done { dur_ms: None } => tr(lang, &Msg::Outcome(Outcome::Ok)),
    }
}

fn outcome_chip(theme: &ThemePalette, lang: UiLang, outcome: &StepOutcome, now_ms: u64) -> Div {
    let StatusColors { bg, fg, .. } = match outcome {
        StepOutcome::Failed { .. } => theme.status_failed,
        StepOutcome::Running { .. } => theme.status_running,
        StepOutcome::Waiting { .. } => theme.status_attention,
        StepOutcome::Done { .. } => theme.status_done,
    };
    chip(outcome_text(lang, outcome, now_ms), bg, fg)
}

fn field_label(theme: &ThemePalette, text: String) -> Div {
    div()
        .text_size(px(10.5))
        .font_weight(FontWeight::MEDIUM)
        .text_color(rgb(theme.text_secondary))
        .child(text)
}

fn small_button(
    theme: &'static ThemePalette,
    id: &'static str,
    label: String,
    enabled: bool,
) -> Stateful<Div> {
    let mut btn = div()
        .id(SharedString::from(id))
        .min_w(px(24.0))
        .min_h(px(24.0))
        .flex()
        .items_center()
        .justify_center()
        .flex_shrink_0()
        .whitespace_nowrap()
        .py(px(3.0))
        .px(px(9.0))
        .rounded(px(6.0))
        .border_hairline()
        .border_color(theme.border_control_rest)
        .bg(rgb(theme.bg_surface))
        .text_size(px(12.0))
        .focus(|s| theme.focus_style(s))
        .child(label);
    if enabled {
        btn = btn
            .tab_index(0)
            .text_color(rgb(theme.text_primary))
            .cursor_pointer()
            .hover(|s| {
                s.bg(rgb(theme.bg_surface_hover))
                    .border_color(theme.border_control_hover)
            });
    } else {
        btn = btn
            .text_color(rgb(theme.text_muted))
            .opacity(0.5)
            .cursor_default();
    }
    btn
}

#[allow(clippy::too_many_arguments)]
fn step_column<T: 'static>(
    theme: &'static ThemePalette,
    lang: UiLang,
    d: &StepDetail,
    now_ms: u64,
    copied: bool,
    cx: &mut Context<T>,
    on: OnAtlasAction<T>,
) -> Div {
    let can_prev = d.n > 1;
    let can_next = d.n < d.of;
    let button = |id: &'static str,
                  label: String,
                  enabled: bool,
                  tip: Option<&'static str>,
                  action: AtlasAction,
                  cx: &mut Context<T>| {
        let mut btn = small_button(theme, id, label, enabled);
        if enabled {
            btn = btn.on_click(cx.listener(move |this, _, window, cx| {
                on(this, action.clone(), window, cx);
            }));
        }
        if let Some(tip) = tip {
            rocky_tooltip(
                format!("{id}:tooltip"),
                TooltipPlacement::Top,
                theme,
                vec![TooltipLine::text(tip)],
                btn,
            )
        } else {
            btn.into_any_element()
        }
    };
    let copy_label = if copied {
        workspace_text(lang, "Copied", "Tersalin").to_string()
    } else {
        atlas_text(lang, &AtlasMsg::Copy)
    };
    let controls = div()
        .flex()
        .flex_wrap()
        .items_center()
        .min_w_0()
        .max_w_full()
        .gap(px(6.0))
        .child(button(
            "atlas-step-prev",
            "\u{2039}".into(),
            can_prev,
            Some(workspace_text(lang, "Previous step", "Langkah sebelumnya")),
            AtlasAction::StepBy(false),
            cx,
        ))
        .child(button(
            "atlas-step-next",
            "\u{203a}".into(),
            can_next,
            Some(workspace_text(lang, "Next step", "Langkah berikutnya")),
            AtlasAction::StepBy(true),
            cx,
        ))
        .child(button(
            "atlas-step-copy",
            copy_label,
            true,
            None,
            AtlasAction::CopyStep,
            cx,
        ));
    div()
        .flex()
        .flex_col()
        .gap(px(6.0))
        .min_w_0()
        .overflow_hidden()
        .child(field_label(
            theme,
            atlas_text(lang, &AtlasMsg::SelectedStep { n: d.n, of: d.of }),
        ))
        .child(one_line(
            d.text.clone(),
            div()
                .font_family(mono_font())
                .text_size(px(13.0))
                .font_weight(FontWeight::MEDIUM)
                .text_color(rgb(theme.text_primary)),
        ))
        .child(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap(px(8.0))
                .child(outcome_chip(theme, lang, &d.outcome, now_ms))
                .child(controls),
        )
}

fn session_row(theme: &ThemePalette, d: &StepDetail) -> Div {
    let kind = HarnessKind::from_id(d.harness.as_deref());
    let tail = match &d.branch {
        Some(branch) => format!("@ {branch} {}", short8(&d.session_id)),
        None => format!("@ {}", short8(&d.session_id)),
    };
    div()
        .flex()
        .items_center()
        .gap(px(6.0))
        .min_w_0()
        .overflow_hidden()
        .child(harness_icon_with_theme(theme, &kind, px(HARNESS_ICON)))
        .child(
            div()
                .flex_none()
                .whitespace_nowrap()
                .text_size(px(12.5))
                .text_color(rgb(theme.text_primary))
                .child(kind.display_name()),
        )
        .child(
            div().flex_1().min_w_0().child(one_line(
                tail,
                div()
                    .font_family(mono_font())
                    .text_size(px(11.5))
                    .text_color(rgb(theme.text_secondary)),
            )),
        )
}

fn mono_value(theme: &ThemePalette, text: String) -> Div {
    one_line(
        text,
        div()
            .font_family(mono_font())
            .text_size(px(12.5))
            .text_color(rgb(theme.text_primary)),
    )
}

fn when_column(theme: &ThemePalette, lang: UiLang, d: &StepDetail) -> Div {
    div()
        .flex()
        .flex_col()
        .gap(px(4.0))
        .min_w_0()
        .overflow_hidden()
        .child(field_label(theme, atlas_text(lang, &AtlasMsg::RanAt)))
        .child(mono_value(theme, local_hhmmss(d.step.ms)))
        .child(field_label(theme, atlas_text(lang, &AtlasMsg::Session)))
        .child(session_row(theme, d))
}

fn turn_column(theme: &ThemePalette, lang: UiLang, d: &StepDetail, now_ms: u64) -> Div {
    let mut row = div()
        .flex()
        .flex_wrap()
        .items_center()
        .gap(px(8.0))
        .child(mono_value(theme, local_hhmm(d.turn_start_ms)).w_auto())
        .child(status_pill(theme, lang, d.status));
    if matches!(d.status, Status::Working | Status::NeedsYou) {
        let secs = age_secs(now_ms, d.turn_start_ms);
        row = row.child(
            div()
                .whitespace_nowrap()
                .font_family(mono_font())
                .text_size(px(11.5))
                .text_color(rgb(theme.timer_color(d.status)))
                .child(tr(lang, &Msg::Age { secs })),
        );
    }
    div()
        .flex()
        .flex_col()
        .gap(px(4.0))
        .min_w_0()
        .overflow_hidden()
        .child(field_label(theme, atlas_text(lang, &AtlasMsg::Turn)))
        .child(row)
}

/// The selected step: what it was, how it ended, and where it ran. Three
/// columns, or one when `narrow`. `None` shows a hint to click a star.
#[allow(clippy::too_many_arguments)]
pub fn detail_card<T: 'static>(
    theme: &'static ThemePalette,
    lang: UiLang,
    detail: Option<&StepDetail>,
    now_ms: u64,
    narrow: bool,
    copied: bool,
    cx: &mut Context<T>,
    on: OnAtlasAction<T>,
) -> Div {
    let Some(d) = detail else {
        return card_shell(theme).child(
            div()
                .text_size(px(12.5))
                .text_color(rgb(theme.text_secondary))
                .child(atlas_text(lang, &AtlasMsg::ClickStar)),
        );
    };
    let mut columns = div().flex().w_full().min_w_0().gap(px(16.0));
    columns = if narrow {
        columns.flex_col()
    } else {
        columns.items_start()
    };
    let fields = [
        step_column(theme, lang, d, now_ms, copied, cx, on),
        when_column(theme, lang, d),
        turn_column(theme, lang, d, now_ms),
    ];
    card_shell(theme).child(
        columns.children(
            fields
                .into_iter()
                .map(|field| field.when(!narrow, |field| field.flex_1())),
        ),
    )
}

fn hint(theme: &ThemePalette, keys: &'static str, label: String) -> Div {
    div()
        .flex()
        .items_center()
        .gap(px(5.0))
        .whitespace_nowrap()
        .child(
            div()
                .font_family(mono_font())
                .text_size(px(11.0))
                .text_color(rgb(theme.text_primary))
                .child(keys),
        )
        .child(label)
}

/// The bottom bar: newest event time of the project and the key hints.
pub fn status_bar(theme: &ThemePalette, lang: UiLang, last_event_ms: Option<u64>) -> Div {
    let mut bar = div()
        .flex()
        .items_center()
        .gap(px(16.0))
        .px(px(12.0))
        .py(px(6.0))
        .text_size(px(11.5))
        .text_color(rgb(theme.text_secondary));
    if let Some(ms) = last_event_ms {
        bar = bar.child(div().flex_grow().truncate().child(atlas_text(
            lang,
            &AtlasMsg::LastEvent {
                at: local_hhmmss(ms),
            },
        )));
    } else {
        bar = bar.child(div().flex_grow());
    }
    bar.child(hint(theme, "j k", atlas_text(lang, &AtlasMsg::KeyStep)))
        .child(hint(theme, "1 2", atlas_text(lang, &AtlasMsg::KeyLayout)))
        .child(hint(theme, "/", atlas_text(lang, &AtlasMsg::KeyFind)))
}

#[cfg(test)]
mod tests {
    use super::{dur_text, outcome_text};
    use crate::atlas_model::detail::StepOutcome;
    use crate::i18n::UiLang;

    #[test]
    fn dur_text_keeps_a_decimal_under_ten_seconds() {
        assert_eq!(dur_text(400), "0.4s");
        assert_eq!(dur_text(9_000), "9.0s");
        assert_eq!(dur_text(12_000), "12s");
        assert_eq!(dur_text(65_000), "1m 5s");
    }

    #[test]
    fn a_waiting_step_reads_needs_you_not_running() {
        let waiting = StepOutcome::Waiting { since_ms: 1_000 };
        assert_eq!(outcome_text(UiLang::En, &waiting, 13_000), "needs you 12s");
        assert_eq!(outcome_text(UiLang::Id, &waiting, 13_000), "perlu Anda 12s");
    }

    #[test]
    fn a_step_without_a_duration_has_no_dangling_phrase() {
        let failed = StepOutcome::Failed { dur_ms: None };
        let done = StepOutcome::Done { dur_ms: None };
        assert_eq!(outcome_text(UiLang::En, &failed, 0), "failed");
        assert_eq!(outcome_text(UiLang::Id, &failed, 0), "gagal");
        assert_eq!(outcome_text(UiLang::En, &done, 0), "ok");
        let timed = StepOutcome::Failed {
            dur_ms: Some(2_000),
        };
        assert_eq!(outcome_text(UiLang::En, &timed, 0), "failed after 2.0s");
    }
}
