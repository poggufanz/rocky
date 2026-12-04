//! Search and grouped Activity cards.

use std::{cell::RefCell, rc::Rc};

use gpui::prelude::*;
use gpui::{
    Bounds, Context, Div, FocusHandle, FontWeight, KeyDownEvent, Pixels, ScrollHandle,
    SharedString, Stateful, StyleRefinement, Window, div, point, px, rgb, rgba, svg,
};

use crate::cards_model::{ActivityGroups, ActivityId, ActivityRow, FileChip, StatusFilter};
pub use crate::cards_nav::CardAction;
use crate::cards_nav::reveal_row_offset;
use crate::clock::relative_time;
use crate::i18n::{CardMsg, Msg, UiLang, card_text, tr, workspace_text};
use crate::now_model::GraceState;
use crate::search_input::SearchInput;
use crate::syntax_glossary_model::SyntaxGlossaryModel;
use crate::syntax_note_model::SyntaxNoteModel;
use crate::ui::harness::{HarnessKind, harness_icon_with_theme};
use crate::ui::settings_kit as kit;
use crate::ui::sidebar::{count_badge, filter_label, group_colors};
use crate::ui::status::{dot_el, status_pill};
use crate::ui::syntax_note::live_syntax_note;
use crate::ui::theme::{HairlineExt, ThemePalette};
use crate::ui::tooltip::{mono_font, tooltip_view, via_cmd_badge};

pub type OnCardAction<T> = fn(&mut T, CardAction, &mut Window, &mut Context<T>);
pub type OnSearchKey<T> = fn(&mut T, &KeyDownEvent, &mut Context<T>);

pub(crate) struct Activity<'a> {
    pub lang: UiLang,
    pub groups: &'a ActivityGroups,
    pub selected: Option<&'a ActivityId>,
    pub filter: StatusFilter,
    pub search_empty: bool,
    /// Live syntax notes: at most one is drawn, inside its live row.
    pub syntax_note: &'a SyntaxNoteModel,
    /// The installed dictionary the panel explains concepts from.
    pub syntax_glossary: &'a SyntaxGlossaryModel,
    /// A modal overlay covers the list, so no note may be drawn (or paint a frame).
    pub notes_hidden: bool,
    pub loading: bool,
    pub empty: CardMsg,
    pub has_more: bool,
    pub now_ms: u64,
}

#[derive(Default)]
pub(crate) struct ActivityNavigation {
    pub rows: Vec<ActivityId>,
    focus: Vec<FocusHandle>,
    bounds: Rc<RefCell<Vec<Option<Bounds<Pixels>>>>>,
}

impl ActivityNavigation {
    pub(crate) fn selected_has_focus(&self, selected: &ActivityId, window: &Window) -> bool {
        self.rows
            .iter()
            .zip(&self.focus)
            .any(|(id, focus)| id == selected && focus.is_focused(window))
    }

    pub(crate) fn focus_and_reveal(
        &self,
        index: usize,
        scroll: &ScrollHandle,
        window: &mut Window,
    ) {
        self.focus[index].focus(window);
        let bounds = self.bounds.borrow();
        let Some(row) = &bounds[index] else {
            return;
        };
        let viewport = scroll.bounds();
        let offset = scroll.offset();
        let y = reveal_row_offset(
            f32::from(row.top())..f32::from(row.bottom()),
            f32::from(viewport.top())..f32::from(viewport.bottom()),
            f32::from(offset.y),
            f32::from(scroll.max_offset().height),
        );
        scroll.set_offset(point(offset.x, px(y)));
    }
}

