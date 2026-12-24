//! Pure navigation, reconnect refresh, and inbox routing helpers for change card views.

use std::ops::Range;

use rocky_proto::pipe::{AgentKey, ClientMsg, ServerMsg};
use rocky_proto::translate::QuoteLang;

use crate::atlas_model::ProjectId;
use crate::card_detail_model::{DetailModel, DetailState, DiffModel};
use crate::cards_model::{ActivityId, CardsModel, WorkspaceCards};
use crate::i18n::UiLang;
use crate::now_model::LiveSelection;
use crate::search_input::{Key, SearchInput};
use crate::settings_view::View;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CardAction {
    FocusSearch,
    OpenDetail(String),
    OpenLive(ProjectId, AgentKey),
    LoadMore,
    BackFromDetail,
    OpenDiff(u32),
    BackFromDiff,
    DiffPage(u32),
    ToggleSyntaxNote(usize, usize),
    /// Expands or collapses one concept's best practice in the live note panel.
    ToggleSyntaxConcept {
        note_id: String,
        concept: u8,
    },
    /// Reveals the answer to the live note's recall question, by the id it painted.
    RevealSyntaxAnswer {
        note_id: String,
    },
    ToggleOriginal(String),
    /// Expands or collapses the full prompt in card detail "What was asked".
    TogglePrompt,
    /// Expands or collapses the wrapper-context drawer in card detail.
    TogglePromptWrappers,
    /// Expands or collapses the full prompt in the live inspector.
    ToggleLivePrompt,
    /// Expands or collapses the wrapper-context drawer in the live inspector.
    ToggleLiveWrappers,
    /// Closes the live syntax note shown on the running activity row, by the id it painted.
    CloseSyntaxNote(String),
}

