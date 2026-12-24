//! Two-lane Inbox Cockpit Dock ("Needs attention" / "Perlu perhatianmu") and
//! Right Inspector detail views for Lane 1 risky changes and Lane 2 rule triage.

use gpui::prelude::*;
use gpui::{
    AnyElement, Context, Div, FontWeight, SharedString, Stateful, Window, div, px, rgb, svg,
};
use rocky_proto::inbox::{
    InboxAction, InboxLane, RiskyChangeItem, RiskySeverity, RuleTriageItem, RuleTriageKind,
};

use crate::cards_model::TooltipLine;
use crate::clock::{local_hhmm, local_hhmmss, relative_time};
use crate::i18n::{
    CardMsg, InboxMsg, UiLang, card_text, inbox_anchor_status_label, inbox_reason_label,
    inbox_text, inbox_tier_label,
};
use crate::inbox_model::{
    InboxDockLayout, InboxError, InboxModel, InboxSelectedItem, InboxUiAction, SNOOZE_4H_MS,
    SNOOZE_24H_MS, inbox_dock_layout,
};
use crate::ui::cards_view::{CardAction, OnCardAction};
use crate::ui::modal::modal_title;
use crate::ui::motion;
use crate::ui::settings_kit as kit;
use crate::ui::sidebar::{control, count_badge};
use crate::ui::status::dot_el;
use crate::ui::theme::{HairlineExt, ThemePalette};
use crate::ui::tooltip::{
    TOOLTIP_URL_MAX_W_PX, TooltipPlacement, TooltipSpec, TooltipTone, live_tooltip,
    live_tooltip_spec, mono_font, with_rocky_tooltip,
};
use crate::ui::url_label::{
    TOOLTIP_URL_WRAP_COLS, compact_path_title, shorten_inline_targets_text, wrap_url_for_tooltip,
};
use crate::view::Conn;

pub type OnInboxAction<T> = fn(&mut T, InboxUiAction, &mut Window, &mut Context<T>);

/// Formatted one-line summary for the collapsed Cockpit Dock header.
pub fn collapsed_summary_line(lang: UiLang, risky: u32, triage: u32) -> String {
    inbox_text(lang, &InboxMsg::SummaryOneLine { risky, triage })
}

/// Renders the two-lane Cockpit Dock at the top of the Activity canvas.
///
/// Caller gates rendering on `model.dock_visible()`; auto-hides completely when 0 items
/// unless Inbox focus mode or `include_snoozed` is active.
#[allow(clippy::too_many_arguments)]
pub(crate) fn inbox_dock<T: 'static>(
    theme: &'static ThemePalette,
    lang: UiLang,
    model: &InboxModel,
    conn: Conn,
    canvas_width: f32,
    now_ms: u64,
    cx: &mut Context<T>,
    on: OnInboxAction<T>,
) -> Stateful<Div> {
    let unverified_disconnected = conn.is_inactive() && model.snapshot_revision().is_none();
    let (risky_count, triage_count) = model.dock_counts();
    let total_count = if unverified_disconnected {
        0
    } else {
        risky_count.saturating_add(triage_count)
    };
    let summary_line = if unverified_disconnected {
        crate::i18n::workspace_text(
            lang,
            "Local service isn't connected",
            "Layanan lokal belum terhubung",
        )
        .to_string()
    } else {
        collapsed_summary_line(lang, risky_count, triage_count)
    };
    let layout = inbox_dock_layout(canvas_width);
    let collapsed = !model.focus_mode() && model.collapsed();

    let mut dock = div()
        .id("inbox-cockpit-dock")
        .flex()
        .flex_col()
        .w_full()
        .rounded(px(9.0))
        .bg(rgb(theme.bg_surface))
        .border_hairline()
        .border_color(theme.border_subtle)
        .overflow_hidden();

    dock = dock.child(dock_header(
        theme,
        lang,
        model,
        total_count,
        summary_line,
        collapsed,
        cx,
        on,
    ));

    if !unverified_disconnected && let Some(err) = model.error() {
        dock = dock.child(error_strip(
            theme,
            lang,
            err,
            model.can_retry(),
            "inbox-dock-error",
            cx,
            on,
        ));
    }

    if collapsed {
        return dock;
    }

    let body = if unverified_disconnected {
        disconnected_state(theme, lang, cx, on).into_any_element()
    } else if model.lanes_empty() && !model.is_loading() {
        focus_empty_state(theme, lang, model, cx, on).into_any_element()
    } else {
        let lane_risky = risky_lane_column(theme, lang, model, now_ms, cx, on);
        let lane_triage = triage_lane_column(theme, lang, model, now_ms, cx, on);
        let mut grid = div().flex().w_full().min_w_0().gap(px(10.0)).p(px(10.0));
        grid = match layout {
            InboxDockLayout::TwoColumn => grid
                .flex_row()
                .items_start()
                .child(lane_risky.flex_1().min_w_0())
                .child(lane_triage.flex_1().min_w_0()),
            InboxDockLayout::Stacked => grid
                .flex_col()
                .child(lane_risky.w_full().min_w_0())
                .child(lane_triage.w_full().min_w_0()),
        };
        grid.into_any_element()
    };

    dock.child(motion::evidence_fade(
        div()
            .border_t_hairline()
            .border_color(theme.border_subtle)
            .child(body),
        SharedString::from(format!(
            "inbox-dock-body:{}:{}:{}",
            model.focus_mode(),
            model.include_snoozed(),
            matches!(layout, InboxDockLayout::TwoColumn),
        )),
    ))
}

#[allow(clippy::too_many_arguments)]
fn dock_header<T: 'static>(
    theme: &'static ThemePalette,
    lang: UiLang,
    model: &InboxModel,
    total_count: u32,
    summary_line: String,
    collapsed: bool,
    cx: &mut Context<T>,
    on: OnInboxAction<T>,
) -> Div {
    let dot_color = if total_count > 0 {
        theme.status_attention.dot
    } else {
        theme.text_muted
    };

    let mut left = div()
        .flex()
        .flex_wrap()
        .items_center()
        .gap(px(8.0))
        .flex_1()
        .min_w_0()
        .child(dot_el(dot_color))
        .child(
            div()
                .text_size(px(13.0))
                .font_weight(FontWeight::MEDIUM)
                .text_color(rgb(theme.text_primary))
                .child(inbox_text(lang, &InboxMsg::NeedsAttention)),
        )
        .child(
            div()
                .text_size(px(12.0))
                .text_color(rgb(theme.text_secondary))
                .child(summary_line),
        );

    if model.is_loading() {
        left = left.child(
            div()
                .text_size(px(11.5))
                .text_color(rgb(theme.text_muted))
                .child(inbox_text(lang, &InboxMsg::Loading)),
        );
    }

    let mut right = div().flex().flex_wrap().items_center().gap(px(6.0));

    if model.focus_mode() {
        let snoozed_count = model.total_snoozed_count();
        let snoozed_label = if model.include_snoozed() {
            inbox_text(lang, &InboxMsg::HideSnoozed)
        } else if snoozed_count > 0 {
            format!(
                "{} ({snoozed_count})",
                inbox_text(lang, &InboxMsg::ShowSnoozed)
            )
        } else {
            inbox_text(lang, &InboxMsg::ShowSnoozed)
        };
        right = right
            .child(
                control(theme, "inbox-toggle-snoozed", model.include_snoozed())
                    .child(snoozed_label)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        on(this, InboxUiAction::ToggleIncludeSnoozed, window, cx);
                    })),
            )
            .child(
                kit::button(
                    theme,
                    SharedString::from("inbox-refresh"),
                    inbox_text(lang, &InboxMsg::Refresh),
                    kit::Weight::Quiet,
                    !model.is_loading(),
                    cx.listener(move |this, _, window, cx| {
                        on(this, InboxUiAction::Refresh, window, cx);
                    }),
                )
                .min_h(px(24.0)),
            )
            .child(
                kit::button(
                    theme,
                    SharedString::from("inbox-exit-focus"),
                    inbox_text(lang, &InboxMsg::BackToActivity),
                    kit::Weight::Quiet,
                    true,
                    cx.listener(move |this, _, window, cx| {
                        on(this, InboxUiAction::ExitFocusMode, window, cx);
                    }),
                )
                .min_h(px(24.0)),
            );
    } else {
        let toggle_label = if collapsed {
            format!("{} \u{25b8}", inbox_text(lang, &InboxMsg::Expand))
        } else {
            format!("{} \u{25be}", inbox_text(lang, &InboxMsg::Collapse))
        };
        right = right.child(
            control(theme, "inbox-collapse-toggle", false)
                .child(toggle_label)
                .on_click(cx.listener(move |this, _, window, cx| {
                    on(this, InboxUiAction::ToggleCollapsed, window, cx);
                })),
        );
    }

    div()
        .flex()
        .flex_wrap()
        .items_center()
        .justify_between()
        .gap(px(8.0))
        .px(px(12.0))
        .py(px(8.0))
        .child(left)
        .child(right)
}