pub(crate) fn cards_section<T: 'static>(
    theme: &'static ThemePalette,
    data: Activity<'_>,
    window: &mut Window,
    cx: &mut Context<T>,
    on_card: OnCardAction<T>,
) -> (Div, ActivityNavigation) {
    let lang = data.lang;
    let mut section = div().flex().flex_col().gap(px(16.0));

    let mut navigation = ActivityNavigation::default();
    for (group, rows) in data.groups.visible(data.filter) {
        let colors = group_colors(theme, group);
        let first_row = navigation.rows.len();
        let row_bounds = Rc::clone(&navigation.bounds);
        let mut group_rows = div()
            .on_children_prepainted(move |children, window, _| {
                let offset = window.element_offset();
                // The group heading is the first child. Store the card bounds before scrolling.
                for (slot, mut bounds) in row_bounds
                    .borrow_mut()
                    .iter_mut()
                    .skip(first_row)
                    .zip(children.into_iter().skip(1))
                {
                    bounds.origin -= offset;
                    *slot = Some(bounds);
                }
            })
            .id(SharedString::from(format!("activity-group:{group:?}")))
            .flex()
            .flex_col()
            .gap(px(6.0))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(dot_el(colors.dot))
                    .child(
                        div()
                            .text_size(px(12.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(rgb(theme.text_secondary))
                            .child(filter_label(lang, group)),
                    )
                    .child(count_badge(theme, colors.fg, rows.len())),
            );
        for row in rows {
            let row_id = format!("{:?}", row.id);
            let key = SharedString::from(format!("activity-focus:{row_id}"));
            let focus = window.use_keyed_state(key, cx, |_, cx| cx.focus_handle().tab_stop(true));
            let focus = focus.read(cx).clone();
            group_rows = group_rows.child(activity_card(
                theme, &data, row, &row_id, &focus, cx, on_card,
            ));
            navigation.rows.push(row.id.clone());
            navigation.focus.push(focus);
        }
        section = section.child(group_rows);
    }

    navigation
        .bounds
        .borrow_mut()
        .resize(navigation.rows.len(), None);
    if navigation.rows.is_empty() {
        let copy = empty_activity_copy(
            lang,
            data.loading,
            data.search_empty,
            data.filter,
            &data.empty,
        );
        section = section.child(
            div()
                .p_3()
                .rounded(px(10.0))
                .border_hairline()
                .border_color(theme.border_subtle)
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
    (section, navigation)
}

pub(crate) fn search_box<T: 'static>(
    theme: &ThemePalette,
    lang: UiLang,
    search: &SearchInput,
    search_focus: &FocusHandle,
    cx: &mut Context<T>,
    on_action: OnCardAction<T>,
    on_search_key: OnSearchKey<T>,
) -> Stateful<Div> {
    let (display, color) = if search.text.is_empty() {
        (
            card_text(lang, &CardMsg::SearchPlaceholder),
            theme.text_secondary,
        )
    } else {
        (search.text.clone(), theme.text_primary)
    };
    div()
        .id("cards-search")
        .track_focus(search_focus)
        .tab_index(0)
        .flex()
        .items_center()
        .gap(px(6.0))
        .w(px(190.0))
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
            on_action(this, CardAction::FocusSearch, window, cx)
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
        )))
        .child(
            div()
                .flex_none()
                .px_1()
                .rounded_sm()
                .bg(rgb(theme.bg_surface_hover))
                .font_family(mono_font())
                .text_size(px(11.5))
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
            GraceState::Stopped => workspace_text(lang, "Stopped", "Berhenti"),
            GraceState::Offline => workspace_text(lang, "Offline", "Luring"),
        })
}

fn activity_row_hover_style(theme: &ThemePalette, selected: bool) -> Option<StyleRefinement> {
    (!selected).then(|| StyleRefinement::default().bg(rgb(theme.bg_surface_hover)))
}

fn activity_row_focus_style(theme: &ThemePalette, selected: bool) -> StyleRefinement {
    if selected {
        theme.focus_style_with_shadows(StyleRefinement::default(), vec![theme.float_shadow()])
    } else {
        theme.focus_style(StyleRefinement::default())
    }
}

fn activity_row_shell(theme: &ThemePalette, row_id: &str, selected: bool) -> Stateful<Div> {
    div()
        .id(SharedString::from(format!("activity:{row_id}")))
        .flex()
        .flex_col()
        .gap(px(8.0))
        .p_3()
        .rounded(px(8.0))
        .border_hairline()
        .border_color(gpui::transparent_black())
        .when(selected, |el| {
            el.bg(rgba(theme.bg_frost))
                .border_color(theme.border_subtle)
                .shadow(vec![theme.float_shadow()])
        })
        .cursor_pointer()
        .when_some(activity_row_hover_style(theme, selected), |el, hover| {
            el.hover(move |mut s| {
                s.refine(&hover);
                s
            })
        })
        .focus(move |mut s| {
            s.refine(&activity_row_focus_style(theme, selected));
            s
        })
}

