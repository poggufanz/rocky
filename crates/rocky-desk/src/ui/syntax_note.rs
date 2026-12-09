//! The live syntax-note panel drawn inside one activity row.
//!
//! The panel draws the note a daemon emitted for the row's running turn: the code line, one
//! row per concept the served dictionary explains, and the relation rows that say what the
//! line's Rust paths point at in the repo. A note the daemon asks back as a recall question
//! shows only the pack label, the line, and the question until **Show answer** reveals the
//! existing concept and relation rows. Clicking a concept reveals its best practice. It never
//! takes focus, never opens a window, and never scrolls. Its frame callback reports where the
//! panel was actually painted and which mode it drew, so the model only acks a note the window
//! really showed.

use gpui::prelude::*;
use gpui::{
    AnyElement, Bounds, Context, Div, FontWeight, MouseButton, Pixels, SharedString, Stateful, Svg,
    div, point, px, rgb, svg,
};
use rocky_proto::syntax::{
    ItemKind, NoteMode, RelatedItem, RelationOutcome, SyntaxNote, SyntaxRelation,
};

use crate::cards_model::TooltipLine;
use crate::cards_nav::CardAction;
use crate::i18n::{CardMsg, UiLang, card_text};
use crate::syntax_glossary_model::SyntaxGlossaryModel;
use crate::syntax_note_model::{FrameSlot, note_pack};
use crate::ui::cards_view::OnCardAction;
use crate::ui::settings_kit as kit;
use crate::ui::theme::{HairlineExt, ThemePalette};
use crate::ui::tooltip::{TooltipPlacement, mono_font, rocky_tooltip};
use crate::ui::url_label::{InlineTextStyle, format_url, inline_url_or_path_text, url_chip};

/// Wire ids of the Rust path and import concepts (`rocky-facts` `SyntaxConceptId` 35 to 37).
///
/// Desk depends only on `rocky-proto`, so the three ids are restated here. The wire enum
/// appends new concepts and keeps the existing discriminants, so these stay valid.
const PATH_CONCEPTS: [u8; 3] = [35, 36, 37];

/// Whether the panel's painted bounds reach the region the window actually shows.
///
/// The mask is the nearest clip (the Activity scroller, or the window viewport when nothing
/// clips) in window coordinates, the same space as the prepainted child bounds.
pub(crate) fn panel_on_screen(panel: Bounds<Pixels>, mask: Bounds<Pixels>) -> bool {
    !panel.intersect(&mask).is_empty()
}

/// One line of a relation's explanation: the panel draws a label column, a mono head, then the
/// detail.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RelationRow {
    pub(crate) label: String,
    pub(crate) head: String,
    pub(crate) detail: String,
}

/// The rows that explain what one written path points at, in panel order.
pub(crate) fn relation_rows(rel: &SyntaxRelation, lang: UiLang) -> Vec<RelationRow> {
    match &rel.outcome {
        RelationOutcome::Resolved {
            target,
            item_name,
            item,
            possible,
        } => resolved_rows(target, item_name.as_deref(), item.as_ref(), *possible, lang),
        RelationOutcome::Candidates { items } => {
            // An empty list proves nothing; a row would claim a result that is not there.
            if items.is_empty() {
                return Vec::new();
            }
            let mut row = text_row(
                lang,
                &CardMsg::SyntaxRelationInRepo,
                &rel.path,
                &CardMsg::SyntaxRelationCandidates {
                    items: items.clone(),
                },
            );
            // One row lists every candidate, so any definition read from the working tree
            // discloses the mixed read for the whole list. An ambiguous list is never a glob
            // `possible`.
            push_resolution(
                &mut row.detail,
                false,
                items.iter().any(|item| item.working_tree),
                lang,
            );
            vec![row]
        }
        RelationOutcome::External { crate_name } => vec![text_row(
            lang,
            &CardMsg::SyntaxRelationInRepo,
            &rel.path,
            &CardMsg::SyntaxRelationExternal {
                crate_name: crate_name.clone(),
            },
        )],
        RelationOutcome::NotFound { files_checked } => vec![text_row(
            lang,
            &CardMsg::SyntaxRelationInRepo,
            &rel.path,
            &CardMsg::SyntaxRelationNotFound {
                files: *files_checked,
            },
        )],
        RelationOutcome::Partial { files_checked } => vec![text_row(
            lang,
            &CardMsg::SyntaxRelationInRepo,
            &rel.path,
            &CardMsg::SyntaxRelationPartial {
                files: *files_checked,
            },
        )],
    }
}