fn disconnected_state<T: 'static>(
    theme: &'static ThemePalette,
    lang: UiLang,
    cx: &mut Context<T>,
    on: OnInboxAction<T>,
) -> Stateful<Div> {
    div()
        .id("inbox-disconnected")
        .flex()
        .flex_col()
        .items_start()
        .gap(px(8.0))
        .p(px(14.0))
        .child(
            div()
                .text_size(px(13.5))
                .font_weight(FontWeight::MEDIUM)
                .text_color(rgb(theme.text_primary))
                .child(crate::i18n::workspace_text(
                    lang,
                    "Rocky can't check the inbox yet.",
                    "Rocky belum bisa memeriksa kotak masuk.",
                )),
        )
        .child(kit::note_line(
            theme,
            crate::i18n::workspace_text(
                lang,
                "The local service isn't connected. Reconnect to check for risky changes or rule proposals.",
                "Layanan lokal belum terhubung. Hubungkan ulang untuk memeriksa perubahan berisiko atau usulan aturan.",
            )
            .to_string(),
        ))
        .child(
            div().pt(px(2.0)).child(kit::button(
                theme,
                SharedString::from("inbox-disconnected-reconnect"),
                crate::i18n::workspace_text(lang, "Reconnect", "Hubungkan ulang").to_string(),
                kit::Weight::Primary,
                true,
                cx.listener(move |this, _, window, cx| {
                    on(this, InboxUiAction::Reconnect, window, cx);
                }),
            )),
        )
}

fn focus_empty_state<T: 'static>(
    theme: &'static ThemePalette,
    lang: UiLang,
    model: &InboxModel,
    cx: &mut Context<T>,
    on: OnInboxAction<T>,
) -> Stateful<Div> {
    let snoozed = model.total_snoozed_count();
    let mut box_el = div()
        .id("inbox-focus-empty")
        .flex()
        .flex_col()
        .items_start()
        .gap(px(6.0))
        .p(px(14.0))
        .child(
            div()
                .text_size(px(13.5))
                .font_weight(FontWeight::MEDIUM)
                .text_color(rgb(theme.text_primary))
                .child(inbox_text(lang, &InboxMsg::FocusEmptyTitle)),
        )
        .child(kit::note_line(
            theme,
            inbox_text(lang, &InboxMsg::FocusEmptyBody),
        ));

    if snoozed > 0 && !model.include_snoozed() {
        box_el = box_el
            .child(kit::note_line(
                theme,
                inbox_text(lang, &InboxMsg::FocusEmptySnoozedHint { n: snoozed }),
            ))
            .child(
                div().pt(px(2.0)).child(
                    kit::button(
                        theme,
                        SharedString::from("inbox-empty-show-snoozed"),
                        format!("{} ({snoozed})", inbox_text(lang, &InboxMsg::ShowSnoozed)),
                        kit::Weight::Normal,
                        true,
                        cx.listener(move |this, _, window, cx| {
                            on(this, InboxUiAction::ToggleIncludeSnoozed, window, cx);
                        }),
                    )
                    .min_h(px(26.0)),
                ),
            );
    }

    box_el
}

fn risky_lane_column<T: 'static>(
    theme: &'static ThemePalette,
    lang: UiLang,
    model: &InboxModel,
    now_ms: u64,
    cx: &mut Context<T>,
    on: OnInboxAction<T>,
) -> Stateful<Div> {
    let lane = model.risky_lane();
    let mut col = div()
        .id("inbox-lane-risky")
        .flex()
        .flex_col()
        .gap(px(6.0))
        .p(px(10.0))
        .rounded(px(8.0))
        .bg(rgb(theme.bg_canvas))
        .border_hairline()
        .border_color(theme.border_subtle);

    col = col.child(lane_header(
        theme,
        lang,
        inbox_text(lang, &InboxMsg::RiskyLaneTitle),
        lane.items.len(),
        lane.overflow_count,
        lane.snoozed_count,
        theme.status_failed.dot,
        None,
    ));

    if lane.items.is_empty() {
        col = col.child(lane_empty_line(
            theme,
            inbox_text(lang, &InboxMsg::LaneRiskyEmpty),
        ));
    } else {
        for item in &lane.items {
            col = col.child(risky_item_card(theme, lang, model, item, now_ms, cx, on));
        }
    }

    col
}

fn triage_lane_column<T: 'static>(
    theme: &'static ThemePalette,
    lang: UiLang,
    model: &InboxModel,
    now_ms: u64,
    cx: &mut Context<T>,
    on: OnInboxAction<T>,
) -> Stateful<Div> {
    let lane = model.triage_lane();
    let mut col = div()
        .id("inbox-lane-triage")
        .flex()
        .flex_col()
        .gap(px(6.0))
        .p(px(10.0))
        .rounded(px(8.0))
        .bg(rgb(theme.bg_canvas))
        .border_hairline()
        .border_color(theme.border_subtle);

    let batch_toggle = (lane.batchable && !lane.items.is_empty()).then(|| {
        let all_selected = !lane.items.is_empty()
            && lane
                .items
                .iter()
                .all(|item| model.is_batch_selected(&item.id));
        let (id, label, action) = if all_selected {
            (
                "inbox-triage-clear-all",
                inbox_text(lang, &InboxMsg::BatchClear),
                InboxUiAction::ClearBatchSelection,
            )
        } else {
            (
                "inbox-triage-select-all",
                inbox_text(lang, &InboxMsg::BatchSelectAll),
                InboxUiAction::SelectAllTriage,
            )
        };
        control(theme, id, false)
            .child(label)
            .on_click(cx.listener(move |this, _, window, cx| {
                on(this, action.clone(), window, cx);
            }))
            .into_any_element()
    });

    col = col.child(lane_header(
        theme,
        lang,
        inbox_text(lang, &InboxMsg::TriageLaneTitle),
        lane.items.len(),
        lane.overflow_count,
        lane.snoozed_count,
        theme.status_attention.dot,
        batch_toggle,
    ));

    if lane.batchable && !model.batch_selected().is_empty() {
        col = col.child(triage_batch_bar(theme, lang, model, cx, on));
    }

    if lane.items.is_empty() {
        col = col.child(lane_empty_line(
            theme,
            inbox_text(lang, &InboxMsg::LaneTriageEmpty),
        ));
    } else {
        for item in &lane.items {
            col = col.child(triage_item_card(theme, lang, model, item, now_ms, cx, on));
        }
    }

    col
}

