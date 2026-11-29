//! Activity properties and recorded evidence in the right workspace column.

use gpui::prelude::*;
use gpui::{AnyElement, Context, Div, FontWeight, SharedString, div, px, rgb};

use crate::card_detail_model::{DetailModel, DetailState};
use crate::cards_model::{ActivitySummary, TooltipLine, last_path_segment};
use crate::clock::{local_hhmmss, relative_time};
use crate::i18n::{CardMsg, Msg, UiLang, card_text, tr, workspace_text};
use crate::now_model::{GraceState, LiveDetail};
use crate::ui::card_detail::{quote_label_row, related_section, timeline_section};
use crate::ui::cards_view::{CardAction, OnCardAction, activity_status};
use crate::ui::harness::{HarnessKind, harness_icon_with_theme};
use crate::ui::settings_kit as kit;
use crate::ui::sidebar::control;
use crate::ui::theme::ThemePalette;
use crate::ui::tooltip::tooltip_view;

pub(crate) const INSPECTOR_WIDTH: f32 = 380.0;

pub(crate) struct Selection<'a> {
    pub detail: Option<&'a DetailModel>,
    pub live: Option<&'a LiveDetail>,
    pub preview: Option<&'a ActivitySummary>,
    pub harness: Option<&'a str>,
    pub grace: Option<GraceState>,
}

pub(crate) fn inspector_column(theme: &ThemePalette, lang: UiLang, body: Option<Div>) -> Div {
    let column = div()
        .flex()
        .flex_col()
        .flex_none()
        .w(px(INSPECTOR_WIDTH))
        .h_full()
        .min_h_0()
        .bg(rgb(theme.bg_sidebar))
        .border_l_1()
        .border_color(rgb(theme.border_subtle));
    match body {
        Some(body) => column.child(body),
        None => column.justify_center().items_center().p_4().child(
            div()
                .text_sm()
                .text_center()
                .text_color(rgb(theme.text_secondary))
                .child(workspace_text(
                    lang,
                    "Select an activity to inspect details and diffs",
                    "Pilih aktivitas untuk melihat rincian dan perubahan",
                )),
        ),
    }
}