/// A target row, then the item row and the item's doc row when the definition was found.
fn resolved_rows(
    target: &RelatedItem,
    item_name: Option<&str>,
    item: Option<&RelatedItem>,
    possible: bool,
    lang: UiLang,
) -> Vec<RelationRow> {
    let mut target_row = text_row(
        lang,
        &CardMsg::SyntaxRelationInRepo,
        &target.name,
        &CardMsg::SyntaxRelationTargetDetail {
            kind: target.kind,
            file: target.file_rel.clone(),
            line: target.line,
        },
    );
    push_resolution(&mut target_row.detail, possible, target.working_tree, lang);
    let mut rows = vec![target_row];

    let Some(item_name) = item_name else {
        return rows;
    };
    let Some(item) = item else {
        // The kind is unknown, so the head carries no call parentheses.
        rows.push(text_row(
            lang,
            &CardMsg::SyntaxRelationItem,
            item_name,
            &CardMsg::SyntaxRelationItemMissing {
                name: item_name.to_string(),
            },
        ));
        return rows;
    };
    // Only a definition proven to be a function gets call parentheses.
    let head = if item.kind == ItemKind::Function {
        format!("{item_name}()")
    } else {
        item_name.to_string()
    };
    let detail = match &item.owner {
        Some(owner) => CardMsg::SyntaxRelationItemDetail {
            owner: owner.clone(),
            file: item.file_rel.clone(),
            line: item.line,
        },
        // A free item has no `impl` owner; its own kind and location stand in.
        None => CardMsg::SyntaxRelationTargetDetail {
            kind: item.kind,
            file: item.file_rel.clone(),
            line: item.line,
        },
    };
    let mut item_row = text_row(lang, &CardMsg::SyntaxRelationItem, &head, &detail);
    push_resolution(&mut item_row.detail, possible, item.working_tree, lang);
    rows.push(item_row);
    let doc = item
        .doc
        .as_deref()
        .map(str::trim)
        .filter(|doc| !doc.is_empty());
    rows.push(match doc {
        Some(doc) => text_row_without_head(
            lang,
            &CardMsg::SyntaxRelationDoc {
                doc: doc.to_string(),
            },
        ),
        None => text_row_without_head(lang, &CardMsg::SyntaxRelationNoDoc),
    });
    rows
}

/// Appends how certain the row's location is, then where it was read from.
///
/// A glob import makes the whole resolution possible, so the certainty comes before the read
/// provenance and every row that shows a location carries both.
fn push_resolution(detail: &mut String, possible: bool, working_tree: bool, lang: UiLang) {
    if possible {
        detail.push_str(&card_text(lang, &CardMsg::SyntaxRelationPossible));
    }
    if working_tree {
        detail.push_str(&card_text(lang, &CardMsg::SyntaxRelationWorkingTree));
    }
}

/// A row with a label and a mono head.
fn text_row(lang: UiLang, label: &CardMsg, head: &str, detail: &CardMsg) -> RelationRow {
    RelationRow {
        label: card_text(lang, label),
        head: head.to_string(),
        detail: card_text(lang, detail),
    }
}

/// A row that carries only detail, such as a quoted doc comment.
fn text_row_without_head(lang: UiLang, detail: &CardMsg) -> RelationRow {
    RelationRow {
        label: String::new(),
        head: String::new(),
        detail: card_text(lang, detail),
    }
}

/// The relations this frame may draw: a relation belongs to the path concept row it was
/// resolved for, so it appears only when Desk drew that row.
///
/// `rockyd` already drops a relation whose path note was capped. This second check keeps a
/// legacy pack honest: a pack that cannot explain the path concepts draws no row for them, so
/// Desk must not draw their relation rows either, whatever other concept the line carries.
fn drawn_relations<'a>(note: &'a SyntaxNote, drawn: &[u8]) -> Vec<&'a SyntaxRelation> {
    let spans: Vec<[u32; 2]> = note
        .notes
        .iter()
        .filter(|concept| {
            PATH_CONCEPTS.contains(&concept.concept) && drawn.contains(&concept.concept)
        })
        .map(|concept| concept.span)
        .collect();
    note.relations
        .iter()
        .filter(|relation| {
            spans
                .iter()
                .any(|span| relation.span[0] >= span[0] && relation.span[1] <= span[1])
        })
        .collect()
}