#[allow(clippy::too_many_arguments)]
fn lane_header(
    theme: &ThemePalette,
    lang: UiLang,
    title: String,
    shown_count: usize,
    overflow_count: u32,
    snoozed_count: u32,
    dot_color: u32,
    trailing: Option<AnyElement>,
) -> Div {
    let mut left = div()
        .flex()
        .flex_wrap()
        .items_center()
        .gap(px(6.0))
        .flex_1()
        .min_w_0()
        .child(dot_el(dot_color))
        .child(
            div()
                .text_size(px(12.0))
                .font_weight(FontWeight::MEDIUM)
                .text_color(rgb(theme.text_primary))
                .child(title),
        )
        .child(count_badge(theme, theme.text_secondary, shown_count));

    if overflow_count > 0 {
        left = left.child(muted_pill(
            theme,
            inbox_text(lang, &InboxMsg::OverflowCount { n: overflow_count }),
        ));
    }
    if snoozed_count > 0 {
        left = left.child(muted_pill(
            theme,
            inbox_text(lang, &InboxMsg::SnoozedCount { n: snoozed_count }),
        ));
    }

    let mut row = div()
        .flex()
        .flex_wrap()
        .items_center()
        .justify_between()
        .gap(px(6.0))
        .pb(px(2.0))
        .child(left);
    if let Some(trailing) = trailing {
        row = row.child(trailing);
    }
    row
}

fn lane_empty_line(theme: &ThemePalette, text: String) -> Div {
    div()
        .py(px(8.0))
        .px(px(6.0))
        .text_size(px(12.0))
        .text_color(rgb(theme.text_secondary))
        .child(text)
}

fn triage_batch_bar<T: 'static>(
    theme: &'static ThemePalette,
    lang: UiLang,
    model: &InboxModel,
    cx: &mut Context<T>,
    on: OnInboxAction<T>,
) -> Stateful<Div> {
    let selected_n = model.batch_selected().len();
    let busy = model.is_batch_busy();
    let accept_n = model.batch_eligible_ids(InboxAction::Accept).len();
    let retire_n = model.batch_eligible_ids(InboxAction::Retire).len();
    let not_useful_n = model.batch_eligible_ids(InboxAction::NotUseful).len();

    let mut actions = div().flex().flex_wrap().items_center().gap(px(6.0));
    if accept_n > 0 {
        actions = actions.child(
            kit::button(
                theme,
                SharedString::from("inbox-batch-accept"),
                if busy {
                    inbox_text(lang, &InboxMsg::Working)
                } else {
                    inbox_text(lang, &InboxMsg::BatchAccept { n: accept_n })
                },
                kit::Weight::Normal,
                !busy,
                cx.listener(move |this, _, window, cx| {
                    on(
                        this,
                        InboxUiAction::BatchAct {
                            action: InboxAction::Accept,
                        },
                        window,
                        cx,
                    );
                }),
            )
            .min_h(px(24.0)),
        );
    }
    if retire_n > 0 && model.retire_batch_asked() {
        actions = actions
            .child(kit::note_line(
                theme,
                inbox_text(lang, &InboxMsg::RetireBatchAsk { n: retire_n }),
            ))
            .child(
                kit::button(
                    theme,
                    SharedString::from("inbox-batch-retire-yes"),
                    inbox_text(lang, &InboxMsg::RetireConfirm),
                    kit::Weight::Danger,
                    !busy,
                    cx.listener(move |this, _, window, cx| {
                        on(this, InboxUiAction::RetireConfirmBatch, window, cx);
                    }),
                )
                .min_h(px(24.0)),
            )
            .child(
                kit::button(
                    theme,
                    SharedString::from("inbox-batch-retire-no"),
                    inbox_text(lang, &InboxMsg::Cancel),
                    kit::Weight::Quiet,
                    true,
                    cx.listener(move |this, _, window, cx| {
                        on(this, InboxUiAction::RetireCancel, window, cx);
                    }),
                )
                .min_h(px(24.0)),
            );
    } else if retire_n > 0 {
        actions = actions.child(
            kit::button(
                theme,
                SharedString::from("inbox-batch-retire"),
                if busy {
                    inbox_text(lang, &InboxMsg::Working)
                } else {
                    inbox_text(lang, &InboxMsg::BatchRetire { n: retire_n })
                },
                kit::Weight::QuietDanger,
                !busy,
                cx.listener(move |this, _, window, cx| {
                    on(this, InboxUiAction::RetireAskBatch, window, cx);
                }),
            )
            .min_h(px(24.0)),
        );
    }
    if not_useful_n > 0 {
        actions = actions.child(
            kit::button(
                theme,
                SharedString::from("inbox-batch-not-useful"),
                if busy {
                    inbox_text(lang, &InboxMsg::Working)
                } else {
                    inbox_text(lang, &InboxMsg::BatchNotUseful { n: not_useful_n })
                },
                kit::Weight::Quiet,
                !busy,
                cx.listener(move |this, _, window, cx| {
                    on(
                        this,
                        InboxUiAction::BatchAct {
                            action: InboxAction::NotUseful,
                        },
                        window,
                        cx,
                    );
                }),
            )
            .min_h(px(24.0)),
        );
    }

    div()
        .id("inbox-triage-batch-bar")
        .flex()
        .flex_wrap()
        .items_center()
        .justify_between()
        .gap(px(8.0))
        .px(px(8.0))
        .py(px(6.0))
        .rounded(px(6.0))
        .bg(rgb(theme.bg_surface))
        .border_hairline()
        .border_color(theme.border_subtle)
        .child(
            div()
                .text_size(px(11.5))
                .font_weight(FontWeight::MEDIUM)
                .text_color(rgb(theme.text_primary))
                .child(inbox_text(lang, &InboxMsg::BatchSelected { n: selected_n })),
        )
        .child(actions)
}

