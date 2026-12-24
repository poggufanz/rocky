//! Search and grouped Activity cards.

use std::collections::BTreeMap;
use std::{cell::RefCell, rc::Rc};

use gpui::prelude::*;
use gpui::{
    AnyElement, App, Context, Div, FocusHandle, FontWeight, KeyDownEvent, ListState, ScrollHandle,
    SharedString, Stateful, StyleRefinement, Window, div, px, rgb, rgba, svg,
};

use crate::cards_model::{ActivityGroups, ActivityId, ActivityRow, FileChip, StatusFilter};
pub use crate::cards_nav::CardAction;
use crate::clock::relative_time;
use crate::i18n::{CardMsg, UiLang, card_text, workspace_text};
use crate::now_model::GraceState;
use crate::search_input::SearchInput;
use crate::syntax_glossary_model::SyntaxGlossaryModel;
use crate::syntax_note_model::SyntaxNoteModel;
use crate::ui::harness::{HarnessKind, harness_icon_with_theme};
use crate::ui::settings_kit as kit;
use crate::ui::sidebar::{count_badge, filter_label, group_colors};
use crate::ui::status::{dot_el, status_marker, status_pill};
use crate::ui::syntax_note::live_syntax_note;
use crate::ui::theme::{HairlineExt, ThemePalette};
use crate::ui::tooltip::{
    TooltipPlacement, TooltipRow, TooltipSpec, TooltipTone, mono_font, via_cmd_badge,
    with_rocky_tooltip,
};
use crate::ui::url_label::{
    InlineTextStyle, format_repo_display, inline_url_or_path_text, repo_tooltip_spec,
};

pub type OnCardAction<T> = fn(&mut T, CardAction, &mut Window, &mut Context<T>);
pub type OnSearchKey<T> = fn(&mut T, &KeyDownEvent, &mut Context<T>);

pub(crate) struct Activity<'a> {
    pub lang: UiLang,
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
    pub now_ms: u64,
}

/// Flattened item in the virtualized Activity `gpui::list`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum FeedItem {
    ControlsInFeed,
    Banners,
    InboxDock,
    GroupHeading {
        group: StatusFilter,
        count: usize,
        first_section: bool,
    },
    Card {
        group: StatusFilter,
        group_index: usize,
        row_id: ActivityId,
    },
    EmptyState,
    LoadMore,
}

/// Flattens grouped Activity cards and surrounding chrome into a linear item list
/// for `gpui::list(ListState)`, returning `(feed_items, row_ids, row_to_feed_index)`.
pub(crate) fn build_feed_items(
    groups: &ActivityGroups,
    filter: StatusFilter,
    controls_in_feed: bool,
    has_banners: bool,
    has_inbox_dock: bool,
    inbox_focus: bool,
    has_more: bool,
) -> (Vec<FeedItem>, Vec<ActivityId>, Vec<usize>) {
    let mut items = Vec::new();
    let mut rows = Vec::new();
    let mut row_to_feed_index = Vec::new();
    if controls_in_feed && !inbox_focus {
        items.push(FeedItem::ControlsInFeed);
    }
    if has_banners {
        items.push(FeedItem::Banners);
    }
    if has_inbox_dock {
        items.push(FeedItem::InboxDock);
    }
    if inbox_focus {
        return (items, rows, row_to_feed_index);
    }
    let mut first_section = true;
    for (group, group_rows) in groups.visible(filter) {
        items.push(FeedItem::GroupHeading {
            group,
            count: group_rows.len(),
            first_section,
        });
        first_section = false;
        for (group_index, row) in group_rows.iter().enumerate() {
            let feed_ix = items.len();
            items.push(FeedItem::Card {
                group,
                group_index,
                row_id: row.id.clone(),
            });
            rows.push(row.id.clone());
            row_to_feed_index.push(feed_ix);
        }
    }
    if rows.is_empty() {
        items.push(FeedItem::EmptyState);
    }
    if has_more {
        items.push(FeedItem::LoadMore);
    }
    (items, rows, row_to_feed_index)
}

