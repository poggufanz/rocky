//! Activity properties and recorded evidence in the right workspace column.

use std::collections::HashMap;

use gpui::prelude::*;
use gpui::{AnyElement, Context, Div, FontWeight, SharedString, Svg, div, px, rgb, svg};

use crate::card_detail_model::{DetailModel, DetailState, DetailView, FooterSummary};
use crate::cards_model::{ActivitySummary, TooltipLine};
use crate::clock::{local_hhmmss, relative_time};
use crate::i18n::{CardMsg, Msg, UiLang, card_text, tr, workspace_text};
use crate::now_model::{GraceState, LiveDetail};
use crate::ui::card_detail::{SectionInset, quote_label_row, related_section, timeline_section};
use crate::ui::cards_view::{CardAction, OnCardAction, activity_status};
use crate::ui::harness::{HarnessKind, harness_icon_with_theme};
use crate::ui::modal::modal_title;
use crate::ui::motion;
use crate::ui::settings_kit as kit;
use crate::ui::sidebar::control;
use crate::ui::theme::{HairlineExt, ThemePalette};
use crate::ui::tooltip::{
    TOOLTIP_URL_MAX_W_PX, TooltipPlacement, TooltipSpec, TooltipTone, live_tooltip,
    live_tooltip_spec, mono_font, rocky_tooltip, via_cmd_badge, with_rocky_tooltip,
};
use crate::ui::url_label::{
    InlineTextStyle, TOOLTIP_URL_WRAP_COLS, compact_path_title, format_repo_display, format_url,
    inline_url_or_path_text, repo_tooltip_spec, shorten_inline_targets_text, url_chip,
    wrap_url_for_tooltip,
};