/// One relation line: a label column in secondary text, a mono head, then the detail.
fn relation_row(
    theme: &'static ThemePalette,
    note_id: &str,
    idx: usize,
    row: &RelationRow,
) -> impl IntoElement {
    let mut tip_parts = Vec::new();
    if !row.label.is_empty() {
        tip_parts.push(row.label.as_str());
    }
    if !row.head.is_empty() {
        tip_parts.push(row.head.as_str());
    }
    if !row.detail.is_empty() {
        tip_parts.push(row.detail.as_str());
    }
    let tip = TooltipLine::text(tip_parts.join(" · "));
    let mut line = div()
        .id(SharedString::from(format!(
            "syntax-relation:{note_id}:{idx}"
        )))
        .flex()
        .items_center()
        .gap_2()
        .min_w_0()
        .px_1();
    // The label cell stays even when empty so a doc row lines up under the rows above it.
    line = line.child(
        div()
            .flex_none()
            .w(px(56.0))
            .truncate()
            .text_size(px(11.0))
            .text_color(rgb(theme.text_secondary))
            .child(row.label.clone()),
    );
    if !row.head.is_empty() {
        line = line.child(
            div()
                .flex_none()
                .max_w(px(240.0))
                .truncate()
                .font_family(mono_font())
                .text_size(px(11.5))
                .text_color(rgb(theme.text_primary))
                .child(row.head.clone()),
        );
    }
    let line = line.child(
        div()
            .flex_1()
            .min_w_0()
            .truncate()
            .text_size(px(11.5))
            .text_color(rgb(theme.text_secondary))
            .child(row.detail.clone()),
    );
    rocky_tooltip(
        format!("syntax-relation:{note_id}:{idx}:tooltip"),
        TooltipPlacement::Top,
        theme,
        vec![tip],
        line,
    )
}

fn pack_book_icon(theme: &ThemePalette) -> Svg {
    svg()
        .path("icons/book.svg")
        .size(px(14.0))
        .flex_shrink_0()
        .text_color(rgb(theme.brand))
}

