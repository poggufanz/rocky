//! Render tree for change card detail, including execution timeline and earlier attempts.

use gpui::prelude::*;
use gpui::{
    Context, Div, FontWeight, HighlightStyle, SharedString, StyledText, div, px, relative, rgb,
};

use crate::card_detail_model::{
    BlockView, CodeLine, DetailModel, DetailState, DetailView, QuoteDisplay, QuoteGroup,
    RelatedRow, Step, sequence_runs,
};
use crate::i18n::{CardMsg, UiLang, card_text, workspace_text};
use crate::ui::cards_view::{CardAction, OnCardAction};
use crate::ui::motion;
use crate::ui::settings_kit::one_line;
use crate::ui::theme::{HairlineExt, ThemePalette, keyboard_focus_visible};
use crate::ui::tooltip::{
    DiffLineTone, card_container, card_header, chip_badge, code_block_container,
    command_edit_tooltip, diff_code_line, mono_font, path_symbol_text, seq_badge, via_cmd_badge,
};
use crate::ui::url_label::{InlineTextStyle, inline_url_or_path_text};

/// Renders the full detail screen for an opened change card.
pub fn card_detail_view<T: 'static>(
    theme: &'static ThemePalette,
    lang: UiLang,
    detail: Option<&DetailModel>,
    cx: &mut Context<T>,
    on_action: OnCardAction<T>,
) -> impl IntoElement {
    // Shown inside the card modal, which owns closing; no back control here.
    let card_id = detail.map(DetailModel::card_id).unwrap_or("none");
    let mut out = div().flex().flex_col().gap_2();

    match detail
        .filter(|d| !d.revision_is_stale())
        .map(|d| (d, d.state()))
    {
        None | Some((_, DetailState::Loading)) => {
            out = out.child(motion::isolated_pulse(
                format!("detail-loading:{card_id}"),
                card_text(lang, &CardMsg::Loading),
                theme,
                false,
            ));
        }
        Some((_, DetailState::NotFound)) => {
            out = out.child(
                div()
                    .text_sm()
                    .text_color(rgb(theme.text_secondary))
                    .child(card_text(lang, &CardMsg::CardNotFound)),
            );
        }
        Some((detail, DetailState::Ready(view))) => {
            out = out.child(ready_card(theme, lang, detail, view, cx, on_action));
        }
    }

    out
}

fn ready_card<T: 'static>(
    theme: &'static ThemePalette,
    lang: UiLang,
    detail: &DetailModel,
    view: &DetailView,
    cx: &mut Context<T>,
    on_action: OnCardAction<T>,
) -> Div {
    let card_id = detail.card_id();
    let prompt_style = if view.prompt_is_notice {
        InlineTextStyle::body(14.0, theme.text_secondary).with_italic(true)
    } else {
        InlineTextStyle::medium(14.0, theme.text_primary)
    };
    let prompt_line = inline_url_or_path_text(
        &format!("detail-prompt:{card_id}"),
        theme,
        lang,
        &view.prompt_clean,
        prompt_style,
    );

    let mut card = card_container(theme).child(
        card_header()
            .child(small_label(theme, card_text(lang, &CardMsg::YouAsked)))
            .child(prompt_line)
            .child(
                div()
                    .text_size(px(12.0))
                    .text_color(rgb(theme.text_secondary))
                    .child(view.meta.clone()),
            ),
    );

    for (idx, group) in view.groups.iter().enumerate() {
        let display = detail.quote_display(group, lang);
        card = card.child(quote_group_view(
            theme, lang, card_id, idx, display, group, cx, on_action,
        ));
    }
    if let Some(empty) = view.file_empty_text(lang) {
        card = card.child(
            div()
                .px_3()
                .text_xs()
                .text_color(rgb(theme.text_secondary))
                .child(empty),
        );
    }

    let sequence = view
        .sequence_line
        .as_deref()
        .zip(view.sequence_command.as_deref());
    if sequence.is_some() || !view.timeline.is_empty() || view.timeline_more.is_some() {
        card = card.child(timeline_section(
            theme,
            lang,
            card_id,
            sequence,
            &view.timeline,
            view.timeline_more.as_deref(),
            SectionInset::Card,
        ));
    }

    let related = detail.related_rows(lang);
    if !related.is_empty() {
        card = card.child(related_section(
            theme,
            lang,
            card_id,
            &related,
            SectionInset::Card,
        ));
    }

    let mut foot = div()
        .flex()
        .justify_between()
        .items_start()
        .gap_2()
        .border_t_hairline()
        .border_color(theme.border_subtle)
        .py(px(8.0))
        .px(px(12.0))
        .text_size(px(12.0))
        .text_color(rgb(theme.text_secondary))
        .child(div().flex_1().min_w_0().child(view.coverage.clone()));
    if let Some(outside) = &view.outside {
        foot = foot.child(div().flex_shrink_0().text_right().child(outside.clone()));
    }
    card.child(foot)
}