pub(crate) const INSPECTOR_WIDTH: f32 = 390.0;
const CARD_INSET: f32 = 12.0;
pub(crate) const INSPECTOR_SLOT_WIDTH: f32 = INSPECTOR_WIDTH + 2.0 * CARD_INSET;
const CARD_RADIUS: f32 = 9.0;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FileDiffLink {
    pub seq: u32,
    pub label: String,
    pub tooltip: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FileRow {
    pub path: String,
    pub tooltip: String,
    pub via_cmd: bool,
    pub diffs: Vec<FileDiffLink>,
}

/// Groups edit blocks by file path (first-seen order) while keeping every diffable block reachable.
pub(crate) fn file_rows(view: &DetailView, stale: bool, lang: UiLang) -> Vec<FileRow> {
    struct Entry {
        path: String,
        first_head: String,
        block_count: usize,
        via_cmd: bool,
        diffs: Vec<(u32, String)>,
    }

    let mut entries: Vec<Entry> = Vec::new();
    let mut index_by_path: HashMap<&str, usize> = HashMap::new();

    for block in view.blocks() {
        let idx = if let Some(&idx) = index_by_path.get(block.path.as_str()) {
            idx
        } else {
            let idx = entries.len();
            index_by_path.insert(block.path.as_str(), idx);
            entries.push(Entry {
                path: block.path.clone(),
                first_head: block.head.clone(),
                block_count: 0,
                via_cmd: false,
                diffs: Vec::new(),
            });
            idx
        };
        let entry = &mut entries[idx];
        entry.block_count += 1;
        entry.via_cmd |= block.via_cmd;
        if block.diffable && !stale {
            entry.diffs.push((block.seq, block.head.clone()));
        }
    }

    let diff_word = workspace_text(lang, "Diff", "Diff");
    entries
        .into_iter()
        .map(|entry| {
            let tooltip = if entry.block_count == 1 {
                entry.first_head
            } else {
                entry.path.clone()
            };
            let multi = entry.diffs.len() > 1;
            let diffs = entry
                .diffs
                .into_iter()
                .enumerate()
                .map(|(i, (seq, head))| FileDiffLink {
                    seq,
                    label: if multi {
                        card_text(lang, &CardMsg::DiffNumbered { n: i + 1 })
                    } else {
                        diff_word.to_string()
                    },
                    tooltip: head,
                })
                .collect();
            FileRow {
                path: entry.path,
                tooltip,
                via_cmd: entry.via_cmd,
                diffs,
            }
        })
        .collect()
}

fn file_diff_actions() -> Div {
    div()
        .flex()
        .flex_wrap()
        .min_w_0()
        .max_w_full()
        .items_center()
        .gap(px(4.0))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FooterIconCount {
    pub icon: &'static str,
    pub count: usize,
}

pub(crate) fn footer_icon_counts(summary: &FooterSummary) -> [FooterIconCount; 2] {
    [
        FooterIconCount {
            icon: "icons/file.svg",
            count: summary.files,
        },
        FooterIconCount {
            icon: "icons/event.svg",
            count: summary.events,
        },
    ]
}

pub(crate) struct Selection<'a> {
    pub detail: Option<&'a DetailModel>,
    pub live: Option<&'a LiveDetail>,
    pub preview: Option<&'a ActivitySummary>,
    pub harness: Option<&'a str>,
    pub grace: Option<GraceState>,
    pub inbox_banner: Option<AnyElement>,
}

fn side_slot(theme: &ThemePalette) -> Div {
    div()
        .flex()
        .flex_col()
        .flex_none()
        .w(px(INSPECTOR_SLOT_WIDTH))
        .h_full()
        .min_h_0()
        .p(px(CARD_INSET))
        .bg(rgb(theme.bg_canvas))
}

fn evidence_card_shell(theme: &ThemePalette) -> Div {
    div()
        .flex()
        .flex_col()
        .flex_1()
        .w(px(INSPECTOR_WIDTH))
        .min_h_0()
        .min_w_0()
        .bg(rgb(theme.bg_elevated))
        .border_hairline()
        .border_color(theme.border_subtle)
        .rounded(px(CARD_RADIUS))
        .shadow(vec![theme.card_shadow()])
        .overflow_hidden()
}

pub(crate) fn inspector_column<T: 'static>(
    theme: &'static ThemePalette,
    lang: UiLang,
    body: Option<(String, Div)>,
    cx: &mut Context<T>,
    on: OnCardAction<T>,
) -> Div {
    let card = evidence_card_shell(theme);
    let card = match body {
        Some((key, body)) => card.child(motion::evidence_fade(
            body,
            SharedString::from(format!("evidence-fade:{key}")),
        )),
        None => card
            .child(
                div()
                    .flex()
                    .justify_end()
                    .p_3()
                    .child(close_button(theme, lang, cx, on)),
            )
            .child(
                div()
                    .flex()
                    .flex_1()
                    .items_center()
                    .justify_center()
                    .p_4()
                    .child(inspector_hint(theme, lang)),
            ),
    };
    side_slot(theme).child(card)
}

pub(crate) fn inspector_hint(theme: &ThemePalette, lang: UiLang) -> Div {
    div()
        .text_size(px(13.5))
        .text_center()
        .text_color(rgb(theme.text_secondary))
        .child(workspace_text(
            lang,
            "Select an activity to inspect details and diffs",
            "Pilih aktivitas untuk melihat rincian dan perubahan",
        ))
}

fn icon(path: &'static str, size_px: f32, color: u32) -> Svg {
    svg()
        .path(path)
        .size(px(size_px))
        .flex_shrink_0()
        .text_color(rgb(color))
}