/// One note on its live row: the pack label, the file and line, the code line, the concepts,
/// and Close. A recall note asks its question before the explanation and replaces the
/// **Show answer** control with the concept and relation rows once the reader reveals it.
#[allow(clippy::too_many_arguments)]
pub(crate) fn live_syntax_note<T: 'static>(
    theme: &'static ThemePalette,
    lang: UiLang,
    note: &SyntaxNote,
    concepts: &[u8],
    open: Option<u8>,
    mode: NoteMode,
    revealed: bool,
    glossary: &SyntaxGlossaryModel,
    frames: FrameSlot,
    cx: &mut Context<T>,
    on_action: OnCardAction<T>,
) -> AnyElement {
    // The model drops a note whose dictionary text is gone; this guard keeps a paint between
    // that message and the next redraw from inventing a label without a pack.
    let recall = match mode {
        NoteMode::Recall => note.recall,
        NoteMode::Explain => None,
    };
    let pack = match recall {
        Some(concept) => glossary.entry(concept).map(|entry| entry.pack.as_str()),
        None => note_pack(concepts, glossary),
    };
    let Some(pack) = pack else {
        return div().into_any_element();
    };
    let label = match recall {
        Some(_) => CardMsg::SyntaxNoteRecall {
            pack: pack.to_string(),
        },
        None => CardMsg::SyntaxNoteLive {
            pack: pack.to_string(),
        },
    };
    let note_id = note.note_id.clone();
    let seen_id = note_id.clone();
    let seen_key = note.key.clone();
    let revision = frames.revision();
    let explaining = recall.is_none() || revealed;
    // A question-only frame draws the asked concept for its pack label and question. Once the
    // explanation is visible, its rows are the evidence.
    let mut drawn = match recall {
        Some(concept) if !revealed => vec![concept],
        _ => Vec::new(),
    };
    let mut concept_rows = div().flex().flex_col().gap_1();
    let mut relation_blocks = div().flex().flex_col().gap_1();
    let mut relations = 0usize;
    if explaining {
        for concept in concepts {
            let Some((title, summary, best_practice)) = glossary.text(*concept, lang) else {
                continue;
            };
            let link = glossary
                .entry(*concept)
                .map(|entry| entry.link.as_str())
                .filter(|link| !link.trim().is_empty());
            // The ack charges what this frame draws, not what the note could have explained.
            drawn.push(*concept);
            concept_rows = concept_rows.child(concept_row(
                theme,
                lang,
                &note_id,
                *concept,
                title,
                summary,
                best_practice,
                link,
                open == Some(*concept),
                cx,
                on_action,
            ));
        }
        for relation in drawn_relations(note, &drawn) {
            for row in relation_rows(relation, lang) {
                relations += 1;
                relation_blocks =
                    relation_blocks.child(relation_row(theme, &note_id, relations, &row));
            }
        }
    }
    let mut panel = div()
        .id(SharedString::from(format!("syntax-note:{note_id}")))
        .flex()
        .flex_col()
        .gap_1()
        .p_2()
        .rounded(px(8.0))
        .border_hairline()
        .border_color(theme.border_subtle)
        .bg(rgb(theme.bg_elevated))
        .child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(pack_book_icon(theme))
                .child(
                    div().flex_1().min_w_0().child(kit::one_line(
                        card_text(lang, &label),
                        div()
                            .text_size(px(12.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(rgb(theme.text_secondary)),
                    )),
                )
                .child(close_button(theme, lang, note_id.clone(), cx, on_action)),
        )
        .child(kit::one_line(
            format!("{}:{}", note.file_rel, note.line_no),
            div()
                .font_family(mono_font())
                .text_size(px(11.5))
                .text_color(rgb(theme.text_primary)),
        ))
        .child(kit::one_line(
            note.line.clone(),
            div()
                .font_family(mono_font())
                .text_size(px(12.5))
                .text_color(rgb(theme.text_secondary)),
        ));
    if let Some(concept) = recall {
        panel = panel.child(
            div()
                .text_size(px(12.0))
                .text_color(rgb(theme.text_primary))
                .child(
                    glossary
                        .recall(concept, lang)
                        .unwrap_or_default()
                        .to_string(),
                ),
        );
        if !revealed {
            panel = panel.child(div().flex().items_center().child(show_answer_button(
                theme,
                lang,
                note_id.clone(),
                cx,
                on_action,
            )));
        }
    }
    if explaining {
        panel = panel.child(concept_rows);
        // Relations sit under the concept rows they belong to; a note without a drawn path
        // concept draws none of them.
        if relations > 0 {
            panel = panel.child(relation_blocks);
        }
    }

    div()
        .on_children_prepainted(move |children, window, _cx| {
            let Some(panel) = children.first().copied() else {
                return;
            };
            let viewport = Bounds::new(point(px(0.), px(0.)), window.viewport_size());
            let mask = window.content_mask().bounds.intersect(&viewport);
            if !panel_on_screen(panel, mask) {
                return;
            }
            // Prepaint alone proves nothing: this callback runs after the frame is presented.
            // The revision revokes the evidence if the note is dropped or replaced first, and
            // the slot keeps the first presented frame.
            let slot = frames.clone();
            let note_id = seen_id.clone();
            let key = seen_key.clone();
            let drawn = drawn.clone();
            window.on_next_frame(move |window, _cx| {
                if !crate::app::window_visible(window) {
                    return;
                }
                slot.record(
                    revision,
                    &note_id,
                    &key,
                    &drawn,
                    mode,
                    crate::clock::now_ms(),
                );
            });
        })
        .child(panel)
        .into_any_element()
}

/// One concept: its title and summary, plus the best practice once the row is open.
#[allow(clippy::too_many_arguments)]
fn concept_row<T: 'static>(
    theme: &'static ThemePalette,
    lang: UiLang,
    note_id: &str,
    concept: u8,
    title: &str,
    summary: &str,
    best_practice: &str,
    link: Option<&str>,
    expanded: bool,
    cx: &mut Context<T>,
    on_action: OnCardAction<T>,
) -> Stateful<Div> {
    let mut body = div()
        .flex()
        .flex_col()
        .gap(px(2.0))
        .child(
            div()
                .text_size(px(12.0))
                .font_weight(FontWeight::MEDIUM)
                .text_color(rgb(theme.text_primary))
                .child(title.to_string()),
        )
        .child(inline_url_or_path_text(
            &format!("syntax-summary:{note_id}:{concept}"),
            theme,
            lang,
            summary,
            InlineTextStyle::body(11.5, theme.text_secondary),
        ));
    if expanded {
        body = body.child(inline_url_or_path_text(
            &format!("syntax-practice:{note_id}:{concept}"),
            theme,
            lang,
            best_practice,
            InlineTextStyle::body(11.5, theme.text_primary),
        ));
        if let Some(target) = link.and_then(format_url) {
            body = body.child(div().flex().pt(px(2.0)).child(url_chip(
                format!("syntax-doc:{note_id}:{concept}"),
                theme,
                lang,
                &target,
                TooltipPlacement::Top,
                11.0,
            )));
        }
    }
    let note_id = note_id.to_string();
    let mut row = div()
        .id(SharedString::from(format!(
            "syntax-concept:{note_id}:{concept}"
        )))
        .tab_index(0)
        .flex()
        .flex_col()
        .justify_center()
        .min_h(px(24.0))
        .px_1()
        .py_1()
        .rounded(px(6.0))
        .border_hairline()
        .border_color(gpui::transparent_black())
        .cursor_pointer()
        .hover(|style| style.bg(rgb(theme.bg_surface_hover)))
        .focus(|style| theme.focus_style(style))
        // MouseDown must not focus the row or arm its drag-open; only then is the click clean.
        .on_mouse_down(MouseButton::Left, |_, window, cx| {
            window.prevent_default();
            cx.stop_propagation();
        })
        .on_click(cx.listener(move |this, _, window, cx| {
            // The row behind this concept opens the live activity.
            cx.stop_propagation();
            on_action(
                this,
                CardAction::ToggleSyntaxConcept {
                    note_id: note_id.clone(),
                    concept,
                },
                window,
                cx,
            );
        }))
        .child(body);
    if expanded {
        row = row.bg(rgb(theme.bg_selected));
    }
    row
}