fn small_label(theme: &ThemePalette, text: String) -> Div {
    div()
        .text_size(px(10.5))
        .font_weight(FontWeight::MEDIUM)
        .text_color(rgb(theme.text_secondary))
        .child(text.to_uppercase())
}

#[allow(clippy::too_many_arguments)]
fn quote_group_view<T: 'static>(
    theme: &'static ThemePalette,
    lang: UiLang,
    card_id: &str,
    idx: usize,
    display: QuoteDisplay,
    group: &QuoteGroup,
    cx: &mut Context<T>,
    on_action: OnCardAction<T>,
) -> Div {
    let mut out = div()
        .flex()
        .flex_col()
        .gap(px(6.0))
        .border_t_hairline()
        .border_color(theme.border_subtle)
        .pt(px(9.0))
        .px(px(12.0))
        .pb(px(10.0));

    let mut quote = div()
        .flex()
        .flex_col()
        .ml(px(24.0))
        .border_l_2()
        .border_color(rgb(theme.text_secondary))
        .pl(px(8.0));
    let show_label = !display.is_dim || display.translated_from.is_some() || display.translating;
    if show_label {
        quote = quote
            .gap(px(1.0))
            .child(quote_label_row(theme, lang, idx, &display, cx, on_action));
    }
    let quote_style = InlineTextStyle::body(
        12.5,
        if display.is_dim {
            theme.text_secondary
        } else {
            theme.text_primary
        },
    )
    .with_line_height(1.45)
    .with_italic(display.is_dim);
    let text_div = inline_url_or_path_text(
        &format!("detail-quote:{card_id}:{idx}"),
        theme,
        lang,
        &display.text,
        quote_style,
    );
    quote = quote.child(text_div);
    out = out.child(quote);

    if !group.blocks.is_empty() {
        let mut blocks = div().flex().flex_col().gap(px(10.0));
        for block in &group.blocks {
            blocks = blocks.child(block_view(theme, lang, block, cx, on_action));
        }
        out = out.child(blocks);
    }
    out
}

pub(super) fn quote_label_row<T: 'static>(
    theme: &ThemePalette,
    lang: UiLang,
    idx: usize,
    display: &QuoteDisplay,
    cx: &mut Context<T>,
    on_action: OnCardAction<T>,
) -> Div {
    let label = small_label(theme, card_text(lang, &CardMsg::AgentSaid));
    if let Some(from) = display.translated_from {
        let mut row = div()
            .flex()
            .flex_wrap()
            .items_baseline()
            .gap(px(5.0))
            .child(label)
            .child(
                div()
                    .text_size(px(11.0))
                    .text_color(rgb(theme.text_secondary))
                    .child(format!(
                        "\u{00b7} {}",
                        card_text(lang, &CardMsg::TranslatedFrom { from })
                    )),
            );
        if let Some(key) = display.key.clone() {
            let link_msg = if display.showing_original {
                &CardMsg::ShowTranslation
            } else {
                &CardMsg::ShowOriginal
            };
            row = row.child(
                div()
                    .id(SharedString::from(format!("quote-toggle:{idx}")))
                    .tab_index(0)
                    .flex()
                    .items_center()
                    .min_h(px(24.0))
                    .px_1()
                    .rounded(px(4.0))
                    .border_hairline()
                    .border_color(gpui::transparent_black())
                    .text_size(px(11.0))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(rgb(theme.accent))
                    .underline()
                    .cursor_pointer()
                    .hover(|s| s.underline())
                    .focus(|s| {
                        if keyboard_focus_visible() {
                            theme.focus_style(s).underline()
                        } else {
                            s
                        }
                    })
                    .child(card_text(lang, link_msg))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        on_action(this, CardAction::ToggleOriginal(key.clone()), window, cx);
                    })),
            );
        }
        row
    } else if display.translating {
        div()
            .flex()
            .flex_wrap()
            .items_baseline()
            .gap(px(5.0))
            .child(label)
            .child(
                div()
                    .text_size(px(11.0))
                    .text_color(rgb(theme.text_secondary))
                    .child(format!(
                        "\u{00b7} {}",
                        card_text(lang, &CardMsg::Translating)
                    )),
            )
    } else {
        label
    }
}