fn close_button<T: 'static>(
    theme: &'static ThemePalette,
    lang: UiLang,
    cx: &mut Context<T>,
    on: OnCardAction<T>,
) -> impl IntoElement {
    let button = control(theme, "inspector-close", false)
        .flex_none()
        .min_w(px(24.0))
        .justify_center()
        .child("×")
        .on_click(cx.listener(move |this, _, window, cx| {
            on(this, CardAction::BackFromDetail, window, cx);
        }));
    with_rocky_tooltip(
        "inspector-close:tooltip",
        TooltipPlacement::Bottom,
        theme,
        TooltipSpec::text(card_text(lang, &CardMsg::CloseCard)).with_shortcut("Esc"),
        button,
    )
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
    let diff = ready
        .filter(|(model, _)| !model.revision_is_stale())
        .and_then(|(_, view)| view.first_diff_seq());

    let (short_title, title_urls) = shorten_inline_targets_text(&title);
    let header_title_box = div()
        .id("inspector-header-title")
        .flex_1()
        .min_w_0()
        .child(modal_title(theme, short_title.clone()));
    let header_title_el = if !title_urls.is_empty() {
        let mut spec = TooltipSpec::text(short_title).with_max_width(TOOLTIP_URL_MAX_W_PX);
        for target in title_urls.iter().take(2) {
            spec = spec.with_mono(wrap_url_for_tooltip(
                &target.tooltip_url,
                TOOLTIP_URL_WRAP_COLS,
            ));
        }
        spec = spec.with_copy_targets(
            title_urls.iter().map(|t| t.tooltip_url.clone()).collect(),
            lang,
        );
        with_rocky_tooltip(
            "inspector-header-title:tooltip",
            TooltipPlacement::Bottom,
            theme,
            spec,
            header_title_box,
        )
    } else {
        header_title_box.into_any_element()
    };

    // 1. Header: title via modal_title, close, View full diff (d).
    let header = div()
        .flex()
        .flex_col()
        .flex_none()
        .gap_2()
        .p_3()
        .border_b_hairline()
        .border_color(theme.border_subtle)
        .child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(header_title_el)
                .child(close_button(theme, lang, cx, on)),
        )
        .child(div().flex().child({
            let diff_tip =
                TooltipLine::text(format!("{} (d)", card_text(lang, &CardMsg::ViewFullDiff)));
            let button = kit::button(
                theme,
                SharedString::from("inspector-open-diff"),
                card_text(lang, &CardMsg::ViewFullDiff),
                kit::Weight::Normal,
                diff.is_some(),
                cx.listener(move |this, _, window, cx| {
                    if let Some(seq) = diff {
                        on(this, CardAction::OpenDiff(seq), window, cx);
                    }
                }),
            )
            .min_h(px(24.0));
            rocky_tooltip(
                "inspector-open-diff:tooltip",
                TooltipPlacement::Bottom,
                theme,
                vec![diff_tip],
                button,
            )
        }));

    let mut content = div().flex().flex_col().gap(px(12.0)).p_3();

    // 1b. Optional Inbox Risky Change action strip when opened from Lane 1.
    if let Some(banner) = selection.inbox_banner {
        content = content.child(banner);
    }

    // 2. Properties.
    if let Some(summary) = summary {
        let files = ready.map(|(_, view)| view.file_count_text(lang));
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

    let mut footer = None;
    if let Some((model, view)) = ready {
        // 3. What was asked.
        let asked = section(
            theme,
            workspace_text(lang, "What was asked", "Yang diminta"),
        )
        .child(inline_url_or_path_text(
            &format!("inspector-prompt:{}", model.card_id()),
            theme,
            lang,
            &view.prompt,
            InlineTextStyle::body(13.5, theme.text_primary),
        ));
        content = content.child(asked);

        // 4. Recorded timeline (existing timeline_section, preserving run highlights).
        let sequence = view
            .sequence_line
            .as_deref()
            .zip(view.sequence_command.as_deref());
        if view.timeline.is_empty() && sequence.is_none() && view.timeline_more.is_none() {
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
                sequence,
                &view.timeline,
                view.timeline_more.as_deref(),
                SectionInset::Panel,
            ));
        }

        // 5. Files: one row per path with file.svg, mono path via one_line, and Diff button(s) when diffable.
        let mut file_list = div().flex().flex_col().gap(px(6.0));
        for (row_idx, file) in file_rows(view, model.revision_is_stale(), lang)
            .into_iter()
            .enumerate()
        {
            let display_path =
                compact_path_title(&file.path).map_or_else(|| file.path.clone(), |t| t.short_title);
            let mut file_spec = if file.tooltip != file.path {
                TooltipSpec::text(file.tooltip.clone())
                    .with_mono(wrap_url_for_tooltip(&file.path, TOOLTIP_URL_WRAP_COLS))
            } else if display_path != file.path {
                TooltipSpec::text(display_path.clone())
                    .with_mono(wrap_url_for_tooltip(&file.path, TOOLTIP_URL_WRAP_COLS))
            } else {
                TooltipSpec::mono(wrap_url_for_tooltip(&file.path, TOOLTIP_URL_WRAP_COLS))
            };
            file_spec = file_spec
                .with_copy_target(file.path.clone(), lang)
                .with_max_width(TOOLTIP_URL_MAX_W_PX);
            let path_cell = live_tooltip_spec(
                format!("inspector-file-path:{row_idx}:tooltip"),
                theme,
                file_spec,
                div()
                    .id(SharedString::from(format!("inspector-file-path:{row_idx}")))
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
            let mut row = div()
                .flex()
                .flex_wrap()
                .w_full()
                .items_center()
                .justify_between()
                .gap(px(8.0))
                .min_w_0()
                .px(px(8.0))
                .py(px(6.0))
                .rounded(px(6.0))
                .bg(rgb(theme.bg_surface))
                .border_hairline()
                .border_color(theme.border_subtle)
                .child(
                    div()
                        .flex()
                        .flex_1()
                        .min_w(px(120.0))
                        .items_center()
                        .gap(px(6.0))
                        .child(icon("icons/file.svg", 14.0, theme.text_secondary))
                        .child(div().flex_1().min_w_0().child(path_cell))
                        .when(file.via_cmd, |left| left.child(via_cmd_badge(theme, lang))),
                );
            if !file.diffs.is_empty() {
                let mut actions = file_diff_actions();
                for diff_link in file.diffs {
                    let seq = diff_link.seq;
                    let tip = TooltipLine::text(diff_link.tooltip);
                    let btn = kit::button(
                        theme,
                        SharedString::from(format!("inspector-file:{seq}")),
                        diff_link.label,
                        kit::Weight::Normal,
                        true,
                        cx.listener(move |this, _, window, cx| {
                            on(this, CardAction::OpenDiff(seq), window, cx);
                        }),
                    )
                    .min_h(px(24.0))
                    .min_w(px(24.0));
                    actions = actions.child(live_tooltip(
                        format!("inspector-file:{seq}:tooltip"),
                        theme,
                        vec![tip],
                        btn,
                    ));
                }
                row = row.child(actions);
            }
            file_list = file_list.child(row);
        }
        let files = section(
            theme,
            workspace_text(lang, "Files changed", "File yang diubah"),
        )
        .child(if let Some(empty) = view.file_empty_text(lang) {
            empty_text(theme, empty)
        } else {
            file_list
        });
        content = content.child(files);

        // 6. Recorded by Rocky / Direkam oleh Rocky: box with shield.svg wrapping coverage and outside.
        content = content.child(recorded_box(
            theme,
            lang,
            &view.coverage,
            view.outside.as_deref(),
        ));

        // 7. Agent quotes under the existing label with quote.svg.
        let mut quotes = section_with_icon(
            theme,
            "icons/quote.svg",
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
                    .child(inline_url_or_path_text(
                        &format!("inspector-quote:{}:{idx}", model.card_id()),
                        theme,
                        lang,
                        &display.text,
                        InlineTextStyle::body(13.5, theme.text_primary),
                    )),
            );
        }
        if view.groups.iter().all(|group| group.quote.is_none()) {
            quotes = quotes.child(empty_text(
                theme,
                workspace_text(lang, "No summary recorded", "Ringkasan tidak tercatat"),
            ));
        }
        content = content.child(quotes);

        // 8. Related.
        let earlier = model.related_rows(lang);
        content = content.child(if earlier.is_empty() {
            empty_attempts(theme, lang)
        } else {
            related_section(theme, lang, model.card_id(), &earlier, SectionInset::Panel)
        });

        // 9. Footer: file.svg + count and event.svg + count, with footer_tooltip.
        footer = Some(evidence_footer(theme, view.footer_summary(lang)));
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
        .children(footer)
}