fn show_answer_button<T: 'static>(
    theme: &ThemePalette,
    lang: UiLang,
    note_id: String,
    cx: &mut Context<T>,
    on_action: OnCardAction<T>,
) -> Stateful<Div> {
    let clicked_id = note_id.clone();
    div()
        .id(SharedString::from(format!("syntax-note-reveal:{note_id}")))
        .tab_index(0)
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .min_w(px(24.0))
        .min_h(px(24.0))
        .px_2()
        .py_1()
        .rounded(px(6.0))
        .border_hairline()
        .border_color(theme.border_control_rest)
        .bg(rgb(theme.bg_surface))
        .text_size(px(12.0))
        .whitespace_nowrap()
        .text_color(rgb(theme.text_primary))
        .cursor_pointer()
        .hover(|style| {
            style
                .bg(rgb(theme.bg_surface_hover))
                .border_color(theme.border_control_hover)
        })
        .focus(|style| theme.focus_style(style))
        // MouseDown must not focus the row or arm its drag-open; only then is the click clean.
        .on_mouse_down(MouseButton::Left, |_, window, cx| {
            window.prevent_default();
            cx.stop_propagation();
        })
        .on_click(cx.listener(move |this, _, window, cx| {
            // The row behind this button opens the live activity.
            cx.stop_propagation();
            on_action(
                this,
                CardAction::RevealSyntaxAnswer {
                    note_id: clicked_id.clone(),
                },
                window,
                cx,
            );
        }))
        .child(card_text(lang, &CardMsg::SyntaxNoteShowAnswer))
}

fn close_button<T: 'static>(
    theme: &ThemePalette,
    lang: UiLang,
    note_id: String,
    cx: &mut Context<T>,
    on_action: OnCardAction<T>,
) -> Stateful<Div> {
    let clicked_id = note_id.clone();
    div()
        .id(SharedString::from(format!("syntax-note-close:{note_id}")))
        .tab_index(0)
        .flex_none()
        .px_2()
        .py_1()
        .rounded(px(6.0))
        .border_hairline()
        .border_color(theme.border_control_rest)
        .bg(rgb(theme.bg_surface))
        .text_size(px(12.0))
        .whitespace_nowrap()
        .text_color(rgb(theme.text_primary))
        .cursor_pointer()
        .hover(|style| {
            style
                .bg(rgb(theme.bg_surface_hover))
                .border_color(theme.border_control_hover)
        })
        .focus(|style| theme.focus_style(style))
        // MouseDown must not focus the row or arm its drag-open; only then is the click clean.
        .on_mouse_down(MouseButton::Left, |_, window, cx| {
            window.prevent_default();
            cx.stop_propagation();
        })
        .on_click(cx.listener(move |this, _, window, cx| {
            // The row behind this button opens the live activity.
            cx.stop_propagation();
            on_action(
                this,
                CardAction::CloseSyntaxNote(clicked_id.clone()),
                window,
                cx,
            );
        }))
        .child(card_text(lang, &CardMsg::CloseCard))
}

#[cfg(test)]
mod tests {
    use gpui::{Bounds, point, px, size};
    use rocky_proto::pipe::{AgentKey, DiffSyntaxNote};
    use rocky_proto::syntax::{ItemKind, RelatedItem, RelationOutcome, SyntaxNote, SyntaxRelation};

    use super::{RelationRow, drawn_relations, panel_on_screen, relation_rows};
    use crate::i18n::UiLang;

    const FILE: &str = "crates/rocky-desk/src/ui/theme.rs";
    const DOC: &str = "Builds the dark palette.";

