//! GPUI render trees for `Tab::Knowledge` (Rules & Memory Explorer):
//! 220 px sidebar (categories + repo scope), 48 px subbar controls (search + status pills),
//! `uniform_list` center canvas with `Load more` pagination, and 390 px Right Inspector.

use std::ops::Range;

use gpui::prelude::*;
use gpui::{
    AnyElement, ClipboardItem, Context, Div, FocusHandle, FontWeight, KeyDownEvent, ScrollHandle,
    SharedString, Stateful, UniformListScrollHandle, Window, div, px, rgb, svg, uniform_list,
};
use rocky_proto::knowledge::{
    AttemptChangeState, AttemptOutcome, KnowledgeAction, KnowledgeAttemptGroup, KnowledgeDetail,
    KnowledgeItem, KnowledgeKind,
};

use crate::clock::{local_hhmm, local_hhmmss, relative_time};
use crate::flow_model::WorkspaceProject;
use crate::i18n::{CardMsg, KnowledgeMsg, UiLang, card_text, knowledge_text, workspace_text};
use crate::knowledge_model::{
    KNOWLEDGE_KINDS, KnowledgeDetailState, KnowledgeError, KnowledgeModel, KnowledgeUiAction,
    visible_status_filters,
};
use crate::ui::disclosure::disclosure_toggle;
use crate::ui::modal::modal_title;
use crate::ui::settings_kit as kit;
use crate::ui::sidebar::{SIDEBAR_WIDTH, STACKED_SIDEBAR_MAX_H, count_badge};
use crate::ui::subbar::ACTIVITY_CONTROLS_MIN_W;
use crate::ui::theme::{HairlineExt, StatusColors, ThemePalette};
use crate::ui::tooltip::{
    TOOLTIP_URL_MAX_W_PX, TooltipPlacement, TooltipSpec, mono_font, with_rocky_tooltip,
};
use crate::ui::url_label::{
    FormattedTarget, InlineTextStyle, TOOLTIP_URL_WRAP_COLS, compact_path_title,
    inline_url_or_path_text, shorten_inline_targets_text, wrap_url_for_tooltip,
};
use crate::view::Conn;

/// Collection-specific empty hint for the Knowledge Inspector (used across both side panel
/// and modal overlay so resizing past 1020 px never flips to Activity instructions).
pub(crate) fn knowledge_inspector_empty_hint(
    theme: &ThemePalette,
    lang: UiLang,
    kind: KnowledgeKind,
) -> Div {
    let text = match kind {
        KnowledgeKind::Rules => workspace_text(
            lang,
            "Select a rule to see its evidence",
            "Pilih aturan untuk melihat buktinya",
        ),
        KnowledgeKind::Invariants => workspace_text(
            lang,
            "Select an invariant to see its details",
            "Pilih ketentuan tetap untuk melihat rinciannya",
        ),
        KnowledgeKind::Attempts => workspace_text(
            lang,
            "Select an attempt to see its history",
            "Pilih riwayat percobaan untuk melihat rinciannya",
        ),
        KnowledgeKind::Memory => workspace_text(
            lang,
            "Select a memory entry to inspect it",
            "Pilih catatan memori untuk melihat rinciannya",
        ),
    };
    div()
        .text_size(px(13.5))
        .text_center()
        .text_color(rgb(theme.text_secondary))
        .child(text)
}

pub type OnKnowledgeAction<T> = fn(&mut T, KnowledgeUiAction, &mut Window, &mut Context<T>);
pub type OnKnowledgeSearchKey<T> = fn(&mut T, &KeyDownEvent, &mut Context<T>);

/// Fixed height of each virtualized row in the Knowledge `uniform_list`.
const KNOWLEDGE_ROW_H: f32 = 96.0;

/// Returns `true` when the Knowledge status pills and search box fit on the 48 px subbar.
pub fn knowledge_controls_fit_subbar(canvas_width: f32) -> bool {
    canvas_width.is_finite() && canvas_width >= ACTIVITY_CONTROLS_MIN_W
}

/// Wraps `plain` in a copyable Rocky tooltip showing each full original target
/// whenever shortening actually changed the visible text.
fn targets_tooltip(
    id: String,
    theme: &'static ThemePalette,
    lang: UiLang,
    title: &str,
    targets: &[FormattedTarget],
    plain: Div,
) -> AnyElement {
    if targets.is_empty() {
        return plain.into_any_element();
    }
    let mut spec = TooltipSpec::text(title.to_string()).with_max_width(TOOLTIP_URL_MAX_W_PX);
    for target in targets.iter().take(3) {
        spec = spec.with_mono(wrap_url_for_tooltip(
            &target.tooltip_url,
            TOOLTIP_URL_WRAP_COLS,
        ));
    }
    let spec = spec.with_copy_targets(
        targets.iter().map(|t| t.tooltip_url.clone()).collect(),
        lang,
    );
    with_rocky_tooltip(id, TooltipPlacement::Top, theme, spec, plain)
}

/// Compact form of one filesystem path, when it differs from the raw input.
fn compact_differs(raw: &str) -> Option<FormattedTarget> {
    compact_path_title(raw).filter(|t| t.tooltip_url != t.short_title)
}

fn status_colors_for(theme: &ThemePalette, status: &str) -> StatusColors {
    match status {
        "active" | "passed" | "t0" => theme.status_done,
        "needs_review" | "stale" => theme.status_attention,
        "failed" => theme.status_failed,
        "retired" => StatusColors {
            bg: theme.bg_surface_hover,
            fg: theme.text_secondary,
            dot: theme.text_muted,
        },
        _ => StatusColors {
            bg: theme.bg_surface_hover,
            fg: theme.text_secondary,
            dot: theme.text_muted,
        },
    }
}

fn status_badge(theme: &ThemePalette, lang: UiLang, status: &str) -> Div {
    let colors = status_colors_for(theme, status);
    div()
        .flex_none()
        .px(px(6.0))
        .py(px(1.5))
        .rounded(px(4.0))
        .bg(rgb(colors.bg))
        .border_hairline()
        .border_color(theme.border_subtle)
        .text_size(px(11.0))
        .font_weight(FontWeight::MEDIUM)
        .text_color(rgb(colors.fg))
        .child(knowledge_text(
            lang,
            &KnowledgeMsg::StatusBadge(status.to_string()),
        ))
}

fn tier_badge(theme: &ThemePalette, tier: &str) -> Div {
    div()
        .flex_none()
        .px(px(6.0))
        .py(px(1.5))
        .rounded(px(4.0))
        .bg(rgb(theme.bg_surface_hover))
        .border_hairline()
        .border_color(theme.border_subtle)
        .font_family(mono_font())
        .text_size(px(10.5))
        .text_color(rgb(theme.text_secondary))
        .child(tier.to_string())
}

/// Localized duration span: `92ms` / `4.2s` / `42s` / `1m 5s` (EN) or
/// `92 ms` / `4,2 dtk` / `42 dtk` / `1 mnt 5 dtk` (ID, comma decimal).
pub(crate) fn format_span(lang: UiLang, diff_ms: u64) -> String {
    if diff_ms < 1_000 {
        return match lang {
            UiLang::En => format!("{diff_ms}ms"),
            UiLang::Id => format!("{diff_ms} ms"),
        };
    }
    if diff_ms < 60_000 {
        let whole = diff_ms / 1_000;
        let tenth = (diff_ms % 1_000) / 100;
        let (unit, sep) = match lang {
            UiLang::En => ("s", "."),
            UiLang::Id => ("dtk", ","),
        };
        return if tenth == 0 {
            match lang {
                UiLang::En => format!("{whole}{unit}"),
                UiLang::Id => format!("{whole} {unit}"),
            }
        } else {
            match lang {
                UiLang::En => format!("{whole}{sep}{tenth}{unit}"),
                UiLang::Id => format!("{whole}{sep}{tenth} {unit}"),
            }
        };
    }
    let mins = diff_ms / 60_000;
    let secs = (diff_ms % 60_000) / 1_000;
    match lang {
        UiLang::En => {
            if secs == 0 {
                format!("{mins}m")
            } else {
                format!("{mins}m {secs}s")
            }
        }
        UiLang::Id => {
            if secs == 0 {
                format!("{mins} mnt")
            } else {
                format!("{mins} mnt {secs} dtk")
            }
        }
    }
}