pub(crate) fn inspector<T: 'static>(
    theme: &'static ThemePalette,
    lang: UiLang,
    selection: Selection<'_>,
    now_ms: u64,
    cx: &mut Context<T>,
    on: OnCardAction<T>,
) -> Div {
    let ready = selection.detail.and_then(|model| match model.state() {
        DetailState::Ready(view) => Some((model, view)),
        _ => None,
    });
    let summary = selection
        .preview
        .or(selection.live.map(|live| &live.summary))
        .or(ready.map(|(_, view)| &view.summary));
    let title = summary
        .map(|s| s.title.clone())
        .unwrap_or_else(|| workspace_text(lang, "Activity details", "Rincian aktivitas").into());
    let diff = ready.and_then(|(_, view)| view.first_diff_seq());
    let header = div()
        .flex()
        .flex_col()
        .flex_none()
        .gap_2()
        .p_3()
        .border_b_1()
        .border_color(rgb(theme.border_subtle))
        .child(
            div()
                .flex()
                .items_start()
                .gap_2()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_size(px(16.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(title),
                )
                .child(
                    control(theme, "inspector-close", false)
                        .flex_none()
                        .child("×")
                        .tooltip(move |window, cx| {
                            tooltip_view(
                                theme,
                                vec![TooltipLine::text(card_text(lang, &CardMsg::CloseCard))],
                                window,
                                cx,
                            )
                        })
                        .on_click(cx.listener(move |this, _, window, cx| {
                            on(this, CardAction::BackFromDetail, window, cx)
                        })),
                ),
        )
        .child(
            div().flex().child(
                kit::button(
                    theme,
                    SharedString::from("inspector-open-diff"),
                    workspace_text(lang, "Open Diff", "Buka perubahan").into(),
                    kit::Weight::Normal,
                    diff.is_some(),
                    cx.listener(move |this, _, window, cx| {
                        if let Some(seq) = diff {
                            on(this, CardAction::OpenDiff(seq), window, cx);
                        }
                    }),
                )
                .tab_index(0),
            ),
        );
    let mut content = div().flex().flex_col().gap(px(12.0)).p_3();
    if let Some(summary) = summary {
        let files = ready.map(|(_, view)| view.file_count());
        content = content.child(properties(
            theme,
            lang,
            summary,
            selection.harness,
            selection.grace,
            files,
            now_ms,
        ));
    }
    if let Some((model, view)) = ready {
        let asked = section(
            theme,
            workspace_text(lang, "What was asked", "Yang diminta"),
        )
        .child(div().text_sm().child(view.prompt.clone()));
        let mut quotes = section(
            theme,
            workspace_text(lang, "Agent summary", "Ringkasan agen"),
        );
        for (idx, group) in view
            .groups
            .iter()
            .enumerate()
            .filter(|(_, group)| group.quote.is_some())
        {
            let display = model.quote_display(group, lang);
            quotes = quotes.child(
                div()
                    .pl_2()
                    .border_l_2()
                    .border_color(rgb(theme.border_strong))
                    .when(
                        display.translated_from.is_some() || display.translating,
                        |quote| quote.child(quote_label_row(theme, lang, idx, &display, cx, on)),
                    )
                    .child(div().text_sm().child(display.text)),
            );
        }
        if view.groups.iter().all(|group| group.quote.is_none()) {
            quotes = quotes.child(empty_text(
                theme,
                lang,
                "No summary recorded",
                "Ringkasan tidak tercatat",
            ));
        }
        let mut files = div().flex().flex_wrap().gap(px(6.0));
        for block in view.blocks() {
            let seq = block.seq;
            let name = last_path_segment(&block.path);
            let label = match &block.symbol {
                Some(symbol) => format!("{name} · {symbol}"),
                None => name,
            };
            let chip = div().max_w_full().min_w_0().truncate().child(label);
            let file = if block.diffable {
                let path = TooltipLine::text(&block.path);
                control(theme, format!("inspector-file:{seq}"), false)
                    .max_w_full()
                    .child(chip)
                    .tooltip(move |window, cx| tooltip_view(theme, vec![path.clone()], window, cx))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        on(this, CardAction::OpenDiff(seq), window, cx)
                    }))
                    .into_any_element()
            } else {
                div()
                    .max_w_full()
                    .px_2()
                    .py_1()
                    .rounded_sm()
                    .bg(rgb(theme.bg_surface_hover))
                    .text_xs()
                    .text_color(rgb(theme.text_secondary))
                    .child(chip)
                    .into_any_element()
            };
            files = files.child(file);
        }
        let files = section(
            theme,
            workspace_text(lang, "Files changed", "File yang diubah"),
        )
        .child(if view.file_count() == 0 {
            empty_text(
                theme,
                lang,
                "No file edits recorded",
                "Perubahan file tidak tercatat",
            )
        } else {
            files
        });
        content = content.child(asked).child(quotes).child(files);
        if view.timeline.is_empty() && view.sequence_line.is_none() && view.timeline_more.is_none()
        {
            content = content.child(empty_section(
                theme,
                lang,
                "Timeline",
                "Linimasa",
                "No steps recorded",
                "Langkah tidak tercatat",
            ));
        } else {
            content = content.child(timeline_section(
                theme,
                lang,
                model.card_id(),
                view.sequence_line.as_deref(),
                &view.timeline,
                view.timeline_more.as_deref(),
            ));
        }
        let earlier = model.related_rows(lang);
        content = content.child(if earlier.is_empty() {
            empty_section(
                theme,
                lang,
                "Earlier attempts",
                "Upaya sebelumnya",
                "No earlier attempts shown",
                "Tidak ada upaya sebelumnya",
            )
        } else {
            related_section(theme, lang, model.card_id(), &earlier)
        });
        content = content.child(kit::note_line(theme, view.coverage.clone()));
        if let Some(outside) = &view.outside {
            content = content.child(kit::note_line(theme, outside.clone()));
        }
    } else if let Some(live) = selection.live {
        content = content.child(live_body(theme, lang, live));
    } else {
        let message = if selection
            .detail
            .is_some_and(|d| d.state() == &DetailState::NotFound)
        {
            CardMsg::CardNotFound
        } else {
            CardMsg::Loading
        };
        content = content.child(kit::note_line(theme, card_text(lang, &message)));
    }
    let selection_id = selection
        .detail
        .map(|d| d.card_id().to_string())
        .or_else(|| selection.live.map(|live| format!("{:?}", live.summary.key)))
        .unwrap_or_default();
    div()
        .flex()
        .flex_col()
        .size_full()
        .min_h_0()
        .child(header)
        .child(
            div()
                .id(SharedString::from(format!(
                    "inspector-content:{selection_id}"
                )))
                .min_h_0()
                .flex_1()
                .overflow_y_scroll()
                .child(content),
        )
}

