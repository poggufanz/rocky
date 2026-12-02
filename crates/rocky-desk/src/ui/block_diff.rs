//! Render tree for the paged unified diff view of a change block.

use gpui::prelude::*;
use gpui::{Context, Div, FontWeight, SharedString, Stateful, div, px, rgb};
use rocky_proto::pipe::{DiffLine, DiffLineKind, DiffSyntaxNote};

use crate::card_detail_model::{BlockView, DetailModel, DetailState, DiffModel, DiffState};
use crate::cards_model::TooltipLine;
use crate::i18n::{CardMsg, UiLang, card_text, workspace_text};
use crate::syntax_glossary_model::SyntaxGlossaryModel;
use crate::ui::cards_view::{CardAction, OnCardAction};
use crate::ui::motion;
use crate::ui::theme::ThemePalette;
use crate::ui::tooltip::{
    DiffLineTone, back_button, card_container, card_header, code_block_container, diff_code_line,
    path_symbol_text, tooltip_view,
};

/// Renders the paged unified diff view inside a change card shell.
pub fn block_diff_view<T: 'static>(
    theme: &'static ThemePalette,
    lang: UiLang,
    detail: Option<&DetailModel>,
    diff: Option<&DiffModel>,
    glossary: &SyntaxGlossaryModel,
    cx: &mut Context<T>,
    on_action: OnCardAction<T>,
) -> impl IntoElement {
    let (card_id, seq, page) = diff
        .map(|d| (d.card_id(), d.seq(), d.page()))
        .unwrap_or(("none", 0, 0));
    let mut out = div().flex().flex_col().gap_2();

    out = out.child(back_button(
        theme,
        "diff-back",
        card_text(lang, &CardMsg::BackDone),
        move |this, window, cx| on_action(this, CardAction::BackFromDiff, window, cx),
        cx,
    ));

    match diff.map(DiffModel::state) {
        None | Some(DiffState::Loading) => {
            let loading = div()
                .text_sm()
                .text_color(rgb(theme.text_secondary))
                .child(card_text(lang, &CardMsg::Loading));
            out = out.child(motion::pulse(
                loading,
                SharedString::from(format!("diff-loading:{card_id}:{seq}:{page}")),
            ));
        }
        Some(DiffState::Missing) => {
            out = out.child(
                div()
                    .text_sm()
                    .text_color(rgb(theme.text_secondary))
                    .child(card_text(lang, &CardMsg::DiffNotStored)),
            );
        }
        Some(DiffState::NotFound) => {
            out = out.child(
                div()
                    .text_sm()
                    .text_color(rgb(theme.text_secondary))
                    .child(card_text(lang, &CardMsg::CardNotFound)),
            );
        }
        Some(DiffState::Page { lines, page, pages }) => {
            out = out.child(diff_card(
                theme, detail, diff, glossary, lines, *page, *pages, lang, cx, on_action,
            ));
        }
    }

    motion::slide_from_right(
        out,
        SharedString::from(format!("diff:{card_id}:{seq}:{page}")),
    )
}

#[allow(clippy::too_many_arguments)]
fn diff_card<T: 'static>(
    theme: &'static ThemePalette,
    detail: Option<&DetailModel>,
    diff: Option<&DiffModel>,
    glossary: &SyntaxGlossaryModel,
    lines: &[DiffLine],
    page: u32,
    pages: u32,
    lang: UiLang,
    cx: &mut Context<T>,
    on_action: OnCardAction<T>,
) -> Div {
    let mut card = card_container(theme);

    let block = find_block(detail, diff);
    if let Some(block) = block {
        card = card.child(
            card_header()
                .child(path_symbol_text(theme, &block.path, block.symbol.as_deref()).max_w_full()),
        );
    }

    let mut code = code_block_container(theme);
    if block.is_some() {
        code = code.border_t_1().border_color(rgb(theme.border_subtle));
    }
    for (row, line) in lines.iter().enumerate() {
        code = code.child(diff_line_view(theme, line));
        if let Some(model) = diff
            && !model.syntax_notes(row).is_empty()
            && let Some(notes) =
                syntax_note_row(theme, lang, row, line, model, glossary, cx, on_action)
        {
            code = code.child(notes);
        }
    }
    card = card.child(code);

    card.child(
        div()
            .flex()
            .justify_end()
            .items_center()
            .border_t_1()
            .border_color(rgb(theme.border_subtle))
            .py(px(8.0))
            .px(px(12.0))
            .child(pager(theme, page, pages, lang, cx, on_action)),
    )
}