/// Local `HH:MM:SS.mmm` for an attempt timestamp.
pub(crate) fn local_hhmmss_ms(ms: u64) -> String {
    format!("{}.{:03}", local_hhmmss(ms), ms % 1_000)
}

/// Full ISO-8601 UTC timestamp (`2026-12-09T02:15:43.547Z`) for the tooltip
/// shown when hovering a compact local attempt time.
pub(crate) fn utc_iso8601_ms(ms: u64) -> String {
    let days = (ms / 86_400_000) as i64;
    let rem = ms % 86_400_000;
    let (hour, minute, second) = (
        rem / 3_600_000,
        (rem % 3_600_000) / 60_000,
        (rem % 60_000) / 1_000,
    );
    // Civil-from-days algorithm (Howard Hinnant), all values non-negative
    // for post-epoch timestamps.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let mut year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    if month <= 2 {
        year += 1;
    }
    format!(
        "{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}.{:03}Z",
        ms % 1_000
    )
}

/// Compact time-range meta for the attempt card header, e.g.
/// `3 attempts over 4.2s · last 09:15` / `3 percobaan dalam 4,2 dtk · terakhir 09:15`,
/// plus `+N earlier` / `+N lebih lama` when older attempts were truncated.
pub(crate) fn attempt_range_text(lang: UiLang, group: &KnowledgeAttemptGroup) -> String {
    let span_ms = group.last_seen_ms.saturating_sub(group.first_seen_ms);
    let mut text = knowledge_text(
        lang,
        &KnowledgeMsg::AttemptRange {
            count: group.total_attempts,
            span: format_span(lang, span_ms),
            last: local_hhmm(group.last_seen_ms),
        },
    );
    if group.truncated_attempts > 0 {
        text.push_str(" \u{00b7} ");
        text.push_str(&knowledge_text(
            lang,
            &KnowledgeMsg::AttemptEarlier {
                n: group.truncated_attempts,
            },
        ));
    }
    text
}

/// Localized list-row excerpt for an attempt item: count, localized outcome
/// label, and the shortened primary command (never raw enum tokens).
pub(crate) fn attempt_excerpt_text(
    lang: UiLang,
    item: &KnowledgeItem,
) -> Option<(String, Vec<FormattedTarget>)> {
    let meta = item.attempt_meta.as_ref()?;
    let (short_cmd, targets) = shorten_inline_targets_text(&meta.primary_cmd);
    let outcome = card_text(
        lang,
        &CardMsg::AttemptOutcomeLabel {
            outcome: meta.latest_outcome,
        },
    );
    Some((
        knowledge_text(
            lang,
            &KnowledgeMsg::AttemptExcerpt {
                count: meta.attempt_count,
                outcome,
                cmd: short_cmd,
            },
        ),
        targets,
    ))
}

fn error_message(lang: UiLang, err: &KnowledgeError) -> String {
    match err {
        KnowledgeError::Failed(reason) => knowledge_text(
            lang,
            &KnowledgeMsg::Failed {
                reason: reason.clone(),
            },
        ),
        KnowledgeError::TimedOut => knowledge_text(lang, &KnowledgeMsg::TimedOut),
        KnowledgeError::NotConnected => knowledge_text(lang, &KnowledgeMsg::NotConnected),
    }
}

/// Renders the Knowledge Explorer left sidebar (220 px docked or stacked on narrow viewports).
#[allow(clippy::too_many_arguments)]
pub(crate) fn knowledge_sidebar<T: 'static>(
    theme: &'static ThemePalette,
    lang: UiLang,
    model: &KnowledgeModel,
    projects: &[WorkspaceProject],
    compact: bool,
    stacked_max_h: f32,
    scroll: &ScrollHandle,
    cx: &mut Context<T>,
    on: OnKnowledgeAction<T>,
) -> Div {
    let mut inner = div().flex().flex_col().gap(px(12.0)).p(px(10.0));

    // Categories section
    let mut cats = div().flex().flex_col().gap(px(2.0)).child(
        div()
            .px(px(8.0))
            .pb(px(4.0))
            .text_size(px(11.0))
            .font_weight(FontWeight::MEDIUM)
            .text_color(rgb(theme.text_secondary))
            .child(knowledge_text(lang, &KnowledgeMsg::CategoryHeading)),
    );
    for kind in KNOWLEDGE_KINDS {
        let selected = model.kind() == kind;
        let label = knowledge_text(lang, &KnowledgeMsg::Kind(kind));
        let mut row = div()
            .id(SharedString::from(format!("knowledge-cat:{kind:?}")))
            .tab_index(0)
            .flex()
            .items_center()
            .justify_between()
            .gap_2()
            .px(px(8.0))
            .py(px(6.0))
            .rounded(px(6.0))
            .border_hairline()
            .border_color(if selected {
                gpui::Hsla::from(theme.border_control_rest)
            } else {
                gpui::transparent_black()
            })
            .when(selected, |el| el.bg(rgb(theme.bg_selected)))
            .cursor_pointer()
            .hover(|s| s.bg(rgb(theme.bg_surface_hover)))
            .focus(|s| theme.focus_style(s))
            .on_click(cx.listener(move |this, _, window, cx| {
                on(this, KnowledgeUiAction::SelectKind(kind), window, cx);
            }))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_size(px(13.0))
                    .font_weight(if selected {
                        FontWeight::MEDIUM
                    } else {
                        FontWeight::NORMAL
                    })
                    .text_color(rgb(if selected {
                        theme.text_primary
                    } else {
                        theme.text_secondary
                    }))
                    .child(kit::one_line(label, div())),
            );
        if selected && model.total_estimate() > 0 {
            row = row.child(count_badge(
                theme,
                theme.text_primary,
                model.total_estimate() as usize,
            ));
        }
        cats = cats.child(row);
    }
    inner = inner.child(cats);

    // Repository scope section
    let mut repos = div()
        .flex()
        .flex_col()
        .gap(px(2.0))
        .pt(px(8.0))
        .border_t_hairline()
        .border_color(theme.border_subtle)
        .child(
            div()
                .px(px(8.0))
                .pb(px(4.0))
                .text_size(px(11.0))
                .font_weight(FontWeight::MEDIUM)
                .text_color(rgb(theme.text_secondary))
                .child(workspace_text(lang, "Repositories", "Repositori")),
        );

    let all_selected = model.repo_key().is_none();
    repos = repos.child(repo_scope_row(
        theme,
        "knowledge-repo:all",
        workspace_text(lang, "All repositories", "Semua repositori").to_string(),
        all_selected,
        None,
        cx,
        on,
    ));

    for project in projects {
        let key = project.id.0.clone();
        if key.is_empty() {
            continue;
        }
        let label = project
            .name
            .clone()
            .filter(|n| !n.trim().is_empty())
            .unwrap_or_else(|| crate::cards_model::last_path_segment(&key));
        let selected = model.repo_key() == Some(key.as_str());
        repos = repos.child(repo_scope_row(
            theme,
            format!("knowledge-repo:{key}"),
            label,
            selected,
            Some(key),
            cx,
            on,
        ));
    }
    inner = inner.child(repos);

    let scroller = div()
        .id("knowledge-sidebar-scroll")
        .track_scroll(scroll)
        .flex_1()
        .min_h_0()
        .overflow_y_scroll()
        .child(inner);

    if compact {
        // Keep compact stacked sidebar short so results and controls stay visible at 480x420.
        let compact_cap = stacked_max_h.min(STACKED_SIDEBAR_MAX_H).min(128.0);
        div()
            .flex()
            .flex_col()
            .flex_none()
            .w_full()
            .max_h(px(compact_cap))
            .bg(rgb(theme.bg_sidebar))
            .border_b_hairline()
            .border_color(theme.border_subtle)
            .child(scroller)
    } else {
        div()
            .flex()
            .flex_col()
            .flex_none()
            .w(px(SIDEBAR_WIDTH))
            .h_full()
            .min_h_0()
            .bg(rgb(theme.bg_sidebar))
            .border_r_hairline()
            .border_color(theme.border_subtle)
            .child(scroller)
    }
}