fn activity_card<T: 'static>(
    theme: &'static ThemePalette,
    data: &Activity<'_>,
    row: &ActivityRow,
    row_id: &str,
    focus: &FocusHandle,
    cx: &mut Context<T>,
    on_action: OnCardAction<T>,
) -> Stateful<Div> {
    let selected = data.selected == Some(&row.id);
    let lang = data.lang;
    let summary = &row.summary;
    let action = CardAction::open_activity(&row.id);
    let mut card = activity_row_shell(theme, row_id, selected)
        .track_focus(focus)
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
                        .font_family(mono_font())
                        .text_size(px(11.5))
                        .text_color(rgb(theme.text_secondary))
                        .child(relative_time(lang, data.now_ms, summary.updated_ms)),
                ),
        )
        .child(
            div()
                .font_weight(FontWeight::MEDIUM)
                .text_size(px(13.5))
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
        tags = tags.child(file_chip(theme, lang, row_id, i, chip));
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
    // A grace row (`Just finished`/`Stopped`/`Offline`) is no live turn, and a modal overlay
    // covers the list entirely; neither may show or ack a note.
    if !data.notes_hidden
        && row.grace.is_none()
        && let ActivityId::Live(_, key) = &row.id
        && let Some(note) = data.syntax_note.visible_for(key)
    {
        card = card.child(live_syntax_note(
            theme,
            lang,
            note,
            data.syntax_note.known_concepts(),
            data.syntax_note.open_concept(),
            data.syntax_note.shown_mode(data.syntax_glossary, lang),
            data.syntax_note.answer_revealed(),
            data.syntax_glossary,
            data.syntax_note.frames(),
            cx,
            on_action,
        ));
    }
    card
}

/// A changed file: its name, `×n` when edited more than once, red with ▲
/// when an edit is important, and blue-tinted when it matches the search.
fn file_chip(
    theme: &'static ThemePalette,
    lang: UiLang,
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
    if chip.via_cmd {
        el = el.child(via_cmd_badge(theme, lang));
    }
    if !chip.tooltip.is_empty() {
        let lines = chip.tooltip.clone();
        el = el.tooltip(move |window, cx| tooltip_view(theme, lines.clone(), window, cx));
    }
    el
}

fn empty_activity_copy(
    lang: UiLang,
    loading: bool,
    search_empty: bool,
    filter: StatusFilter,
    empty: &CardMsg,
) -> String {
    // Before the first response, `loading` is still false; the Loading
    // message must win over filter copy so no filter claims an empty history.
    if loading || matches!(empty, CardMsg::Loading) {
        return card_text(lang, empty);
    }
    if search_empty && filter == StatusFilter::Failed {
        return workspace_text(lang, "No failed activity.", "Tidak ada aktivitas gagal.").into();
    }
    if !search_empty || filter != StatusFilter::All {
        return workspace_text(
            lang,
            "No matching activity",
            "Tidak ada aktivitas yang cocok",
        )
        .into();
    }
    card_text(lang, empty)
}

#[cfg(test)]
mod tests {
    use gpui::{Fill, Hsla, Styled, rgba};
    use rocky_proto::pipe::Status;

    use super::*;
    use crate::ui::theme::ThemeMode;

    #[test]
    fn activity_row_drops_border_and_selected_uses_frost_with_shadow() {
        for mode in [ThemeMode::Dark, ThemeMode::Light] {
            let theme = mode.palette();
            let mut idle = activity_row_shell(theme, "idle", false);
            let idle_style = idle.style();
            assert_eq!(idle_style.border_color, Some(gpui::transparent_black()));
            assert_eq!(idle_style.background, None);
            assert!(idle_style.box_shadow.is_none());

            let mut selected = activity_row_shell(theme, "selected", true);
            let selected_style = selected.style();
            assert_eq!(
                selected_style.border_color,
                Some(Hsla::from(theme.border_subtle))
            );
            assert_eq!(
                selected_style.background,
                Some(Fill::from(Hsla::from(rgba(theme.bg_frost))))
            );
            assert_eq!(
                selected_style.box_shadow.as_deref(),
                Some(&[theme.float_shadow()][..])
            );
        }
    }