fn risky_item_card<T: 'static>(
    theme: &'static ThemePalette,
    lang: UiLang,
    model: &InboxModel,
    item: &RiskyChangeItem,
    now_ms: u64,
    cx: &mut Context<T>,
    on: OnInboxAction<T>,
) -> Div {
    let selected = matches!(
        model.selected(),
        Some(InboxSelectedItem::RiskyChange { item_id, .. }) if item_id == &item.id
    );
    let busy = model.is_item_busy(&item.id);
    let item_id = item.id.clone();
    let card_id = item.card_id.clone();

    let mut top = div()
        .flex()
        .flex_wrap()
        .items_center()
        .gap(px(6.0))
        .child(severity_pill(theme, lang, item.severity))
        .child(muted_pill(
            theme,
            inbox_reason_label(lang, &item.reason_code),
        ));

    if let Some(until) = item.snoozed_until_ms {
        top = top.child(snoozed_pill(theme, lang, until));
    }

    top = top.child(
        div()
            .ml_auto()
            .text_size(px(11.0))
            .text_color(rgb(theme.text_secondary))
            .child(relative_time(lang, now_ms, item.created_ms)),
    );

    let mut meta = div()
        .flex()
        .flex_wrap()
        .items_center()
        .gap(px(6.0))
        .text_size(px(11.5))
        .text_color(rgb(theme.text_secondary))
        .child(
            compact_path_title(&item.repo_name)
                .map_or_else(|| item.repo_name.clone(), |t| t.short_title),
        );

    if let Some(path) = item.affected_paths.first() {
        let target = compact_path_title(path).filter(|t| t.tooltip_url != t.short_title);
        let display = target
            .as_ref()
            .map_or_else(|| path.clone(), |t| t.short_title.clone());
        let chip = div()
            .font_family(mono_font())
            .text_size(px(11.0))
            .text_color(rgb(theme.text_secondary))
            .child(display);
        let chip_el = match target {
            Some(t) => with_rocky_tooltip(
                format!("inbox-risky:{}:path:tooltip", item.id),
                TooltipPlacement::Top,
                theme,
                TooltipSpec::text(t.short_title.clone())
                    .with_mono(wrap_url_for_tooltip(&t.tooltip_url, TOOLTIP_URL_WRAP_COLS))
                    .with_copy_target(t.tooltip_url.clone(), lang)
                    .with_max_width(TOOLTIP_URL_MAX_W_PX),
                chip,
            ),
            None => chip.into_any_element(),
        };
        meta = meta.child(chip_el);
    }

    let body = div()
        .id(SharedString::from(format!("inbox-risky-open:{}", item.id)))
        .tab_index(0)
        .flex()
        .flex_col()
        .gap(px(4.0))
        .w_full()
        .min_w_0()
        .rounded(px(6.0))
        .border_hairline()
        .border_color(gpui::transparent_black())
        .p(px(2.0))
        .cursor_pointer()
        .focus(|s| theme.focus_style(s))
        .on_click(cx.listener(move |this, _, window, cx| {
            on(
                this,
                InboxUiAction::SelectRisky {
                    item_id: item_id.clone(),
                    card_id: card_id.clone(),
                },
                window,
                cx,
            );
        }))
        .child(top)
        .child(kit::one_line(
            shorten_inline_targets_text(&item.title).0,
            div()
                .text_size(px(13.0))
                .font_weight(FontWeight::MEDIUM)
                .text_color(rgb(theme.text_primary)),
        ))
        .child(kit::one_line(
            shorten_inline_targets_text(&item.reason_summary).0,
            div()
                .text_size(px(12.0))
                .text_color(rgb(theme.text_secondary)),
        ))
        .child(meta);

    let mut quick_actions = div()
        .flex()
        .flex_wrap()
        .items_center()
        .gap(px(6.0))
        .pt(px(4.0));

    if item.available_actions.contains(&InboxAction::Acknowledge) {
        let ack_id = item.id.clone();
        let ack_repo = Some(item.repo_key.clone());
        quick_actions = quick_actions.child(
            kit::button(
                theme,
                SharedString::from(format!("inbox-risky-ack:{}", item.id)),
                if busy {
                    inbox_text(lang, &InboxMsg::Working)
                } else {
                    inbox_text(lang, &InboxMsg::ActionLabel(InboxAction::Acknowledge))
                },
                kit::Weight::Normal,
                !busy,
                cx.listener(move |this, _, window, cx| {
                    on(
                        this,
                        InboxUiAction::ActSingle {
                            item_id: ack_id.clone(),
                            lane: InboxLane::RiskyChange,
                            action: InboxAction::Acknowledge,
                            snooze_ms: None,
                            repo_key: ack_repo.clone(),
                        },
                        window,
                        cx,
                    );
                }),
            )
            .min_h(px(24.0)),
        );
    }
    if item.available_actions.contains(&InboxAction::Snooze) {
        let s4_id = item.id.clone();
        let s4_repo = Some(item.repo_key.clone());
        let s24_id = item.id.clone();
        let s24_repo = Some(item.repo_key.clone());
        quick_actions = quick_actions
            .child(
                kit::button(
                    theme,
                    SharedString::from(format!("inbox-risky-snooze4:{}", item.id)),
                    inbox_text(lang, &InboxMsg::Snooze4h),
                    kit::Weight::Quiet,
                    !busy,
                    cx.listener(move |this, _, window, cx| {
                        on(
                            this,
                            InboxUiAction::ActSingle {
                                item_id: s4_id.clone(),
                                lane: InboxLane::RiskyChange,
                                action: InboxAction::Snooze,
                                snooze_ms: Some(SNOOZE_4H_MS),
                                repo_key: s4_repo.clone(),
                            },
                            window,
                            cx,
                        );
                    }),
                )
                .min_h(px(24.0)),
            )
            .child(
                kit::button(
                    theme,
                    SharedString::from(format!("inbox-risky-snooze24:{}", item.id)),
                    inbox_text(lang, &InboxMsg::Snooze24h),
                    kit::Weight::Quiet,
                    !busy,
                    cx.listener(move |this, _, window, cx| {
                        on(
                            this,
                            InboxUiAction::ActSingle {
                                item_id: s24_id.clone(),
                                lane: InboxLane::RiskyChange,
                                action: InboxAction::Snooze,
                                snooze_ms: Some(SNOOZE_24H_MS),
                                repo_key: s24_repo.clone(),
                            },
                            window,
                            cx,
                        );
                    }),
                )
                .min_h(px(24.0)),
            );
    }

    div()
        .flex()
        .flex_col()
        .gap(px(2.0))
        .p(px(8.0))
        .rounded(px(7.0))
        .bg(rgb(if selected {
            theme.bg_selected
        } else {
            theme.bg_surface
        }))
        .border_hairline()
        .border_color(if selected {
            theme.border_control_hover
        } else {
            theme.border_subtle
        })
        .hover(|s| {
            if selected {
                s
            } else {
                s.bg(rgb(theme.bg_surface_hover))
            }
        })
        .child(body)
        .child(quick_actions)
}