fn recorded_by_rocky_label(lang: UiLang) -> &'static str {
    workspace_text(lang, "Recorded by Rocky", "Direkam oleh Rocky")
}

fn recorded_box(theme: &ThemePalette, lang: UiLang, coverage: &str, outside: Option<&str>) -> Div {
    let mut box_el = div()
        .flex()
        .flex_col()
        .gap(px(6.0))
        .p(px(10.0))
        .rounded(px(8.0))
        .bg(rgb(theme.bg_surface))
        .border_hairline()
        .border_color(theme.border_subtle)
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(6.0))
                .child(icon("icons/shield.svg", 14.0, theme.text_secondary))
                .child(
                    div()
                        .text_size(px(12.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(rgb(theme.text_primary))
                        .child(recorded_by_rocky_label(lang)),
                ),
        )
        .child(kit::note_line(theme, coverage.to_string()));
    if let Some(outside) = outside {
        box_el = box_el.child(kit::note_line(theme, outside.to_string()));
    }
    box_el
}

fn evidence_footer(theme: &'static ThemePalette, summary: FooterSummary) -> Div {
    let mut counts = div()
        .id("inspector-footer-counts")
        .flex()
        .items_center()
        .gap(px(12.0))
        .min_h(px(24.0));
    for item in footer_icon_counts(&summary) {
        counts = counts.child(
            div()
                .flex()
                .items_center()
                .gap(px(4.0))
                .child(icon(item.icon, 12.5, theme.text_secondary))
                .child(
                    div()
                        .font_family(mono_font())
                        .text_size(px(11.5))
                        .text_color(rgb(theme.text_secondary))
                        .child(item.count.to_string()),
                ),
        );
    }
    div()
        .flex()
        .flex_none()
        .items_center()
        .border_t_hairline()
        .border_color(theme.border_subtle)
        .px_3()
        .py(px(6.0))
        .child(live_tooltip(
            "inspector-footer-counts:tooltip",
            theme,
            vec![TooltipLine::text(summary.tooltip)],
            counts,
        ))
}