    #[test]
    fn activity_row_preserves_selection_on_hover_and_focus() {
        for mode in [ThemeMode::Dark, ThemeMode::Light] {
            let theme = mode.palette();

            let mut unselected = activity_row_shell(theme, "idle", false);
            let mut unselected_hover = gpui::Style::default();
            unselected_hover.refine(unselected.style());
            if let Some(hover) = activity_row_hover_style(theme, false) {
                unselected_hover.refine(&hover);
            }
            assert_eq!(
                unselected_hover.background,
                Some(Fill::from(Hsla::from(rgb(theme.bg_surface_hover))))
            );

            let mut unselected_focus = gpui::Style::default();
            unselected_focus.refine(unselected.style());
            unselected_focus.refine(&activity_row_focus_style(theme, false));
            assert_eq!(
                unselected_focus.border_color,
                Some(Hsla::from(theme.focus_border))
            );
            assert_eq!(
                unselected_focus.box_shadow.as_slice(),
                &[theme.focus_ring()]
            );

            let mut selected = activity_row_shell(theme, "selected", true);
            let mut selected_hover = gpui::Style::default();
            selected_hover.refine(selected.style());
            if let Some(hover) = activity_row_hover_style(theme, true) {
                selected_hover.refine(&hover);
            }
            assert_eq!(
                selected_hover.background,
                Some(Fill::from(Hsla::from(rgba(theme.bg_frost))))
            );
            assert_eq!(
                selected_hover.box_shadow.as_slice(),
                &[theme.float_shadow()]
            );

            let mut selected_focus = gpui::Style::default();
            selected_focus.refine(selected.style());
            selected_focus.refine(&activity_row_focus_style(theme, true));
            assert_eq!(
                selected_focus.border_color,
                Some(Hsla::from(theme.focus_border))
            );
            assert_eq!(
                selected_focus.background,
                Some(Fill::from(Hsla::from(rgba(theme.bg_frost))))
            );
            assert_eq!(
                selected_focus.box_shadow.as_slice(),
                &[theme.float_shadow(), theme.focus_ring()]
            );
        }
    }

    #[test]
    fn needs_you_row_keeps_attention_pill() {
        for mode in [ThemeMode::Dark, ThemeMode::Light] {
            let theme = mode.palette();
            let mut pill = activity_status(theme, UiLang::En, Status::NeedsYou, None);
            let style = pill.style();
            assert_eq!(
                style.background,
                Some(Fill::from(Hsla::from(rgb(theme.status_attention.bg))))
            );
            assert_eq!(
                style.text.as_ref().and_then(|t| t.color),
                Some(Hsla::from(rgb(theme.status_attention.fg)))
            );
        }
    }

    #[test]
    fn failed_filter_uses_dedicated_empty_copy() {
        assert_eq!(
            empty_activity_copy(
                UiLang::En,
                false,
                true,
                StatusFilter::Failed,
                &CardMsg::Loading
            ),
            card_text(UiLang::En, &CardMsg::Loading)
        );
        assert_eq!(
            empty_activity_copy(
                UiLang::En,
                false,
                true,
                StatusFilter::Failed,
                &CardMsg::Empty
            ),
            "No failed activity."
        );
        assert_eq!(
            empty_activity_copy(
                UiLang::Id,
                false,
                true,
                StatusFilter::Failed,
                &CardMsg::Empty
            ),
            "Tidak ada aktivitas gagal."
        );
        assert_eq!(
            empty_activity_copy(
                UiLang::En,
                false,
                false,
                StatusFilter::Failed,
                &CardMsg::Empty
            ),
            "No matching activity"
        );
        assert_eq!(
            empty_activity_copy(
                UiLang::Id,
                false,
                false,
                StatusFilter::Failed,
                &CardMsg::Empty
            ),
            "Tidak ada aktivitas yang cocok"
        );
        assert_eq!(
            empty_activity_copy(UiLang::En, false, true, StatusFilter::Live, &CardMsg::Empty),
            "No matching activity"
        );
        assert_eq!(
            empty_activity_copy(UiLang::Id, false, true, StatusFilter::Live, &CardMsg::Empty),
            "Tidak ada aktivitas yang cocok"
        );
        assert_eq!(
            empty_activity_copy(
                UiLang::En,
                true,
                true,
                StatusFilter::Failed,
                &CardMsg::Loading
            ),
            card_text(UiLang::En, &CardMsg::Loading)
        );
    }
}