#[derive(Default, Clone)]
pub(crate) struct ActivityNavigation {
    pub rows: Vec<ActivityId>,
    pub row_to_feed_index: Vec<usize>,
    pub row_focus: Rc<RefCell<BTreeMap<ActivityId, FocusHandle>>>,
    pub list_state: Option<ListState>,
}

impl ActivityNavigation {
    pub(crate) fn selected_has_focus(&self, selected: &ActivityId, window: &Window) -> bool {
        self.row_focus
            .borrow()
            .get(selected)
            .is_some_and(|focus| focus.is_focused(window))
    }

    pub(crate) fn focus_for(&self, id: &ActivityId, cx: &mut App) -> FocusHandle {
        self.row_focus
            .borrow_mut()
            .entry(id.clone())
            .or_insert_with(|| cx.focus_handle().tab_stop(true))
            .clone()
    }

    pub(crate) fn focus_and_reveal(
        &self,
        index: usize,
        _scroll: &ScrollHandle,
        window: &mut Window,
        cx: &mut App,
    ) {
        let Some(id) = self.rows.get(index) else {
            return;
        };
        let handle = self.focus_for(id, cx);
        handle.focus(window);
        if let Some(list_state) = self.list_state.as_ref()
            && let Some(&feed_ix) = self.row_to_feed_index.get(index)
        {
            list_state.scroll_to_reveal_item(feed_ix);
        }
    }
}

pub(crate) fn group_heading_el(
    theme: &'static ThemePalette,
    lang: UiLang,
    group: StatusFilter,
    count: usize,
) -> Stateful<Div> {
    let colors = group_colors(theme, group);
    // Done is a muted soft-neutral checkmark, never the bright "live" dot.
    let marker = match group {
        StatusFilter::Done => status_marker(theme, rocky_proto::pipe::Status::Done),
        StatusFilter::Failed => status_marker(theme, rocky_proto::pipe::Status::Failed),
        _ => dot_el(colors.dot).into_any_element(),
    };
    div()
        .id(SharedString::from(format!("activity-group:{group:?}")))
        .flex()
        .items_center()
        .gap_2()
        .child(marker)
        .child(
            div()
                .text_size(px(12.0))
                .font_weight(FontWeight::MEDIUM)
                .text_color(rgb(theme.text_secondary))
                .child(filter_label(lang, group)),
        )
        .child(count_badge(theme, colors.fg, count))
}

pub(crate) fn empty_activity_el(theme: &'static ThemePalette, data: &Activity<'_>) -> Div {
    let copy = empty_activity_copy(
        data.lang,
        data.loading,
        data.search_empty,
        data.filter,
        &data.empty,
    );
    div()
        .p_3()
        .rounded(px(10.0))
        .border_hairline()
        .border_color(theme.border_subtle)
        .bg(rgb(theme.bg_surface))
        .text_sm()
        .text_color(rgb(theme.text_secondary))
        .child(copy)
}

pub(crate) fn load_more_el<T: 'static>(
    theme: &'static ThemePalette,
    lang: UiLang,
    loading: bool,
    cx: &mut Context<T>,
    on_card: OnCardAction<T>,
) -> Div {
    let label = if loading {
        CardMsg::Loading
    } else {
        CardMsg::LoadMore
    };
    div().flex().child(kit::button(
        theme,
        SharedString::from("cards-load-more"),
        card_text(lang, &label),
        kit::Weight::Normal,
        !loading,
        cx.listener(move |this, _, window, cx| on_card(this, CardAction::LoadMore, window, cx)),
    ))
}

