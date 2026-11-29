//! Search and grouped Activity cards.

use gpui::prelude::*;
use gpui::{
    Context, Div, FocusHandle, FontWeight, KeyDownEvent, SharedString, Stateful, Window, div, px,
    rgb,
};
use rocky_proto::pipe::AgentKey;

use crate::cards_model::{ActivityId, ActivityRow, FileChip, StatusFilter};
use crate::clock::relative_time;
use crate::i18n::{CardMsg, Msg, UiLang, card_text, tr, workspace_text};
use crate::now_model::GraceState;
use crate::search_input::SearchInput;
use crate::ui::harness::{HarnessKind, harness_icon_with_theme};
use crate::ui::settings_kit as kit;
use crate::ui::sidebar::{
    OnWorkspaceAction, count_badge, filter_label, group_color, status_filters,
};
use crate::ui::status::{dot_el, status_pill};
use crate::ui::theme::ThemePalette;
use crate::ui::tooltip::{mono_font, tooltip_view};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CardAction {
    FocusSearch,
    OpenDetail(String),
    OpenLive(AgentKey),
    LoadMore,
    BackFromDetail,
    OpenDiff(u32),
    BackFromDiff,
    DiffPage(u32),
    ToggleOriginal(String),
}

pub type OnCardAction<T> = fn(&mut T, CardAction, &mut Window, &mut Context<T>);
pub type OnSearchKey<T> = fn(&mut T, &KeyDownEvent, &mut Context<T>);

pub(crate) struct Activity<'a> {
    pub lang: UiLang,
    pub title: String,
    pub rows: &'a [ActivityRow],
    pub selected: Option<&'a ActivityId>,
    pub filter: StatusFilter,
    pub search: &'a SearchInput,
    pub search_focus: &'a FocusHandle,
    pub loading: bool,
    pub empty: CardMsg,
    pub has_more: bool,
    pub now_ms: u64,
}

pub(crate) fn cards_section<T: 'static>(
    theme: &'static ThemePalette,
    data: Activity<'_>,
    cx: &mut Context<T>,
    on_card: OnCardAction<T>,
    on_search: OnSearchKey<T>,
    on_workspace: OnWorkspaceAction<T>,
) -> Div {
    let lang = data.lang;
    let mut section = div().flex().flex_col().gap(px(16.0)).child(
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        div()
                            .text_size(px(21.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .min_w_0()
                            .child(data.title.clone()),
                    )
                    .child(search_box(theme, &data, cx, on_card, on_search)),
            )
            .child(div().id("activity-filters").child(status_filters(
                theme,
                lang,
                data.rows,
                Some(data.filter),
                false,
                cx,
                on_workspace,
            ))),
    );

    let mut empty = true;
    for group in StatusFilter::GROUPS {
        if data.filter != StatusFilter::All && data.filter != group {
            continue;
        }
        let rows: Vec<_> = data
            .rows
            .iter()
            .filter(|row| group.matches(row.summary.status))
            .collect();
        if rows.is_empty() {
            continue;
        }
        empty = false;
        let color = group_color(theme, group);
        let mut group_rows = div()
            .id(SharedString::from(format!("activity-group:{group:?}")))
            .flex()
            .flex_col()
            .gap(px(8.0))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(dot_el(color))
                    .child(
                        div()
                            .text_sm()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(filter_label(lang, group)),
                    )
                    .child(count_badge(theme, color, rows.len())),
            );
        for row in rows {
            group_rows = group_rows.child(activity_card(theme, &data, row, cx, on_card));
        }
        section = section.child(group_rows);
    }

    if empty {
        let copy = if !data.loading
            && (!data.search.text.is_empty() || data.filter != StatusFilter::All)
        {
            workspace_text(
                lang,
                "No matching activity",
                "Tidak ada aktivitas yang cocok",
            )
            .into()
        } else {
            card_text(lang, &data.empty)
        };
        section = section.child(
            div()
                .p_3()
                .rounded(px(10.0))
                .border_1()
                .border_color(rgb(theme.border_subtle))
                .bg(rgb(theme.bg_surface))
                .text_sm()
                .text_color(rgb(theme.text_secondary))
                .child(copy),
        );
    }

    if data.has_more {
        let label = if data.loading {
            CardMsg::Loading
        } else {
            CardMsg::LoadMore
        };
        section = section.child(div().flex().child(kit::button(
            theme,
            SharedString::from("cards-load-more"),
            card_text(lang, &label),
            kit::Weight::Normal,
            !data.loading,
            cx.listener(move |this, _, window, cx| on_card(this, CardAction::LoadMore, window, cx)),
        )));
    }
    section
}

fn search_box<T: 'static>(
    theme: &ThemePalette,
    data: &Activity<'_>,
    cx: &mut Context<T>,
    on_action: OnCardAction<T>,
    on_search_key: OnSearchKey<T>,
) -> Stateful<Div> {
    let (display, color) = if data.search.text.is_empty() {
        (
            card_text(data.lang, &CardMsg::SearchPlaceholder),
            theme.text_secondary,
        )
    } else {
        (data.search.text.clone(), theme.text_primary)
    };
    div()
        .id("cards-search")
        .track_focus(data.search_focus)
        .tab_index(0)
        .flex()
        .items_center()
        .gap_2()
        .w(px(190.0))
        .max_w_full()
        .py(px(5.0))
        .px(px(10.0))
        .rounded(px(6.0))
        .bg(rgb(theme.bg_surface))
        .border_1()
        .border_color(rgb(theme.border_subtle))
        .focus(|s| s.border_color(rgb(theme.accent)))
        .text_size(px(12.5))
        .cursor_text()
        .on_click(cx.listener(move |this, _, window, cx| {
            on_action(this, CardAction::FocusSearch, window, cx)
        }))
        .on_key_down(cx.listener(move |this, ev, _, cx| on_search_key(this, ev, cx)))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_color(rgb(color))
                .child(display),
        )
        .child(
            div()
                .flex_none()
                .px_1()
                .rounded_sm()
                .bg(rgb(theme.bg_surface_hover))
                .text_color(rgb(theme.text_secondary))
                .child("/"),
        )
}