fn block_view<T: 'static>(
    theme: &ThemePalette,
    lang: UiLang,
    block: &BlockView,
    cx: &mut Context<T>,
    on_action: OnCardAction<T>,
) -> Div {
    let mut out = div().flex().flex_col().gap(px(6.0));

    let mut head_right = div()
        .flex()
        .flex_1()
        .min_w_0()
        .flex_wrap()
        .items_center()
        .gap(px(6.0))
        .child(path_symbol_text(theme, &block.path, block.symbol.as_deref()).max_w_full())
        .when(block.via_cmd, |head| head.child(via_cmd_badge(theme, lang)));
    for (chip, high) in &block.chips {
        head_right = head_right.child(chip_badge(theme, chip.clone(), *high));
    }

    out = out.child(
        div()
            .flex()
            .items_start()
            .gap(px(6.0))
            .child(seq_badge(theme, block.seq).pt(px(2.0)))
            .child(head_right),
    );

    if !block.code.is_empty() {
        let mut snippet = code_block_container(theme).ml(px(24.0)).rounded(px(6.0));
        for line in &block.code {
            snippet = snippet.child(snippet_line_view(theme, line));
        }
        out = out.child(snippet);
    }

    if block.diffable {
        let seq = block.seq;
        out = out.child(
            div().flex().justify_end().child(
                div()
                    .id(SharedString::from(format!("diff-link:{seq}")))
                    .tab_index(0)
                    .flex()
                    .items_center()
                    .min_h(px(24.0))
                    .px_1()
                    .rounded(px(4.0))
                    .border_hairline()
                    .border_color(gpui::transparent_black())
                    .text_size(px(12.0))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(rgb(theme.accent))
                    .underline()
                    .cursor_pointer()
                    .hover(|s| s.underline())
                    .focus(|s| {
                        if keyboard_focus_visible() {
                            theme.focus_style(s).underline()
                        } else {
                            s
                        }
                    })
                    .child(card_text(lang, &CardMsg::ViewFullDiff))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        on_action(this, CardAction::OpenDiff(seq), window, cx);
                    })),
            ),
        );
    }

    out
}

fn snippet_line_view(theme: &ThemePalette, line: &CodeLine) -> Div {
    let (tone, text) = match line {
        CodeLine::Added(text) => (DiffLineTone::Added, text.clone()),
        CodeLine::Removed(text) => (DiffLineTone::Removed, text.clone()),
        CodeLine::Context(text) => (DiffLineTone::Context, text.clone()),
        CodeLine::Fold(text) => (DiffLineTone::Fold, text.clone()),
    };
    // Clip, never `.truncate()`: gpui 0.2.2 caches a nowrap text's first
    // measurement, so a line first measured narrow stays "…" at full width.
    diff_code_line(theme, tone, text)
        .min_w_0()
        .overflow_hidden()
        .whitespace_nowrap()
}

pub(super) enum SectionInset {
    Card,
    Panel,
}

fn section_pad_x(inset: SectionInset) -> f32 {
    match inset {
        SectionInset::Card => 12.0,
        SectionInset::Panel => 0.0,
    }
}

#[cfg(test)]
#[test]
fn panel_sections_add_no_side_padding() {
    assert_eq!(section_pad_x(SectionInset::Panel), 0.0);
    assert_eq!(section_pad_x(SectionInset::Card), 12.0);
}

