//! Live syntax notes for the desk: at most one note on screen, acked only when it is shown.
//!
//! A note arrives on the pipe long before it is on screen. Receipt only admits a candidate for
//! an actively running activity row in a visible window — a grace row (`Just finished` /
//! `Stopped` / `Offline`) is already a finished turn — and the `Rendered` ack is sent by
//! [`SyntaxNoteModel::confirm_frame`] after the panel reported the frame that presented it. A
//! candidate that is hidden, off screen, superseded, or for a finished turn is dropped before
//! that, so a timing measurement never looks faster than the display.
//!
//! Presentation caps are charged from the same presented frame, never from receipt: a note
//! that was replaced, hidden, or never painted spends no per-turn, gap, or hourly budget. The
//! caps only gate receipt, so an eligible note can replace the one panel after the gap without
//! a Close in between.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeSet, VecDeque};
use std::rc::Rc;

use rocky_proto::pipe::{AgentKey, ClientMsg};
use rocky_proto::syntax::{NoteEvent, NoteMode, SyntaxNote};

use crate::cards_model::{ActivityGroups, ActivityId, StatusFilter};
use crate::i18n::UiLang;
use crate::syntax_glossary_model::SyntaxGlossaryModel;

/// Automatic notes one turn may show.
pub const MAX_AUTO_PER_TURN: usize = 2;
/// Earliest a later automatic note may follow the previous one.
pub const MIN_GAP_MS: u64 = 60_000;
/// Automatic notes allowed in one rolling hour.
pub const MAX_PER_HOUR: usize = 8;
/// The window the hourly cap counts.
const HOUR_MS: u64 = 3_600_000;
/// Note ids remembered after they leave the panel, so a replayed line cannot reappear.
const MEMORY_CAP: usize = 256;
/// Memory older than this cannot belong to a live turn any more.
const MEMORY_TTL_MS: u64 = 10 * 60_000;
/// One presented panel frame: which note it showed, which concepts it drew, and when the
/// presentation was confirmed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FrameSeen {
    pub note_id: String,
    pub key: AgentKey,
    /// Concepts whose glossary text the panel actually drew, in note order. The ack charges
    /// exactly these, so a dictionary change between paint and confirmation cannot bill a
    /// concept that frame never showed.
    pub concepts: Vec<u8>,
    /// The mode the panel actually drew in this frame. A dictionary change between paint and
    /// confirmation can make this disagree with [`SyntaxNoteModel::drawn_mode`]; such evidence
    /// is refused rather than relabelled.
    pub mode: NoteMode,
    /// Confirmation time of the presented frame, in Unix milliseconds. It is stamped after the
    /// present, never at prepaint, so a measurement can only come out slower than the display.
    pub at_ms: u64,
}

/// Frames reported for the visible note, with a revision that revokes stale callbacks.
#[derive(Debug, Default)]
struct FrameLog {
    revision: Cell<u64>,
    presented: RefCell<Option<FrameSeen>>,
}

/// Handle the panel shares with the model. The panel records the frame that presented its
/// note; a callback scheduled before the note was dropped, closed, or replaced is revoked.
#[derive(Debug, Clone, Default)]
pub struct FrameSlot(Rc<FrameLog>);

impl FrameSlot {
    /// The revision to capture when scheduling a frame callback.
    pub fn revision(&self) -> u64 {
        self.0.revision.get()
    }

    /// Records the frame that presented the note, keeping the first one. `concepts` are the ones
    /// the panel drew in that frame and `mode` is the mode it drew them in. Returns whether it
    /// was recorded; a callback from before a drop, close, replacement, or dictionary change is
    /// ignored.
    pub fn record(
        &self,
        revision: u64,
        note_id: &str,
        key: &AgentKey,
        concepts: &[u8],
        mode: NoteMode,
        at_ms: u64,
    ) -> bool {
        if self.0.revision.get() != revision {
            return false;
        }
        let mut frame = self.0.presented.borrow_mut();
        if frame.is_some() {
            return false;
        }
        *frame = Some(FrameSeen {
            note_id: note_id.to_string(),
            key: key.clone(),
            concepts: concepts.to_vec(),
            mode,
            at_ms,
        });
        true
    }

    /// Revokes any pending or recorded frame.
    fn clear(&self) {
        self.0.revision.set(self.0.revision.get().wrapping_add(1));
        self.0.presented.borrow_mut().take();
    }

    fn take(&self) -> Option<FrameSeen> {
        self.0.presented.borrow_mut().take()
    }

    /// Whether a presented frame waits to be confirmed or refused.
    pub fn has_frame(&self) -> bool {
        self.0.presented.borrow().is_some()
    }
}

/// The note the panel shows until its row, its turn, or the user ends it.
#[derive(Debug)]
struct ShownNote {
    note: SyntaxNote,
    /// Concepts the panel can explain, in note order. Only these rows are drawn and acked.
    concepts: Vec<u8>,
    /// Frame time of the `Rendered` ack, once it was sent.
    rendered_ack_ms: Option<u64>,
    /// Mode the confirmed `Rendered` ack reported, once it was sent.
    rendered_mode: Option<NoteMode>,
    /// Whether the reader revealed this note's recall answer.
    revealed: bool,
}

/// Presentation state of one turn, keyed by the agent key and the card the turn will close as.
#[derive(Debug)]
struct TurnUse {
    key: AgentKey,
    card_id: String,
    shown: usize,
    muted: bool,
}

/// Bounded, time-limited memory of ids (notes shown, cards completed).
#[derive(Debug, Default)]
struct Recent {
    entries: VecDeque<(String, u64)>,
}

impl Recent {
    fn remember(&mut self, id: &str, now_ms: u64) {
        if self.contains(id) {
            return;
        }
        if self.entries.len() >= MEMORY_CAP {
            self.entries.pop_front();
        }
        self.entries.push_back((id.to_string(), now_ms));
    }

    fn contains(&self, id: &str) -> bool {
        self.entries.iter().any(|(known, _)| known == id)
    }

    fn sweep(&mut self, now_ms: u64) {
        let oldest = now_ms.saturating_sub(MEMORY_TTL_MS);
        self.entries.retain(|(_, at)| *at >= oldest);
    }
}

/// Desk-side state of the live syntax-note channel.
#[derive(Debug, Default)]
pub struct SyntaxNoteModel {
    shown: Option<ShownNote>,
    frames: FrameSlot,
    /// Cards the desk has seen, which marks their turn complete even if the key is live again.
    cards: Recent,
    /// Notes already shown, closed, or dropped; a replay of one of these is ignored.
    notes: Recent,
    /// Per-turn automatic-note counts and Close mutes, oldest first.
    turns: VecDeque<TurnUse>,
    /// Confirmation times of the automatic notes in the last rolling hour, oldest first.
    charges: VecDeque<u64>,
    /// Concept whose best practice the panel reveals.
    open_concept: Option<u8>,
}

impl SyntaxNoteModel {
    /// Creates an empty model.
    pub fn new() -> Self {
        Self::default()
    }

    /// The mode the panel draws for `note`: its recall question only when the note asks about a
    /// concept it carries and the served dictionary has that question's text in `lang`.
    ///
    /// A pack older than the binary, a question removed by a pack refresh, or a broken entry
    /// with no text falls back to the explanation instead.
    pub fn drawn_mode(note: &SyntaxNote, glossary: &SyntaxGlossaryModel, lang: UiLang) -> NoteMode {
        let Some(concept) = note.recall else {
            return NoteMode::Explain;
        };
        if !note.notes.iter().any(|note| note.concept == concept) {
            return NoteMode::Explain;
        }
        match glossary.recall(concept, lang) {
            Some(question) if !question.trim().is_empty() => NoteMode::Recall,
            _ => NoteMode::Explain,
        }
    }

    /// The drawn mode of an admitted note: a recall question only when the asked concept is one
    /// admission kept. A wider dictionary may explain a concept the note was admitted without,
    /// but that note may never ask about or draw it.
    fn shown_drawn_mode(
        shown: &ShownNote,
        glossary: &SyntaxGlossaryModel,
        lang: UiLang,
    ) -> NoteMode {
        match Self::drawn_mode(&shown.note, glossary, lang) {
            NoteMode::Recall
                if shown
                    .note
                    .recall
                    .is_some_and(|concept| shown.concepts.contains(&concept)) =>
            {
                NoteMode::Recall
            }
            _ => NoteMode::Explain,
        }
    }

    /// The mode the visible note draws now.
    ///
    /// Until the `Rendered` ack, the served dictionary decides. After the ack, a note the daemon
    /// recorded as the explanation never turns back into a question it already cleared, and a
    /// recall note whose dictionary question disappeared falls back to the explanation.
    pub fn shown_mode(&self, glossary: &SyntaxGlossaryModel, lang: UiLang) -> NoteMode {
        let Some(shown) = self.shown.as_ref() else {
            return NoteMode::Explain;
        };
        let drawn = Self::shown_drawn_mode(shown, glossary, lang);
        match shown.rendered_mode {
            None | Some(NoteMode::Recall) => drawn,
            Some(NoteMode::Explain) => NoteMode::Explain,
        }
    }

    /// The frame slot the panel reports its presented frame into.
    pub fn frames(&self) -> FrameSlot {
        self.frames.clone()
    }

    /// True while a note waits to be shown or is on screen.
    pub fn is_showing(&self) -> bool {
        self.shown.is_some()
    }

    /// The note the desk draws for `key`, when it is the visible one.
    pub fn visible_for(&self, key: &AgentKey) -> Option<&SyntaxNote> {
        self.shown
            .as_ref()
            .map(|shown| &shown.note)
            .filter(|note| &note.key == key)
    }

    /// The id of the note the panel shows, when one is visible.
    pub fn shown_id(&self) -> Option<&str> {
        self.shown.as_ref().map(|shown| shown.note.note_id.as_str())
    }