fn triage_item_card<T: 'static>(
    theme: &'static ThemePalette,
    lang: UiLang,
    model: &InboxModel,
    item: &RuleTriageItem,
    now_ms: u64,
    cx: &mut Context<T>,
    on: OnInboxAction<T>,
) -> Div {
    let selected = matches!(
        model.selected(),
        Some(InboxSelectedItem::RuleTriage { item_id }) if item_id == &item.id
    );
    let checked = model.is_batch_selected(&item.id);
    let busy = model.is_item_busy(&item.id);
    let open_id = item.id.clone();

    let mut top = div()
        .flex()
        .flex_wrap()
        .items_center()
        .gap(px(6.0))
        .child(triage_kind_pill(theme, lang, item.kind))
        .child(muted_pill(theme, inbox_tier_label(lang, &item.tier)))
        .child(anchor_status_pill(theme, lang, &item.anchor_status));

    if let Some(until) = item.snoozed_until_ms {
        top = top.child(snoozed_pill(theme, lang, until));
    }

    top = top.child(
        div()
            .ml_auto()
            .text_size(px(11.0))
            .text_color(rgb(theme.text_secondary))
            .child(relative_time(lang, now_ms, item.created_ms)),
    );

    let mut meta = div()
        .flex()
        .flex_wrap()
        .items_center()
        .gap(px(6.0))
        .text_size(px(11.5))
        .text_color(rgb(theme.text_secondary))
        .child(
            compact_path_title(&item.repo_name)
                .map_or_else(|| item.repo_name.clone(), |t| t.short_title),
        );

    if let Some(file) = item.files.first() {
        let target = compact_path_title(file).filter(|t| t.tooltip_url != t.short_title);
        let display = target
            .as_ref()
            .map_or_else(|| file.clone(), |t| t.short_title.clone());
        let chip = div()
            .font_family(mono_font())
            .text_size(px(11.0))
            .text_color(rgb(theme.text_secondary))
            .child(display);
        let chip_el = match target {
            Some(t) => with_rocky_tooltip(
                format!("inbox-triage:{}:file:tooltip", item.id),
                TooltipPlacement::Top,
                theme,
                TooltipSpec::text(t.short_title.clone())
                    .with_mono(wrap_url_for_tooltip(&t.tooltip_url, TOOLTIP_URL_WRAP_COLS))
                    .with_copy_target(t.tooltip_url.clone(), lang)
                    .with_max_width(TOOLTIP_URL_MAX_W_PX),
                chip,
            ),
            None => chip.into_any_element(),
        };
        meta = meta.child(chip_el);
    }

    let body = div()
        .id(SharedString::from(format!("inbox-triage-open:{}", item.id)))
        .tab_index(0)
        .flex()
        .flex_col()
        .flex_1()
        .min_w_0()
        .gap(px(4.0))
        .rounded(px(6.0))
        .border_hairline()
        .border_color(gpui::transparent_black())
        .p(px(2.0))
        .cursor_pointer()
        .focus(|s| theme.focus_style(s))
        .on_click(cx.listener(move |this, _, window, cx| {
            on(
                this,
                InboxUiAction::SelectTriage {
                    item_id: open_id.clone(),
                },
                window,
                cx,
            );
        }))
        .child(top)
        .child(kit::one_line(
            shorten_inline_targets_text(&item.statement).0,
            div()
                .text_size(px(13.0))
                .font_weight(FontWeight::MEDIUM)
                .text_color(rgb(theme.text_primary)),
        ))
        .child(meta);

    let mut header_row = div().flex().items_start().gap(px(8.0)).w_full().min_w_0();
    if model.triage_lane().batchable {
        let toggle_id = item.id.clone();
        header_row = header_row.child(
            div().pt(px(3.0)).child(
                div()
                    .id(SharedString::from(format!(
                        "inbox-triage-check:{}",
                        item.id
                    )))
                    .tab_index(0)
                    .flex()
                    .flex_none()
                    .items_center()
                    .justify_center()
                    .size(px(16.0))
                    .rounded(px(4.0))
                    .border_hairline()
                    .border_color(if checked {
                        rgb(theme.brand)
                    } else {
                        theme.border_control_rest
                    })
                    .bg(rgb(if checked {
                        theme.cta_bg
                    } else {
                        theme.bg_canvas
                    }))
                    .text_size(px(10.5))
                    .font_weight(FontWeight::BOLD)
                    .text_color(rgb(theme.cta_fg))
                    .cursor_pointer()
                    .hover(|s| s.border_color(theme.border_control_hover))
                    .focus(|s| theme.focus_style(s))
                    .child(if checked { "\u{2713}" } else { "" })
                    .on_click(cx.listener(move |this, _, window, cx| {
                        on(
                            this,
                            InboxUiAction::ToggleBatchSelect(toggle_id.clone()),
                            window,
                            cx,
                        );
                    })),
            ),
        );
    }
    header_row = header_row.child(body);

    let mut quick_actions = div()
        .flex()
        .flex_wrap()
        .items_center()
        .gap(px(6.0))
        .pt(px(4.0));

    if item.available_actions.contains(&InboxAction::Accept) {
        let id = item.id.clone();
        let repo = Some(item.repo_key.clone());
        quick_actions = quick_actions.child(
            kit::button(
                theme,
                SharedString::from(format!("inbox-triage-accept:{}", item.id)),
                if busy {
                    inbox_text(lang, &InboxMsg::Working)
                } else {
                    inbox_text(lang, &InboxMsg::ActionLabel(InboxAction::Accept))
                },
                kit::Weight::Normal,
                !busy,
                cx.listener(move |this, _, window, cx| {
                    on(
                        this,
                        InboxUiAction::ActSingle {
                            item_id: id.clone(),
                            lane: InboxLane::RuleTriage,
                            action: InboxAction::Accept,
                            snooze_ms: None,
                            repo_key: repo.clone(),
                        },
                        window,
                        cx,
                    );
                }),
            )
            .min_h(px(24.0)),
        );
    }
    if item.available_actions.contains(&InboxAction::Retire) && model.retire_single_asked(&item.id)
    {
        let id = item.id.clone();
        let repo = Some(item.repo_key.clone());
        let confirm_id = item.id.clone();
        quick_actions = quick_actions
            .child(kit::note_line(
                theme,
                inbox_text(lang, &InboxMsg::RetireSingleAsk),
            ))
            .child(
                kit::button(
                    theme,
                    SharedString::from(format!("inbox-triage-retire-yes:{}", item.id)),
                    inbox_text(lang, &InboxMsg::RetireConfirm),
                    kit::Weight::Danger,
                    !busy,
                    cx.listener(move |this, _, window, cx| {
                        on(
                            this,
                            InboxUiAction::RetireConfirmSingle {
                                item_id: confirm_id.clone(),
                                lane: InboxLane::RuleTriage,
                                repo_key: repo.clone(),
                            },
                            window,
                            cx,
                        );
                    }),
                )
                .min_h(px(24.0)),
            )
            .child(
                kit::button(
                    theme,
                    SharedString::from(format!("inbox-triage-retire-no:{}", id)),
                    inbox_text(lang, &InboxMsg::Cancel),
                    kit::Weight::Quiet,
                    true,
                    cx.listener(move |this, _, window, cx| {
                        on(this, InboxUiAction::RetireCancel, window, cx);
                    }),
                )
                .min_h(px(24.0)),
            );
    } else if item.available_actions.contains(&InboxAction::Retire) {
        let id = item.id.clone();
        quick_actions = quick_actions.child(
            kit::button(
                theme,
                SharedString::from(format!("inbox-triage-retire:{}", item.id)),
                if busy && !item.available_actions.contains(&InboxAction::Accept) {
                    inbox_text(lang, &InboxMsg::Working)
                } else {
                    inbox_text(lang, &InboxMsg::ActionLabel(InboxAction::Retire))
                },
                kit::Weight::QuietDanger,
                !busy,
                cx.listener(move |this, _, window, cx| {
                    on(
                        this,
                        InboxUiAction::RetireAskSingle {
                            item_id: id.clone(),
                        },
                        window,
                        cx,
                    );
                }),
            )
            .min_h(px(24.0)),
        );
    }

    div()
        .flex()
        .flex_col()
        .gap(px(2.0))
        .p(px(8.0))
        .rounded(px(7.0))
        .bg(rgb(if selected {
            theme.bg_selected
        } else {
            theme.bg_surface
        }))
        .border_hairline()
        .border_color(if selected {
            theme.border_control_hover
        } else {
            theme.border_subtle
        })
        .hover(|s| {
            if selected {
                s
            } else {
                s.bg(rgb(theme.bg_surface_hover))
            }
        })
        .child(header_row)
        .child(quick_actions)
}

/// Action strip rendered inside the Right Inspector when a Lane 1 Risky Change item is active.
#[allow(clippy::too_many_arguments)]
pub(crate) fn risky_inspector_banner<T: 'static>(
    theme: &'static ThemePalette,
    lang: UiLang,
    item: &RiskyChangeItem,
    busy: bool,
    error: Option<&InboxError>,
    can_retry: bool,
    cx: &mut Context<T>,
    on: OnInboxAction<T>,
) -> Stateful<Div> {
    let mut header = div()
        .flex()
        .flex_wrap()
        .items_center()
        .gap(px(6.0))
        .child(severity_pill(theme, lang, item.severity))
        .child(
            div()
                .text_size(px(12.0))
                .font_weight(FontWeight::MEDIUM)
                .text_color(rgb(theme.text_primary))
                .child(inbox_text(lang, &InboxMsg::InspectorRiskyHeading)),
        )
        .child(muted_pill(
            theme,
            inbox_reason_label(lang, &item.reason_code),
        ));

    if let Some(until) = item.snoozed_until_ms {
        header = header.child(snoozed_pill(theme, lang, until));
    }

    let mut buttons = div().flex().flex_wrap().items_center().gap(px(6.0));
    if item.available_actions.contains(&InboxAction::Acknowledge) {
        let id = item.id.clone();
        let repo = Some(item.repo_key.clone());
        buttons = buttons.child(
            kit::button(
                theme,
                SharedString::from("inspector-risky-ack"),
                if busy {
                    inbox_text(lang, &InboxMsg::Working)
                } else {
                    inbox_text(lang, &InboxMsg::ActionLabel(InboxAction::Acknowledge))
                },
                kit::Weight::Normal,
                !busy,
                cx.listener(move |this, _, window, cx| {
                    on(
                        this,
                        InboxUiAction::ActSingle {
                            item_id: id.clone(),
                            lane: InboxLane::RiskyChange,
                            action: InboxAction::Acknowledge,
                            snooze_ms: None,
                            repo_key: repo.clone(),
                        },
                        window,
                        cx,
                    );
                }),
            )
            .min_h(px(24.0)),
        );
    }
    if item.available_actions.contains(&InboxAction::Snooze) {
        let id4 = item.id.clone();
        let repo4 = Some(item.repo_key.clone());
        let id24 = item.id.clone();
        let repo24 = Some(item.repo_key.clone());
        buttons = buttons
            .child(
                kit::button(
                    theme,
                    SharedString::from("inspector-risky-snooze4"),
                    inbox_text(lang, &InboxMsg::Snooze4h),
                    kit::Weight::Quiet,
                    !busy,
                    cx.listener(move |this, _, window, cx| {
                        on(
                            this,
                            InboxUiAction::ActSingle {
                                item_id: id4.clone(),
                                lane: InboxLane::RiskyChange,
                                action: InboxAction::Snooze,
                                snooze_ms: Some(SNOOZE_4H_MS),
                                repo_key: repo4.clone(),
                            },
                            window,
                            cx,
                        );
                    }),
                )
                .min_h(px(24.0)),
            )
            .child(
                kit::button(
                    theme,
                    SharedString::from("inspector-risky-snooze24"),
                    inbox_text(lang, &InboxMsg::Snooze24h),
                    kit::Weight::Quiet,
                    !busy,
                    cx.listener(move |this, _, window, cx| {
                        on(
                            this,
                            InboxUiAction::ActSingle {
                                item_id: id24.clone(),
                                lane: InboxLane::RiskyChange,
                                action: InboxAction::Snooze,
                                snooze_ms: Some(SNOOZE_24H_MS),
                                repo_key: repo24.clone(),
                            },
                            window,
                            cx,
                        );
                    }),
                )
                .min_h(px(24.0)),
            );
    }
    if item.available_actions.contains(&InboxAction::NotUseful) {
        let id = item.id.clone();
        let repo = Some(item.repo_key.clone());
        buttons = buttons.child(
            kit::button(
                theme,
                SharedString::from("inspector-risky-not-useful"),
                inbox_text(lang, &InboxMsg::ActionLabel(InboxAction::NotUseful)),
                kit::Weight::Quiet,
                !busy,
                cx.listener(move |this, _, window, cx| {
                    on(
                        this,
                        InboxUiAction::ActSingle {
                            item_id: id.clone(),
                            lane: InboxLane::RiskyChange,
                            action: InboxAction::NotUseful,
                            snooze_ms: None,
                            repo_key: repo.clone(),
                        },
                        window,
                        cx,
                    );
                }),
            )
            .min_h(px(24.0)),
        );
    }

    let mut box_el = div()
        .id("inspector-risky-banner")
        .flex()
        .flex_col()
        .gap(px(8.0))
        .p(px(10.0))
        .rounded(px(8.0))
        .bg(rgb(theme.bg_surface))
        .border_hairline()
        .border_color(theme.border_subtle)
        .child(header)
        .child(kit::note_line(
            theme,
            shorten_inline_targets_text(&item.reason_summary).0,
        ))
        .child(buttons);

    if let Some(err) = error {
        box_el = box_el.child(error_strip(
            theme,
            lang,
            err,
            can_retry,
            "inspector-risky-error",
            cx,
            on,
        ));
    }

    box_el
}