impl CardAction {
    pub(crate) fn open_activity(id: &ActivityId) -> Self {
        match id {
            ActivityId::Card(id) => Self::OpenDetail(id.clone()),
            ActivityId::Live(project, key) => Self::OpenLive(project.clone(), key.clone()),
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum WorkspaceKeyAction {
    Card(CardAction),
    FocusActivity(usize),
    CloseHarness,
    CloseHelp,
    CloseLegend,
    CloseOnboardingReopen,
    LeaveSearch,
    ToggleTheme,
}

#[derive(Clone, Copy, Default)]
pub(crate) struct WorkspaceKeyState<'a> {
    pub view: View,
    /// Rows in the order shown when Activity is visible.
    pub activity_rows: Option<&'a [ActivityId]>,
    pub selected: Option<&'a ActivityId>,
    pub detail: Option<&'a DetailModel>,
    pub search_focused: bool,
    pub page_or_row_focused: bool,
    pub modal_panel_focused: bool,
    pub harness_open: bool,
    pub help_open: bool,
    pub inspector_open: bool,
    pub legend_open: bool,
    pub onboarding_reopen: bool,
}

pub(crate) fn map_workspace_key(
    key: &str,
    modified: bool,
    held: bool,
    state: WorkspaceKeyState<'_>,
) -> Option<WorkspaceKeyAction> {
    use WorkspaceKeyAction::{
        Card, CloseHarness, CloseHelp, CloseLegend, CloseOnboardingReopen, FocusActivity,
        LeaveSearch, ToggleTheme,
    };

    if modified {
        return None;
    }
    Some(match key {
        "escape" if !held => match state.view {
            View::Onboarding if state.onboarding_reopen => CloseOnboardingReopen,
            _ if state.harness_open && !matches!(state.view, View::Onboarding | View::Removed) => {
                CloseHarness
            }
            View::BlockDiff => Card(CardAction::BackFromDiff),
            _ if state.help_open => CloseHelp,
            _ if state.legend_open => CloseLegend,
            _ if state.search_focused => LeaveSearch,
            _ if state.inspector_open => Card(CardAction::BackFromDetail),
            _ => return None,
        },
        _ if state.search_focused => return None,
        "t" if !held && !matches!(state.view, View::Onboarding | View::Removed) => ToggleTheme,
        _ if state.harness_open => return None,
        "enter" if !state.page_or_row_focused && !state.modal_panel_focused => return None,
        "enter" | "d" if state.view == View::CardDetail && state.inspector_open && !held => {
            let model = state.detail.filter(|detail| !detail.revision_is_stale())?;
            let DetailState::Ready(detail) = model.state() else {
                return None;
            };
            Card(CardAction::OpenDiff(detail.first_diff_seq()?))
        }
        _ if !matches!(state.view, View::Agents | View::CardDetail) => return None,
        "/" if state.activity_rows.is_some() => Card(CardAction::FocusSearch),
        "j" | "down" | "k" | "up" => {
            let rows = state.activity_rows?;
            let current = state
                .selected
                .and_then(|id| rows.iter().position(|row| row == id));
            let next = match current {
                None => 0,
                Some(i) if matches!(key, "j" | "down") => i + 1,
                Some(i) => i.checked_sub(1)?,
            };
            rows.get(next)?;
            FocusActivity(next)
        }
        _ => return None,
    })
}

/// Reveal the row with the smallest scroll change, using its unscrolled bounds.
pub(crate) fn reveal_row_offset(
    row: Range<f32>,
    viewport: Range<f32>,
    offset: f32,
    max_offset: f32,
) -> f32 {
    let align_top = viewport.start - row.start;
    let align_bottom = viewport.end - row.end;
    offset
        .clamp(align_top.min(align_bottom), align_top.max(align_bottom))
        .clamp(-max_offset, 0.0)
}

/// Pure result of handling one keydown on the card search box.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SearchKeyAction {
    Updated(SearchInput),
    RequestPaste,
    Ignored,
}

/// Maps GPUI keystroke fields to a pure search input update or paste request.
pub fn map_search_key(
    current: &SearchInput,
    key: &str,
    key_char: Option<&str>,
    secondary_mod: bool,
    other_mod: bool,
) -> SearchKeyAction {
    if secondary_mod && !other_mod && key.eq_ignore_ascii_case("v") {
        return SearchKeyAction::RequestPaste;
    }
    if secondary_mod || other_mod {
        return SearchKeyAction::Ignored;
    }
    let next = match key {
        "backspace" => current.apply(Key::Backspace),
        "escape" => current.apply(Key::Escape),
        "space" => current.apply(Key::Char(" ")),
        _ => match key_char {
            Some(s) => current.apply(Key::Char(s)),
            None => return SearchKeyAction::Ignored,
        },
    };
    if next == *current {
        SearchKeyAction::Ignored
    } else {
        SearchKeyAction::Updated(next)
    }
}

/// Builds outgoing refresh requests when a `Snapshot` marks a (re)connection.
pub fn on_reconnect(
    cards: &mut CardsModel,
    detail: Option<&mut DetailModel>,
    diff: Option<&mut DiffModel>,
    target: Option<QuoteLang>,
    mut next_id: impl FnMut() -> u64,
) -> Vec<ClientMsg> {
    let cards_id = next_id();
    let cards_msg = cards
        .set_target(target, cards_id)
        .unwrap_or_else(|| cards.request_first_page(cards_id));
    let mut out = vec![cards_msg];
    if let Some(d) = detail {
        out.push(d.reopen(next_id(), target));
    }
    if let Some(df) = diff {
        out.push(df.reopen(next_id()));
    }
    out
}

/// Outcome of routing one card-related server message through the list, detail, and diff models.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct CardMsgOutcome {
    pub(crate) any_changed: bool,
    pub(crate) detail_changed: bool,
}