fn properties(
    theme: &'static ThemePalette,
    lang: UiLang,
    summary: &ActivitySummary,
    harness: Option<&str>,
    grace: Option<GraceState>,
    files: Option<String>,
    now_ms: u64,
) -> Div {
    let agent = HarnessKind::from_id(harness);
    let stamp = format!(
        "{} · {}",
        relative_time(lang, now_ms, summary.updated_ms),
        local_hhmmss(summary.updated_ms)
    );
    let changes = files.unwrap_or_else(|| "—".to_string());
    let repo_locator = summary
        .project_locator
        .as_deref()
        .or(Some(summary.project_id.0.as_str()));
    let project_el: AnyElement = if let Some(url_target) = summary
        .project
        .as_deref()
        .and_then(format_url)
        .or_else(|| repo_locator.and_then(format_url))
    {
        url_chip(
            "inspector-prop-project-url",
            theme,
            lang,
            &url_target,
            TooltipPlacement::Top,
            12.0,
        )
    } else if let Some(display) =
        format_repo_display(summary.project.as_deref(), repo_locator, false)
    {
        let label_el = div()
            .id("inspector-prop-project")
            .min_w_0()
            .truncate()
            .child(display.label.clone());
        if let Some(target) = display.tooltip_target.as_deref() {
            with_rocky_tooltip(
                "inspector-prop-project:tooltip",
                TooltipPlacement::Top,
                theme,
                repo_tooltip_spec(
                    display.context_title,
                    Some(target),
                    TooltipTone::Neutral,
                    lang,
                ),
                label_el,
            )
        } else {
            label_el.into_any_element()
        }
    } else {
        div().child(tr(lang, &Msg::UnknownRepo)).into_any_element()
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
        (workspace_text(lang, "Project", "Proyek"), project_el),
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
        .border_hairline()
        .border_color(theme.border_subtle)
        .text_size(px(12.0))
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
                .child(summary_value_cell(value))
        }))
}