fn repo_scope_row<T: 'static>(
    theme: &'static ThemePalette,
    id: impl Into<SharedString>,
    label: String,
    selected: bool,
    repo_key: Option<String>,
    cx: &mut Context<T>,
    on: OnKnowledgeAction<T>,
) -> Stateful<Div> {
    div()
        .id(id.into())
        .tab_index(0)
        .flex()
        .items_center()
        .gap(px(6.0))
        .px(px(8.0))
        .py(px(5.0))
        .rounded(px(6.0))
        .border_hairline()
        .border_color(if selected {
            gpui::Hsla::from(theme.border_control_rest)
        } else {
            gpui::transparent_black()
        })
        .when(selected, |el| el.bg(rgb(theme.bg_selected)))
        .cursor_pointer()
        .hover(|s| s.bg(rgb(theme.bg_surface_hover)))
        .focus(|s| theme.focus_style(s))
        .on_click(cx.listener(move |this, _, window, cx| {
            on(
                this,
                KnowledgeUiAction::SelectRepo(repo_key.clone()),
                window,
                cx,
            );
        }))
        .child(
            svg()
                .path("icons/folder.svg")
                .size(px(13.0))
                .flex_shrink_0()
                .text_color(rgb(if selected {
                    theme.text_primary
                } else {
                    theme.text_secondary
                })),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_size(px(12.5))
                .font_weight(if selected {
                    FontWeight::MEDIUM
                } else {
                    FontWeight::NORMAL
                })
                .text_color(rgb(if selected {
                    theme.text_primary
                } else {
                    theme.text_secondary
                }))
                .child(kit::one_line(label, div())),
        )
}

/// Renders the Knowledge Explorer search box and status filter pills.
#[allow(clippy::too_many_arguments)]
pub(crate) fn knowledge_controls<T: 'static>(
    theme: &'static ThemePalette,
    lang: UiLang,
    model: &KnowledgeModel,
    search_focus: &FocusHandle,
    wrap: bool,
    cx: &mut Context<T>,
    on_action: OnKnowledgeAction<T>,
    on_search_key: OnKnowledgeSearchKey<T>,
) -> Div {
    let mut tray = div()
        .flex()
        .items_center()
        .gap(px(2.0))
        .p(px(2.0))
        .rounded(px(7.0))
        .bg(rgb(theme.bg_surface_hover))
        .max_w_full();
    if wrap {
        tray = tray.flex_wrap();
    } else {
        tray = tray.flex_none();
    }
    for filter in visible_status_filters(model.kind()) {
        let filter = *filter;
        let active = model.status() == filter;
        tray = tray.child(
            kit::segment(
                theme,
                SharedString::from(format!("knowledge-status:{filter:?}")),
                knowledge_text(lang, &KnowledgeMsg::StatusFilter(filter)),
                active,
                true,
                cx.listener(move |this, _, window, cx| {
                    on_action(this, KnowledgeUiAction::SelectStatus(filter), window, cx);
                }),
            )
            .min_w(px(24.0))
            .min_h(px(24.0))
            .px(px(8.0))
            .text_size(px(12.0)),
        );
    }

    let search = knowledge_search_box(
        theme,
        lang,
        model,
        search_focus,
        cx,
        on_action,
        on_search_key,
    );

    let mut row = div().flex().items_center().gap(px(8.0));
    if wrap {
        row = row.flex_wrap().w_full();
    }
    row.child(tray).child(search)
}

fn knowledge_search_box<T: 'static>(
    theme: &'static ThemePalette,
    lang: UiLang,
    model: &KnowledgeModel,
    search_focus: &FocusHandle,
    cx: &mut Context<T>,
    on_action: OnKnowledgeAction<T>,
    on_search_key: OnKnowledgeSearchKey<T>,
) -> Stateful<Div> {
    let text = &model.search().text;
    let (display, color) = if text.is_empty() {
        (
            knowledge_text(lang, &KnowledgeMsg::SearchPlaceholder),
            theme.text_secondary,
        )
    } else {
        (text.clone(), theme.text_primary)
    };
    let mut box_el = div()
        .id("knowledge-search")
        .track_focus(search_focus)
        .tab_index(0)
        .flex()
        .items_center()
        .gap(px(6.0))
        .w(px(210.0))
        .max_w_full()
        .min_h(px(26.0))
        .py(px(3.0))
        .px(px(8.0))
        .rounded(px(6.0))
        .bg(rgb(theme.bg_surface))
        .border_hairline()
        .border_color(theme.border_control_rest)
        .hover(|s| s.border_color(theme.border_control_hover))
        .focus(|s| theme.input_focus_style(s))
        .cursor_text()
        .on_click(cx.listener(move |this, _, window, cx| {
            on_action(this, KnowledgeUiAction::FocusSearch, window, cx);
        }))
        .on_key_down(cx.listener(move |this, ev, _, cx| on_search_key(this, ev, cx)))
        .child(
            svg()
                .path("icons/search.svg")
                .size(px(14.0))
                .flex_shrink_0()
                .text_color(rgb(theme.text_secondary)),
        )
        .child(div().flex_1().min_w_0().child(kit::one_line(
            display,
            div().text_size(px(12.0)).text_color(rgb(color)),
        )));

    if text.is_empty() {
        box_el = box_el.child(
            div()
                .flex_none()
                .px_1()
                .rounded_sm()
                .bg(rgb(theme.bg_surface_hover))
                .font_family(mono_font())
                .text_size(px(11.5))
                .text_color(rgb(theme.text_secondary))
                .child("/"),
        );
    } else {
        box_el = box_el.child(
            div()
                .id("knowledge-search-clear")
                .flex_none()
                .px_1()
                .rounded_sm()
                .cursor_pointer()
                .hover(|s| s.bg(rgb(theme.bg_surface_hover)))
                .on_click(cx.listener(move |this, _, window, cx| {
                    on_action(this, KnowledgeUiAction::ClearSearch, window, cx);
                }))
                .child(
                    svg()
                        .path("icons/x.svg")
                        .size(px(12.0))
                        .text_color(rgb(theme.text_secondary)),
                ),
        );
    }
    box_el
}