/// Complete Right Inspector view (390 px column) for a selected Lane 2 Rule Triage item.
#[allow(clippy::too_many_arguments)]
pub(crate) fn triage_inspector<T: 'static>(
    theme: &'static ThemePalette,
    lang: UiLang,
    item: &RuleTriageItem,
    busy: bool,
    error: Option<&InboxError>,
    can_retry: bool,
    retire_asked: bool,
    now_ms: u64,
    show_header: bool,
    cx: &mut Context<T>,
    on_inbox: OnInboxAction<T>,
    on_card: OnCardAction<T>,
) -> Div {
    let close_btn = {
        let button = control(theme, "inspector-close", false)
            .flex_none()
            .min_w(px(24.0))
            .justify_center()
            .child("\u{00d7}")
            .on_click(cx.listener(move |this, _, window, cx| {
                on_card(this, CardAction::BackFromDetail, window, cx);
            }));
        with_rocky_tooltip(
            "inspector-close:tooltip",
            TooltipPlacement::Bottom,
            theme,
            TooltipSpec::text(card_text(lang, &CardMsg::CloseCard)).with_shortcut("Esc"),
            button,
        )
    };

    let mut content = div().flex().flex_col().gap(px(12.0)).p_3();

    if let Some(err) = error {
        content = content.child(error_strip(
            theme,
            lang,
            err,
            can_retry,
            "inspector-triage-error",
            cx,
            on_inbox,
        ));
    }

    // Properties card.
    let time_label = {
        let base = format!(
            "{} \u{00b7} {}",
            relative_time(lang, now_ms, item.created_ms),
            local_hhmmss(item.created_ms)
        );
        if let Some(until) = item.snoozed_until_ms {
            format!(
                "{base} \u{00b7} {}",
                inbox_text(
                    lang,
                    &InboxMsg::SnoozedUntil {
                        time: local_hhmm(until),
                    }
                )
            )
        } else {
            base
        }
    };

    let repo_cell = live_tooltip_spec(
        "inspector-triage-repo:tooltip",
        theme,
        TooltipSpec::mono(&item.repo_key),
        div()
            .id("inspector-triage-repo")
            .min_w_0()
            .truncate()
            .child(
                compact_path_title(&item.repo_name)
                    .map_or_else(|| item.repo_name.clone(), |t| t.short_title),
            ),
    );

    let prop_rows: [(String, AnyElement); 6] = [
        (
            inbox_text(lang, &InboxMsg::InspectorFieldKind),
            triage_kind_pill(theme, lang, item.kind).into_any_element(),
        ),
        (
            inbox_text(lang, &InboxMsg::InspectorFieldTier),
            muted_pill(theme, inbox_tier_label(lang, &item.tier)).into_any_element(),
        ),
        (
            inbox_text(lang, &InboxMsg::InspectorFieldAnchor),
            anchor_status_pill(theme, lang, &item.anchor_status).into_any_element(),
        ),
        (
            inbox_text(lang, &InboxMsg::InspectorFieldRepo),
            repo_cell.into_any_element(),
        ),
        (
            inbox_text(lang, &InboxMsg::InspectorFieldRuleId),
            div()
                .font_family(mono_font())
                .text_size(px(11.5))
                .text_color(rgb(theme.text_primary))
                .child(item.rule_id.clone())
                .into_any_element(),
        ),
        (
            inbox_text(lang, &InboxMsg::InspectorFieldTime),
            div()
                .text_color(rgb(theme.text_primary))
                .child(time_label)
                .into_any_element(),
        ),
    ];

    let props = div()
        .flex()
        .flex_col()
        .gap_2()
        .p_2()
        .rounded(px(8.0))
        .bg(rgb(theme.bg_surface))
        .border_hairline()
        .border_color(theme.border_subtle)
        .text_size(px(12.0))
        .children(prop_rows.into_iter().map(|(label, value)| {
            div()
                .flex()
                .items_start()
                .gap_2()
                .child(
                    div()
                        .w(px(72.0))
                        .flex_none()
                        .text_color(rgb(theme.text_secondary))
                        .child(label),
                )
                .child(div().flex().items_start().flex_1().min_w_0().child(value))
        }));
    content = content.child(props);

    // Statement section.
    content = content.child(
        inspector_section(
            theme,
            inbox_text(lang, &InboxMsg::InspectorSectionStatement),
        )
        .child(
            div()
                .p(px(10.0))
                .rounded(px(8.0))
                .bg(rgb(theme.bg_surface))
                .border_hairline()
                .border_color(theme.border_subtle)
                .text_size(px(13.5))
                .text_color(rgb(theme.text_primary))
                .child(shorten_inline_targets_text(&item.statement).0),
        ),
    );

    // Anchored files section.
    let files_body = if item.files.is_empty() {
        kit::note_line(theme, inbox_text(lang, &InboxMsg::InspectorNoFiles))
    } else {
        let mut list = div().flex().flex_col().gap(px(6.0));
        for (idx, path) in item.files.iter().enumerate() {
            let display_path =
                compact_path_title(path).map_or_else(|| path.clone(), |t| t.short_title);
            let file_spec = TooltipSpec::mono(wrap_url_for_tooltip(path, TOOLTIP_URL_WRAP_COLS))
                .with_copy_target(path.clone(), lang)
                .with_max_width(TOOLTIP_URL_MAX_W_PX);
            let path_cell = live_tooltip_spec(
                format!("inspector-triage-file:{idx}:tooltip"),
                theme,
                file_spec,
                div()
                    .id(SharedString::from(format!("inspector-triage-file:{idx}")))
                    .w_full()
                    .min_w_0()
                    .child(kit::one_line(
                        display_path,
                        div()
                            .font_family(mono_font())
                            .text_size(px(11.5))
                            .text_color(rgb(theme.text_primary)),
                    )),
            );
            list = list.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .px(px(8.0))
                    .py(px(6.0))
                    .rounded(px(6.0))
                    .bg(rgb(theme.bg_surface))
                    .border_hairline()
                    .border_color(theme.border_subtle)
                    .child(
                        svg()
                            .path("icons/file.svg")
                            .size(px(14.0))
                            .flex_shrink_0()
                            .text_color(rgb(theme.text_secondary)),
                    )
                    .child(div().flex_1().min_w_0().child(path_cell)),
            );
        }
        list
    };
    content = content.child(
        inspector_section(theme, inbox_text(lang, &InboxMsg::InspectorSectionFiles))
            .child(files_body),
    );

    // Actions section.
    let mut primary_actions = div().flex().flex_wrap().items_center().gap(px(6.0));
    if item.available_actions.contains(&InboxAction::Accept) {
        let id = item.id.clone();
        let repo = Some(item.repo_key.clone());
        primary_actions = primary_actions.child(
            kit::button(
                theme,
                SharedString::from("inspector-triage-accept"),
                if busy {
                    inbox_text(lang, &InboxMsg::Working)
                } else {
                    inbox_text(lang, &InboxMsg::ActionLabel(InboxAction::Accept))
                },
                kit::Weight::Normal,
                !busy,
                cx.listener(move |this, _, window, cx| {
                    on_inbox(
                        this,
                        InboxUiAction::ActSingle {
                            item_id: id.clone(),
                            lane: InboxLane::RuleTriage,
                            action: InboxAction::Accept,
                            snooze_ms: None,
                            repo_key: repo.clone(),
                        },
                        window,
                        cx,
                    );
                }),
            )
            .min_h(px(26.0)),
        );
    }
    if item.available_actions.contains(&InboxAction::Promote) {
        let id = item.id.clone();
        let repo = Some(item.repo_key.clone());
        let btn = kit::button(
            theme,
            SharedString::from("inspector-triage-promote"),
            inbox_text(lang, &InboxMsg::ActionLabel(InboxAction::Promote)),
            kit::Weight::Normal,
            !busy,
            cx.listener(move |this, _, window, cx| {
                on_inbox(
                    this,
                    InboxUiAction::ActSingle {
                        item_id: id.clone(),
                        lane: InboxLane::RuleTriage,
                        action: InboxAction::Promote,
                        snooze_ms: None,
                        repo_key: repo.clone(),
                    },
                    window,
                    cx,
                );
            }),
        )
        .min_h(px(26.0));
        primary_actions = primary_actions.child(live_tooltip(
            "inspector-triage-promote:tooltip",
            theme,
            vec![TooltipLine::text(inbox_text(
                lang,
                &InboxMsg::InspectorPromoteHint,
            ))],
            btn,
        ));
    }
    if item.available_actions.contains(&InboxAction::Retire) && retire_asked {
        let repo = Some(item.repo_key.clone());
        let confirm_id = item.id.clone();
        primary_actions = primary_actions
            .child(kit::note_line(
                theme,
                inbox_text(lang, &InboxMsg::RetireSingleAsk),
            ))
            .child(
                kit::button(
                    theme,
                    SharedString::from("inspector-triage-retire-yes"),
                    inbox_text(lang, &InboxMsg::RetireConfirm),
                    kit::Weight::Danger,
                    !busy,
                    cx.listener(move |this, _, window, cx| {
                        on_inbox(
                            this,
                            InboxUiAction::RetireConfirmSingle {
                                item_id: confirm_id.clone(),
                                lane: InboxLane::RuleTriage,
                                repo_key: repo.clone(),
                            },
                            window,
                            cx,
                        );
                    }),
                )
                .min_h(px(26.0)),
            )
            .child(
                kit::button(
                    theme,
                    SharedString::from("inspector-triage-retire-no"),
                    inbox_text(lang, &InboxMsg::Cancel),
                    kit::Weight::Quiet,
                    true,
                    cx.listener(move |this, _, window, cx| {
                        on_inbox(this, InboxUiAction::RetireCancel, window, cx);
                    }),
                )
                .min_h(px(26.0)),
            );
    } else if item.available_actions.contains(&InboxAction::Retire) {
        let id = item.id.clone();
        primary_actions = primary_actions.child(
            kit::button(
                theme,
                SharedString::from("inspector-triage-retire"),
                inbox_text(lang, &InboxMsg::ActionLabel(InboxAction::Retire)),
                kit::Weight::QuietDanger,
                !busy,
                cx.listener(move |this, _, window, cx| {
                    on_inbox(
                        this,
                        InboxUiAction::RetireAskSingle {
                            item_id: id.clone(),
                        },
                        window,
                        cx,
                    );
                }),
            )
            .min_h(px(26.0)),
        );
    }

    let mut secondary_actions = div().flex().flex_wrap().items_center().gap(px(6.0));
    if item.available_actions.contains(&InboxAction::Snooze) {
        let id4 = item.id.clone();
        let repo4 = Some(item.repo_key.clone());
        let id24 = item.id.clone();
        let repo24 = Some(item.repo_key.clone());
        secondary_actions = secondary_actions
            .child(
                kit::button(
                    theme,
                    SharedString::from("inspector-triage-snooze4"),
                    inbox_text(lang, &InboxMsg::Snooze4h),
                    kit::Weight::Quiet,
                    !busy,
                    cx.listener(move |this, _, window, cx| {
                        on_inbox(
                            this,
                            InboxUiAction::ActSingle {
                                item_id: id4.clone(),
                                lane: InboxLane::RuleTriage,
                                action: InboxAction::Snooze,
                                snooze_ms: Some(SNOOZE_4H_MS),
                                repo_key: repo4.clone(),
                            },
                            window,
                            cx,
                        );
                    }),
                )
                .min_h(px(24.0)),
            )
            .child(
                kit::button(
                    theme,
                    SharedString::from("inspector-triage-snooze24"),
                    inbox_text(lang, &InboxMsg::Snooze24h),
                    kit::Weight::Quiet,
                    !busy,
                    cx.listener(move |this, _, window, cx| {
                        on_inbox(
                            this,
                            InboxUiAction::ActSingle {
                                item_id: id24.clone(),
                                lane: InboxLane::RuleTriage,
                                action: InboxAction::Snooze,
                                snooze_ms: Some(SNOOZE_24H_MS),
                                repo_key: repo24.clone(),
                            },
                            window,
                            cx,
                        );
                    }),
                )
                .min_h(px(24.0)),
            );
    }
    if item.available_actions.contains(&InboxAction::NotUseful) {
        let id = item.id.clone();
        let repo = Some(item.repo_key.clone());
        secondary_actions = secondary_actions.child(
            kit::button(
                theme,
                SharedString::from("inspector-triage-not-useful"),
                inbox_text(lang, &InboxMsg::ActionLabel(InboxAction::NotUseful)),
                kit::Weight::Quiet,
                !busy,
                cx.listener(move |this, _, window, cx| {
                    on_inbox(
                        this,
                        InboxUiAction::ActSingle {
                            item_id: id.clone(),
                            lane: InboxLane::RuleTriage,
                            action: InboxAction::NotUseful,
                            snooze_ms: None,
                            repo_key: repo.clone(),
                        },
                        window,
                        cx,
                    );
                }),
            )
            .min_h(px(24.0)),
        );
    }

    content = content.child(
        inspector_section(theme, inbox_text(lang, &InboxMsg::InspectorSectionActions))
            .child(primary_actions)
            .child(secondary_actions),
    );

    let scroll_body = div()
        .id(SharedString::from(format!(
            "inspector-triage-content:{}",
            item.id
        )))
        .min_h_0()
        .flex_1()
        .overflow_y_scroll()
        .child(content);

    let mut panel = div().flex().flex_col().size_full().min_h_0();
    if show_header {
        let header = div()
            .flex()
            .flex_col()
            .flex_none()
            .gap(px(6.0))
            .p_3()
            .border_b_hairline()
            .border_color(theme.border_subtle)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(div().flex_1().min_w_0().child(modal_title(
                        theme,
                        inbox_text(lang, &InboxMsg::InspectorRuleTitle),
                    )))
                    .child(close_btn),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(6.0))
                    .child(triage_kind_pill(theme, lang, item.kind))
                    .child(muted_pill(theme, inbox_tier_label(lang, &item.tier)))
                    .child(anchor_status_pill(theme, lang, &item.anchor_status)),
            );
        panel = panel.child(header);
    }
    panel.child(scroll_body)
}