pub(super) fn timeline_section(
    theme: &'static ThemePalette,
    lang: UiLang,
    card_id: &str,
    sequence: Option<(&str, &str)>,
    steps: &[Step],
    more: Option<&str>,
    inset: SectionInset,
) -> Div {
    let mut section = div()
        .flex()
        .flex_col()
        .border_t_hairline()
        .border_color(theme.border_subtle)
        .pt(px(8.0))
        .px(px(section_pad_x(inset)))
        .pb(px(10.0));

    section = section.child(
        div()
            .mb(px(6.0))
            .text_size(px(11.0))
            .font_weight(FontWeight::MEDIUM)
            .text_color(rgb(theme.text_secondary))
            .child(workspace_text(lang, "Timeline", "Linimasa")),
    );

    if let Some((line, command)) = sequence {
        let (text, ranges) = sequence_runs(line, command);
        let highlights = ranges.into_iter().map(|range| {
            (
                range,
                HighlightStyle {
                    background_color: Some(rgb(theme.bg_surface_hover).into()),
                    color: Some(rgb(theme.text_primary).into()),
                    ..Default::default()
                },
            )
        });
        section = section.child(
            div()
                .mb(px(6.0))
                .min_w_0()
                .text_size(px(12.0))
                .font_family(mono_font())
                .text_color(rgb(theme.text_primary))
                .child(StyledText::new(text).with_highlights(highlights)),
        );
    }

    let last_idx = steps.len().saturating_sub(1);
    for (idx, step) in steps.iter().enumerate() {
        let has_line = idx < last_idx || more.is_some();
        section = section.child(motion::timeline_enter(
            timeline_step_row(theme, lang, card_id, idx, step, has_line),
            SharedString::from(format!("timeline-step:{card_id}:{idx}")),
            idx,
        ));
    }

    if let Some(more_text) = more {
        let more_row = div()
            .flex()
            .items_center()
            .gap_2()
            .child(
                div()
                    .w(px(16.0))
                    .flex_shrink_0()
                    .flex()
                    .justify_center()
                    .items_center()
                    .child(
                        div()
                            .w(px(4.0))
                            .h(px(4.0))
                            .rounded_full()
                            .bg(rgb(theme.text_muted)),
                    ),
            )
            .child(
                div()
                    .text_size(px(12.0))
                    .text_color(rgb(theme.text_secondary))
                    .child(more_text.to_string()),
            );
        section = section.child(motion::timeline_enter(
            more_row,
            SharedString::from(format!("timeline-more:{card_id}")),
            steps.len(),
        ));
    }

    section
}

pub(super) fn related_section(
    theme: &ThemePalette,
    lang: UiLang,
    card_id: &str,
    rows: &[RelatedRow],
    inset: SectionInset,
) -> Div {
    let mut section = div()
        .flex()
        .flex_col()
        .gap_1()
        .border_t_hairline()
        .border_color(theme.border_subtle)
        .pt(px(8.0))
        .px(px(section_pad_x(inset)))
        .pb(px(10.0))
        .child(
            div()
                .mb(px(4.0))
                .text_size(px(11.0))
                .font_weight(FontWeight::MEDIUM)
                .text_color(rgb(theme.text_secondary))
                .child(card_text(lang, &CardMsg::RelatedHeading)),
        );
    for (idx, row) in rows.iter().enumerate() {
        let mut line = div()
            .flex()
            .gap_2()
            .min_w_0()
            .text_size(px(12.0))
            .font_family(mono_font())
            .child(
                div()
                    .flex_shrink_0()
                    .text_color(rgb(theme.text_secondary))
                    .child(row.date.clone()),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .text_color(rgb(theme.text_primary))
                    .child(row.outcome.clone()),
            );
        if let Some(files) = &row.files {
            line = line.child(div().flex_1().min_w_0().child(one_line(
                files.clone(),
                div().text_color(rgb(theme.text_secondary)),
            )));
        }
        section = section.child(motion::timeline_enter(
            line,
            SharedString::from(format!("related-row:{card_id}:{idx}")),
            idx,
        ));
    }
    section.child(
        div()
            .mt(px(4.0))
            .text_size(px(11.0))
            .text_color(rgb(theme.text_secondary))
            .child(card_text(lang, &CardMsg::RelatedFooter)),
    )
}

