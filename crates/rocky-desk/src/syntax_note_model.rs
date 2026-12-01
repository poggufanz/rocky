//! Live syntax notes for the desk: at most one note on screen, acked only when it is shown.
//!
//! A note arrives on the pipe long before it is on screen. Receipt only admits a candidate for
//! an actively running activity row in a visible window — a grace row (`Just finished` /
//! `Stopped` / `Offline`) is already a finished turn — and the `Rendered` ack is sent by
//! [`SyntaxNoteModel::confirm_frame`] after the panel reported the frame that presented it. A
//! candidate that is hidden, off screen, superseded, or for a finished turn is dropped before
//! that, so a timing measurement never looks faster than the display.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeSet, VecDeque};
use std::rc::Rc;

use rocky_proto::pipe::{AgentKey, ClientMsg};
use rocky_proto::syntax::{NoteEvent, SyntaxNote};

use crate::cards_model::{ActivityGroups, ActivityId, StatusFilter};

/// Note ids remembered after they leave the panel, so a replayed line cannot reappear.
const MEMORY_CAP: usize = 256;
/// Memory older than this cannot belong to a live turn any more.
const MEMORY_TTL_MS: u64 = 10 * 60_000;

/// One presented panel frame: which note it showed and when the presentation was confirmed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FrameSeen {
    pub note_id: String,
    pub key: AgentKey,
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

    /// Records the frame that presented the note, keeping the first one. Returns whether it was
    /// recorded; a callback from before a drop, close, or replacement is ignored.
    pub fn record(&self, revision: u64, note_id: &str, key: &AgentKey, at_ms: u64) -> bool {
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
}

/// The note the panel shows until its row, its turn, or the user ends it.
#[derive(Debug)]
struct ShownNote {
    note: SyntaxNote,
    /// Frame time of the `Rendered` ack, once it was sent.
    rendered_ack_ms: Option<u64>,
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
}