fn properties(
    theme: &ThemePalette,
    lang: UiLang,
    summary: &ActivitySummary,
    harness: Option<&str>,
    grace: Option<GraceState>,
    files: Option<usize>,
    now_ms: u64,
) -> Div {
    let agent = HarnessKind::from_id(harness);
    let stamp = format!(
        "{} · {}",
        relative_time(lang, now_ms, summary.updated_ms),
        local_hhmmss(summary.updated_ms)
    );
    let changes = match (files, lang) {
        (Some(1), UiLang::En) => "1 file edited".to_string(),
        (Some(n), UiLang::En) => format!("{n} files edited"),
        (Some(n), UiLang::Id) => format!("{n} file diubah"),
        (None, _) => "—".to_string(),
    };
    let rows: [(&str, AnyElement); 5] = [
        (
            "Status",
            activity_status(theme, lang, summary.status, grace).into_any_element(),
        ),
        (
            workspace_text(lang, "Agent", "Agen"),
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(harness_icon_with_theme(theme, &agent, px(16.0)))
                .child(agent.display_name())
                .into_any_element(),
        ),
        (
            workspace_text(lang, "Project", "Proyek"),
            div()
                .child(
                    summary
                        .project
                        .clone()
                        .unwrap_or_else(|| tr(lang, &Msg::UnknownRepo)),
                )
                .into_any_element(),
        ),
        (
            workspace_text(lang, "Time", "Waktu"),
            div().child(stamp).into_any_element(),
        ),
        (
            workspace_text(lang, "Changes", "Perubahan"),
            div().child(changes).into_any_element(),
        ),
    ];
    div()
        .flex()
        .flex_col()
        .gap_2()
        .p_2()
        .rounded(px(8.0))
        .bg(rgb(theme.bg_surface))
        .border_1()
        .border_color(rgb(theme.border_subtle))
        .text_xs()
        .children(rows.into_iter().map(|(label, value)| {
            div()
                .flex()
                .items_start()
                .gap_2()
                .child(
                    div()
                        .w(px(68.0))
                        .flex_none()
                        .text_color(rgb(theme.text_secondary))
                        .child(label),
                )
                .child(div().flex_1().min_w_0().child(value))
        }))
}

pub(crate) fn live_body(theme: &ThemePalette, lang: UiLang, live: &LiveDetail) -> Div {
    let asked = section(
        theme,
        workspace_text(lang, "What was asked", "Yang diminta"),
    )
    .child(div().text_sm().child(live.prompt.clone()));
    let note = live.status_note.as_ref().map(|note| {
        section(
            theme,
            workspace_text(lang, "Activity note", "Catatan aktivitas"),
        )
        .child(div().text_sm().child(note.clone()))
    });
    let mut timeline = section(theme, workspace_text(lang, "Timeline", "Linimasa"));
    for (at, step) in &live.steps {
        timeline = timeline.child(
            div()
                .flex()
                .items_start()
                .gap_2()
                .text_xs()
                .child(
                    div()
                        .flex_none()
                        .text_color(rgb(theme.text_secondary))
                        .child(local_hhmmss(*at)),
                )
                .child(div().min_w_0().child(step.clone())),
        );
    }
    if live.steps.is_empty() {
        timeline = timeline.child(empty_text(
            theme,
            lang,
            "No steps recorded",
            "Langkah tidak tercatat",
        ));
    }
    div()
        .flex()
        .flex_col()
        .gap_3()
        .child(asked)
        .children(note)
        .child(empty_section(
            theme,
            lang,
            "Files changed",
            "File yang diubah",
            "No file edits recorded",
            "Perubahan file tidak tercatat",
        ))
        .child(timeline)
        .child(empty_section(
            theme,
            lang,
            "Earlier attempts",
            "Upaya sebelumnya",
            "No earlier attempts shown",
            "Tidak ada upaya sebelumnya",
        ))
}

fn section(theme: &ThemePalette, label: &str) -> Div {
    div()
        .flex()
        .flex_col()
        .gap_1()
        .pt_2()
        .border_t_1()
        .border_color(rgb(theme.border_subtle))
        .child(
            div()
                .text_xs()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(rgb(theme.text_secondary))
                .child(label.to_string()),
        )
}

fn empty_section(
    theme: &ThemePalette,
    lang: UiLang,
    title: &str,
    title_id: &str,
    en: &str,
    id: &str,
) -> Div {
    section(theme, workspace_text(lang, title, title_id)).child(empty_text(theme, lang, en, id))
}

fn empty_text(theme: &ThemePalette, lang: UiLang, en: &str, id: &str) -> Div {
    div()
        .text_xs()
        .text_color(rgb(theme.text_secondary))
        .child(workspace_text(lang, en, id).to_string())
}