    /// The key whose row shows the note, when one is visible.
    pub fn shown_key(&self) -> Option<&AgentKey> {
        self.shown.as_ref().map(|shown| &shown.note.key)
    }

    /// The concepts the panel explains, in note order. Empty when no note is visible.
    pub fn known_concepts(&self) -> &[u8] {
        self.shown
            .as_ref()
            .map_or(&[], |shown| shown.concepts.as_slice())
    }

    /// The concept whose best practice is revealed, when one is expanded.
    pub fn open_concept(&self) -> Option<u8> {
        self.open_concept
    }

    /// Whether the reader revealed the visible note's recall answer.
    pub fn answer_revealed(&self) -> bool {
        self.shown.as_ref().is_some_and(|shown| shown.revealed)
    }

    /// Whether the visible note still waits for its one `Rendered` ack.
    pub fn awaiting_ack(&self) -> bool {
        self.shown
            .as_ref()
            .is_some_and(|shown| shown.rendered_ack_ms.is_none())
    }

    /// Whether a presented frame waits to be confirmed or refused.
    pub fn frame_pending(&self) -> bool {
        self.frames.has_frame()
    }

    /// Expands or collapses one known concept's best practice. Returns whether the panel must
    /// be redrawn; a click from a superseded note changes nothing.
    pub fn toggle_concept(&mut self, note_id: &str, concept: u8) -> bool {
        let Some(shown) = self.shown.as_ref() else {
            return false;
        };
        if shown.note.note_id != note_id || !shown.concepts.contains(&concept) {
            return false;
        }
        self.open_concept = (self.open_concept != Some(concept)).then_some(concept);
        true
    }

    /// Remembers a change card, which marks that turn complete and forgets its caps and mute.
    pub fn mark_card_known(&mut self, card_id: &str, now_ms: u64) {
        self.cards.sweep(now_ms);
        self.cards.remember(card_id, now_ms);
        self.turns.retain(|turn| turn.card_id != card_id);
    }

    pub(crate) fn retain_turns(&mut self, keep: impl Fn(&AgentKey) -> bool) {
        self.turns.retain(|turn| keep(&turn.key));
    }

    /// Admits `note` for a live row in a visible window. Returns whether it is now the visible
    /// note. Never acks: [`Self::confirm_frame`] sends the `Rendered` ack once it is on screen.
    ///
    /// A hidden window clears the panel instead of queuing the note, so it can never appear
    /// later. A note for a finished key, a completed card, a replay, or an older emission than
    /// the shown one is dropped. A note with no concept the served dictionary can explain is
    /// dropped too, so a pack older than the binary shows nothing and acks nothing.
    ///
    /// The presentation caps gate receipt but are charged only by [`Self::confirm_frame`]:
    /// dropped notes spend no budget, and a later eligible note may replace the one panel once
    /// the gap has passed without Close in between. Receipt never registers a turn, so a
    /// candidate that is never painted leaves no cap or mute behind.
    pub fn on_note(
        &mut self,
        note: SyntaxNote,
        live_keys: &BTreeSet<AgentKey>,
        window_visible: bool,
        glossary: &SyntaxGlossaryModel,
        now_ms: u64,
    ) -> bool {
        self.cards.sweep(now_ms);
        self.notes.sweep(now_ms);
        self.charges
            .retain(|at| now_ms.saturating_sub(*at) < HOUR_MS);
        if !window_visible {
            self.drop_shown(now_ms);
            return false;
        }
        if !live_keys.contains(&note.key) {
            if self
                .shown
                .as_ref()
                .is_some_and(|shown| shown.note.key == note.key)
            {
                self.drop_shown(now_ms);
            }
            return false;
        }
        if self.cards.contains(&note.card_id) || self.notes.contains(&note.note_id) {
            return false;
        }
        if let Some(shown) = self.shown.as_ref()
            && (shown.note.note_id == note.note_id || note.emitted_ms < shown.note.emitted_ms)
        {
            return false;
        }
        let concepts = served_concepts(&note, glossary);
        if concepts.is_empty() {
            return false;
        }
        if self
            .turn_use(&note.key, &note.card_id)
            .is_some_and(|turn| turn.muted || turn.shown >= MAX_AUTO_PER_TURN)
        {
            self.notes.remember(&note.note_id, now_ms);
            return false;
        }
        if self
            .charges
            .back()
            .is_some_and(|last| now_ms.saturating_sub(*last) < MIN_GAP_MS)
        {
            self.notes.remember(&note.note_id, now_ms);
            return false;
        }
        if self.charges.len() >= MAX_PER_HOUR {
            self.notes.remember(&note.note_id, now_ms);
            return false;
        }
        // The previous note's frame can never ack the replacement, and a replay of it must not
        // come back once the newest note is gone.
        if let Some(shown) = self.shown.take() {
            self.notes.remember(&shown.note.note_id, now_ms);
        }
        self.frames.clear();
        self.open_concept = None;
        self.shown = Some(ShownNote {
            note,
            concepts,
            rendered_ack_ms: None,
            rendered_mode: None,
            revealed: false,
        });
        true
    }

    /// Sends the one `Rendered` ack for the frame the panel reported, after rechecking that the
    /// same note is still shown for a live row in a visible window. The confirmed frame is what
    /// charges the presentation caps and the concepts that frame actually drew; a frame whose
    /// evidence no longer matches the admitted note, or whose drawn mode no longer matches the
    /// served dictionary, is refused rather than relabelled.
    pub fn confirm_frame(
        &mut self,
        live_keys: &BTreeSet<AgentKey>,
        window_visible: bool,
        glossary: &SyntaxGlossaryModel,
        lang: UiLang,
    ) -> Option<ClientMsg> {
        let frame = self.frames.take()?;
        if !window_visible {
            return None;
        }
        let (note_id, key, card_id, mode, concepts) = {
            let shown = self.shown.as_mut()?;
            let mode = Self::shown_drawn_mode(shown, glossary, lang);
            if shown.rendered_ack_ms.is_some()
                || shown.note.note_id != frame.note_id
                || shown.note.key != frame.key
                || !live_keys.contains(&shown.note.key)
                || self.cards.contains(&shown.note.card_id)
                || frame.mode != mode
            {
                return None;
            }
            let concepts = match mode {
                NoteMode::Recall => {
                    // The question-only panel draws the asked concept for its pack label and
                    // question; explanation rows are not part of that frame.
                    let recall = shown.note.recall?;
                    if frame.concepts.len() != 1 || frame.concepts[0] != recall {
                        return None;
                    }
                    vec![recall]
                }
                NoteMode::Explain => {
                    if frame.concepts.is_empty()
                        || frame
                            .concepts
                            .iter()
                            .any(|concept| !shown.concepts.contains(concept))
                    {
                        return None;
                    }
                    frame.concepts
                }
            };
            shown.rendered_ack_ms = Some(frame.at_ms);
            shown.rendered_mode = Some(mode);
            (
                shown.note.note_id.clone(),
                shown.note.key.clone(),
                shown.note.card_id.clone(),
                mode,
                concepts,
            )
        };
        self.charges.push_back(frame.at_ms);
        self.charges
            .retain(|at| frame.at_ms.saturating_sub(*at) < HOUR_MS);
        self.register_turn(&key, &card_id).shown += 1;
        Some(ClientMsg::SyntaxNoteAck {
            note_id,
            event: NoteEvent::Rendered,
            at_ms: frame.at_ms,
            live: true,
            concepts: Some(concepts),
            mode,
        })
    }

    /// Drops the shown note when its row or turn ends or its window is hidden. Returns whether
    /// the panel must be redrawn.
    pub fn prune(
        &mut self,
        live_keys: &BTreeSet<AgentKey>,
        window_visible: bool,
        now_ms: u64,
    ) -> bool {
        let ended = self.shown.as_ref().is_some_and(|shown| {
            !window_visible
                || !live_keys.contains(&shown.note.key)
                || self.cards.contains(&shown.note.card_id)
        });
        if !ended {
            return false;
        }
        self.drop_shown(now_ms)
    }

    /// Re-filters the shown note against a replaced dictionary, so a row cannot outlive the
    /// text that explains it. Only concepts the admitted note already explained survive: a
    /// replacement may remove a row, never add one the note was admitted without. A pending
    /// frame is revoked because its painted evidence may name a removed concept. Returns
    /// whether the panel must be redrawn; a note with no remaining concept is dropped without
    /// an ack.
    pub fn prune_glossary(&mut self, glossary: &SyntaxGlossaryModel, now_ms: u64) -> bool {
        let Some(shown) = self.shown.as_ref() else {
            return false;
        };
        let served = served_concepts(&shown.note, glossary);
        let concepts: Vec<u8> = shown
            .concepts
            .iter()
            .copied()
            .filter(|concept| served.contains(concept))
            .collect();
        if concepts.is_empty() {
            return self.drop_shown(now_ms);
        }
        let pending = shown.rendered_ack_ms.is_none();
        let recall_pending = shown
            .note
            .recall
            .is_some_and(|concept| shown.concepts.contains(&concept));
        if concepts == shown.concepts {
            if pending && recall_pending {
                // A dictionary refresh can add or remove the recall question while every
                // concept id stays the same. The frame painted before it carries the old mode,
                // so revoke it and let the next paint supply the current mode.
                self.frames.clear();
                return true;
            }
            return false;
        }
        let open = self
            .open_concept
            .filter(|concept| concepts.contains(concept));
        let shown = self.shown.as_mut().expect("checked above");
        shown.concepts = concepts;
        self.open_concept = open;
        if pending {
            // The frame drawn before the replacement could charge a concept this note no
            // longer explains, so it must not be confirmed. The panel paints again.
            self.frames.clear();
        }
        true
    }