    fn bounds(x: f32, y: f32, w: f32, h: f32) -> Bounds<gpui::Pixels> {
        Bounds::new(point(px(x), px(y)), size(px(w), px(h)))
    }

    fn related(name: &str, kind: ItemKind, line: u32) -> RelatedItem {
        RelatedItem {
            name: name.into(),
            kind,
            owner: None,
            file_rel: FILE.into(),
            line,
            doc: None,
            working_tree: false,
            content_sha256: Some("a".repeat(64)),
        }
    }

    /// `ThemePalette::dark` resolved to the struct and to the method it calls.
    fn resolved(doc: Option<&str>, possible: bool, working_tree: bool) -> SyntaxRelation {
        SyntaxRelation {
            path: "ThemePalette::dark".into(),
            span: [9, 27],
            outcome: RelationOutcome::Resolved {
                target: RelatedItem {
                    working_tree,
                    ..related("ThemePalette", ItemKind::Struct, 12)
                },
                item_name: Some("dark".into()),
                item: Some(RelatedItem {
                    owner: Some("impl ThemePalette".into()),
                    doc: doc.map(str::to_string),
                    working_tree,
                    ..related("dark", ItemKind::Function, 48)
                }),
                possible,
            },
        }
    }

    fn candidates() -> SyntaxRelation {
        candidates_with_working_tree(false, false)
    }

    /// Two `Palette` definitions, each optionally read from the working tree.
    fn candidates_with_working_tree(first: bool, second: bool) -> SyntaxRelation {
        SyntaxRelation {
            path: "Palette".into(),
            span: [0, 7],
            outcome: RelationOutcome::Candidates {
                items: vec![
                    RelatedItem {
                        file_rel: "src/a.rs".into(),
                        working_tree: first,
                        ..related("Palette", ItemKind::Struct, 1)
                    },
                    RelatedItem {
                        file_rel: "src/b.rs".into(),
                        working_tree: second,
                        ..related("Palette", ItemKind::Struct, 2)
                    },
                ],
            },
        }
    }

    fn note(notes: Vec<DiffSyntaxNote>, relations: Vec<SyntaxRelation>) -> SyntaxNote {
        SyntaxNote {
            note_id: "n1".into(),
            key: AgentKey {
                session_id: "s1".into(),
                agent_id: String::new(),
            },
            card_id: "c1".into(),
            file_rel: "src/main.rs".into(),
            edit_ms: 1,
            emitted_ms: 2,
            line_no: 3,
            line: "let _ = ThemePalette::dark();".into(),
            notes,
            recall: None,
            relations,
        }
    }

    fn concept(concept: u8, span: [u32; 2]) -> DiffSyntaxNote {
        DiffSyntaxNote {
            concept,
            span,
            symbol: None,
        }
    }

    #[test]
    fn resolved_rows_show_kind_location_and_quoted_doc() {
        let rows = relation_rows(&resolved(Some(DOC), false, false), UiLang::En);

        assert_eq!(
            rows,
            vec![
                RelationRow {
                    label: "In repo".into(),
                    head: "ThemePalette".into(),
                    detail: format!("struct \u{00b7} {FILE}:12"),
                },
                RelationRow {
                    label: "Item".into(),
                    head: "dark()".into(),
                    detail: format!("in impl ThemePalette \u{00b7} {FILE}:48"),
                },
                RelationRow {
                    label: String::new(),
                    head: String::new(),
                    detail: format!("\"{DOC}\"  (doc comment, quoted)"),
                },
            ]
        );
    }

    #[test]
    fn missing_doc_says_so() {
        let rows = relation_rows(&resolved(None, false, false), UiLang::En);

        assert_eq!(rows.len(), 3);
        assert_eq!(rows[2].detail, "No doc comment.");
        // A blank doc line is no doc either: the quote would carry nothing.
        let blank = relation_rows(&resolved(Some("  "), false, false), UiLang::En);
        assert_eq!(blank[2].detail, "No doc comment.");
    }

    #[test]
    fn working_tree_and_possible_are_disclosed() {
        let rows = relation_rows(&resolved(Some(DOC), true, true), UiLang::En);

        // Both rows show a location, so both carry the certainty and the read provenance.
        assert_eq!(
            rows[0].detail,
            format!(
                "struct \u{00b7} {FILE}:12 \u{00b7} possible (glob import) \u{00b7} read from working tree"
            )
        );
        assert_eq!(
            rows[1].detail,
            format!(
                "in impl ThemePalette \u{00b7} {FILE}:48 \u{00b7} possible (glob import) \u{00b7} read from working tree"
            )
        );
        // The doc row states the item, not where it was read from.
        assert!(!rows[2].detail.contains("working tree"));
    }