pub(crate) fn activity_card_el<T: 'static>(
    theme: &'static ThemePalette,
    data: &Activity<'_>,
    row: &ActivityRow,
    focus: &FocusHandle,
    cx: &mut Context<T>,
    on_action: OnCardAction<T>,
) -> Stateful<Div> {
    let row_id = format!("{:?}", row.id);
    activity_card(theme, data, row, &row_id, focus, cx, on_action)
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
        theme.focus_style_with_shadows(StyleRefinement::default(), vec![theme.card_shadow()])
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
                .shadow(vec![theme.card_shadow()])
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
        .child(inline_url_or_path_text(
            &format!("activity-title:{row_id}"),
            theme,
            lang,
            &summary.title,
            InlineTextStyle::medium(
                13.5,
                if row.grace.is_some() {
                    theme.text_secondary
                } else {
                    theme.text_primary
                },
            ),
        ));

    let repo_display = format_repo_display(
        summary.project.as_deref(),
        summary
            .project_locator
            .as_deref()
            .or(Some(summary.project_id.0.as_str())),
        false,
    );
    // No location at all (no git root, no cwd): render no repo pill on the
    // card; the sidebar groups such cards under "No repository" instead of
    // repeating "unknown repo" on every card.
    let repo_el: Option<AnyElement> = repo_display.as_ref().map(|display| {
        let mut repo_badge = div()
            .id(SharedString::from(format!("card-repo:{row_id}")))
            .flex()
            .items_center()
            .gap(px(4.0))
            .max_w_full()
            .min_w_0()
            .px(px(6.0))
            .py(px(1.0))
            .rounded(px(4.0))
            .bg(rgb(theme.bg_sidebar))
            .text_xs()
            .text_color(rgb(theme.text_secondary));
        if summary.project_is_folder {
            repo_badge = repo_badge.child(
                svg()
                    .path("icons/folder.svg")
                    .size(px(11.0))
                    .flex_shrink_0()
                    .text_color(rgb(theme.text_secondary)),
            );
        }
        let repo_badge = repo_badge.child(div().min_w_0().truncate().child(display.label.clone()));
        match display.tooltip_target.as_deref() {
            Some(target) => with_rocky_tooltip(
                format!("card-repo:{row_id}:tooltip"),
                TooltipPlacement::Top,
                theme,
                repo_tooltip_spec(
                    &display.context_title,
                    Some(target),
                    TooltipTone::Neutral,
                    lang,
                ),
                repo_badge,
            ),
            None => repo_badge.into_any_element(),
        }
    });

    let mut tags = div().flex().flex_wrap().items_center().gap(px(6.0));
    if let Some(repo_el) = repo_el {
        tags = tags.child(repo_el);
    }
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
) -> AnyElement {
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
        let mut iter = chip.tooltip.iter().cloned();
        let mut rows = Vec::with_capacity(chip.tooltip.len());
        if let Some(first) = iter.next() {
            if first.code.is_none() {
                rows.push(TooltipRow::Mono(first.text));
            } else {
                rows.push(TooltipRow::from(first));
            }
        }
        rows.extend(iter.map(TooltipRow::from));
        let spec = TooltipSpec::from_rows(rows);
        return with_rocky_tooltip(
            format!("card-file:{card_id}:{idx}:tooltip"),
            TooltipPlacement::Top,
            theme,
            spec,
            el,
        );
    }
    el.into_any_element()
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
                Some(&[theme.card_shadow()][..])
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
            assert!(
                unselected_focus.box_shadow.is_empty(),
                "unselected focus uses crisp border without interior-bleeding box shadow"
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
            assert_eq!(selected_hover.box_shadow.as_slice(), &[theme.card_shadow()]);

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
            assert_eq!(selected_focus.box_shadow.as_slice(), &[theme.card_shadow()]);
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

    #[test]
    fn build_feed_items_places_inbox_dock_above_feed_and_hides_feed_in_focus_mode() {
        let groups = ActivityGroups::default();

        // Auto-hidden when has_inbox_dock is false.
        let (hidden, _, _) = build_feed_items(
            &groups,
            StatusFilter::All,
            false,
            false,
            false,
            false,
            false,
        );
        assert_eq!(hidden, vec![FeedItem::EmptyState]);

        // Placed before normal feed items when visible.
        let (with_dock, _, _) =
            build_feed_items(&groups, StatusFilter::All, true, true, true, false, false);
        assert_eq!(
            with_dock,
            vec![
                FeedItem::ControlsInFeed,
                FeedItem::Banners,
                FeedItem::InboxDock,
                FeedItem::EmptyState,
            ]
        );

        // Inbox focus mode shows only banners + dock (no normal feed cards or activity controls).
        let (focused, rows, _) =
            build_feed_items(&groups, StatusFilter::All, true, true, true, true, true);
        assert_eq!(focused, vec![FeedItem::Banners, FeedItem::InboxDock]);
        assert!(rows.is_empty());
    }
}