    /// Closes the shown note: a `Closed` ack for the user's Close, and the panel paints nothing.
    /// A note that was never on screen has no Close, so this ack only follows a live panel. The
    /// closed note's turn stays muted, so automatic notes do not return before that turn ends.
    pub fn close(
        &mut self,
        glossary: &SyntaxGlossaryModel,
        lang: UiLang,
        now_ms: u64,
    ) -> Option<ClientMsg> {
        let mode = self.shown_mode(glossary, lang);
        let shown = self.shown.take()?;
        self.frames.clear();
        self.open_concept = None;
        self.notes.remember(&shown.note.note_id, now_ms);
        self.register_turn(&shown.note.key, &shown.note.card_id)
            .muted = true;
        Some(ClientMsg::SyntaxNoteAck {
            note_id: shown.note.note_id,
            event: NoteEvent::Closed,
            at_ms: now_ms,
            live: true,
            concepts: None,
            mode,
        })
    }

    /// Closes the note the user clicked, which may already have been replaced by a newer one.
    pub fn close_if(
        &mut self,
        note_id: &str,
        glossary: &SyntaxGlossaryModel,
        lang: UiLang,
        now_ms: u64,
    ) -> Option<ClientMsg> {
        if self.shown_id() != Some(note_id) {
            return None;
        }
        self.close(glossary, lang, now_ms)
    }

    /// Reveals the visible note's recall answer: one `AnswerRevealed` ack for a note whose
    /// `Rendered` ack reported the recall question. Returns `None` for another or hidden note,
    /// a second click, an explanation, or a frame that was never acknowledged, because the
    /// daemon accepts a reveal only after the recall presentation it actually drew.
    pub fn reveal(&mut self, note_id: &str, now_ms: u64) -> Option<ClientMsg> {
        let shown = self.shown.as_mut()?;
        if shown.note.note_id != note_id
            || shown.revealed
            || shown.rendered_mode != Some(NoteMode::Recall)
        {
            return None;
        }
        shown.revealed = true;
        Some(ClientMsg::SyntaxNoteAck {
            note_id: shown.note.note_id.clone(),
            event: NoteEvent::AnswerRevealed,
            at_ms: now_ms,
            live: true,
            concepts: None,
            mode: NoteMode::Recall,
        })
    }

    /// Drops the shown note without an ack: the pipe restarted, so it cannot reappear later.
    pub fn clear(&mut self, now_ms: u64) -> bool {
        self.drop_shown(now_ms)
    }

    /// Drops the shown note without an ack: its turn ended or its window hid.
    ///
    /// The frame revision moves, so a callback already scheduled by a painted frame cannot
    /// resurrect the note after this.
    pub fn drop_shown(&mut self, now_ms: u64) -> bool {
        let Some(shown) = self.shown.take() else {
            return false;
        };
        self.frames.clear();
        self.open_concept = None;
        self.notes.remember(&shown.note.note_id, now_ms);
        true
    }

    /// The presentation state of `(key, card_id)`, when the desk still remembers that turn.
    fn turn_use(&self, key: &AgentKey, card_id: &str) -> Option<&TurnUse> {
        self.turns
            .iter()
            .find(|turn| &turn.key == key && turn.card_id == card_id)
    }

    /// The mutable presentation state of `(key, card_id)`, registering a new turn on first use.
    ///
    /// A different card on the same key is a new turn with its own caps and mute; the previous
    /// card's state is kept until the daemon reports the card or agent turn finished.
    fn register_turn(&mut self, key: &AgentKey, card_id: &str) -> &mut TurnUse {
        if let Some(index) = self
            .turns
            .iter()
            .position(|turn| &turn.key == key && turn.card_id == card_id)
        {
            return &mut self.turns[index];
        }
        self.turns.push_back(TurnUse {
            key: key.clone(),
            card_id: card_id.to_string(),
            shown: 0,
            muted: false,
        });
        self.turns.back_mut().expect("the turn was just pushed")
    }
}

/// The pack label of the first concept the panel explains, for the note heading.
pub fn note_pack<'a>(concepts: &[u8], glossary: &'a SyntaxGlossaryModel) -> Option<&'a str> {
    glossary
        .entry(*concepts.first()?)
        .map(|entry| entry.pack.as_str())
}

/// Concepts with a served dictionary entry, in note order and without duplicates.
fn served_concepts(note: &SyntaxNote, glossary: &SyntaxGlossaryModel) -> Vec<u8> {
    let mut concepts = Vec::new();
    for note in &note.notes {
        if glossary.entry(note.concept).is_some() && !concepts.contains(&note.concept) {
            concepts.push(note.concept);
        }
    }
    concepts
}