    #[test]
    fn candidates_not_found_partial_external_copy() {
        let candidates = relation_rows(&candidates(), UiLang::En);
        assert_eq!(
            candidates,
            vec![RelationRow {
                label: "In repo".into(),
                head: "Palette".into(),
                detail: "2 candidates: Palette (src/a.rs:1), Palette (src/b.rs:2)".into(),
            }]
        );

        let external = relation_rows(
            &SyntaxRelation {
                path: "serde::Serialize".into(),
                span: [0, 16],
                outcome: RelationOutcome::External {
                    crate_name: "serde".into(),
                },
            },
            UiLang::En,
        );
        assert_eq!(
            external,
            vec![RelationRow {
                label: "In repo".into(),
                head: "serde::Serialize".into(),
                detail: "External crate serde; no pack entry.".into(),
            }]
        );

        let not_found = relation_rows(
            &SyntaxRelation {
                path: "Palette".into(),
                span: [0, 7],
                outcome: RelationOutcome::NotFound { files_checked: 4 },
            },
            UiLang::En,
        );
        assert_eq!(
            not_found[0].detail,
            "Not found in the files checked (4 files)."
        );

        let partial = relation_rows(
            &SyntaxRelation {
                path: "Palette".into(),
                span: [0, 7],
                outcome: RelationOutcome::Partial { files_checked: 16 },
            },
            UiLang::En,
        );
        assert_eq!(
            partial[0].detail,
            "Stopped at the check limit after 16 files."
        );

        // An empty candidate list proves nothing, so it draws no row.
        let empty = relation_rows(
            &SyntaxRelation {
                path: "Palette".into(),
                span: [0, 7],
                outcome: RelationOutcome::Candidates { items: Vec::new() },
            },
            UiLang::En,
        );
        assert!(empty.is_empty());
    }

    #[test]
    fn candidates_disclose_a_working_tree_read() {
        // One candidate read from the working tree marks the whole list: the row cannot say
        // which entry came from where, so it discloses the mixed read.
        let mixed = relation_rows(&candidates_with_working_tree(true, false), UiLang::En);
        assert_eq!(
            mixed[0].detail,
            "2 candidates: Palette (src/a.rs:1), Palette (src/b.rs:2) \u{00b7} read from working tree"
        );
        assert_eq!(
            relation_rows(&candidates_with_working_tree(false, true), UiLang::Id)[0].detail,
            "2 kandidat: Palette (src/a.rs:1), Palette (src/b.rs:2) \u{00b7} dibaca dari working tree"
        );

        // Every candidate came from the captured edit: nothing to disclose.
        let captured = relation_rows(&candidates(), UiLang::En);
        assert!(!captured[0].detail.contains("working tree"));

        // A candidate list is one row, and an ambiguous list is never a glob `possible`.
        assert!(!mixed[0].detail.contains("possible"));
    }

    #[test]
    fn indonesian_copy() {
        let not_found = relation_rows(
            &SyntaxRelation {
                path: "Palette".into(),
                span: [0, 7],
                outcome: RelationOutcome::NotFound { files_checked: 4 },
            },
            UiLang::Id,
        );
        assert_eq!(
            not_found[0].detail,
            "Tidak ditemukan di file yang diperiksa (4 file)."
        );

        let rows = relation_rows(&resolved(Some(DOC), false, false), UiLang::Id);
        assert_eq!(rows[0].label, "Di repo");
        assert_eq!(rows[1].label, "Item");
        assert_eq!(
            rows[1].detail,
            format!("di impl ThemePalette \u{00b7} {FILE}:48")
        );
        assert_eq!(
            rows[2].detail,
            format!("\"{DOC}\"  (komentar doc, dikutip)")
        );

        let possible = relation_rows(&resolved(Some(DOC), true, true), UiLang::Id);
        assert_eq!(
            possible[0].detail,
            format!(
                "struct \u{00b7} {FILE}:12 \u{00b7} mungkin (impor glob) \u{00b7} dibaca dari working tree"
            )
        );
    }