fn inspector_section(theme: &ThemePalette, title: String) -> Div {
    div().flex().flex_col().gap(px(6.0)).child(
        div()
            .text_size(px(12.0))
            .font_weight(FontWeight::MEDIUM)
            .text_color(rgb(theme.text_secondary))
            .child(title),
    )
}

fn error_strip<T: 'static>(
    theme: &'static ThemePalette,
    lang: UiLang,
    err: &InboxError,
    can_retry: bool,
    id: &'static str,
    cx: &mut Context<T>,
    on: OnInboxAction<T>,
) -> Stateful<Div> {
    let (headline, notes): (String, &[String]) = match err {
        InboxError::Failed { message, notes } => (
            inbox_text(
                lang,
                &InboxMsg::ActionFailed {
                    reason: message.clone(),
                },
            ),
            notes.as_slice(),
        ),
        InboxError::QueryTimedOut => (inbox_text(lang, &InboxMsg::QueryTimedOut), &[]),
        InboxError::ActionTimedOut => (inbox_text(lang, &InboxMsg::ActionTimedOut), &[]),
        InboxError::NotConnected => (inbox_text(lang, &InboxMsg::NotConnected), &[]),
    };

    let mut text_col = div()
        .flex()
        .flex_col()
        .flex_1()
        .min_w_0()
        .gap(px(2.0))
        .child(
            div()
                .text_size(px(12.0))
                .text_color(rgb(theme.status_failed.fg))
                .child(headline),
        );
    for note in notes.iter().take(3) {
        text_col = text_col.child(
            div()
                .text_size(px(11.5))
                .text_color(rgb(theme.text_secondary))
                .child(note.clone()),
        );
    }

    let mut actions = div().flex().flex_none().items_center().gap(px(6.0));
    if can_retry {
        actions = actions.child(
            kit::button(
                theme,
                SharedString::from(format!("{id}-retry")),
                inbox_text(lang, &InboxMsg::Retry),
                kit::Weight::Normal,
                true,
                cx.listener(move |this, _, window, cx| {
                    on(this, InboxUiAction::RetryLast, window, cx);
                }),
            )
            .min_h(px(24.0)),
        );
    }
    actions = actions.child(
        kit::button(
            theme,
            SharedString::from(format!("{id}-dismiss")),
            inbox_text(lang, &InboxMsg::Dismiss),
            kit::Weight::Quiet,
            true,
            cx.listener(move |this, _, window, cx| {
                on(this, InboxUiAction::DismissError, window, cx);
            }),
        )
        .min_h(px(24.0)),
    );

    div()
        .id(SharedString::from(id))
        .flex()
        .flex_wrap()
        .items_center()
        .justify_between()
        .gap(px(8.0))
        .mx(px(10.0))
        .mb(px(8.0))
        .px(px(10.0))
        .py(px(7.0))
        .rounded(px(7.0))
        .bg(theme.banner_danger_bg)
        .border_hairline()
        .border_color(theme.banner_danger_border)
        .child(text_col)
        .child(actions)
}