/// Routes card-related server messages into the list, detail, and diff models.
pub fn route_card_msg(
    msg: &ServerMsg,
    view: &mut View,
    cards: &mut CardsModel,
    detail: &mut Option<DetailModel>,
    diff: &mut Option<DiffModel>,
    lang: UiLang,
) -> bool {
    route_card_msg_outcome(msg, view, cards, detail, diff, lang).any_changed
}

/// Routes card-related server messages and reports whether detail or diff state mutated.
pub(crate) fn route_card_msg_outcome(
    msg: &ServerMsg,
    view: &mut View,
    cards: &mut CardsModel,
    detail: &mut Option<DetailModel>,
    diff: &mut Option<DiffModel>,
    lang: UiLang,
) -> CardMsgOutcome {
    match msg {
        ServerMsg::Snapshot { settings, .. } => {
            let detail_changed = diff
                .as_mut()
                .is_some_and(|diff| diff.on_reconnect_settings(settings.syntax_notes_in_diff));
            CardMsgOutcome {
                any_changed: false,
                detail_changed,
            }
        }
        ServerMsg::Cards {
            id,
            items,
            next,
            translations,
        } => {
            let mut detail_changed = false;
            if cards.on_cards(*id, items.clone(), next.clone(), translations.clone())
                && let Some(d) = detail.as_mut()
                && let Some(item) = cards
                    .items()
                    .iter()
                    .find(|item| item.card_id == d.card_id())
                && d.observe_revision(item)
            {
                detail_changed = true;
                if *view == View::BlockDiff {
                    back_from_diff(view, diff);
                }
            }
            CardMsgOutcome {
                any_changed: true,
                detail_changed,
            }
        }
        ServerMsg::Card { item } => {
            cards.on_push(item.clone());
            let mut detail_changed = false;
            if detail.as_mut().is_some_and(|d| d.observe_revision(item)) {
                detail_changed = true;
                if *view == View::BlockDiff {
                    // The same sequence can point at a different block after a revision.
                    back_from_diff(view, diff);
                }
            }
            CardMsgOutcome {
                any_changed: true,
                detail_changed,
            }
        }
        ServerMsg::CardDetail {
            id,
            card,
            snippets,
            translations,
            pending,
        } => {
            if let Some(d) = detail.as_mut()
                && d.pending_id() == Some(*id)
            {
                if *view == View::BlockDiff && d.revision().is_some_and(|rev| rev != card.rev) {
                    back_from_diff(view, diff);
                }
                d.on_detail(
                    *id,
                    card.clone(),
                    snippets.clone(),
                    translations.clone(),
                    pending.clone(),
                    lang,
                );
                return CardMsgOutcome {
                    any_changed: true,
                    detail_changed: true,
                };
            }
            CardMsgOutcome::default()
        }
        ServerMsg::RelatedAttempts {
            card_id,
            rev,
            items,
        } => {
            let changed = detail
                .as_mut()
                .is_some_and(|d| d.on_related(card_id, *rev, items));
            CardMsgOutcome {
                any_changed: changed,
                detail_changed: changed,
            }
        }
        ServerMsg::QuoteTranslated { card_id, item } => {
            let changed = detail
                .as_mut()
                .is_some_and(|d| d.on_translated(card_id, item));
            CardMsgOutcome {
                any_changed: changed,
                detail_changed: changed,
            }
        }
        ServerMsg::QuoteSettled {
            card_id,
            quote_key,
            to,
        } => {
            let changed = detail
                .as_mut()
                .is_some_and(|d| d.on_settled(card_id, quote_key, *to));
            CardMsgOutcome {
                any_changed: changed,
                detail_changed: changed,
            }
        }
        ServerMsg::BlockDiff {
            id,
            lines,
            page,
            pages,
            missing,
        } => {
            if let Some(df) = diff.as_mut()
                && df.pending_id() == Some(*id)
            {
                df.on_diff(*id, lines.clone(), *page, *pages, *missing);
                return CardMsgOutcome {
                    any_changed: true,
                    detail_changed: true,
                };
            }
            CardMsgOutcome::default()
        }
        ServerMsg::Ack { id, ok, .. } => {
            if cards.on_ack(*id, *ok) {
                return CardMsgOutcome {
                    any_changed: true,
                    detail_changed: false,
                };
            }
            if let Some(d) = detail.as_mut()
                && d.pending_id() == Some(*id)
            {
                d.on_ack(*id, *ok);
                if d.reopened_not_found() {
                    back_from_detail(view, detail, diff);
                }
                return CardMsgOutcome {
                    any_changed: true,
                    detail_changed: true,
                };
            }
            if let Some(df) = diff.as_mut()
                && df.pending_id() == Some(*id)
            {
                df.on_ack(*id, *ok);
                if df.reopened_not_found() {
                    back_from_detail(view, detail, diff);
                }
                return CardMsgOutcome {
                    any_changed: true,
                    detail_changed: true,
                };
            }
            CardMsgOutcome::default()
        }
        _ => CardMsgOutcome::default(),
    }
}