fn find_block<'a>(
    detail: Option<&'a DetailModel>,
    diff: Option<&DiffModel>,
) -> Option<&'a BlockView> {
    let seq = diff.map(DiffModel::seq)?;
    let DetailState::Ready(view) = detail?.state() else {
        return None;
    };
    view.groups
        .iter()
        .flat_map(|g| g.blocks.iter())
        .find(|b| b.seq == seq)
}

fn pager<T: 'static>(
    theme: &'static ThemePalette,
    page: u32,
    pages: u32,
    lang: UiLang,
    cx: &mut Context<T>,
    on_action: OnCardAction<T>,
) -> Div {
    let can_prev = page > 0;
    let can_next = page.saturating_add(1) < pages;
    let label = card_text(
        lang,
        &CardMsg::DiffPage {
            page: page.saturating_add(1),
            total: pages.max(1),
        },
    );

    let prev = page_arrow(
        theme,
        "diff-prev",
        "\u{2039}",
        workspace_text(lang, "Previous page", "Halaman sebelumnya"),
        can_prev,
        page.saturating_sub(1),
        cx,
        on_action,
    );
    let next = page_arrow(
        theme,
        "diff-next",
        "\u{203a}",
        workspace_text(lang, "Next page", "Halaman berikutnya"),
        can_next,
        page.saturating_add(1),
        cx,
        on_action,
    );

    div()
        .flex()
        .items_center()
        .gap_1()
        .flex_shrink_0()
        .child(prev)
        .child(
            div()
                .text_size(px(12.0))
                .text_color(rgb(theme.text_secondary))
                .whitespace_nowrap()
                .child(label),
        )
        .child(next)
}

#[allow(clippy::too_many_arguments)]
fn page_arrow<T: 'static>(
    theme: &'static ThemePalette,
    id: &'static str,
    symbol: &'static str,
    tip: &'static str,
    enabled: bool,
    target_page: u32,
    cx: &mut Context<T>,
    on_action: OnCardAction<T>,
) -> Stateful<Div> {
    let tip_line = TooltipLine::text(tip);
    let mut btn = div()
        .id(SharedString::from(id))
        .min_w(px(24.0))
        .min_h(px(24.0))
        .flex()
        .items_center()
        .justify_center()
        .px(px(6.0))
        .py(px(2.0))
        .rounded(px(4.0))
        .border_1()
        .border_color(gpui::transparent_black())
        .text_size(px(12.0))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(rgb(if enabled {
            theme.accent
        } else {
            theme.text_muted
        }))
        .focus(|s| s.border_color(rgb(theme.accent)))
        .tooltip(move |window, cx| tooltip_view(theme, vec![tip_line.clone()], window, cx))
        .child(symbol);
    if enabled {
        btn = btn
            .tab_index(0)
            .cursor_pointer()
            .hover(|s| s.bg(rgb(theme.bg_surface_hover)))
            .on_click(cx.listener(move |this, _, window, cx| {
                on_action(this, CardAction::DiffPage(target_page), window, cx);
            }));
    }
    btn
}

fn diff_line_view(theme: &ThemePalette, line: &DiffLine) -> Div {
    let tone = match line.kind {
        DiffLineKind::Added => DiffLineTone::Added,
        DiffLineKind::Removed => DiffLineTone::Removed,
        DiffLineKind::Context => DiffLineTone::Context,
    };
    diff_code_line(theme, tone, line.text.clone())
}