/// Renders the Knowledge Explorer center canvas with `uniform_list`, pagination,
/// and loading/empty/error states.
#[allow(clippy::too_many_arguments)]
pub(crate) fn knowledge_canvas<T: 'static>(
    theme: &'static ThemePalette,
    lang: UiLang,
    model: &KnowledgeModel,
    conn: Conn,
    controls_in_page: bool,
    search_focus: &FocusHandle,
    list_scroll: &UniformListScrollHandle,
    now_ms: u64,
    cx: &mut Context<T>,
    on_action: OnKnowledgeAction<T>,
    on_search_key: OnKnowledgeSearchKey<T>,
) -> Div {
    let mut root = div()
        .flex()
        .flex_col()
        .flex_1()
        .min_w_0()
        .min_h_0()
        .w_full()
        .px(px(12.0))
        .pb(px(12.0))
        .gap(px(10.0));

    if controls_in_page {
        root = root.child(div().flex_none().w_full().child(knowledge_controls(
            theme,
            lang,
            model,
            search_focus,
            true,
            cx,
            on_action,
            on_search_key,
        )));
    }

    let disconnected_empty = conn.is_inactive() && model.items().is_empty();
    if disconnected_empty {
        return root.child(
            div()
                .id("knowledge-disconnected")
                .flex()
                .flex_col()
                .flex_1()
                .items_center()
                .justify_center()
                .gap(px(8.0))
                .px(px(24.0))
                .child(
                    div()
                        .text_size(px(14.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(rgb(theme.text_primary))
                        .text_center()
                        .child(workspace_text(
                            lang,
                            "Rules and memory can't be checked yet.",
                            "Aturan dan memori belum bisa diperiksa.",
                        )),
                )
                .child(
                    div()
                        .text_size(px(12.5))
                        .text_color(rgb(theme.text_secondary))
                        .text_center()
                        .child(workspace_text(
                            lang,
                            "The local service isn't connected.",
                            "Layanan lokal belum terhubung.",
                        )),
                )
                .child(div().pt(px(4.0)).child(kit::button(
                    theme,
                    SharedString::from("knowledge-disconnected-reconnect"),
                    workspace_text(lang, "Reconnect", "Hubungkan ulang").to_string(),
                    kit::Weight::Primary,
                    true,
                    cx.listener(move |this, _, window, cx| {
                        on_action(this, KnowledgeUiAction::Reconnect, window, cx);
                    }),
                ))),
        );
    }

    if let Some(err) = model.list_error() {
        root = root.child(error_banner(
            theme,
            lang,
            error_message(lang, err),
            "knowledge-list-error",
            cx,
            on_action,
        ));
    }

    if model.is_loading() && model.items().is_empty() {
        return root.child(
            div()
                .flex()
                .flex_1()
                .items_center()
                .justify_center()
                .text_sm()
                .text_color(rgb(theme.text_secondary))
                .child(knowledge_text(lang, &KnowledgeMsg::Loading)),
        );
    }

    if model.items().is_empty() {
        let body = if model.search().text.trim().is_empty() {
            knowledge_text(lang, &KnowledgeMsg::EmptyBody)
        } else {
            knowledge_text(lang, &KnowledgeMsg::EmptySearchBody)
        };
        return root.child(
            div()
                .flex()
                .flex_col()
                .flex_1()
                .items_center()
                .justify_center()
                .gap(px(6.0))
                .px(px(24.0))
                .child(
                    div()
                        .text_size(px(14.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(rgb(theme.text_primary))
                        .child(knowledge_text(lang, &KnowledgeMsg::EmptyTitle)),
                )
                .child(
                    div()
                        .text_size(px(12.5))
                        .text_color(rgb(theme.text_secondary))
                        .child(body),
                ),
        );
    }

    let items: Vec<KnowledgeItem> = model.items().to_vec();
    let selected_id = model.selected_id().map(str::to_owned);
    let item_count = items.len();

    let list_el = uniform_list(
        "knowledge-uniform-list",
        item_count,
        cx.processor(move |_this, range: Range<usize>, _window, cx| {
            range
                .map(|ix| {
                    let item = &items[ix];
                    let selected = selected_id.as_deref() == Some(item.id.as_str());
                    knowledge_row(theme, lang, item, selected, now_ms, cx, on_action)
                })
                .collect()
        }),
    )
    .track_scroll(list_scroll.clone())
    .flex_1()
    .min_h_0()
    .w_full();

    root = root.child(list_el);

    if model.has_more() {
        let loading_more = model.is_loading_more();
        let label = if loading_more {
            knowledge_text(lang, &KnowledgeMsg::LoadingMore)
        } else {
            knowledge_text(lang, &KnowledgeMsg::LoadMore)
        };
        root = root.child(
            div().flex().flex_none().justify_center().pt(px(4.0)).child(
                kit::button(
                    theme,
                    SharedString::from("knowledge-load-more"),
                    label,
                    kit::Weight::Normal,
                    !loading_more,
                    cx.listener(move |this, _, window, cx| {
                        on_action(this, KnowledgeUiAction::LoadMore, window, cx);
                    }),
                )
                .tab_index(0),
            ),
        );
    }

    root
}

fn knowledge_row<T: 'static>(
    theme: &'static ThemePalette,
    lang: UiLang,
    item: &KnowledgeItem,
    selected: bool,
    now_ms: u64,
    cx: &mut Context<T>,
    on_action: OnKnowledgeAction<T>,
) -> Div {
    let item_id = item.id.clone();
    let ts = item.updated_ms.unwrap_or(item.created_ms);
    let age = relative_time(lang, now_ms, ts);

    let (short_title, title_targets) = shorten_inline_targets_text(&item.title);
    let title_box = div()
        .flex_1()
        .min_w_0()
        .text_size(px(13.0))
        .font_weight(FontWeight::MEDIUM)
        .text_color(rgb(theme.text_primary))
        .child(kit::one_line(short_title.clone(), div()));
    let mut header = div()
        .flex()
        .items_center()
        .justify_between()
        .gap(px(8.0))
        .w_full()
        .min_w_0()
        .child(targets_tooltip(
            format!("knowledge-row:{}:title:tooltip", item.id),
            theme,
            lang,
            &short_title,
            &title_targets,
            title_box,
        ));

    let mut badges = div().flex().flex_none().items_center().gap(px(4.0));
    if let Some(tier) = item.tier.as_deref() {
        badges = badges.child(tier_badge(theme, tier));
    }
    badges = badges.child(status_badge(theme, lang, &item.status));
    header = header.child(badges);

    let repo_el: AnyElement = match compact_differs(&item.repo_name) {
        Some(target) => {
            let label = target.short_title.clone();
            let label_box = div().flex_none().child(label.clone());
            targets_tooltip(
                format!("knowledge-row:{}:repo:tooltip", item.id),
                theme,
                lang,
                &label,
                std::slice::from_ref(&target),
                label_box,
            )
        }
        None => div()
            .flex_none()
            .child(item.repo_name.clone())
            .into_any_element(),
    };

    let mut meta = div()
        .flex()
        .items_center()
        .gap(px(8.0))
        .w_full()
        .min_w_0()
        .text_size(px(11.5))
        .text_color(rgb(theme.text_secondary))
        .child(repo_el);

    for (file_idx, file) in item.files.iter().take(3).enumerate() {
        let target = compact_differs(file);
        let display = target
            .as_ref()
            .map_or_else(|| file.clone(), |t| t.short_title.clone());
        let chip = div()
            .max_w(px(180.0))
            .px(px(5.0))
            .py(px(1.0))
            .rounded(px(4.0))
            .bg(rgb(theme.bg_surface_hover))
            .font_family(mono_font())
            .text_size(px(10.5))
            .text_color(rgb(theme.text_secondary))
            .child(kit::one_line(display, div()));
        let chip_el = match target {
            Some(t) => {
                let label = t.short_title.clone();
                targets_tooltip(
                    format!("knowledge-row:{}:file-{file_idx}:tooltip", item.id),
                    theme,
                    lang,
                    &label,
                    std::slice::from_ref(&t),
                    chip,
                )
            }
            None => chip.into_any_element(),
        };
        meta = meta.child(chip_el);
    }

    meta = meta
        .child(div().flex_1())
        .child(div().flex_none().child(age));

    let (short_excerpt, excerpt_targets) = attempt_excerpt_text(lang, item)
        .unwrap_or_else(|| shorten_inline_targets_text(&item.excerpt));
    let excerpt_box = div()
        .w_full()
        .min_w_0()
        .text_size(px(12.0))
        .text_color(rgb(theme.text_secondary))
        .child(kit::one_line(short_excerpt.clone(), div()));

    div().h(px(KNOWLEDGE_ROW_H)).w_full().pb(px(6.0)).child(
        div()
            .id(SharedString::from(format!("knowledge-row:{}", item.id)))
            .tab_index(0)
            .flex()
            .flex_col()
            .justify_between()
            .h_full()
            .w_full()
            .px(px(12.0))
            .py(px(9.0))
            .rounded(px(8.0))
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
            .cursor_pointer()
            .hover(|s| {
                s.bg(rgb(theme.bg_surface_hover))
                    .border_color(theme.border_control_hover)
            })
            .focus(|s| theme.focus_style(s))
            .on_click(cx.listener(move |this, _, window, cx| {
                on_action(
                    this,
                    KnowledgeUiAction::SelectItem(item_id.clone()),
                    window,
                    cx,
                );
            }))
            .child(header)
            .child(targets_tooltip(
                format!("knowledge-row:{}:excerpt:tooltip", item.id),
                theme,
                lang,
                &short_excerpt,
                &excerpt_targets,
                excerpt_box,
            ))
            .child(meta),
    )
}

fn error_banner<T: 'static>(
    theme: &'static ThemePalette,
    lang: UiLang,
    message: String,
    id: &'static str,
    cx: &mut Context<T>,
    on_action: OnKnowledgeAction<T>,
) -> Stateful<Div> {
    div()
        .id(SharedString::from(id))
        .flex()
        .flex_wrap()
        .items_center()
        .justify_between()
        .gap(px(8.0))
        .px(px(10.0))
        .py(px(8.0))
        .rounded(px(8.0))
        .bg(theme.banner_danger_bg)
        .border_hairline()
        .border_color(theme.banner_danger_border)
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_size(px(12.0))
                .text_color(rgb(theme.status_failed.fg))
                .child(message),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(6.0))
                .child(kit::button(
                    theme,
                    SharedString::from(format!("{id}:retry")),
                    knowledge_text(lang, &KnowledgeMsg::Retry),
                    kit::Weight::Normal,
                    true,
                    cx.listener(move |this, _, window, cx| {
                        on_action(this, KnowledgeUiAction::Refresh, window, cx);
                    }),
                ))
                .child(kit::button(
                    theme,
                    SharedString::from(format!("{id}:dismiss")),
                    knowledge_text(lang, &KnowledgeMsg::Dismiss),
                    kit::Weight::Quiet,
                    true,
                    cx.listener(move |this, _, window, cx| {
                        on_action(this, KnowledgeUiAction::DismissError, window, cx);
                    }),
                )),
        )
}