fn severity_pill(theme: &ThemePalette, lang: UiLang, severity: RiskySeverity) -> Div {
    let colors = match severity {
        RiskySeverity::High => theme.status_failed,
        RiskySeverity::Medium => theme.status_attention,
    };
    pill_with_dot(
        theme,
        colors.dot,
        colors.fg,
        inbox_text(lang, &InboxMsg::Severity(severity)),
    )
}

fn triage_kind_pill(theme: &ThemePalette, lang: UiLang, kind: RuleTriageKind) -> Div {
    let colors = match kind {
        RuleTriageKind::Proposal => theme.status_attention,
        RuleTriageKind::Stale => theme.status_failed,
    };
    pill_with_dot(
        theme,
        colors.dot,
        colors.fg,
        inbox_text(lang, &InboxMsg::TriageKind(kind)),
    )
}

fn anchor_status_pill(theme: &ThemePalette, lang: UiLang, status: &str) -> Div {
    let colors = match status {
        "fresh" | "valid" | "anchored" => theme.status_done,
        "drifted" => theme.status_attention,
        "stale" | "missing" | "unanchored" => theme.status_failed,
        _ => {
            return muted_pill(theme, inbox_anchor_status_label(lang, status));
        }
    };
    pill_with_dot(
        theme,
        colors.dot,
        colors.fg,
        inbox_anchor_status_label(lang, status),
    )
}

fn snoozed_pill(theme: &'static ThemePalette, lang: UiLang, until_ms: u64) -> AnyElement {
    let pill = div()
        .id(SharedString::from(format!("inbox-snoozed:{until_ms}")))
        .flex()
        .flex_none()
        .items_center()
        .px(px(6.0))
        .py(px(1.5))
        .rounded_full()
        .bg(rgb(theme.bg_surface_hover))
        .text_size(px(10.5))
        .text_color(rgb(theme.text_secondary))
        .child(inbox_text(lang, &InboxMsg::SnoozedBadge));
    with_rocky_tooltip(
        format!("inbox-snoozed:{until_ms}:tooltip"),
        TooltipPlacement::Top,
        theme,
        TooltipSpec::text(inbox_text(
            lang,
            &InboxMsg::SnoozedUntil {
                time: local_hhmm(until_ms),
            },
        ))
        .with_tone(TooltipTone::Neutral),
        pill,
    )
}

fn pill_with_dot(theme: &ThemePalette, dot_color: u32, fg: u32, label: String) -> Div {
    div()
        .flex()
        .flex_none()
        .items_center()
        .gap(px(5.0))
        .px(px(7.0))
        .py(px(1.5))
        .rounded_full()
        .bg(rgb(theme.bg_surface_hover))
        .text_size(px(10.5))
        .font_weight(FontWeight::MEDIUM)
        .text_color(rgb(fg))
        .child(dot_el(dot_color))
        .child(label)
}

fn muted_pill(theme: &ThemePalette, label: String) -> Div {
    div()
        .flex()
        .flex_none()
        .items_center()
        .px(px(6.0))
        .py(px(1.5))
        .rounded_full()
        .bg(rgb(theme.bg_surface_hover))
        .text_size(px(10.5))
        .text_color(rgb(theme.text_secondary))
        .child(label)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn collapsed_summary_renders_bilingual_copy() {
        assert_eq!(
            collapsed_summary_line(UiLang::En, 2, 1),
            "2 risky changes \u{00b7} 1 rule proposal"
        );
        assert_eq!(
            collapsed_summary_line(UiLang::Id, 2, 1),
            "2 perubahan berisiko \u{00b7} 1 usulan aturan"
        );
        assert_eq!(
            collapsed_summary_line(UiLang::En, 1, 2),
            "1 risky change \u{00b7} 2 rule proposals"
        );
        assert_eq!(
            collapsed_summary_line(UiLang::En, 0, 0),
            "No items need attention"
        );
        assert_eq!(
            collapsed_summary_line(UiLang::Id, 0, 0),
            "Tidak ada item yang perlu perhatian"
        );
    }
}