fn timeline_step_row(
    theme: &'static ThemePalette,
    lang: UiLang,
    card_id: &str,
    idx: usize,
    step: &Step,
    has_line_below: bool,
) -> Div {
    let (mark, colors) = if step.ok {
        ("\u{2713}", theme.status_done)
    } else {
        ("\u{2717}", theme.status_failed)
    };

    let marker = div()
        .mt(px(2.0))
        .w(px(14.0))
        .h(px(14.0))
        .rounded_full()
        .flex()
        .items_center()
        .justify_center()
        .flex_shrink_0()
        .bg(rgb(colors.bg))
        .text_size(px(9.0))
        .line_height(relative(1.0))
        .font_weight(FontWeight::MEDIUM)
        .text_color(rgb(colors.fg))
        .child(mark);

    let mut rail = div()
        .w(px(16.0))
        .flex_shrink_0()
        .flex()
        .flex_col()
        .items_center()
        .child(marker);
    if has_line_below {
        rail = rail.child(div().w(px(1.0)).flex_1().bg(rgb(theme.border_strong)));
    }

    let title = div().flex_1().min_w_0().child(one_line(
        step.title.clone(),
        div()
            .text_size(px(12.0))
            .font_family(mono_font())
            .text_color(rgb(theme.text_primary)),
    ));

    let mut content = div().flex().flex_col().flex_1().min_w_0().gap(px(2.0));
    if has_line_below {
        content = content.pb(px(8.0));
    }

    let mut meta = div()
        .flex()
        .items_center()
        .gap_2()
        .flex_shrink_0()
        .text_size(px(11.0))
        .font_family(mono_font())
        .whitespace_nowrap();
    if step.edited_files > 0 {
        let badge = chip_badge(theme, "cmd".into(), false)
            .rounded_full()
            .border_hairline()
            .border_color(theme.border_control_rest)
            .py_0()
            .id(SharedString::from(format!("timeline-cmd:{card_id}:{idx}")));
        meta = meta.child(command_edit_tooltip(
            format!("timeline-cmd:{card_id}:{idx}:tooltip"),
            theme,
            lang,
            step.edited_files,
            badge,
        ));
    }
    if let Some(exit) = &step.exit {
        meta = meta.child(div().text_color(rgb(theme.diff_del_fg)).child(exit.clone()));
    }
    meta = meta.child(
        div()
            .text_color(rgb(theme.text_secondary))
            .child(step.dur.clone()),
    );

    content = content.child(
        div()
            .flex()
            .justify_between()
            .items_center()
            .gap_2()
            .child(title)
            .child(meta),
    );

    if let Some(error) = &step.error {
        content = content.child(one_line(
            error.clone(),
            div()
                .pl(px(8.0))
                .text_size(px(11.0))
                .font_family(mono_font())
                .text_color(rgb(theme.text_secondary)),
        ));
    }

    for (sub_label, fact) in &step.subs {
        let mut sub = div()
            .flex()
            .justify_between()
            .items_center()
            .gap_2()
            .min_w_0()
            .pl(px(8.0))
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_w_0()
                    .items_center()
                    .gap(px(6.0))
                    .child(
                        div()
                            .w(px(4.0))
                            .h(px(4.0))
                            .rounded_full()
                            .bg(rgb(theme.border_strong))
                            .flex_shrink_0(),
                    )
                    .child(
                        div().flex_1().min_w_0().child(one_line(
                            sub_label.clone(),
                            div()
                                .text_size(px(12.0))
                                .text_color(rgb(theme.text_secondary)),
                        )),
                    ),
            );
        if !fact.is_empty() {
            sub = sub.child(
                div()
                    .flex_shrink_0()
                    .max_w(px(160.0))
                    .min_w_0()
                    .child(one_line(
                        fact.clone(),
                        div()
                            .text_size(px(11.0))
                            .font_family(mono_font())
                            .text_color(rgb(theme.text_secondary)),
                    )),
            );
        }
        content = content.child(sub);
    }

    div().flex().gap_2().child(rail).child(content)
}