/// Renders the Right Inspector body for `Tab::Knowledge`.
/// Returns `(fade_key, body_div)` suitable for `inspector_column` or `card_modal`.
pub(crate) fn knowledge_inspector_body<T: 'static>(
    theme: &'static ThemePalette,
    lang: UiLang,
    model: &KnowledgeModel,
    cx: &mut Context<T>,
    on_action: OnKnowledgeAction<T>,
) -> Option<(String, Div)> {
    let header = |title: String, cx: &mut Context<T>| {
        div()
            .flex()
            .flex_none()
            .items_center()
            .justify_between()
            .gap_2()
            .px(px(14.0))
            .py(px(10.0))
            .border_b_hairline()
            .border_color(theme.border_subtle)
            .child(modal_title(theme, title))
            .child(
                div()
                    .id("knowledge-inspector-close")
                    .tab_index(0)
                    .flex()
                    .items_center()
                    .justify_center()
                    .size(px(26.0))
                    .rounded(px(6.0))
                    .cursor_pointer()
                    .hover(|s| s.bg(rgb(theme.bg_surface_hover)))
                    .focus(|s| theme.focus_style(s))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        on_action(this, KnowledgeUiAction::CloseInspector, window, cx);
                    }))
                    .child(
                        svg()
                            .path("icons/x.svg")
                            .size(px(14.0))
                            .text_color(rgb(theme.text_secondary)),
                    ),
            )
    };

    match model.detail() {
        KnowledgeDetailState::Empty => None,
        KnowledgeDetailState::Loading(item_id) => {
            let body = div()
                .flex()
                .flex_col()
                .flex_1()
                .min_h_0()
                .child(header(
                    knowledge_text(lang, &KnowledgeMsg::InspectorTitle),
                    cx,
                ))
                .child(
                    div()
                        .flex()
                        .flex_1()
                        .items_center()
                        .justify_center()
                        .p(px(16.0))
                        .text_sm()
                        .text_color(rgb(theme.text_secondary))
                        .child(knowledge_text(lang, &KnowledgeMsg::InspectorLoading)),
                );
            Some((format!("knowledge:loading:{item_id}"), body))
        }
        KnowledgeDetailState::Error { item_id, error } => {
            let retry_id = item_id.clone();
            let body = div()
                .flex()
                .flex_col()
                .flex_1()
                .min_h_0()
                .child(header(
                    knowledge_text(lang, &KnowledgeMsg::InspectorTitle),
                    cx,
                ))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(10.0))
                        .p(px(14.0))
                        .child(kit::error_text(theme, error_message(lang, error)))
                        .child(div().flex().child(kit::button(
                            theme,
                            SharedString::from("knowledge-detail-retry"),
                            knowledge_text(lang, &KnowledgeMsg::Retry),
                            kit::Weight::Normal,
                            true,
                            cx.listener(move |this, _, window, cx| {
                                on_action(
                                    this,
                                    KnowledgeUiAction::SelectItem(retry_id.clone()),
                                    window,
                                    cx,
                                );
                            }),
                        ))),
                );
            Some((format!("knowledge:error:{item_id}"), body))
        }
        KnowledgeDetailState::Ready(detail) => {
            let body = div()
                .flex()
                .flex_col()
                .flex_1()
                .min_h_0()
                .child(header(
                    knowledge_text(lang, &KnowledgeMsg::Kind(detail.kind)),
                    cx,
                ))
                .child(detail_scroll_content(
                    theme, lang, model, detail, cx, on_action,
                ));
            Some((
                format!("knowledge:ready:{}:{}", detail.id, detail.status),
                body,
            ))
        }
    }
}

/// Copyable tooltip for a (possibly shortened) command: full command in the
/// monospace row, copy targets always present even when nothing shortened.
fn attempt_cmd_tooltip(
    id: String,
    theme: &'static ThemePalette,
    lang: UiLang,
    full_cmd: &str,
    short_cmd: &str,
    targets: &[FormattedTarget],
    plain: Div,
) -> AnyElement {
    let copy_targets: Vec<String> = if targets.is_empty() {
        vec![full_cmd.to_string()]
    } else {
        targets.iter().map(|t| t.tooltip_url.clone()).collect()
    };
    let spec = TooltipSpec::text(short_cmd.to_string())
        .with_mono(wrap_url_for_tooltip(full_cmd, TOOLTIP_URL_WRAP_COLS))
        .with_copy_targets(copy_targets, lang)
        .with_max_width(TOOLTIP_URL_MAX_W_PX);
    with_rocky_tooltip(id, TooltipPlacement::Top, theme, spec, plain)
}

fn attempt_outcome_pill(theme: &ThemePalette, lang: UiLang, outcome: AttemptOutcome) -> Div {
    let (bg, fg) = match outcome {
        AttemptOutcome::Passed | AttemptOutcome::PossiblePass => {
            (theme.status_done.bg, theme.status_done.fg)
        }
        AttemptOutcome::SameFailure | AttemptOutcome::DifferentFailure => {
            (theme.status_failed.bg, theme.status_failed.fg)
        }
        AttemptOutcome::NoLaterRun | AttemptOutcome::Unknown => {
            (theme.bg_surface_hover, theme.text_secondary)
        }
    };
    div()
        .flex_none()
        .px(px(6.0))
        .py(px(1.5))
        .rounded(px(4.0))
        .bg(rgb(bg))
        .border_hairline()
        .border_color(theme.border_subtle)
        .text_size(px(11.0))
        .font_weight(FontWeight::MEDIUM)
        .text_color(rgb(fg))
        .whitespace_nowrap()
        .child(card_text(lang, &CardMsg::AttemptOutcomeLabel { outcome }))
}