#[allow(clippy::too_many_arguments)]
fn syntax_note_row<T: 'static>(
    theme: &'static ThemePalette,
    lang: UiLang,
    row: usize,
    line: &DiffLine,
    model: &DiffModel,
    glossary: &SyntaxGlossaryModel,
    cx: &mut Context<T>,
    on_action: OnCardAction<T>,
) -> Option<Div> {
    let mut chips = div().flex().flex_wrap().gap_1();
    let mut expanded = None;
    let mut any = false;
    for (index, note) in model.visible_syntax_notes(row, glossary) {
        let Some(entry) = glossary.entry(note.concept) else {
            continue;
        };
        let Some((title, summary, best_practice)) = glossary.text(note.concept, lang) else {
            continue;
        };
        any = true;
        let title = title.to_string();
        let open = model.open_syntax_note() == Some((row, index));
        let label = syntax_chip_label(&line.text, note, &title);
        chips = chips.child(
            div()
                .id(SharedString::from(format!("syntax-note:{row}:{index}")))
                .tab_index(0)
                .px_2()
                .rounded_full()
                .border_1()
                .border_color(rgb(theme.border_subtle))
                .bg(rgb(if open {
                    theme.bg_selected
                } else {
                    theme.bg_surface
                }))
                .text_color(rgb(theme.text_secondary))
                .cursor_pointer()
                .hover(|style| style.bg(rgb(theme.bg_surface_hover)))
                .focus(|style| style.border_color(rgb(theme.accent)))
                .on_click(cx.listener(move |this, _, window, cx| {
                    on_action(this, CardAction::ToggleSyntaxNote(row, index), window, cx);
                }))
                .tooltip(move |window, cx| {
                    tooltip_view(theme, vec![TooltipLine::text(title.clone())], window, cx)
                })
                .child(label),
        );
        if open {
            expanded = Some(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .px_2()
                    .py_1()
                    .rounded_md()
                    .border_1()
                    .border_color(rgb(theme.border_subtle))
                    .bg(rgb(theme.bg_elevated))
                    .text_color(rgb(theme.text_primary))
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(theme.text_secondary))
                            .child(card_text(
                                lang,
                                &CardMsg::SyntaxNotePack {
                                    pack: entry.pack.clone(),
                                },
                            )),
                    )
                    .child(div().child(summary.to_string()))
                    .child(
                        div()
                            .text_color(rgb(theme.text_secondary))
                            .child(best_practice.to_string()),
                    ),
            );
        }
    }
    if !any {
        return None;
    }
    Some(
        div()
            .flex()
            .flex_col()
            .gap_1()
            .px_2()
            .py_1()
            .child(chips)
            .children(expanded),
    )
}

fn syntax_chip_label(text: &str, note: &DiffSyntaxNote, title: &str) -> String {
    let [start, end] = note.span;
    let Some(token) = text.get(start as usize..end as usize) else {
        return title.to_string();
    };
    if token.chars().take(33).count() > 32 {
        return title.to_string();
    }
    let symbol = note
        .symbol
        .filter(|symbol| *symbol != note.span)
        .and_then(|[start, end]| text.get(start as usize..end as usize))
        .filter(|symbol| !symbol.is_empty() && symbol.chars().take(33).count() <= 32);
    match symbol {
        Some(symbol) => format!("{symbol}{token}: {title}"),
        None => token.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn syntax_chip_preserves_source_symbol_and_uses_pack_title() {
        let note = DiffSyntaxNote {
            concept: 0,
            span: [5, 6],
            symbol: Some([0, 5]),
        };
        assert_eq!(
            syntax_chip_label("café?: unknown;", &note, "Optional property"),
            "café?: Optional property"
        );
        assert_eq!(
            syntax_chip_label("café?: unknown;", &note, "Properti opsional"),
            "café?: Properti opsional"
        );
    }

    #[test]
    fn ordinary_chip_keeps_its_source_token() {
        let note = DiffSyntaxNote {
            concept: 0,
            span: [7, 14],
            symbol: None,
        };
        assert_eq!(
            syntax_chip_label("value: unknown;", &note, "Unknown type"),
            "unknown"
        );
    }
}