pub(crate) fn activity_status(
    theme: &ThemePalette,
    lang: UiLang,
    status: rocky_proto::pipe::Status,
    grace: Option<GraceState>,
) -> Div {
    let Some(grace) = grace else {
        return status_pill(theme, lang, status);
    };
    div()
        .py(px(2.0))
        .px(px(7.0))
        .rounded_full()
        .flex_none()
        .whitespace_nowrap()
        .bg(rgb(theme.bg_surface_hover))
        .text_color(rgb(theme.text_secondary))
        .text_size(px(10.5))
        .child(match grace {
            GraceState::JustFinished => workspace_text(lang, "Just finished", "Baru selesai"),
            GraceState::Offline => workspace_text(lang, "Offline", "Luring"),
        })
}

fn activity_card<T: 'static>(
    theme: &'static ThemePalette,
    data: &Activity<'_>,
    row: &ActivityRow,
    cx: &mut Context<T>,
    on_action: OnCardAction<T>,
) -> Stateful<Div> {
    let row_id = format!("{:?}", row.id);
    let selected = data.selected == Some(&row.id);
    let lang = data.lang;
    let summary = &row.summary;
    let action = match &row.id {
        ActivityId::Card(id) => CardAction::OpenDetail(id.clone()),
        ActivityId::Live(key) => CardAction::OpenLive(key.clone()),
    };
    let mut card = div()
        .id(SharedString::from(format!("activity:{row_id}")))
        .tab_index(0)
        .flex()
        .flex_col()
        .gap(px(8.0))
        .p_3()
        .rounded(px(10.0))
        .bg(rgb(theme.bg_surface))
        .border_1()
        .border_color(rgb(if selected {
            theme.accent
        } else {
            theme.border_subtle
        }))
        .cursor_pointer()
        .hover(|s| s.bg(rgb(theme.bg_surface_hover)))
        .focus(|s| s.border_color(rgb(theme.accent)))
        .on_click(
            cx.listener(move |this, _, window, cx| on_action(this, action.clone(), window, cx)),
        )
        .child(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap_2()
                .child(harness_icon_with_theme(
                    theme,
                    &HarnessKind::from_id(row.harness.as_deref()),
                    px(16.0),
                ))
                .child(activity_status(theme, lang, summary.status, row.grace))
                .child(div().flex_1())
                .child(
                    div()
                        .flex_none()
                        .text_xs()
                        .text_color(rgb(theme.text_secondary))
                        .child(relative_time(lang, data.now_ms, summary.updated_ms)),
                ),
        )
        .child(
            div()
                .font_weight(FontWeight::SEMIBOLD)
                .text_sm()
                .text_color(rgb(if row.grace.is_some() {
                    theme.text_secondary
                } else {
                    theme.text_primary
                }))
                .child(summary.title.clone()),
        );

    let mut tags = div().flex().flex_wrap().items_center().gap(px(6.0)).child(
        div()
            .max_w_full()
            .px(px(6.0))
            .py(px(1.0))
            .rounded(px(4.0))
            .truncate()
            .bg(rgb(theme.bg_sidebar))
            .text_xs()
            .text_color(rgb(theme.text_secondary))
            .child(
                summary
                    .project
                    .clone()
                    .unwrap_or_else(|| tr(lang, &Msg::UnknownRepo)),
            ),
    );
    for (i, chip) in row.files.iter().enumerate() {
        tags = tags.child(file_chip(theme, &row_id, i, chip));
    }
    if row.files_more > 0 {
        tags = tags.child(
            div()
                .text_xs()
                .text_color(rgb(theme.text_secondary))
                .child(card_text(
                    lang,
                    &CardMsg::FlowMoreFiles { n: row.files_more },
                )),
        );
    }
    card = card.child(tags);
    card
}

/// A changed file: its name, `×n` when edited more than once, red with ▲
/// when an edit is important, and blue-tinted when it matches the search.
fn file_chip(
    theme: &'static ThemePalette,
    card_id: &str,
    idx: usize,
    chip: &FileChip,
) -> Stateful<Div> {
    let mut el = div()
        .id(SharedString::from(format!("card-file:{card_id}:{idx}")))
        .flex()
        .items_center()
        .gap(px(4.0))
        .px(px(6.0))
        .py(px(1.0))
        .rounded(px(4.0))
        .bg(rgb(if chip.matched {
            theme.bg_selected
        } else {
            theme.bg_surface_hover
        }))
        .font_family(mono_font())
        .text_size(px(12.0))
        .text_color(rgb(if chip.high {
            theme.diff_del_fg
        } else {
            theme.text_primary
        }));
    if chip.high {
        el = el.child("\u{25b2}");
    }
    el = el
        .max_w_full()
        .child(div().min_w_0().truncate().child(chip.name.clone()));
    if chip.edits > 1 {
        el = el.child(
            div()
                .text_color(rgb(theme.text_secondary))
                .child(format!("\u{00d7}{}", chip.edits)),
        );
    }
    if !chip.tooltip.is_empty() {
        let lines = chip.tooltip.clone();
        el = el.tooltip(move |window, cx| tooltip_view(theme, lines.clone(), window, cx));
    }
    el
}