/// One compact timeline row: `#N  HH:MM:SS.mmm  (+delta)  [outcome]`.
/// The primary command is never repeated here; a different command gets one
/// compact sub-line. `changes unknown` stays in the timestamp tooltip only.
fn attempt_timeline_row(
    theme: &'static ThemePalette,
    lang: UiLang,
    detail_id: &str,
    idx: usize,
    row: &rocky_proto::knowledge::KnowledgeAttemptRow,
    prev_ts_ms: Option<u64>,
) -> Div {
    let local = local_hhmmss_ms(row.ts_ms);
    let iso = utc_iso8601_ms(row.ts_ms);
    let unknowns_note = row.change_state == AttemptChangeState::Unknown;
    let mut tip_rows = vec![
        crate::ui::tooltip::TooltipRow::Text {
            text: local.clone(),
            code: None,
        },
        crate::ui::tooltip::TooltipRow::Mono(iso.clone()),
    ];
    if unknowns_note {
        tip_rows.push(crate::ui::tooltip::TooltipRow::Text {
            text: knowledge_text(lang, &KnowledgeMsg::ChangesUnknown),
            code: None,
        });
    }
    let spec = TooltipSpec::from_rows(tip_rows)
        .with_copy_target(iso, lang)
        .with_max_width(TOOLTIP_URL_MAX_W_PX);
    let stamp = with_rocky_tooltip(
        format!("knowledge-attempt:{detail_id}:row-{idx}:stamp:tooltip"),
        TooltipPlacement::Top,
        theme,
        spec,
        div()
            .flex_none()
            .font_family(mono_font())
            .text_size(px(11.5))
            .text_color(rgb(theme.text_secondary))
            .child(format!("#{:<2} {local}", idx + 1)),
    );

    let mut line = div()
        .flex()
        .flex_wrap()
        .items_center()
        .gap(px(6.0))
        .child(stamp);
    if let Some(prev) = prev_ts_ms {
        line = line.child(
            div()
                .flex_none()
                .font_family(mono_font())
                .text_size(px(11.5))
                .text_color(rgb(theme.text_secondary))
                .child(format!(
                    "(+{})",
                    format_span(lang, row.ts_ms.saturating_sub(prev))
                )),
        );
    }
    line = line.child(attempt_outcome_pill(theme, lang, row.outcome));

    if matches!(
        row.change_state,
        AttemptChangeState::Observed | AttemptChangeState::Testimony
    ) && !row.change_files.is_empty()
    {
        let observed = row.change_state == AttemptChangeState::Observed;
        let glyph = if observed { "\u{25cf}" } else { "\u{25cb}" };
        let note = knowledge_text(
            lang,
            if observed {
                &KnowledgeMsg::ChangeObserved
            } else {
                &KnowledgeMsg::ChangeTestimony
            },
        );
        for (file_idx, file) in row.change_files.iter().take(3).enumerate() {
            let display = compact_path_title(file).map_or_else(|| file.clone(), |t| t.short_title);
            let chip = div()
                .flex_none()
                .max_w(px(180.0))
                .px(px(5.0))
                .py(px(1.0))
                .rounded(px(4.0))
                .bg(rgb(if observed {
                    theme.bg_selected
                } else {
                    theme.bg_surface_hover
                }))
                .border_hairline()
                .border_color(theme.border_subtle)
                .font_family(mono_font())
                .text_size(px(10.5))
                .text_color(rgb(if observed {
                    theme.text_primary
                } else {
                    theme.text_secondary
                }))
                .child(kit::one_line(format!("{glyph} {display}"), div()));
            line = line.child(with_rocky_tooltip(
                format!("knowledge-attempt:{detail_id}:row-{idx}:file-{file_idx}:tooltip"),
                TooltipPlacement::Top,
                theme,
                TooltipSpec::text(note.clone()),
                chip,
            ));
        }
        let more = row.change_more + (row.change_files.len().saturating_sub(3) as u32);
        if more > 0 {
            line = line.child(
                div()
                    .flex_none()
                    .text_size(px(10.5))
                    .text_color(rgb(theme.text_secondary))
                    .child(card_text(lang, &CardMsg::RelatedMoreFiles { n: more })),
            );
        }
    }

    let mut cell = div().flex().flex_col().gap(px(2.0)).child(line);
    if !row.same_as_primary_cmd {
        let (short_cmd, targets) = shorten_inline_targets_text(&row.cmd);
        let cmd_box = div()
            .min_w_0()
            .font_family(mono_font())
            .text_size(px(11.0))
            .text_color(rgb(theme.text_secondary))
            .child(kit::one_line(short_cmd.clone(), div()));
        cell = cell.child(attempt_cmd_tooltip(
            format!("knowledge-attempt:{detail_id}:row-{idx}:cmd:tooltip"),
            theme,
            lang,
            &row.cmd,
            &short_cmd,
            &targets,
            cmd_box,
        ));
    }
    cell
}

/// Structured Attempt Card (progressive disclosure, 3 layers):
/// L1 always-visible header (command once, counter badge, latest-outcome
/// pill, compact time range, action bar); L2 attempt timeline, always
/// collapsed by default; L3 Raw/Signature drawer, collapsed by default.
fn attempt_card<T: 'static>(
    theme: &'static ThemePalette,
    lang: UiLang,
    model: &KnowledgeModel,
    detail: &KnowledgeDetail,
    group: &KnowledgeAttemptGroup,
    cx: &mut Context<T>,
    on_action: OnKnowledgeAction<T>,
) -> Div {
    let (short_cmd, cmd_targets) = shorten_inline_targets_text(&group.primary_cmd);
    let cmd_box = div()
        .flex_1()
        .min_w_0()
        .font_family(mono_font())
        .text_size(px(12.0))
        .text_color(rgb(theme.text_primary))
        .child(short_cmd.clone());
    let cmd_el = attempt_cmd_tooltip(
        format!("knowledge-attempt:{}:cmd:tooltip", detail.id),
        theme,
        lang,
        &group.primary_cmd,
        &short_cmd,
        &cmd_targets,
        cmd_box,
    );

    let counter_badge = div()
        .flex_none()
        .px(px(6.0))
        .py(px(1.5))
        .rounded(px(4.0))
        .bg(rgb(theme.bg_selected))
        .border_hairline()
        .border_color(theme.border_subtle)
        .text_size(px(11.0))
        .font_weight(FontWeight::MEDIUM)
        .text_color(rgb(theme.text_primary))
        .child(format!("{}\u{00d7}", group.total_attempts));

    let attempts_expanded = model.attempts_expanded();
    let show_label = if attempts_expanded {
        knowledge_text(lang, &KnowledgeMsg::HideAttempts)
    } else {
        knowledge_text(
            lang,
            &KnowledgeMsg::ShowAttempts {
                n: group.total_attempts,
            },
        )
    };
    let attempts_toggle = disclosure_toggle(
        theme,
        SharedString::from(format!("knowledge-attempt:{}:attempts-toggle", detail.id)),
        attempts_expanded,
        show_label,
        None,
        cx.listener(move |this, _, window, cx| {
            on_action(this, KnowledgeUiAction::ToggleAttempts, window, cx);
        }),
    );

    let full_cmd = group.primary_cmd.clone();
    let copy_cmd = kit::button(
        theme,
        SharedString::from(format!("knowledge-attempt:{}:copy-cmd", detail.id)),
        knowledge_text(lang, &KnowledgeMsg::CopyCommand),
        kit::Weight::Quiet,
        !full_cmd.trim().is_empty(),
        move |_, _, cx| {
            if !full_cmd.trim().is_empty() {
                cx.write_to_clipboard(ClipboardItem::new_string(full_cmd.clone()));
            }
        },
    );

    let raw_expanded = model.raw_expanded();
    let raw_toggle = disclosure_toggle(
        theme,
        SharedString::from(format!("knowledge-attempt:{}:raw-toggle", detail.id)),
        raw_expanded,
        knowledge_text(lang, &KnowledgeMsg::RawSignature),
        None,
        cx.listener(move |this, _, window, cx| {
            on_action(this, KnowledgeUiAction::ToggleRawSignature, window, cx);
        }),
    );

    let mut card = div()
        .flex()
        .flex_col()
        .gap(px(8.0))
        .p(px(10.0))
        .rounded(px(8.0))
        .bg(rgb(theme.bg_surface))
        .border_hairline()
        .border_color(theme.border_subtle)
        .child(
            div()
                .flex()
                .items_start()
                .gap(px(6.0))
                .child(cmd_el)
                .child(counter_badge)
                .child(attempt_outcome_pill(theme, lang, group.latest_outcome)),
        )
        .child(
            div()
                .text_size(px(11.5))
                .text_color(rgb(theme.text_secondary))
                .child(attempt_range_text(lang, group)),
        )
        .child(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap(px(6.0))
                .child(attempts_toggle)
                .child(copy_cmd)
                .child(raw_toggle),
        );

    if attempts_expanded {
        let mut timeline = div().flex().flex_col().gap(px(4.0));
        let mut prev_ts: Option<u64> = None;
        for (idx, row) in group.attempts.iter().enumerate() {
            timeline = timeline.child(attempt_timeline_row(
                theme, lang, &detail.id, idx, row, prev_ts,
            ));
            prev_ts = Some(row.ts_ms);
        }
        card = card.child(timeline);
    }

    if raw_expanded {
        let mut raw_box = div().flex().flex_col().gap(px(6.0));
        for line in &group.signature {
            raw_box = raw_box.child(
                div()
                    .font_family(mono_font())
                    .text_size(px(11.5))
                    .text_color(rgb(theme.text_secondary))
                    .child(line.clone()),
            );
        }
        let signature_copy_text = group.signature.join("\n");
        let sig_cmd = group.primary_cmd.clone();
        let copy_full = kit::button(
            theme,
            SharedString::from(format!("knowledge-attempt:{}:copy-full-cmd", detail.id)),
            knowledge_text(lang, &KnowledgeMsg::CopyCommand),
            kit::Weight::Quiet,
            !sig_cmd.trim().is_empty(),
            move |_, _, cx| {
                if !sig_cmd.trim().is_empty() {
                    cx.write_to_clipboard(ClipboardItem::new_string(sig_cmd.clone()));
                }
            },
        );
        let copy_sig = kit::button(
            theme,
            SharedString::from(format!("knowledge-attempt:{}:copy-signature", detail.id)),
            card_text(lang, &CardMsg::CopySignature),
            kit::Weight::Quiet,
            !signature_copy_text.trim().is_empty(),
            move |_, _, cx| {
                if !signature_copy_text.trim().is_empty() {
                    cx.write_to_clipboard(ClipboardItem::new_string(signature_copy_text.clone()));
                }
            },
        );
        raw_box = raw_box.child(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap(px(6.0))
                .child(copy_full)
                .child(copy_sig),
        );
        card = card.child(raw_box);
    }

    card
}