fn summary_value_cell(value: AnyElement) -> Div {
    div().flex().items_start().flex_1().min_w_0().child(value)
}

pub(crate) fn live_files_notice(lang: UiLang, grace: Option<GraceState>) -> &'static str {
    match grace {
        None => workspace_text(
            lang,
            "File changes appear once the turn finishes.",
            "Perubahan file muncul setelah giliran selesai.",
        ),
        Some(GraceState::JustFinished) => {
            workspace_text(lang, "Recording file changes…", "Mencatat perubahan file…")
        }
        Some(GraceState::Stopped | GraceState::Offline) => workspace_text(
            lang,
            "File changes are recorded when a turn completes.",
            "Perubahan file tercatat saat giliran selesai.",
        ),
    }
}

pub(crate) fn live_body(theme: &'static ThemePalette, lang: UiLang, live: &LiveDetail) -> Div {
    let live_id = format!(
        "{}:{}",
        live.summary.key.session_id, live.summary.key.agent_id
    );
    let asked = section(
        theme,
        workspace_text(lang, "What was asked", "Yang diminta"),
    )
    .child(inline_url_or_path_text(
        &format!("live-prompt:{live_id}"),
        theme,
        lang,
        &live.prompt,
        InlineTextStyle::body(13.5, theme.text_primary),
    ));
    let note = live.status_note.as_ref().map(|note| {
        section(
            theme,
            workspace_text(lang, "Activity note", "Catatan aktivitas"),
        )
        .child(inline_url_or_path_text(
            &format!("live-note:{live_id}"),
            theme,
            lang,
            note,
            InlineTextStyle::body(13.5, theme.text_primary),
        ))
    });
    let mut timeline = section(theme, workspace_text(lang, "Timeline", "Linimasa"));
    for (at, step) in live.steps.iter().flatten() {
        timeline = timeline.child(
            div()
                .flex()
                .items_start()
                .gap_2()
                .text_size(px(12.0))
                .child(
                    div()
                        .flex_none()
                        .font_family(mono_font())
                        .text_size(px(11.5))
                        .text_color(rgb(theme.text_secondary))
                        .child(local_hhmmss(*at)),
                )
                .child(div().min_w_0().child(step.clone())),
        );
    }
    if let Some(notice) = live.timeline_notice(lang) {
        timeline = timeline.child(empty_text(theme, notice));
    }
    div()
        .flex()
        .flex_col()
        .gap_3()
        .child(asked)
        .children(note)
        .child(timeline)
        .child(
            section(
                theme,
                workspace_text(lang, "Files changed", "File yang diubah"),
            )
            .child(empty_text(theme, live_files_notice(lang, live.grace))),
        )
        .child(empty_attempts(theme, lang))
}

fn empty_attempts(theme: &ThemePalette, lang: UiLang) -> Div {
    section(theme, &card_text(lang, &CardMsg::RelatedHeading))
        .child(empty_text(theme, card_text(lang, &CardMsg::RelatedEmpty)))
}

fn section(theme: &ThemePalette, label: &str) -> Div {
    div()
        .flex()
        .flex_col()
        .gap_1()
        .pt_2()
        .border_t_hairline()
        .border_color(theme.border_subtle)
        .child(
            div()
                .text_size(px(12.0))
                .font_weight(FontWeight::MEDIUM)
                .text_color(rgb(theme.text_secondary))
                .child(label.to_string()),
        )
}