impl SyntaxNoteModel {
    /// Creates an empty model.
    pub fn new() -> Self {
        Self::default()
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

    /// Remembers a change card, which marks that turn complete.
    pub fn mark_card_known(&mut self, card_id: &str, now_ms: u64) {
        self.cards.sweep(now_ms);
        self.cards.remember(card_id, now_ms);
    }

    /// Admits `note` for a live row in a visible window. Returns whether it is now the visible
    /// note. Never acks: [`Self::confirm_frame`] sends the `Rendered` ack once it is on screen.
    ///
    /// A hidden window clears the panel instead of queuing the note, so it can never appear
    /// later. A note for a finished key, a completed card, a replay, or an older emission than
    /// the shown one is dropped.
    pub fn on_note(
        &mut self,
        note: SyntaxNote,
        live_keys: &BTreeSet<AgentKey>,
        window_visible: bool,
        now_ms: u64,
    ) -> bool {
        self.cards.sweep(now_ms);
        self.notes.sweep(now_ms);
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
        // The previous note's frame can never ack the replacement, and a replay of it must not
        // come back once the newest note is gone.
        if let Some(shown) = self.shown.take() {
            self.notes.remember(&shown.note.note_id, now_ms);
        }
        self.frames.clear();
        self.shown = Some(ShownNote {
            note,
            rendered_ack_ms: None,
        });
        true
    }

    /// Sends the one `Rendered` ack for the frame the panel reported, after rechecking that the
    /// same note is still shown for a live row in a visible window.
    pub fn confirm_frame(
        &mut self,
        live_keys: &BTreeSet<AgentKey>,
        window_visible: bool,
    ) -> Option<ClientMsg> {
        let frame = self.frames.take()?;
        if !window_visible {
            return None;
        }
        let shown = self.shown.as_mut()?;
        if shown.rendered_ack_ms.is_some()
            || shown.note.note_id != frame.note_id
            || shown.note.key != frame.key
            || !live_keys.contains(&shown.note.key)
            || self.cards.contains(&shown.note.card_id)
        {
            return None;
        }
        shown.rendered_ack_ms = Some(frame.at_ms);
        Some(ClientMsg::SyntaxNoteAck {
            note_id: shown.note.note_id.clone(),
            event: NoteEvent::Rendered,
            at_ms: frame.at_ms,
            live: true,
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

    /// Closes the shown note: a `Closed` ack for the user's Close, and the panel paints nothing.
    /// A note that was never on screen has no Close, so this ack only follows a live panel.
    pub fn close(&mut self, now_ms: u64) -> Option<ClientMsg> {
        let shown = self.shown.take()?;
        self.frames.clear();
        self.notes.remember(&shown.note.note_id, now_ms);
        Some(ClientMsg::SyntaxNoteAck {
            note_id: shown.note.note_id,
            event: NoteEvent::Closed,
            at_ms: now_ms,
            live: true,
        })
    }

    /// Closes the note the user clicked, which may already have been replaced by a newer one.
    pub fn close_if(&mut self, note_id: &str, now_ms: u64) -> Option<ClientMsg> {
        if self.shown_id() != Some(note_id) {
            return None;
        }
        self.close(now_ms)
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
        self.notes.remember(&shown.note.note_id, now_ms);
        true
    }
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
    use super::*;

    fn key(session: &str, agent: &str) -> AgentKey {
        AgentKey {
            session_id: session.to_string(),
            agent_id: agent.to_string(),
        }
    }

    fn live(keys: &[&AgentKey]) -> BTreeSet<AgentKey> {
        keys.iter().map(|key| (*key).clone()).collect()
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
            notes: Vec::new(),
        }
    }

    fn frame(model: &SyntaxNoteModel, note_id: &str, key: &AgentKey, at_ms: u64) {
        let slot = model.frames();
        let revision = slot.revision();
        assert!(
            slot.record(revision, note_id, key, at_ms),
            "the first presented frame is recorded"
        );
    }

    fn rendered(ack: ClientMsg) -> (String, NoteEvent, u64, bool) {
        match ack {
            ClientMsg::SyntaxNoteAck {
                note_id,
                event,
                at_ms,
                live,
            } => (note_id, event, at_ms, live),
            other => panic!("not a syntax-note ack: {other:?}"),
        }
    }

    #[test]
    fn live_and_visible_note_is_shown_and_acked() {
        let mut model = SyntaxNoteModel::new();
        let k = key("s1", "");
        let n = note("n1", &k, "c1", 1_000);

        assert!(model.on_note(n.clone(), &live(&[&k]), true, 1_005));
        assert_eq!(model.visible_for(&k), Some(&n));
        assert!(
            model.confirm_frame(&live(&[&k]), true).is_none(),
            "receipt alone never acks"
        );

        frame(&model, "n1", &k, 1_040);
        let ack = model
            .confirm_frame(&live(&[&k]), true)
            .expect("the rendered ack waits for the frame");
        assert_eq!(
            rendered(ack),
            ("n1".to_string(), NoteEvent::Rendered, 1_040, true)
        );
        assert!(
            model.confirm_frame(&live(&[&k]), true).is_none(),
            "one ack per note, not one per frame"
        );
    }

    #[test]
    fn hidden_window_shows_nothing_and_acks_nothing() {
        let mut model = SyntaxNoteModel::new();
        let k = key("s1", "");
        let n = note("n1", &k, "c1", 1_000);

        assert!(!model.on_note(n, &live(&[&k]), false, 1_005));
        assert_eq!(model.visible_for(&k), None);

        // Even a stale frame cannot ack what a hidden window never showed.
        frame(&model, "n1", &k, 1_040);
        assert!(model.confirm_frame(&live(&[&k]), false).is_none());
    }

    #[test]
    fn note_for_finished_agent_is_not_shown() {
        let mut model = SyntaxNoteModel::new();
        let k = key("s1", "");
        let n = note("n1", &k, "c1", 1_000);

        assert!(!model.on_note(n, &BTreeSet::new(), true, 1_005));
        assert_eq!(model.visible_for(&k), None);
        frame(&model, "n1", &k, 1_040);
        assert!(model.confirm_frame(&BTreeSet::new(), true).is_none());
    }

    #[test]
    fn newer_note_replaces_visible_one() {
        let mut model = SyntaxNoteModel::new();
        let k = key("s1", "");
        let older = note("n1", &k, "c1", 1_000);
        let newer = note("n2", &k, "c1", 1_020);

        assert!(model.on_note(older, &live(&[&k]), true, 1_005));
        assert!(model.on_note(newer.clone(), &live(&[&k]), true, 1_025));
        assert_eq!(model.visible_for(&k), Some(&newer));

        // The superseded note's frame must not ack it after the replacement.
        frame(&model, "n1", &k, 1_030);
        assert!(model.confirm_frame(&live(&[&k]), true).is_none());
        frame(&model, "n2", &k, 1_050);
        let ack = model.confirm_frame(&live(&[&k]), true).expect("newest ack");
        assert_eq!(rendered(ack).0, "n2");

        // Once the newest is closed, the replay of the superseded one stays gone.
        assert!(model.close(1_060).is_some());
        assert!(!model.on_note(note("n1", &k, "c1", 1_000), &live(&[&k]), true, 1_070));
        assert_eq!(model.visible_for(&k), None);
    }

    #[test]
    fn close_returns_closed_ack() {
        let mut model = SyntaxNoteModel::new();
        let k = key("s1", "");
        let n = note("n1", &k, "c1", 1_000);
        assert!(model.on_note(n, &live(&[&k]), true, 1_005));
        frame(&model, "n1", &k, 1_030);
        assert!(model.confirm_frame(&live(&[&k]), true).is_some());

        let ack = model.close(1_100).expect("closed ack");
        assert_eq!(
            rendered(ack),
            ("n1".to_string(), NoteEvent::Closed, 1_100, true)
        );
        assert_eq!(model.visible_for(&k), None);
        assert!(model.close(1_200).is_none(), "one close per note");
        assert!(
            model.confirm_frame(&live(&[&k]), true).is_none(),
            "a closed note never acks rendered"
        );
    }

    #[test]
    fn stale_note_does_not_replace_the_newer_one() {
        let mut model = SyntaxNoteModel::new();
        let k = key("s1", "");
        let newer = note("n2", &k, "c1", 2_000);
        let stale = note("n1", &k, "c1", 1_000);

        assert!(model.on_note(newer.clone(), &live(&[&k]), true, 2_005));
        assert!(!model.on_note(stale, &live(&[&k]), true, 2_010));
        assert_eq!(model.visible_for(&k), Some(&newer));
    }

    #[test]
    fn completed_card_is_not_shown_even_when_the_agent_is_live_again() {
        let mut model = SyntaxNoteModel::new();
        let k = key("s1", "");
        model.mark_card_known("c1", 900);

        assert!(!model.on_note(note("n1", &k, "c1", 1_000), &live(&[&k]), true, 1_005));
        assert_eq!(model.visible_for(&k), None);

        // A later turn's card is unknown, so its note is admitted.
        assert!(model.on_note(note("n2", &k, "c2", 1_010), &live(&[&k]), true, 1_015));
        assert_eq!(
            model.visible_for(&k).map(|n| n.note_id.as_str()),
            Some("n2")
        );
    }

    #[test]
    fn completion_arriving_before_a_frame_drops_the_note() {
        let mut model = SyntaxNoteModel::new();
        let k = key("s1", "");
        assert!(model.on_note(note("n1", &k, "c1", 1_000), &live(&[&k]), true, 1_005));

        // The turn's card lands in the same inbox batch, before the panel paints.
        model.mark_card_known("c1", 1_010);
        assert!(
            model.prune(&live(&[&k]), true, 1_020),
            "the panel must repaint"
        );
        assert_eq!(model.visible_for(&k), None);
        assert!(model.confirm_frame(&live(&[&k]), true).is_none());

        // The same note replayed after the completion stays dropped.
        assert!(!model.on_note(note("n1", &k, "c1", 1_000), &live(&[&k]), true, 1_020));
    }

    #[test]
    fn hidden_window_drops_the_candidate_for_good() {
        let mut model = SyntaxNoteModel::new();
        let k = key("s1", "");
        assert!(model.on_note(note("n1", &k, "c1", 1_000), &live(&[&k]), true, 1_005));

        let slot = model.frames();
        let scheduled = slot.revision();
        assert!(
            model.prune(&live(&[&k]), false, 1_030),
            "hiding drops the candidate"
        );
        assert_eq!(model.visible_for(&k), None);
        assert!(!slot.record(scheduled, "n1", &k, 1_040));
        assert!(model.confirm_frame(&live(&[&k]), true).is_none());

        // A replayed id cannot reappear; the next edit's note can.
        assert!(!model.on_note(note("n1", &k, "c1", 1_000), &live(&[&k]), true, 1_050));
        assert!(model.on_note(note("n2", &k, "c1", 1_060), &live(&[&k]), true, 1_070));
    }

    #[test]
    fn finished_activity_drops_the_candidate() {
        let mut model = SyntaxNoteModel::new();
        let k = key("s1", "");
        assert!(model.on_note(note("n1", &k, "c1", 1_000), &live(&[&k]), true, 1_005));
        assert!(
            !model.prune(&live(&[&k]), true, 1_010),
            "a live row keeps the note"
        );

        let slot = model.frames();
        let scheduled = slot.revision();
        assert!(model.prune(&BTreeSet::new(), true, 1_020));
        assert_eq!(model.visible_for(&k), None);
        assert!(!slot.record(scheduled, "n1", &k, 1_040));
        assert!(model.confirm_frame(&live(&[&k]), true).is_none());
    }

    #[test]
    fn connection_restart_drops_the_candidate_without_an_ack() {
        let mut model = SyntaxNoteModel::new();
        let k = key("s1", "");
        assert!(model.on_note(note("n1", &k, "c1", 1_000), &live(&[&k]), true, 1_005));
        frame(&model, "n1", &k, 1_020);

        assert!(model.clear(1_030));
        assert_eq!(model.visible_for(&k), None);
        assert!(model.close(1_040).is_none(), "a restart is not a close");
        assert!(model.confirm_frame(&live(&[&k]), true).is_none());
        assert!(!model.on_note(note("n1", &k, "c1", 1_000), &live(&[&k]), true, 1_050));
    }

    #[test]
    fn first_presented_frame_is_kept_over_later_frames() {
        let mut model = SyntaxNoteModel::new();
        let k = key("s1", "");
        assert!(model.on_note(note("n1", &k, "c1", 1_000), &live(&[&k]), true, 1_005));

        frame(&model, "n1", &k, 1_040);
        let slot = model.frames();
        assert!(
            !slot.record(slot.revision(), "n1", &k, 1_140),
            "a later frame must not overwrite the first sample"
        );
        let ack = model.confirm_frame(&live(&[&k]), true).expect("rendered");
        assert_eq!(rendered(ack).2, 1_040);
    }

    #[test]
    fn frame_callback_scheduled_before_a_hide_is_revoked() {
        let mut model = SyntaxNoteModel::new();
        let k = key("s1", "");
        assert!(model.on_note(note("n1", &k, "c1", 1_000), &live(&[&k]), true, 1_005));

        let slot = model.frames();
        let scheduled = slot.revision();
        assert!(model.prune(&live(&[&k]), false, 1_010));
        assert!(
            !slot.record(scheduled, "n1", &k, 1_040),
            "a frame painted before the hide cannot outlive it"
        );
        assert!(model.confirm_frame(&live(&[&k]), true).is_none());
    }

    #[test]
    fn turn_end_drops_the_candidate_before_the_next_turn() {
        let mut model = SyntaxNoteModel::new();
        let k = key("s1", "");
        assert!(model.on_note(note("n1", &k, "c1", 1_000), &live(&[&k]), true, 1_005));
        let slot = model.frames();
        let scheduled = slot.revision();

        // The turn finishes: the shown note and its pending frame end together.
        assert!(model.drop_shown(1_010));
        assert!(!slot.record(scheduled, "n1", &k, 1_020));

        // The same key starts a new turn: the old note stays gone, the new one shows.
        assert!(!model.on_note(note("n1", &k, "c1", 1_000), &live(&[&k]), true, 1_030));
        let next = note("n2", &k, "c2", 1_040);
        assert!(model.on_note(next.clone(), &live(&[&k]), true, 1_045));
        assert_eq!(model.visible_for(&k), Some(&next));
    }

    #[test]
    fn clicking_close_of_a_superseded_note_closes_nothing() {
        let mut model = SyntaxNoteModel::new();
        let k = key("s1", "");
        assert!(model.on_note(note("n1", &k, "c1", 1_000), &live(&[&k]), true, 1_005));
        assert!(model.on_note(note("n2", &k, "c1", 1_010), &live(&[&k]), true, 1_015));

        assert!(
            model.close_if("n1", 1_020).is_none(),
            "the button belonged to the replaced note"
        );
        assert_eq!(
            model.visible_for(&k).map(|note| note.note_id.as_str()),
            Some("n2")
        );
        let ack = model.close_if("n2", 1_030).expect("closed");
        assert_eq!(rendered(ack).0, "n2");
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
        assert_eq!(live_keys(&groups, StatusFilter::Running), live(&[&working]));
        assert_eq!(
            live_keys(&groups, StatusFilter::NeedsYou),
            live(&[&waiting])
        );
        assert_eq!(live_keys(&groups, StatusFilter::Done), BTreeSet::new());
    }
}