    #[test]
    fn bare_path_has_one_row() {
        let rel = SyntaxRelation {
            path: "helper".into(),
            span: [0, 6],
            outcome: RelationOutcome::Resolved {
                target: RelatedItem {
                    file_rel: "src/util.rs".into(),
                    ..related("helper", ItemKind::Function, 9)
                },
                item_name: None,
                item: None,
                possible: false,
            },
        };
        let rows = relation_rows(&rel, UiLang::En);

        // A bare path names one definition: no item row and no doc row.
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].head, "helper");
        assert_eq!(rows[0].detail, "fn \u{00b7} src/util.rs:9");
    }

    #[test]
    fn ownerless_item_states_its_kind_and_location() {
        let rel = SyntaxRelation {
            path: "util::helper".into(),
            span: [0, 12],
            outcome: RelationOutcome::Resolved {
                target: related("util", ItemKind::Module, 1),
                item_name: Some("helper".into()),
                item: Some(RelatedItem {
                    file_rel: "src/util.rs".into(),
                    ..related("helper", ItemKind::Function, 9)
                }),
                possible: false,
            },
        };
        let rows = relation_rows(&rel, UiLang::En);

        // No `impl` owner: the row states the item's own kind and location.
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[1].head, "helper()");
        assert_eq!(rows[1].detail, "fn \u{00b7} src/util.rs:9");
        assert_eq!(rows[2].detail, "No doc comment.");
    }

    #[test]
    fn item_missing_names_the_item() {
        let rel = SyntaxRelation {
            path: "ThemePalette::missing".into(),
            span: [9, 30],
            outcome: RelationOutcome::Resolved {
                target: related("ThemePalette", ItemKind::Struct, 12),
                item_name: Some("missing".into()),
                item: None,
                possible: false,
            },
        };
        let rows = relation_rows(&rel, UiLang::En);

        assert_eq!(rows.len(), 2);
        assert_eq!(rows[1].label, "Item");
        // The kind is unknown, so the head carries no call parentheses.
        assert_eq!(rows[1].head, "missing");
        assert_eq!(rows[1].detail, "missing not found in the files checked.");
    }

    #[test]
    fn only_relations_on_a_drawn_path_concept_are_drawn() {
        let relation = SyntaxRelation {
            path: "Palette".into(),
            span: [10, 17],
            outcome: RelationOutcome::External {
                crate_name: "palette".into(),
            },
        };
        let path_concept = concept(35, [9, 30]);
        let other_concept = concept(21, [0, 30]);
        let shown = note(
            vec![path_concept.clone(), other_concept.clone()],
            vec![relation.clone()],
        );

        // The drawn path concept carries its relation.
        assert_eq!(drawn_relations(&shown, &[35]), vec![&relation]);
        assert_eq!(drawn_relations(&shown, &[21, 35]), vec![&relation]);

        // A pack that cannot explain the path concept draws no row for it, so its relation
        // must stay off screen even when that pack explains a wider concept on the line.
        assert!(drawn_relations(&shown, &[]).is_empty());
        assert!(drawn_relations(&shown, &[21]).is_empty());

        // A path concept that was drawn but does not contain the relation does not own it.
        let elsewhere = note(vec![concept(35, [0, 8])], vec![relation.clone()]);
        assert!(drawn_relations(&elsewhere, &[35]).is_empty());
    }

    #[test]
    fn panel_only_counts_where_the_window_shows_it() {
        let panel = bounds(20.0, 120.0, 300.0, 54.0);

        assert!(panel_on_screen(panel, bounds(0.0, 0.0, 800.0, 600.0)));
        // Scrolled out above the Activity viewport.
        assert!(!panel_on_screen(panel, bounds(0.0, 174.0, 800.0, 400.0)));
        // Scrolled out below it.
        assert!(!panel_on_screen(panel, bounds(0.0, 0.0, 800.0, 120.0)));
        // A one-pixel overlap is already a shown frame; a shared edge is not.
        assert!(panel_on_screen(panel, bounds(0.0, 173.0, 800.0, 400.0)));
        assert!(!panel_on_screen(panel, bounds(0.0, 174.0, 320.0, 400.0)));
        // The closest clip wins: the scroller can be narrower than the viewport.
        assert!(!panel_on_screen(panel, bounds(0.0, 0.0, 20.0, 600.0)));
    }

    #[test]
    fn pack_book_icon_uses_14px_brand_tint() {
        use gpui::{Hsla, Styled, rgb};

        use super::pack_book_icon;
        use crate::ui::theme::ThemeMode;

        for mode in [ThemeMode::Dark, ThemeMode::Light] {
            let theme = mode.palette();
            let mut icon = pack_book_icon(theme);
            let style = icon.style();
            assert_eq!(style.size.width, Some(px(14.0).into()));
            assert_eq!(style.size.height, Some(px(14.0).into()));
            assert_eq!(
                style.text.as_ref().and_then(|t| t.color),
                Some(Hsla::from(rgb(theme.brand)))
            );
        }
    }
}