fn section_with_icon(theme: &ThemePalette, icon_path: &'static str, label: &str) -> Div {
    div()
        .flex()
        .flex_col()
        .gap_1()
        .pt_2()
        .border_t_hairline()
        .border_color(theme.border_subtle)
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(6.0))
                .child(icon(icon_path, 14.0, theme.text_secondary))
                .child(
                    div()
                        .text_size(px(12.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(rgb(theme.text_secondary))
                        .child(label.to_string()),
                ),
        )
}

fn empty_section(
    theme: &ThemePalette,
    lang: UiLang,
    title: &str,
    title_id: &str,
    en: &'static str,
    id: &'static str,
) -> Div {
    section(theme, workspace_text(lang, title, title_id))
        .child(empty_text(theme, workspace_text(lang, en, id)))
}

fn empty_text(theme: &ThemePalette, text: impl IntoElement) -> Div {
    div()
        .text_size(px(12.0))
        .text_color(rgb(theme.text_secondary))
        .child(text)
}

#[cfg(test)]
mod tests {
    use gpui::prelude::*;
    use gpui::{AlignItems, Display, Fill, FlexWrap, Styled, div, px, relative, rgb, rgba};
    use rocky_proto::cards::{
        Block, BlockVia, CARD_VERSION, Card, CardStatus, Coverage, CoverageState, Importance,
    };

    use super::{
        CARD_INSET, CARD_RADIUS, INSPECTOR_SLOT_WIDTH, INSPECTOR_WIDTH, evidence_card_shell,
        file_diff_actions, file_rows, live_files_notice, recorded_by_rocky_label, side_slot,
        summary_value_cell,
    };
    use crate::card_detail_model::{DetailModel, DetailState};
    use crate::i18n::{CardMsg, UiLang, card_text};
    use crate::now_model::GraceState;
    use crate::ui::theme::ThemeMode;

    #[test]
    fn summary_value_cell_lets_a_pill_hug_its_text() {
        let mut el = summary_value_cell(div().into_any_element());
        let s = el.style();
        assert_eq!(s.display, Some(Display::Flex));
        assert_eq!(s.align_items, Some(AlignItems::FlexStart));
    }

    #[test]
    fn live_files_notice_does_not_claim_no_edits_recorded_while_turn_is_live() {
        for lang in [UiLang::En, UiLang::Id] {
            for grace in [
                None,
                Some(GraceState::JustFinished),
                Some(GraceState::Stopped),
                Some(GraceState::Offline),
            ] {
                let text = live_files_notice(lang, grace);
                assert!(!text.is_empty());
                assert_ne!(text, "No file edits recorded");
                assert_ne!(text, "Perubahan file tidak tercatat");
            }
        }
    }

    #[test]
    fn side_evidence_card_is_solid_elevated_with_shadow_radius_and_inset() {
        assert_eq!(INSPECTOR_WIDTH, 390.0);
        assert_eq!(INSPECTOR_SLOT_WIDTH, INSPECTOR_WIDTH + 2.0 * CARD_INSET);
        let mut slot = side_slot(ThemeMode::Dark.palette());
        let slot_style = slot.style();
        assert_eq!(slot_style.size.width, Some(px(INSPECTOR_SLOT_WIDTH).into()));
        assert_eq!(slot_style.padding.top, Some(px(CARD_INSET).into()));
        assert_eq!(slot_style.padding.right, Some(px(CARD_INSET).into()));
        assert_eq!(slot_style.padding.bottom, Some(px(CARD_INSET).into()));
        assert_eq!(slot_style.padding.left, Some(px(CARD_INSET).into()));

        for mode in [ThemeMode::Dark, ThemeMode::Light] {
            let theme = mode.palette();
            let mut card = evidence_card_shell(theme);
            let style = card.style();
            assert_eq!(style.size.width, Some(px(INSPECTOR_WIDTH).into()));
            assert_eq!(style.background, Some(Fill::from(rgb(theme.bg_elevated))));
            assert_ne!(style.background, Some(Fill::from(rgba(theme.bg_frost))));
            assert_eq!(style.corner_radii.top_left, Some(px(CARD_RADIUS).into()));
            assert_eq!(style.corner_radii.top_right, Some(px(CARD_RADIUS).into()));
            assert_eq!(style.corner_radii.bottom_left, Some(px(CARD_RADIUS).into()));
            assert_eq!(
                style.corner_radii.bottom_right,
                Some(px(CARD_RADIUS).into())
            );
            assert_eq!(
                style.box_shadow.as_deref(),
                Some(&[theme.card_shadow()][..])
            );
        }
    }