/// Keys of the `ActivityId::Live` rows a filtered activity list draws.
///
/// A grace row (`Just finished` / `Stopped` / `Offline`) outlives its turn for a few seconds,
/// so it is never a live row for a note: the panel would show a finished turn's text.
pub(crate) fn live_keys(groups: &ActivityGroups, filter: StatusFilter) -> BTreeSet<AgentKey> {
    groups
        .visible(filter)
        .flat_map(|(_, rows)| rows.iter())
        .filter(|row| row.grace.is_none())
        .filter_map(|row| match &row.id {
            ActivityId::Live(_, key) => Some(key.clone()),
            ActivityId::Card(_) => None,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use rocky_proto::pipe::{DiffSyntaxNote, GlossaryEntry, LocalizedText, SyntaxGlossary};

    use super::*;
    use crate::i18n::UiLang;
    use crate::syntax_glossary_model::SyntaxGlossaryModel;

    const KNOWN: u8 = 20;

    fn key(session: &str, agent: &str) -> AgentKey {
        AgentKey {
            session_id: session.to_string(),
            agent_id: agent.to_string(),
        }
    }

    fn live(keys: &[&AgentKey]) -> BTreeSet<AgentKey> {
        keys.iter().map(|key| (*key).clone()).collect()
    }

    fn localized(en: &str, id: &str) -> LocalizedText {
        LocalizedText {
            en: en.to_string(),
            id: id.to_string(),
        }
    }

    fn glossary(entries: &[(u8, &str)]) -> SyntaxGlossaryModel {
        let mut model = SyntaxGlossaryModel::new();
        model.replace(SyntaxGlossary {
            packs: Vec::new(),
            entries: entries
                .iter()
                .map(|(concept, pack)| GlossaryEntry {
                    concept: *concept,
                    pack: (*pack).to_string(),
                    title: localized("Title", "Judul"),
                    summary: localized("Summary.", "Ringkasan."),
                    best_practice: localized("Practice.", "Praktik."),
                    recall: None,
                    link: "https://example.com".to_string(),
                })
                .collect(),
        });
        model
    }

    fn known_glossary() -> SyntaxGlossaryModel {
        glossary(&[(KNOWN, "rust@1.0.0")])
    }

    fn note(id: &str, key: &AgentKey, card_id: &str, emitted_ms: u64) -> SyntaxNote {
        SyntaxNote {
            note_id: id.to_string(),
            key: key.clone(),
            card_id: card_id.to_string(),
            file_rel: "src/main.rs".to_string(),
            edit_ms: emitted_ms.saturating_sub(10),
            emitted_ms,
            line_no: 12,
            line: "let value = 1;".to_string(),
            notes: vec![DiffSyntaxNote {
                concept: KNOWN,
                span: [4, 9],
                symbol: None,
            }],
            recall: None,
            relations: Vec::new(),
        }
    }

    /// A note that asks the fixture concept's recall question.
    fn recall_note(id: &str, key: &AgentKey, card_id: &str, emitted_ms: u64) -> SyntaxNote {
        let mut note = note(id, key, card_id, emitted_ms);
        note.recall = Some(KNOWN);
        note
    }

    /// A dictionary whose one fixture concept carries a recall question.
    fn recall_glossary() -> SyntaxGlossaryModel {
        let mut model = SyntaxGlossaryModel::new();
        model.replace(SyntaxGlossary {
            packs: Vec::new(),
            entries: vec![GlossaryEntry {
                concept: KNOWN,
                pack: "rust@1.0.0".to_string(),
                title: localized("Title", "Judul"),
                summary: localized("Summary.", "Ringkasan."),
                best_practice: localized("Practice.", "Praktik."),
                recall: Some(localized(
                    "What does this line do?",
                    "Apa yang dilakukan baris ini?",
                )),
                link: "https://example.com".to_string(),
            }],
        });
        model
    }

    /// Admits against the one fixture concept every [`note`] carries.
    trait Admit {
        fn admit(
            &mut self,
            note: SyntaxNote,
            live: &BTreeSet<AgentKey>,
            visible: bool,
            now: u64,
        ) -> bool;
    }

    impl Admit for SyntaxNoteModel {
        fn admit(
            &mut self,
            note: SyntaxNote,
            live: &BTreeSet<AgentKey>,
            visible: bool,
            now: u64,
        ) -> bool {
            self.on_note(note, live, visible, &known_glossary(), now)
        }
    }

    /// Records the first presented frame with the concepts the panel would have drawn.
    fn frame(model: &SyntaxNoteModel, note_id: &str, key: &AgentKey, at_ms: u64) {
        let drawn = model.known_concepts();
        frame_drawing(model, note_id, key, drawn, at_ms);
    }

    /// Records one presented frame with the exact concepts the panel drew in it.
    fn frame_drawing(
        model: &SyntaxNoteModel,
        note_id: &str,
        key: &AgentKey,
        concepts: &[u8],
        at_ms: u64,
    ) {
        frame_drawing_mode(model, note_id, key, concepts, NoteMode::Explain, at_ms);
    }

    fn rendered(ack: ClientMsg) -> (String, NoteEvent, u64, bool) {
        match ack {
            ClientMsg::SyntaxNoteAck {
                note_id,
                event,
                at_ms,
                live,
                ..
            } => (note_id, event, at_ms, live),
            other => panic!("not a syntax-note ack: {other:?}"),
        }
    }

    fn acked_concepts(ack: &ClientMsg) -> Option<Vec<u8>> {
        match ack {
            ClientMsg::SyntaxNoteAck { concepts, .. } => concepts.clone(),
            other => panic!("not a syntax-note ack: {other:?}"),
        }
    }

    fn acked_mode(ack: &ClientMsg) -> NoteMode {
        match ack {
            ClientMsg::SyntaxNoteAck { mode, .. } => *mode,
            other => panic!("not a syntax-note ack: {other:?}"),
        }
    }

    /// Records one presented frame with the mode and concepts the panel drew in it.
    fn frame_drawing_mode(
        model: &SyntaxNoteModel,
        note_id: &str,
        key: &AgentKey,
        concepts: &[u8],
        mode: NoteMode,
        at_ms: u64,
    ) {
        let slot = model.frames();
        let revision = slot.revision();
        assert!(
            slot.record(revision, note_id, key, concepts, mode, at_ms),
            "the first presented frame is recorded"
        );
    }

    #[test]
    fn live_and_visible_note_is_shown_and_acked() {
        let mut model = SyntaxNoteModel::new();
        let k = key("s1", "");
        let n = note("n1", &k, "c1", 1_000);

        assert!(model.admit(n.clone(), &live(&[&k]), true, 1_005));
        assert_eq!(model.visible_for(&k), Some(&n));
        assert!(
            model
                .confirm_frame(&live(&[&k]), true, &known_glossary(), UiLang::En)
                .is_none(),
            "receipt alone never acks"
        );

        frame(&model, "n1", &k, 1_040);
        let ack = model
            .confirm_frame(&live(&[&k]), true, &known_glossary(), UiLang::En)
            .expect("the rendered ack waits for the frame");
        assert_eq!(
            rendered(ack),
            ("n1".to_string(), NoteEvent::Rendered, 1_040, true)
        );
        assert!(
            model
                .confirm_frame(&live(&[&k]), true, &known_glossary(), UiLang::En)
                .is_none(),
            "one ack per note, not one per frame"
        );
        assert_eq!(model.known_concepts(), &[KNOWN]);
    }

    #[test]
    fn hidden_window_shows_nothing_and_acks_nothing() {
        let mut model = SyntaxNoteModel::new();
        let k = key("s1", "");
        let n = note("n1", &k, "c1", 1_000);

        assert!(!model.admit(n, &live(&[&k]), false, 1_005));
        assert_eq!(model.visible_for(&k), None);

        // Even a stale frame cannot ack what a hidden window never showed.
        frame(&model, "n1", &k, 1_040);
        assert!(
            model
                .confirm_frame(&live(&[&k]), false, &known_glossary(), UiLang::En)
                .is_none()
        );
    }

    #[test]
    fn note_for_finished_agent_is_not_shown() {
        let mut model = SyntaxNoteModel::new();
        let k = key("s1", "");
        let n = note("n1", &k, "c1", 1_000);

        assert!(!model.admit(n, &BTreeSet::new(), true, 1_005));
        assert_eq!(model.visible_for(&k), None);
        frame(&model, "n1", &k, 1_040);
        assert!(
            model
                .confirm_frame(&BTreeSet::new(), true, &known_glossary(), UiLang::En)
                .is_none()
        );
    }

    #[test]
    fn newer_note_replaces_visible_one() {
        let mut model = SyntaxNoteModel::new();
        let k = key("s1", "");
        let older = note("n1", &k, "c1", 1_000);
        let newer = note("n2", &k, "c1", 1_020);

        assert!(model.admit(older, &live(&[&k]), true, 1_005));
        assert!(model.admit(newer.clone(), &live(&[&k]), true, 1_025));
        assert_eq!(model.visible_for(&k), Some(&newer));
        assert!(!model.toggle_concept("n1", KNOWN));
        assert_eq!(model.open_concept(), None);
        assert!(model.toggle_concept("n2", KNOWN));
        assert_eq!(model.open_concept(), Some(KNOWN));

        // The superseded note's frame must not ack it after the replacement.
        frame(&model, "n1", &k, 1_030);
        assert!(
            model
                .confirm_frame(&live(&[&k]), true, &known_glossary(), UiLang::En)
                .is_none()
        );
        frame(&model, "n2", &k, 1_050);
        let ack = model
            .confirm_frame(&live(&[&k]), true, &known_glossary(), UiLang::En)
            .expect("newest ack");
        assert_eq!(rendered(ack).0, "n2");

        // Once the newest is closed, the replay of the superseded one stays gone.
        assert!(model.close(&known_glossary(), UiLang::En, 1_060).is_some());
        assert!(!model.admit(note("n1", &k, "c1", 1_000), &live(&[&k]), true, 1_070));
        assert_eq!(model.visible_for(&k), None);
    }

    #[test]
    fn close_returns_closed_ack() {
        let mut model = SyntaxNoteModel::new();
        let k = key("s1", "");
        let n = note("n1", &k, "c1", 1_000);
        assert!(model.admit(n, &live(&[&k]), true, 1_005));
        frame(&model, "n1", &k, 1_030);
        assert!(
            model
                .confirm_frame(&live(&[&k]), true, &known_glossary(), UiLang::En)
                .is_some()
        );

        let ack = model
            .close(&known_glossary(), UiLang::En, 1_100)
            .expect("closed ack");
        assert_eq!(
            rendered(ack),
            ("n1".to_string(), NoteEvent::Closed, 1_100, true)
        );
        assert_eq!(model.visible_for(&k), None);
        assert!(
            model.close(&known_glossary(), UiLang::En, 1_200).is_none(),
            "one close per note"
        );
        assert!(
            model
                .confirm_frame(&live(&[&k]), true, &known_glossary(), UiLang::En)
                .is_none(),
            "a closed note never acks rendered"
        );
    }

    #[test]
    fn stale_note_does_not_replace_the_newer_one() {
        let mut model = SyntaxNoteModel::new();
        let k = key("s1", "");
        let newer = note("n2", &k, "c1", 2_000);
        let stale = note("n1", &k, "c1", 1_000);

        assert!(model.admit(newer.clone(), &live(&[&k]), true, 2_005));
        assert!(!model.admit(stale, &live(&[&k]), true, 2_010));
        assert_eq!(model.visible_for(&k), Some(&newer));
    }

    #[test]
    fn completed_card_is_not_shown_even_when_the_agent_is_live_again() {
        let mut model = SyntaxNoteModel::new();
        let k = key("s1", "");
        model.mark_card_known("c1", 900);

        assert!(!model.admit(note("n1", &k, "c1", 1_000), &live(&[&k]), true, 1_005));
        assert_eq!(model.visible_for(&k), None);

        // A later turn's card is unknown, so its note is admitted.
        assert!(model.admit(note("n2", &k, "c2", 1_010), &live(&[&k]), true, 1_015));
        assert_eq!(
            model.visible_for(&k).map(|n| n.note_id.as_str()),
            Some("n2")
        );
    }

    #[test]
    fn completion_arriving_before_a_frame_drops_the_note() {
        let mut model = SyntaxNoteModel::new();
        let k = key("s1", "");
        assert!(model.admit(note("n1", &k, "c1", 1_000), &live(&[&k]), true, 1_005));

        // The turn's card lands in the same inbox batch, before the panel paints.
        model.mark_card_known("c1", 1_010);
        assert!(
            model.prune(&live(&[&k]), true, 1_020),
            "the panel must repaint"
        );
        assert_eq!(model.visible_for(&k), None);
        assert!(
            model
                .confirm_frame(&live(&[&k]), true, &known_glossary(), UiLang::En)
                .is_none()
        );

        // The same note replayed after the completion stays dropped.
        assert!(!model.admit(note("n1", &k, "c1", 1_000), &live(&[&k]), true, 1_020));
    }

    #[test]
    fn hidden_window_drops_the_candidate_for_good() {
        let mut model = SyntaxNoteModel::new();
        let k = key("s1", "");
        assert!(model.admit(note("n1", &k, "c1", 1_000), &live(&[&k]), true, 1_005));

        let slot = model.frames();
        let scheduled = slot.revision();
        assert!(
            model.prune(&live(&[&k]), false, 1_030),
            "hiding drops the candidate"
        );
        assert_eq!(model.visible_for(&k), None);
        assert!(!slot.record(scheduled, "n1", &k, &[KNOWN], NoteMode::Explain, 1_040));
        assert!(
            model
                .confirm_frame(&live(&[&k]), true, &known_glossary(), UiLang::En)
                .is_none()
        );

        // A replayed id cannot reappear; the next edit's note can.
        assert!(!model.admit(note("n1", &k, "c1", 1_000), &live(&[&k]), true, 1_050));
        assert!(model.admit(note("n2", &k, "c1", 1_060), &live(&[&k]), true, 1_070));
    }

    #[test]
    fn finished_activity_drops_the_candidate() {
        let mut model = SyntaxNoteModel::new();
        let k = key("s1", "");
        assert!(model.admit(note("n1", &k, "c1", 1_000), &live(&[&k]), true, 1_005));
        assert!(
            !model.prune(&live(&[&k]), true, 1_010),
            "a live row keeps the note"
        );

        let slot = model.frames();
        let scheduled = slot.revision();
        assert!(model.prune(&BTreeSet::new(), true, 1_020));
        assert_eq!(model.visible_for(&k), None);
        assert!(!slot.record(scheduled, "n1", &k, &[KNOWN], NoteMode::Explain, 1_040));
        assert!(
            model
                .confirm_frame(&live(&[&k]), true, &known_glossary(), UiLang::En)
                .is_none()
        );
    }

    #[test]
    fn connection_restart_drops_the_candidate_without_an_ack() {
        let mut model = SyntaxNoteModel::new();
        let k = key("s1", "");
        assert!(model.admit(note("n1", &k, "c1", 1_000), &live(&[&k]), true, 1_005));
        frame(&model, "n1", &k, 1_020);

        assert!(model.clear(1_030));
        assert_eq!(model.visible_for(&k), None);
        assert!(
            model.close(&known_glossary(), UiLang::En, 1_040).is_none(),
            "a restart is not a close"
        );
        assert!(
            model
                .confirm_frame(&live(&[&k]), true, &known_glossary(), UiLang::En)
                .is_none()
        );
        assert!(!model.admit(note("n1", &k, "c1", 1_000), &live(&[&k]), true, 1_050));
    }

    #[test]
    fn first_presented_frame_is_kept_over_later_frames() {
        let mut model = SyntaxNoteModel::new();
        let k = key("s1", "");
        assert!(model.admit(note("n1", &k, "c1", 1_000), &live(&[&k]), true, 1_005));

        frame(&model, "n1", &k, 1_040);
        let slot = model.frames();
        assert!(
            !slot.record(
                slot.revision(),
                "n1",
                &k,
                &[KNOWN],
                NoteMode::Explain,
                1_140
            ),
            "a later frame must not overwrite the first sample"
        );
        let ack = model
            .confirm_frame(&live(&[&k]), true, &known_glossary(), UiLang::En)
            .expect("rendered");
        assert_eq!(rendered(ack).2, 1_040);
    }

    #[test]
    fn frame_callback_scheduled_before_a_hide_is_revoked() {
        let mut model = SyntaxNoteModel::new();
        let k = key("s1", "");
        assert!(model.admit(note("n1", &k, "c1", 1_000), &live(&[&k]), true, 1_005));

        let slot = model.frames();
        let scheduled = slot.revision();
        assert!(model.prune(&live(&[&k]), false, 1_010));
        assert!(
            !slot.record(scheduled, "n1", &k, &[KNOWN], NoteMode::Explain, 1_040),
            "a frame painted before the hide cannot outlive it"
        );
        assert!(
            model
                .confirm_frame(&live(&[&k]), true, &known_glossary(), UiLang::En)
                .is_none()
        );
    }

    #[test]
    fn turn_end_drops_the_candidate_before_the_next_turn() {
        let mut model = SyntaxNoteModel::new();
        let k = key("s1", "");
        assert!(model.admit(note("n1", &k, "c1", 1_000), &live(&[&k]), true, 1_005));
        let slot = model.frames();
        let scheduled = slot.revision();

        // The turn finishes: the shown note and its pending frame end together.
        assert!(model.drop_shown(1_010));
        assert!(!slot.record(scheduled, "n1", &k, &[KNOWN], NoteMode::Explain, 1_020));

        // The same key starts a new turn: the old note stays gone, the new one shows.
        assert!(!model.admit(note("n1", &k, "c1", 1_000), &live(&[&k]), true, 1_030));
        let next = note("n2", &k, "c2", 1_040);
        assert!(model.admit(next.clone(), &live(&[&k]), true, 1_045));
        assert_eq!(model.visible_for(&k), Some(&next));
    }

    #[test]
    fn clicking_close_of_a_superseded_note_closes_nothing() {
        let mut model = SyntaxNoteModel::new();
        let k = key("s1", "");
        assert!(model.admit(note("n1", &k, "c1", 1_000), &live(&[&k]), true, 1_005));
        assert!(model.admit(note("n2", &k, "c1", 1_010), &live(&[&k]), true, 1_015));

        assert!(
            model
                .close_if("n1", &known_glossary(), UiLang::En, 1_020)
                .is_none(),
            "the button belonged to the replaced note"
        );
        assert_eq!(
            model.visible_for(&k).map(|note| note.note_id.as_str()),
            Some("n2")
        );
        let ack = model
            .close_if("n2", &known_glossary(), UiLang::En, 1_030)
            .expect("closed");
        assert_eq!(rendered(ack).0, "n2");
    }

    #[test]
    fn twenty_notes_in_one_turn_show_at_most_two() {
        let mut model = SyntaxNoteModel::new();
        let k = key("s1", "");
        let mut shown = 0;
        for index in 0..20 {
            let at = 1_000 + index * (MIN_GAP_MS + 1_000);
            let id = format!("n{index}");
            if model.admit(note(&id, &k, "c1", at), &live(&[&k]), true, at + 5) {
                shown += 1;
                frame(&model, &id, &k, at + 10);
                assert!(
                    model
                        .confirm_frame(&live(&[&k]), true, &known_glossary(), UiLang::En)
                        .is_some()
                );
            }
        }
        assert_eq!(shown, MAX_AUTO_PER_TURN, "exactly two notes per turn");
    }

    #[test]
    fn second_note_within_gap_is_dropped() {
        let mut model = SyntaxNoteModel::new();
        let k = key("s1", "");
        assert!(model.admit(note("n1", &k, "c1", 1_000), &live(&[&k]), true, 1_005));
        frame(&model, "n1", &k, 1_020);
        assert!(
            model
                .confirm_frame(&live(&[&k]), true, &known_glossary(), UiLang::En)
                .is_some()
        );

        assert!(
            !model.admit(note("n2", &k, "c2", 30_000), &live(&[&k]), true, 30_005),
            "a second note inside the gap is dropped"
        );
        assert_eq!(
            model.visible_for(&k).map(|note| note.note_id.as_str()),
            Some("n1"),
            "the note already on screen stays"
        );
    }

    #[test]
    fn ninth_note_in_an_hour_is_dropped() {
        let mut model = SyntaxNoteModel::new();
        let k = key("s1", "");
        let mut shown = 0;
        for index in 0..9 {
            let at = 1_000 + index * (MIN_GAP_MS + 1_000);
            let id = format!("n{index}");
            let card = format!("c{index}");
            if model.admit(note(&id, &k, &card, at), &live(&[&k]), true, at + 5) {
                shown += 1;
                frame(&model, &id, &k, at + 10);
                assert!(
                    model
                        .confirm_frame(&live(&[&k]), true, &known_glossary(), UiLang::En)
                        .is_some()
                );
            }
        }
        assert_eq!(shown, MAX_PER_HOUR, "the ninth note is dropped");
    }

    #[test]
    fn close_mutes_rest_of_turn_only() {
        let mut model = SyntaxNoteModel::new();
        let k = key("s1", "");
        assert!(model.admit(note("n1", &k, "c1", 1_000), &live(&[&k]), true, 1_005));
        frame(&model, "n1", &k, 1_020);
        assert!(
            model
                .confirm_frame(&live(&[&k]), true, &known_glossary(), UiLang::En)
                .is_some()
        );
        assert!(model.close(&known_glossary(), UiLang::En, 1_100).is_some());

        assert!(
            !model.admit(note("n2", &k, "c1", 62_000), &live(&[&k]), true, 62_005),
            "Close mutes the rest of that turn"
        );
        assert_eq!(model.visible_for(&k), None);

        assert!(
            model.admit(note("n3", &k, "c2", 63_000), &live(&[&k]), true, 63_005),
            "the next turn is not muted"
        );
    }

    #[test]
    fn completing_a_card_forgets_the_turn_caps_and_mute() {
        let mut model = SyntaxNoteModel::new();
        let k = key("s1", "");
        assert!(model.admit(note("n1", &k, "c1", 1_000), &live(&[&k]), true, 1_005));
        frame(&model, "n1", &k, 1_020);
        assert!(
            model
                .confirm_frame(&live(&[&k]), true, &known_glossary(), UiLang::En)
                .is_some()
        );
        assert!(model.close(&known_glossary(), UiLang::En, 1_100).is_some());
        assert_eq!(model.turns.len(), 1);

        model.mark_card_known("c1", 1_200);
        assert!(model.turns.is_empty(), "the completed turn is forgotten");
    }

    #[test]
    fn note_with_no_known_concepts_is_not_shown() {
        let mut model = SyntaxNoteModel::new();
        let k = key("s1", "");
        assert!(
            !model.on_note(
                note("n1", &k, "c1", 1_000),
                &live(&[&k]),
                true,
                &SyntaxGlossaryModel::new(),
                1_005,
            ),
            "a pack older than the binary shows nothing"
        );
        assert!(!model.is_showing());
        assert_eq!(model.visible_for(&k), None);

        // A caller that paints anyway still has nothing the model would ack.
        frame(&model, "n1", &k, 1_040);
        assert!(
            model
                .confirm_frame(&live(&[&k]), true, &known_glossary(), UiLang::En)
                .is_none()
        );
    }

    #[test]
    fn partially_known_note_acks_only_rendered_concepts() {
        let mut model = SyntaxNoteModel::new();
        let k = key("s1", "");
        let glossary = glossary(&[(KNOWN, "rust@1.0.0")]);
        let mut note = note("n1", &k, "c1", 1_000);
        note.notes = vec![
            DiffSyntaxNote {
                concept: 0,
                span: [0, 1],
                symbol: None,
            },
            DiffSyntaxNote {
                concept: KNOWN,
                span: [4, 9],
                symbol: None,
            },
        ];
        assert!(model.on_note(note, &live(&[&k]), true, &glossary, 1_005));
        assert_eq!(model.known_concepts(), &[KNOWN]);

        frame(&model, "n1", &k, 1_040);
        let ack = model
            .confirm_frame(&live(&[&k]), true, &known_glossary(), UiLang::En)
            .expect("rendered");
        assert_eq!(
            acked_concepts(&ack),
            Some(vec![KNOWN]),
            "only the concept the panel drew is charged"
        );
    }

    #[test]
    fn label_uses_pack_of_first_shown_concept() {
        let mut model = SyntaxNoteModel::new();
        let k = key("s1", "");
        let glossary = glossary(&[(21, "rust@2.0.0"), (22, "typescript@1.0.0")]);
        let mut note = note("n1", &k, "c1", 1_000);
        note.notes = vec![
            DiffSyntaxNote {
                concept: 0,
                span: [0, 1],
                symbol: None,
            },
            DiffSyntaxNote {
                concept: 21,
                span: [4, 9],
                symbol: None,
            },
            DiffSyntaxNote {
                concept: 22,
                span: [11, 17],
                symbol: None,
            },
        ];
        assert!(model.on_note(note, &live(&[&k]), true, &glossary, 1_005));
        assert_eq!(model.known_concepts(), &[21, 22]);
        assert_eq!(
            note_pack(model.known_concepts(), &glossary),
            Some("rust@2.0.0"),
            "the heading names the first concept the panel explains"
        );
        assert!(model.toggle_concept("n1", 21));
        assert_eq!(model.open_concept(), Some(21));
        assert!(
            !model.toggle_concept("n1", 0),
            "an absent concept has no row"
        );
    }

    #[test]
    fn dictionary_without_the_concepts_drops_the_note() {
        let mut model = SyntaxNoteModel::new();
        let k = key("s1", "");
        assert!(model.admit(note("n1", &k, "c1", 1_000), &live(&[&k]), true, 1_005));
        assert!(model.prune_glossary(&SyntaxGlossaryModel::new(), 1_100));
        assert_eq!(model.visible_for(&k), None);
        assert!(
            model.close(&known_glossary(), UiLang::En, 1_200).is_none(),
            "a pruned note is not a close"
        );
    }

    /// A note that names `concepts`, in order, for a dictionary to explain.
    fn multi_note(
        id: &str,
        key: &AgentKey,
        card_id: &str,
        emitted_ms: u64,
        concepts: &[u8],
    ) -> SyntaxNote {
        let mut note = note(id, key, card_id, emitted_ms);
        note.notes = concepts
            .iter()
            .enumerate()
            .map(|(index, concept)| {
                let start = u32::try_from(index).expect("small fixture") * 4;
                DiffSyntaxNote {
                    concept: *concept,
                    span: [start, start + 1],
                    symbol: None,
                }
            })
            .collect();
        note
    }

    fn rust_and_ts() -> SyntaxGlossaryModel {
        glossary(&[(20, "rust@1.0.0"), (21, "typescript@1.0.0")])
    }

    #[test]
    fn a_frame_ack_lists_only_the_concepts_the_panel_drew() {
        let mut model = SyntaxNoteModel::new();
        let k = key("s1", "");
        let served = rust_and_ts();
        let note = multi_note("n1", &k, "c1", 1_000, &[20, 21]);
        assert!(model.on_note(note, &live(&[&k]), true, &served, 1_005));
        assert_eq!(model.known_concepts(), &[20, 21]);

        // The panel drew only the first row: the ack must not charge the other one.
        frame_drawing(&model, "n1", &k, &[20], 1_040);
        let ack = model
            .confirm_frame(&live(&[&k]), true, &served, UiLang::En)
            .expect("rendered");
        assert_eq!(acked_concepts(&ack), Some(vec![20]));
        assert!(
            model
                .confirm_frame(&live(&[&k]), true, &served, UiLang::En)
                .is_none()
        );
    }

    #[test]
    fn a_frame_with_a_concept_the_note_never_explained_is_not_charged() {
        let mut model = SyntaxNoteModel::new();
        let k = key("s1", "");
        let served = rust_and_ts();
        let note = multi_note("n1", &k, "c1", 1_000, &[20, 21]);
        assert!(model.on_note(note, &live(&[&k]), true, &served, 1_005));

        frame_drawing(&model, "n1", &k, &[22], 1_040);
        assert!(
            model
                .confirm_frame(&live(&[&k]), true, &served, UiLang::En)
                .is_none(),
            "a concept the panel cannot explain spends nothing"
        );

        // The repaint's evidence is what the ack charges.
        frame_drawing(&model, "n1", &k, &[20, 21], 1_050);
        let ack = model
            .confirm_frame(&live(&[&k]), true, &served, UiLang::En)
            .expect("rendered");
        assert_eq!(acked_concepts(&ack), Some(vec![20, 21]));
    }

    #[test]
    fn dictionary_shrink_before_the_frame_confirms_revokes_it() {
        let mut model = SyntaxNoteModel::new();
        let k = key("s1", "");
        let note = multi_note("n1", &k, "c1", 1_000, &[20, 21]);
        assert!(model.on_note(note, &live(&[&k]), true, &rust_and_ts(), 1_005));
        assert!(model.toggle_concept("n1", 21));
        frame_drawing(&model, "n1", &k, &[20, 21], 1_040);

        // The dictionary loses the expanded concept before the frame is confirmed.
        assert!(model.prune_glossary(&glossary(&[(20, "rust@1.0.0")]), 1_050));
        assert_eq!(model.known_concepts(), &[20]);
        assert_eq!(model.open_concept(), None, "the removed row is collapsed");
        assert!(
            model
                .confirm_frame(&live(&[&k]), true, &known_glossary(), UiLang::En)
                .is_none(),
            "a frame painted before the shrink cannot charge the removed concept"
        );

        frame_drawing(&model, "n1", &k, &[20], 1_060);
        let ack = model
            .confirm_frame(&live(&[&k]), true, &known_glossary(), UiLang::En)
            .expect("rendered");
        assert_eq!(acked_concepts(&ack), Some(vec![20]));
    }

    #[test]
    fn dictionary_expansion_never_adds_a_concept_to_an_admitted_note() {
        let mut model = SyntaxNoteModel::new();
        let k = key("s1", "");
        let note = multi_note("n1", &k, "c1", 1_000, &[20, 21]);
        let only_rust = glossary(&[(20, "rust@1.0.0")]);
        assert!(model.on_note(note, &live(&[&k]), true, &only_rust, 1_005));
        assert_eq!(model.known_concepts(), &[20]);

        // A later dictionary explains the other concept too; the admitted note stays as it was.
        assert!(!model.prune_glossary(&rust_and_ts(), 1_050));
        assert_eq!(model.known_concepts(), &[20]);

        frame_drawing(&model, "n1", &k, &[20], 1_060);
        let ack = model
            .confirm_frame(&live(&[&k]), true, &known_glossary(), UiLang::En)
            .expect("rendered");
        assert_eq!(acked_concepts(&ack), Some(vec![20]));
        assert!(
            model
                .confirm_frame(&live(&[&k]), true, &known_glossary(), UiLang::En)
                .is_none()
        );

        // A later, wider dictionary cannot add rows to the acked note either.
        let wider = glossary(&[
            (20, "rust@1.0.0"),
            (21, "typescript@1.0.0"),
            (22, "rust@2.0.0"),
        ]);
        assert!(!model.prune_glossary(&wider, 1_070));
        assert_eq!(model.known_concepts(), &[20]);
    }

    #[test]
    fn dictionary_expansion_never_asks_about_a_concept_the_note_was_admitted_without() {
        let mut model = SyntaxNoteModel::new();
        let k = key("s1", "");
        let only_rust = glossary(&[(20, "rust@1.0.0")]);
        let mut note = multi_note("n1", &k, "c1", 1_000, &[20, 21]);
        note.recall = Some(21);
        assert!(model.on_note(note, &live(&[&k]), true, &only_rust, 1_005));
        assert_eq!(model.known_concepts(), &[20], "21 was never admitted");

        // The refresh keeps every id but adds 21 and its question. The admitted note may not
        // ask about a concept it was admitted without, so it still explains.
        let mut wider = rust_and_ts();
        let mut first = wider.entry(20).expect("first entry").clone();
        first.recall = None;
        let mut second = wider.entry(21).expect("second entry").clone();
        second.recall = Some(localized("What is this?", "Apa ini?"));
        wider.replace(SyntaxGlossary {
            packs: Vec::new(),
            entries: vec![first, second],
        });
        assert!(!model.prune_glossary(&wider, 1_030));
        assert_eq!(model.shown_mode(&wider, UiLang::En), NoteMode::Explain);

        frame_drawing_mode(&model, "n1", &k, &[21], NoteMode::Recall, 1_040);
        assert!(
            model
                .confirm_frame(&live(&[&k]), true, &wider, UiLang::En)
                .is_none(),
            "evidence for a concept the note was admitted without is not charged"
        );
        frame_drawing_mode(&model, "n1", &k, &[20], NoteMode::Explain, 1_050);
        let ack = model
            .confirm_frame(&live(&[&k]), true, &wider, UiLang::En)
            .expect("the admitted row is acked");
        assert_eq!(acked_mode(&ack), NoteMode::Explain);
        assert_eq!(acked_concepts(&ack), Some(vec![20]));
        assert!(
            model.reveal("n1", 1_100).is_none(),
            "no question about the unadmitted concept was asked"
        );
    }

    #[test]
    fn dictionary_shrink_after_the_ack_keeps_the_rendered_evidence() {
        let mut model = SyntaxNoteModel::new();
        let k = key("s1", "");
        let note = multi_note("n1", &k, "c1", 1_000, &[20, 21]);
        assert!(model.on_note(note, &live(&[&k]), true, &rust_and_ts(), 1_005));
        frame_drawing(&model, "n1", &k, &[20, 21], 1_040);
        let ack = model
            .confirm_frame(&live(&[&k]), true, &known_glossary(), UiLang::En)
            .expect("rendered");
        assert_eq!(acked_concepts(&ack), Some(vec![20, 21]));

        assert!(model.prune_glossary(&glossary(&[(20, "rust@1.0.0")]), 1_050));
        assert_eq!(model.known_concepts(), &[20], "the panel drops the row");
        assert!(
            model
                .confirm_frame(&live(&[&k]), true, &known_glossary(), UiLang::En)
                .is_none(),
            "the note was already acked once"
        );
    }

    #[test]
    fn unconfirmed_candidates_leave_no_turn_state() {
        let mut model = SyntaxNoteModel::new();
        for index in 0..70u32 {
            let k = key(&format!("s{index}"), "");
            assert!(model.admit(
                note(
                    &format!("n{index}"),
                    &k,
                    &format!("c{index}"),
                    1_000 + u64::from(index)
                ),
                &live(&[&k]),
                true,
                1_005 + u64::from(index),
            ));
        }
        assert!(
            model.turns.is_empty(),
            "a candidate that is never painted registers nothing"
        );
    }

    #[test]
    fn interleaved_turns_keep_their_own_caps() {
        let mut model = SyntaxNoteModel::new();
        let first = key("s1", "");
        let second = key("s2", "");
        let confirm = |model: &mut SyntaxNoteModel, id: &str, k: &AgentKey, at: u64| {
            let live = live(&[k]);
            assert!(
                model.admit(note(id, k, "c1", at), &live, true, at + 5),
                "{id} is admitted for its own turn"
            );
            frame(model, id, k, at + 10);
            assert!(
                model
                    .confirm_frame(&live, true, &known_glossary(), UiLang::En)
                    .is_some(),
                "{id} is acked"
            );
        };

        confirm(&mut model, "n1", &first, 1_000);
        confirm(&mut model, "m1", &second, 62_000);
        confirm(&mut model, "n2", &first, 123_000);
        assert!(
            !model.admit(
                note("n3", &first, "c1", 184_000),
                &live(&[&first]),
                true,
                184_005
            ),
            "the first turn is at its cap"
        );

        confirm(&mut model, "m2", &second, 245_000);
        assert!(
            !model.admit(
                note("m3", &second, "c1", 306_000),
                &live(&[&second]),
                true,
                306_005
            ),
            "the second turn reached its own cap"
        );
    }

    #[test]
    fn a_second_card_admitted_before_completion_keeps_the_first_turns_cap() {
        let mut model = SyntaxNoteModel::new();
        let k = key("s1", "");
        for (id, at) in [("n1", 1_000), ("n2", 62_000)] {
            let live = live(&[&k]);
            assert!(model.admit(note(id, &k, "c1", at), &live, true, at + 5));
            frame(&model, id, &k, at + 10);
            assert!(
                model
                    .confirm_frame(&live, true, &known_glossary(), UiLang::En)
                    .is_some()
            );
        }

        // The next card on the same key is admitted before the first card is known.
        let live = live(&[&k]);
        assert!(model.admit(note("n3", &k, "c2", 123_000), &live, true, 123_005));
        frame(&model, "n3", &k, 123_010);
        assert!(
            model
                .confirm_frame(&live, true, &known_glossary(), UiLang::En)
                .is_some()
        );

        assert!(
            !model.admit(note("n4", &k, "c1", 184_000), &live, true, 184_005),
            "the first card's cap survived the interleaved candidate"
        );
    }

    #[test]
    fn a_second_card_admitted_before_completion_keeps_the_first_turns_mute() {
        let mut model = SyntaxNoteModel::new();
        let k = key("s1", "");
        let live = live(&[&k]);
        assert!(model.admit(note("n1", &k, "c1", 1_000), &live, true, 1_005));
        frame(&model, "n1", &k, 1_020);
        assert!(
            model
                .confirm_frame(&live, true, &known_glossary(), UiLang::En)
                .is_some()
        );
        assert!(model.close(&known_glossary(), UiLang::En, 1_100).is_some());

        assert!(model.admit(note("n2", &k, "c2", 62_000), &live, true, 62_005));
        frame(&model, "n2", &k, 62_010);
        assert!(
            model
                .confirm_frame(&live, true, &known_glossary(), UiLang::En)
                .is_some()
        );

        assert!(
            !model.admit(note("n3", &k, "c1", 123_000), &live, true, 123_005),
            "the first card's Close mute survived the interleaved candidate"
        );
        assert!(
            model.admit(note("n4", &k, "c2", 184_000), &live, true, 184_005),
            "the second card was never muted"
        );
    }

    #[test]
    fn other_confirmed_turns_preserve_a_filtered_turns_caps_and_mute() {
        let mut model = SyntaxNoteModel::new();
        let live_key = key("live", "");
        let live_set = live(&[&live_key]);
        for (id, at) in [("n1", 1_000), ("n2", 62_000)] {
            assert!(model.admit(note(id, &live_key, "c1", at), &live_set, true, at + 5));
            frame(&model, id, &live_key, at + 10);
            assert!(
                model
                    .confirm_frame(&live_set, true, &known_glossary(), UiLang::En)
                    .is_some()
            );
        }
        assert!(
            model
                .close(&known_glossary(), UiLang::En, 123_000)
                .is_some()
        );
        assert!(
            !model.admit(
                note("n3", &live_key, "c1", 184_000),
                &live_set,
                true,
                184_005
            ),
            "the turn is capped and muted"
        );

        // The first turn stays active and is filtered out while other agents' notes appear.
        // Start after its charges age out, then space the notes within the hourly budget.
        let step = HOUR_MS / MAX_PER_HOUR as u64 + 1_000;
        let mut at = 4_000_000;
        for index in 0..70u64 {
            let other = key(&format!("other{index}"), "");
            let visible = live(&[&other]);
            assert!(model.admit(
                note(&format!("o{index}"), &other, "c1", at),
                &visible,
                true,
                at + 5,
            ));
            frame(&model, &format!("o{index}"), &other, at + 10);
            assert!(
                model
                    .confirm_frame(&visible, true, &known_glossary(), UiLang::En)
                    .is_some()
            );
            at += step;
        }

        let turn = model
            .turn_use(&live_key, "c1")
            .expect("filtering the first turn out of Activity preserves its history");
        assert_eq!(turn.shown, MAX_AUTO_PER_TURN, "the live turn keeps its cap");
        assert!(turn.muted, "the live turn keeps its Close mute");

        let later = at + HOUR_MS;
        assert!(
            !model.admit(
                note("n4", &live_key, "c1", later),
                &live_set,
                true,
                later + 5
            ),
            "the live turn still refuses automatic notes"
        );
        model.retain_turns(|key| key == &live_key);
        assert_eq!(model.turns.len(), 1);
    }

    fn row(
        id: ActivityId,
        status: rocky_proto::pipe::Status,
        grace: Option<crate::now_model::GraceState>,
    ) -> crate::cards_model::ActivityRow {
        use crate::atlas_model::ProjectId;
        crate::cards_model::ActivityRow {
            id,
            summary: crate::cards_model::ActivitySummary {
                key: key("s1", ""),
                project_id: ProjectId("/repo".to_string()),
                title: "turn".to_string(),
                project: Some("repo".to_string()),
                project_locator: Some("/repo".to_string()),
                project_is_folder: false,
                status,
                updated_ms: 1_000,
            },
            harness: None,
            grace,
            files: Vec::new(),
            files_more: 0,
        }
    }

    #[test]
    fn live_keys_follow_the_visible_rows_and_the_filter() {
        use crate::atlas_model::ProjectId;
        use crate::now_model::GraceState;
        use rocky_proto::pipe::Status;

        let working = key("s1", "");
        let waiting = key("s2", "");
        let finished = key("s3", "");
        let groups = ActivityGroups::new(vec![
            row(
                ActivityId::Live(ProjectId("/repo".into()), working.clone()),
                Status::Working,
                None,
            ),
            row(ActivityId::Card("card-1".into()), Status::Done, None),
            row(
                ActivityId::Live(ProjectId("/repo".into()), waiting.clone()),
                Status::NeedsYou,
                None,
            ),
            // A grace row keeps its last active status but is no live turn any more.
            row(
                ActivityId::Live(ProjectId("/repo".into()), finished.clone()),
                Status::Working,
                Some(GraceState::JustFinished),
            ),
        ]);

        assert_eq!(
            live_keys(&groups, StatusFilter::All),
            live(&[&working, &waiting])
        );
        assert_eq!(
            live_keys(&groups, StatusFilter::Live),
            live(&[&working, &waiting])
        );
        assert_eq!(live_keys(&groups, StatusFilter::Failed), BTreeSet::new());
        assert_eq!(live_keys(&groups, StatusFilter::Done), BTreeSet::new());
    }

    #[test]
    fn recall_note_draws_question_and_acks_recall_mode() {
        let mut model = SyntaxNoteModel::new();
        let k = key("s1", "");
        let glossary = recall_glossary();
        let n = recall_note("n1", &k, "c1", 1_000);
        assert!(model.on_note(n, &live(&[&k]), true, &glossary, 1_005));
        assert_eq!(
            SyntaxNoteModel::drawn_mode(
                model.visible_for(&k).expect("the note is visible"),
                &glossary,
                UiLang::En,
            ),
            NoteMode::Recall
        );

        // The question-only panel draws the asked concept for its pack label and question;
        // it draws no explanation rows before the reader reveals the answer.
        frame_drawing_mode(&model, "n1", &k, &[KNOWN], NoteMode::Recall, 1_040);
        let ack = model
            .confirm_frame(&live(&[&k]), true, &glossary, UiLang::En)
            .expect("the recall frame is acked");
        assert_eq!(acked_mode(&ack), NoteMode::Recall);
        assert_eq!(acked_concepts(&ack), Some(vec![KNOWN]));
        assert_eq!(rendered(ack).1, NoteEvent::Rendered);
    }

    #[test]
    fn recall_without_question_text_falls_back_to_explain() {
        let mut model = SyntaxNoteModel::new();
        let k = key("s1", "");
        let glossary = rust_and_ts();
        let mut note = multi_note("n1", &k, "c1", 1_000, &[20, 21]);
        note.recall = Some(20);
        assert!(model.on_note(note, &live(&[&k]), true, &glossary, 1_005));
        assert_eq!(
            SyntaxNoteModel::drawn_mode(
                model.visible_for(&k).expect("the note is visible"),
                &glossary,
                UiLang::En,
            ),
            NoteMode::Explain,
            "a pack without the question explains instead"
        );

        // The fallback panel draws every explanation row, so the ack charges those rows.
        frame_drawing_mode(&model, "n1", &k, &[20, 21], NoteMode::Explain, 1_040);
        let ack = model
            .confirm_frame(&live(&[&k]), true, &glossary, UiLang::En)
            .expect("the explain frame is acked");
        assert_eq!(acked_mode(&ack), NoteMode::Explain);
        assert_eq!(acked_concepts(&ack), Some(vec![20, 21]));
        assert!(
            model.reveal("n1", 1_100).is_none(),
            "an explanation has no answer to reveal"
        );
    }

    #[test]
    fn reveal_sends_one_ack() {
        let mut model = SyntaxNoteModel::new();
        let k = key("s1", "");
        let glossary = recall_glossary();
        assert!(model.on_note(
            recall_note("n1", &k, "c1", 1_000),
            &live(&[&k]),
            true,
            &glossary,
            1_005
        ));
        frame_drawing_mode(&model, "n1", &k, &[KNOWN], NoteMode::Recall, 1_040);
        assert!(
            model
                .confirm_frame(&live(&[&k]), true, &glossary, UiLang::En)
                .is_some()
        );

        let ack = model.reveal("n1", 1_100).expect("one reveal ack");
        assert_eq!(
            rendered(ack),
            ("n1".to_string(), NoteEvent::AnswerRevealed, 1_100, true)
        );
        assert!(model.answer_revealed());
        assert!(
            model.reveal("n1", 1_200).is_none(),
            "a second click reveals nothing"
        );
    }

    #[test]
    fn reveal_of_hidden_or_other_note_is_ignored() {
        let mut model = SyntaxNoteModel::new();
        let k = key("s1", "");
        let glossary = recall_glossary();
        assert!(
            model.reveal("n1", 1_000).is_none(),
            "nothing is visible yet"
        );

        assert!(model.on_note(
            recall_note("n1", &k, "c1", 1_000),
            &live(&[&k]),
            true,
            &glossary,
            1_005
        ));
        frame_drawing_mode(&model, "n1", &k, &[KNOWN], NoteMode::Recall, 1_040);
        assert!(
            model
                .confirm_frame(&live(&[&k]), true, &glossary, UiLang::En)
                .is_some()
        );
        assert!(
            model.reveal("n2", 1_100).is_none(),
            "the click belonged to another note"
        );
        assert!(!model.answer_revealed());

        assert!(model.close(&glossary, UiLang::En, 1_200).is_some());
        assert!(
            model.reveal("n1", 1_300).is_none(),
            "a closed note has no question on screen"
        );
    }

    #[test]
    fn reveal_before_the_recall_frame_is_acked_is_ignored() {
        let mut model = SyntaxNoteModel::new();
        let k = key("s1", "");
        let glossary = recall_glossary();
        assert!(model.on_note(
            recall_note("n1", &k, "c1", 1_000),
            &live(&[&k]),
            true,
            &glossary,
            1_005
        ));
        frame_drawing_mode(&model, "n1", &k, &[KNOWN], NoteMode::Recall, 1_040);
        assert!(
            model.reveal("n1", 1_050).is_none(),
            "the daemon only accepts a reveal after the rendered ack"
        );
        assert!(!model.answer_revealed());

        assert!(
            model
                .confirm_frame(&live(&[&k]), true, &glossary, UiLang::En)
                .is_some()
        );
        assert!(model.reveal("n1", 1_060).is_some());
    }

    #[test]
    fn stale_recall_frame_is_not_acked_under_explain_fallback() {
        let mut model = SyntaxNoteModel::new();
        let k = key("s1", "");
        let recalled = recall_glossary();
        assert!(model.on_note(
            recall_note("n1", &k, "c1", 1_000),
            &live(&[&k]),
            true,
            &recalled,
            1_005
        ));
        frame_drawing_mode(&model, "n1", &k, &[KNOWN], NoteMode::Recall, 1_040);

        // The pack changed between paint and confirmation: the question is gone, so the
        // recall frame cannot be relabelled as an explanation.
        let fallback = glossary(&[(KNOWN, "rust@1.0.0")]);
        assert!(
            model
                .confirm_frame(&live(&[&k]), true, &fallback, UiLang::En)
                .is_none()
        );

        // The repaint draws the explanation and its evidence is what the ack charges.
        frame_drawing_mode(&model, "n1", &k, &[KNOWN], NoteMode::Explain, 1_050);
        let ack = model
            .confirm_frame(&live(&[&k]), true, &fallback, UiLang::En)
            .expect("the repainted frame is acked");
        assert_eq!(acked_mode(&ack), NoteMode::Explain);
        assert_eq!(acked_concepts(&ack), Some(vec![KNOWN]));
    }

    #[test]
    fn recall_frame_must_draw_only_the_asked_concept() {
        let mut model = SyntaxNoteModel::new();
        let k = key("s1", "");
        // Give the first concept the question while the note also explains the second.
        let mut glossary = rust_and_ts();
        let mut first = glossary.entry(20).expect("first entry").clone();
        first.recall = Some(localized("What is this?", "Apa ini?"));
        let second = glossary.entry(21).expect("second entry").clone();
        glossary.replace(SyntaxGlossary {
            packs: Vec::new(),
            entries: vec![first, second],
        });
        let mut note = multi_note("n1", &k, "c1", 1_000, &[20, 21]);
        note.recall = Some(20);
        assert!(model.on_note(note, &live(&[&k]), true, &glossary, 1_005));

        // A recall frame that drew explanation rows would bill them as the question-only
        // presentation; only the asked concept's row is the question frame's evidence.
        frame_drawing_mode(&model, "n1", &k, &[20, 21], NoteMode::Recall, 1_040);
        assert!(
            model
                .confirm_frame(&live(&[&k]), true, &glossary, UiLang::En)
                .is_none()
        );

        frame_drawing_mode(&model, "n1", &k, &[20], NoteMode::Recall, 1_050);
        let ack = model
            .confirm_frame(&live(&[&k]), true, &glossary, UiLang::En)
            .expect("the question-only frame is acked");
        assert_eq!(acked_mode(&ack), NoteMode::Recall);
        assert_eq!(acked_concepts(&ack), Some(vec![20]));
    }

    #[test]
    fn shown_mode_follows_the_dictionary_until_the_ack() {
        let mut model = SyntaxNoteModel::new();
        let k = key("s1", "");
        let fallback = glossary(&[(KNOWN, "rust@1.0.0")]);
        assert!(model.on_note(
            recall_note("n1", &k, "c1", 1_000),
            &live(&[&k]),
            true,
            &fallback,
            1_005
        ));
        assert_eq!(
            model.shown_mode(&fallback, UiLang::En),
            NoteMode::Explain,
            "the pack has no question yet"
        );
        assert_eq!(
            model.shown_mode(&recall_glossary(), UiLang::En),
            NoteMode::Recall,
            "before the one ack, a refreshed question can still be asked"
        );
    }

    #[test]
    fn recall_glossary_change_revokes_the_pending_frame() {
        let mut model = SyntaxNoteModel::new();
        let k = key("s1", "");
        let fallback = glossary(&[(KNOWN, "rust@1.0.0")]);
        assert!(model.on_note(
            recall_note("n1", &k, "c1", 1_000),
            &live(&[&k]),
            true,
            &fallback,
            1_005
        ));
        frame_drawing_mode(&model, "n1", &k, &[KNOWN], NoteMode::Explain, 1_040);
        assert!(model.frame_pending());

        // The refresh adds the question while every concept id stays the same. The frame
        // painted before it carries the old mode and must not suppress the fresh paint.
        let recalled = recall_glossary();
        assert!(model.prune_glossary(&recalled, 1_050));
        assert!(!model.frame_pending(), "the stale frame is revoked");
        assert_eq!(model.shown_mode(&recalled, UiLang::En), NoteMode::Recall);

        frame_drawing_mode(&model, "n1", &k, &[KNOWN], NoteMode::Recall, 1_060);
        let ack = model
            .confirm_frame(&live(&[&k]), true, &recalled, UiLang::En)
            .expect("the fresh recall frame is acked");
        assert_eq!(acked_mode(&ack), NoteMode::Recall);
        assert_eq!(acked_concepts(&ack), Some(vec![KNOWN]));
        assert!(
            model.reveal("n1", 1_070).is_some(),
            "the reveal uses the answer the refreshed frame asked about"
        );
    }

    #[test]
    fn an_explained_note_stays_explained_when_the_question_returns() {
        let mut model = SyntaxNoteModel::new();
        let k = key("s1", "");
        let fallback = glossary(&[(KNOWN, "rust@1.0.0")]);
        assert!(model.on_note(
            recall_note("n1", &k, "c1", 1_000),
            &live(&[&k]),
            true,
            &fallback,
            1_005
        ));
        frame_drawing_mode(&model, "n1", &k, &[KNOWN], NoteMode::Explain, 1_040);
        assert!(
            model
                .confirm_frame(&live(&[&k]), true, &fallback, UiLang::En)
                .is_some()
        );

        // A pack refresh brings the question back, but the daemon already recorded an
        // explanation and cleared its recall intent. Showing the question again would offer a
        // reveal the daemon must ignore.
        let recalled = recall_glossary();
        assert_eq!(model.shown_mode(&recalled, UiLang::En), NoteMode::Explain);
        assert!(
            model.reveal("n1", 1_100).is_none(),
            "an explained note has no acknowledged question to reveal"
        );
        let closed = model.close(&recalled, UiLang::En, 1_200).unwrap();
        assert_eq!(acked_mode(&closed), NoteMode::Explain);
    }

    #[test]
    fn revealed_recall_note_closes_with_the_recall_mode() {
        let mut model = SyntaxNoteModel::new();
        let k = key("s1", "");
        let glossary = recall_glossary();
        assert!(model.on_note(
            recall_note("n1", &k, "c1", 1_000),
            &live(&[&k]),
            true,
            &glossary,
            1_005
        ));
        frame_drawing_mode(&model, "n1", &k, &[KNOWN], NoteMode::Recall, 1_040);
        assert!(
            model
                .confirm_frame(&live(&[&k]), true, &glossary, UiLang::En)
                .is_some()
        );
        assert!(model.reveal("n1", 1_100).is_some());

        // After the reveal the panel explains, but the note was presented as a question.
        let ack = model
            .close(&glossary, UiLang::En, 1_200)
            .expect("closed ack");
        assert_eq!(acked_mode(&ack), NoteMode::Recall);
        assert_eq!(rendered(ack).1, NoteEvent::Closed);
    }
}