/// Opens a change card detail view and clears any prior diff view state.
pub fn open_detail(
    view: &mut View,
    detail: &mut Option<DetailModel>,
    diff: &mut Option<DiffModel>,
    card_id: String,
    id: u64,
    target: Option<QuoteLang>,
) -> Option<ClientMsg> {
    if *view == View::CardDetail
        && detail
            .as_ref()
            .is_some_and(|d| d.card_id() == card_id && !matches!(d.state(), DetailState::NotFound))
    {
        return None;
    }
    *diff = None;
    let (m, msg) = DetailModel::open(card_id, id, target);
    *detail = Some(m);
    *view = View::CardDetail;
    Some(msg)
}

/// Opens the paged diff view for block `seq` from the currently open detail card.
pub fn open_diff(
    view: &mut View,
    detail: Option<&DetailModel>,
    diff: &mut Option<DiffModel>,
    seq: u32,
    id: u64,
) -> Option<ClientMsg> {
    let detail = detail.filter(|d| !d.revision_is_stale())?;
    let card_id = detail.card_id().to_string();
    let (m, msg) = DiffModel::open(card_id, seq, id);
    *diff = Some(m);
    *view = View::BlockDiff;
    Some(msg)
}

/// Navigates from the block diff view back to the open card detail view.
pub fn back_from_diff(view: &mut View, diff: &mut Option<DiffModel>) {
    *diff = None;
    *view = View::CardDetail;
}

/// Navigates from card detail back to the card list view.
pub fn back_from_detail(
    view: &mut View,
    detail: &mut Option<DetailModel>,
    diff: &mut Option<DiffModel>,
) {
    *diff = None;
    *detail = None;
    if matches!(*view, View::CardDetail | View::BlockDiff) {
        *view = View::Agents;
    }
}

/// Keeps the match even if a later message starts another turn on the same agent.
pub(crate) fn remember_live_handoff(
    handoff: &mut Option<String>,
    live: Option<&LiveSelection>,
    cards: &WorkspaceCards,
) {
    if handoff.is_none()
        && let Some(entry) = live.and_then(LiveSelection::grace)
        && let Some(card) = cards.saved_turn(entry)
    {
        *handoff = Some(card.card_id.clone());
    }
}

/// Opens the same saved turn that replaces the selected live row in Activity.
pub(crate) fn promote_live_detail(
    live: &mut Option<LiveSelection>,
    detail: &mut Option<DetailModel>,
    handoff: Option<String>,
    target: Option<QuoteLang>,
    next_id: impl FnOnce() -> u64,
) -> Option<ClientMsg> {
    if live.is_none() || detail.is_some() {
        return None;
    }
    let (selected, request) = DetailModel::open(handoff?, next_id(), target);
    *detail = Some(selected);
    *live = None;
    Some(request)
}

#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_keyboard;
#[cfg(test)]
mod tests_translate;