    #[test]
    fn file_diff_actions_wrap_within_row_for_many_blocks() {
        let mut actions = file_diff_actions();
        let style = actions.style();
        assert_eq!(style.display, Some(Display::Flex));
        assert_eq!(style.flex_wrap, Some(FlexWrap::Wrap));
        assert_eq!(style.max_size.width, Some(relative(1.0).into()));
        assert_eq!(style.min_size.width, Some(px(0.0).into()));
        assert_ne!(style.flex_shrink, Some(0.0));

        let card = Card {
            v: CARD_VERSION,
            card_id: "c-many-blocks".to_string(),
            rev: 1,
            repo_id: "repo-1".to_string(),
            root: "/work/rocky".to_string(),
            main_root: Some("/work/rocky".to_string()),
            branch: Some("main".to_string()),
            session_id: "sess-1".to_string(),
            agent_id: String::new(),
            agent_type: String::new(),
            parent_card_id: None,
            started_ms: 1_000,
            ended_ms: Some(2_000),
            status: CardStatus::Done,
            prompt: "Many edits".to_string(),
            prompt_truncated: false,
            importance: Importance::Medium,
            blocks: (1..=30)
                .map(|seq| Block {
                    seq,
                    path: "src/big.rs".to_string(),
                    symbol: None,
                    labels: Vec::new(),
                    importance: Importance::Medium,
                    via: BlockVia::Edit,
                    tool_use_ids: vec![format!("tu-{seq}")],
                    bash: None,
                    before: Some("a".to_string()),
                    after: Some("b".to_string()),
                    recorded: true,
                    line: Some(seq),
                    added: Some(1),
                    removed: Some(0),
                    quote: None,
                })
                .collect(),
            more_count: 0,
            flow: Vec::new(),
            flow_more: 0,
            outside_count: 0,
            reads: Vec::new(),
            reads_more: 0,
            sequence: None,
            cwd: None,
            coverage: Coverage {
                state: CoverageState::Full,
                reasons: Vec::new(),
            },
        };

        let (mut model, _) = DetailModel::open("c-many-blocks".to_string(), 1, None);
        model.on_detail(1, card, Vec::new(), Vec::new(), Vec::new(), UiLang::En);
        let DetailState::Ready(view) = model.state() else {
            panic!("expected Ready state");
        };
        for lang in [UiLang::En, UiLang::Id] {
            let rows = file_rows(view, false, lang);
            assert_eq!(rows.len(), 1);
            assert_eq!(rows[0].path, "src/big.rs");
            assert_eq!(rows[0].diffs.len(), 30);
            assert_eq!(
                rows[0].diffs[0].label,
                card_text(lang, &CardMsg::DiffNumbered { n: 1 })
            );
            assert_eq!(
                rows[0].diffs[29].label,
                card_text(lang, &CardMsg::DiffNumbered { n: 30 })
            );
        }
        assert_eq!(recorded_by_rocky_label(UiLang::En), "Recorded by Rocky");
        assert_eq!(recorded_by_rocky_label(UiLang::Id), "Direkam oleh Rocky");
    }
}