fn detail_scroll_content<T: 'static>(
    theme: &'static ThemePalette,
    lang: UiLang,
    model: &KnowledgeModel,
    detail: &KnowledgeDetail,
    cx: &mut Context<T>,
    on_action: OnKnowledgeAction<T>,
) -> Stateful<Div> {
    let mut content = div().flex().flex_col().gap(px(12.0)).p(px(14.0));

    // Title + badges
    let mut badges = div()
        .flex()
        .flex_wrap()
        .items_center()
        .gap(px(6.0))
        .child(status_badge(theme, lang, &detail.status));
    if let Some(tier) = detail.tier.as_deref() {
        badges = badges.child(tier_badge(theme, tier));
    }
    if let Some(anchor) = detail.anchor_status.as_deref() {
        badges = badges.child(tier_badge(theme, anchor));
    }
    let (short_detail_title, detail_title_targets) = shorten_inline_targets_text(&detail.title);
    let detail_title_box = div()
        .text_size(px(14.5))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(rgb(theme.text_primary))
        .child(short_detail_title.clone());
    content = content
        .child(targets_tooltip(
            format!("knowledge-detail:{}:title:tooltip", detail.id),
            theme,
            lang,
            &short_detail_title,
            &detail_title_targets,
            detail_title_box,
        ))
        .child(badges);

    // Metadata
    let repo_target = compact_differs(&detail.repo_name);
    let repo_value = repo_target
        .as_ref()
        .map_or_else(|| detail.repo_name.clone(), |t| t.short_title.clone());
    let repo_row = meta_row(
        theme,
        knowledge_text(lang, &KnowledgeMsg::InspectorFieldRepo),
        repo_value,
    );
    let repo_row_el: AnyElement = match &repo_target {
        Some(target) => targets_tooltip(
            format!("knowledge-detail:{}:repo:tooltip", detail.id),
            theme,
            lang,
            &target.short_title,
            std::slice::from_ref(target),
            repo_row,
        ),
        None => repo_row.into_any_element(),
    };
    let mut meta = div()
        .flex()
        .flex_col()
        .gap(px(4.0))
        .p(px(10.0))
        .rounded(px(8.0))
        .bg(rgb(theme.bg_surface))
        .border_hairline()
        .border_color(theme.border_subtle)
        .child(repo_row_el)
        .child(meta_row(
            theme,
            knowledge_text(lang, &KnowledgeMsg::InspectorFieldCreated),
            local_hhmmss(detail.created_ms),
        ));
    if let Some(updated) = detail.updated_ms {
        meta = meta.child(meta_row(
            theme,
            knowledge_text(lang, &KnowledgeMsg::InspectorFieldUpdated),
            local_hhmmss(updated),
        ));
    }
    content = content.child(meta);

    // Statement / body: structured attempt card when the wire carried an
    // attempt group, otherwise the (multi-line) flat body fallback.
    if let Some(group) = &detail.attempt_group {
        content = content.child(
            div()
                .flex()
                .flex_col()
                .gap(px(6.0))
                .child(section_label(
                    theme,
                    knowledge_text(lang, &KnowledgeMsg::InspectorSectionBody),
                ))
                .child(attempt_card(
                    theme, lang, model, detail, group, cx, on_action,
                )),
        );
    } else {
        content = content.child(
            div()
                .flex()
                .flex_col()
                .gap(px(6.0))
                .child(section_label(
                    theme,
                    knowledge_text(lang, &KnowledgeMsg::InspectorSectionBody),
                ))
                .child(
                    div()
                        .p(px(10.0))
                        .rounded(px(8.0))
                        .bg(rgb(theme.bg_surface))
                        .border_hairline()
                        .border_color(theme.border_subtle)
                        .child(inline_url_or_path_text(
                            &format!("knowledge-body:{}", detail.id),
                            theme,
                            lang,
                            &detail.body,
                            InlineTextStyle::body(12.5, theme.text_primary),
                        )),
                ),
        );
    }

    // Files
    let mut files_box = div().flex().flex_col().gap(px(4.0)).child(section_label(
        theme,
        knowledge_text(lang, &KnowledgeMsg::InspectorSectionFiles),
    ));
    if detail.files.is_empty() {
        files_box = files_box.child(kit::note_line(
            theme,
            knowledge_text(lang, &KnowledgeMsg::InspectorNoFiles),
        ));
    } else {
        for (file_idx, file) in detail.files.iter().enumerate() {
            let target = compact_differs(file);
            let display = target
                .as_ref()
                .map_or_else(|| file.clone(), |t| t.short_title.clone());
            let cell = div()
                .px(px(8.0))
                .py(px(4.0))
                .rounded(px(6.0))
                .bg(rgb(theme.bg_surface))
                .border_hairline()
                .border_color(theme.border_subtle)
                .child(kit::mono_line(theme, display));
            let cell_el = match target {
                Some(t) => {
                    let label = t.short_title.clone();
                    targets_tooltip(
                        format!("knowledge-detail:{}:file-{file_idx}:tooltip", detail.id),
                        theme,
                        lang,
                        &label,
                        std::slice::from_ref(&t),
                        cell,
                    )
                }
                None => cell.into_any_element(),
            };
            files_box = files_box.child(cell_el);
        }
    }
    content = content.child(files_box);

    // Symbols
    if !detail.symbols.is_empty() {
        let mut sym_row = div().flex().flex_wrap().gap(px(4.0));
        for sym in &detail.symbols {
            sym_row = sym_row.child(tier_badge(theme, sym));
        }
        content = content.child(
            div()
                .flex()
                .flex_col()
                .gap(px(4.0))
                .child(section_label(
                    theme,
                    knowledge_text(lang, &KnowledgeMsg::InspectorSectionSymbols),
                ))
                .child(sym_row),
        );
    }

    // Witness citations
    if !detail.citations.is_empty() {
        let mut cites = div().flex().flex_col().gap(px(6.0)).child(section_label(
            theme,
            knowledge_text(lang, &KnowledgeMsg::InspectorSectionCitations),
        ));
        for (cite_idx, cite) in detail.citations.iter().enumerate() {
            let full_loc = match cite.line {
                Some(line) => format!("{}:{line}", cite.file),
                None => cite.file.clone(),
            };
            let short_file =
                compact_path_title(&cite.file).map_or_else(|| cite.file.clone(), |t| t.short_title);
            let short_loc = match cite.line {
                Some(line) => format!("{short_file}:{line}"),
                None => short_file,
            };
            let loc_cell = div().child(kit::mono_line(theme, short_loc.clone()));
            let loc_el: AnyElement = if short_loc != full_loc {
                let spec = TooltipSpec::text(short_loc.clone())
                    .with_mono(wrap_url_for_tooltip(&full_loc, TOOLTIP_URL_WRAP_COLS))
                    .with_copy_target(full_loc.clone(), lang)
                    .with_max_width(TOOLTIP_URL_MAX_W_PX);
                with_rocky_tooltip(
                    format!("knowledge-detail:{}:cite-{cite_idx}:loc:tooltip", detail.id),
                    TooltipPlacement::Top,
                    theme,
                    spec,
                    loc_cell,
                )
            } else {
                loc_cell.into_any_element()
            };
            let (short_quote, quote_targets) = shorten_inline_targets_text(&cite.quote);
            let quote_box = div()
                .font_family(mono_font())
                .text_size(px(11.5))
                .text_color(rgb(theme.text_primary))
                .child(short_quote.clone());
            let quote_el = targets_tooltip(
                format!(
                    "knowledge-detail:{}:cite-{cite_idx}:quote:tooltip",
                    detail.id
                ),
                theme,
                lang,
                &short_quote,
                &quote_targets,
                quote_box,
            );
            cites = cites.child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.0))
                    .p(px(8.0))
                    .rounded(px(8.0))
                    .bg(rgb(theme.bg_surface))
                    .border_hairline()
                    .border_color(theme.border_subtle)
                    .child(loc_el)
                    .child(quote_el),
            );
        }
        content = content.child(cites);
    }

    // Governance actions strictly matching `detail.allowed_actions`
    if !detail.allowed_actions.is_empty() {
        let acting = model.is_acting(&detail.id);
        let mut btn_row = div().flex().flex_wrap().gap(px(6.0));
        for &action in &detail.allowed_actions {
            let weight = match action {
                KnowledgeAction::Accept => kit::Weight::Normal,
                KnowledgeAction::Promote => kit::Weight::Normal,
                KnowledgeAction::Retire => kit::Weight::Danger,
                KnowledgeAction::NotUseful => kit::Weight::Quiet,
            };
            let label = if acting && model.acting_action(&detail.id) == Some(action) {
                knowledge_text(lang, &KnowledgeMsg::ActionWorking)
            } else {
                knowledge_text(lang, &KnowledgeMsg::ActionLabel(action))
            };
            let item_id = detail.id.clone();
            let repo_key = (!detail.repo_key.is_empty()).then(|| detail.repo_key.clone());
            btn_row = btn_row.child(
                kit::button(
                    theme,
                    SharedString::from(format!("knowledge-act:{}:{action:?}", detail.id)),
                    label,
                    weight,
                    !acting,
                    cx.listener(move |this, _, window, cx| {
                        on_action(
                            this,
                            KnowledgeUiAction::Act {
                                item_id: item_id.clone(),
                                action,
                                repo_key: repo_key.clone(),
                            },
                            window,
                            cx,
                        );
                    }),
                )
                .tab_index(0),
            );
        }

        let mut actions_sec = div()
            .flex()
            .flex_col()
            .gap(px(6.0))
            .pt(px(4.0))
            .child(section_label(
                theme,
                knowledge_text(lang, &KnowledgeMsg::InspectorSectionActions),
            ))
            .child(btn_row);

        if let Some(err) = model.action_error() {
            actions_sec = actions_sec.child(kit::error_text(theme, error_message(lang, err)));
        }
        content = content.child(actions_sec);
    }

    div()
        .id("knowledge-inspector-scroll")
        .flex_1()
        .min_h_0()
        .overflow_y_scroll()
        .child(content)
}

fn section_label(theme: &ThemePalette, text: String) -> Div {
    div()
        .text_size(px(11.0))
        .font_weight(FontWeight::MEDIUM)
        .text_color(rgb(theme.text_secondary))
        .child(text)
}

fn meta_row(theme: &ThemePalette, key: String, value: String) -> Div {
    div()
        .flex()
        .items_center()
        .justify_between()
        .gap_2()
        .text_size(px(12.0))
        .child(div().text_color(rgb(theme.text_secondary)).child(key))
        .child(div().text_color(rgb(theme.text_primary)).child(value))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn attempt_span_formats_ms_seconds_and_minutes_bilingually() {
        assert_eq!(format_span(UiLang::En, 92), "92ms");
        assert_eq!(format_span(UiLang::Id, 92), "92 ms");
        assert_eq!(format_span(UiLang::En, 4_200), "4.2s");
        assert_eq!(format_span(UiLang::Id, 4_200), "4,2 dtk");
        assert_eq!(format_span(UiLang::En, 4_000), "4s");
        assert_eq!(format_span(UiLang::En, 42_000), "42s");
        assert_eq!(format_span(UiLang::En, 65_000), "1m 5s");
        assert_eq!(format_span(UiLang::Id, 65_000), "1 mnt 5 dtk");
        assert_eq!(format_span(UiLang::En, 60_000), "1m");
        assert_eq!(local_hhmmss_ms(1_700_000_000_123).len(), 12);
        assert!(local_hhmmss_ms(1_700_000_000_123).ends_with(".123"));
    }

    #[test]
    fn utc_iso8601_ms_formats_epoch_and_known_instants() {
        assert_eq!(utc_iso8601_ms(0), "1970-01-01T00:00:00.000Z");
        assert_eq!(
            utc_iso8601_ms(1_700_000_000_000),
            "2023-11-14T22:13:20.000Z"
        );
        assert_eq!(
            utc_iso8601_ms(1_700_000_004_200),
            "2023-11-14T22:13:24.200Z"
        );
        // Leap day.
        assert_eq!(
            utc_iso8601_ms(1_709_164_800_000),
            "2024-02-29T00:00:00.000Z"
        );
    }

    #[test]
    fn attempt_texts_use_localized_outcomes_without_raw_enum_tokens() {
        use rocky_proto::knowledge::{
            AttemptKeyStrength, KnowledgeAttemptGroup, KnowledgeAttemptMeta, KnowledgeKind,
        };

        let item = KnowledgeItem {
            id: "prob-1".into(),
            kind: KnowledgeKind::Attempts,
            repo_key: "/repo".into(),
            repo_name: "repo".into(),
            title: "cache overflow".into(),
            excerpt: "3 attempts · no_later_run · npm test".into(),
            status: "failed".into(),
            tier: None,
            files: Vec::new(),
            created_ms: 1_700_000_000_000,
            updated_ms: None,
            attempt_meta: Some(KnowledgeAttemptMeta {
                attempt_count: 3,
                latest_outcome: AttemptOutcome::NoLaterRun,
                first_seen_ms: 1_700_000_000_000,
                last_seen_ms: 1_700_000_004_200,
                primary_cmd: "npm test".into(),
            }),
        };
        let (en, _) = attempt_excerpt_text(UiLang::En, &item).expect("attempt excerpt");
        assert_eq!(en, "3 attempts \u{00b7} no later run \u{00b7} npm test");
        assert!(!en.contains("no_later_run") && !en.contains("same_failure"));
        let (id, _) = attempt_excerpt_text(UiLang::Id, &item).expect("attempt excerpt");
        assert_eq!(
            id,
            "3 percobaan \u{00b7} belum dijalankan lagi \u{00b7} npm test"
        );

        let group = KnowledgeAttemptGroup {
            problem_id: "prob-1".into(),
            key_strength: AttemptKeyStrength::Output,
            primary_cmd: "npm test".into(),
            signature: vec!["Error: cache overflow".into()],
            first_seen_ms: 1_700_000_000_000,
            last_seen_ms: 1_700_000_004_200,
            total_attempts: 3,
            latest_outcome: AttemptOutcome::NoLaterRun,
            truncated_attempts: 2,
            attempts: Vec::new(),
        };
        let range_en = attempt_range_text(UiLang::En, &group);
        assert!(
            range_en.starts_with("3 attempts over 4.2s \u{00b7} last "),
            "{range_en}"
        );
        assert!(range_en.ends_with("+2 earlier"), "{range_en}");
        let range_id = attempt_range_text(UiLang::Id, &group);
        assert!(
            range_id.starts_with("3 percobaan dalam 4,2 dtk \u{00b7} terakhir "),
            "{range_id}"
        );
        assert!(range_id.ends_with("+2 lebih lama"), "{range_id}");
    }

    #[test]
    fn attempt_disclosures_start_collapsed_for_every_detail() {
        let mut model = KnowledgeModel::default();
        assert!(!model.attempts_expanded());
        assert!(!model.raw_expanded());
        model.toggle_attempts();
        assert!(model.attempts_expanded());
        model.toggle_raw_signature();
        assert!(model.raw_expanded());
        // Selecting (or clearing) any item resets both layers to collapsed.
        model.clear_selection();
        assert!(!model.attempts_expanded());
        assert!(!model.raw_expanded());
    }

    #[test]
    fn controls_fit_subbar_at_or_above_760px() {
        assert!(!knowledge_controls_fit_subbar(759.0));
        assert!(knowledge_controls_fit_subbar(760.0));
        assert!(knowledge_controls_fit_subbar(1120.0));
        assert!(!knowledge_controls_fit_subbar(f32::NAN));
    }
}
