//! Desk wiring for live syntax notes: admission, the frame ack, and Close.

use std::collections::BTreeSet;

use gpui::{Context, Window};
use rocky_proto::cards::CardStatus;
use rocky_proto::pipe::{AgentKey, AgentStatus, ClientMsg, ServerMsg, StatusOp, SyntaxGlossary};
use rocky_proto::settings::Settings;
use rocky_proto::syntax::{NoteMode, SyntaxNote};

use super::{DeskView, WindowSurface, now_ms, window_visible};
use crate::card_detail_model::DiffModel;
use crate::cards_model::{ActivityGroups, InspectorPlacement};
use crate::i18n::UiLang;
use crate::settings_view::View;
use crate::syntax_glossary_model::SyntaxGlossaryModel;
use crate::syntax_note_model::{SyntaxNoteModel, live_keys};
use crate::ui::title_bar::Tab;
use crate::view::is_active_status;

/// Replaces the served dictionary and closes an expansion whose concept is gone.
pub(crate) fn apply_glossary(
    model: &mut SyntaxGlossaryModel,
    diff: Option<&mut DiffModel>,
    glossary: &SyntaxGlossary,
) {
    model.replace(glossary.clone());
    if let Some(diff) = diff {
        diff.prune_syntax_notes_selection(model);
    }
}

/// Applies a snapshot's dictionary or an incremental dictionary message.
pub(crate) fn apply_glossary_msg(
    model: &mut SyntaxGlossaryModel,
    diff: Option<&mut DiffModel>,
    msg: &ServerMsg,
) -> bool {
    match msg {
        ServerMsg::Snapshot { syntax, .. } => {
            apply_glossary(model, diff, syntax);
            true
        }
        ServerMsg::SyntaxGlossary { glossary } => {
            apply_glossary(model, diff, glossary);
            true
        }
        _ => false,
    }
}

/// Whether the workspace draws the Activity list unobstructed.
///
/// A modal overlay covers the list, so its rows are painted behind an opaque scrim: a note
/// there reaches no user and must not be admitted, drawn, or acked. The placement policy is
/// the existing inspector one, not a second copy of the width rule.
pub(crate) fn activity_is_drawn(
    view: View,
    tab: Tab,
    placement: Option<InspectorPlacement>,
) -> bool {
    matches!(view, View::Agents | View::CardDetail)
        && tab == Tab::Agents
        && placement != Some(InspectorPlacement::Overlay)
}

/// The key whose turn this message ends, when the daemon says the turn is over.
///
/// A finish, stop, or remove ends the turn even if the same key starts another one later in the
/// same inbox batch, so the previous turn's note can never ride into the new turn.
pub(crate) fn ended_turn(msg: &ServerMsg) -> Option<&AgentKey> {
    match msg {
        ServerMsg::Status {
            op: StatusOp::Remove,
            agent,
        } => Some(&agent.key),
        ServerMsg::Status { agent, .. } if !is_active_status(agent.status) => Some(&agent.key),
        _ => None,
    }
}

/// Whether a snapshot still lists `key` as a turn that is running.
pub(crate) fn snapshot_keeps(agents: &[AgentStatus], key: &AgentKey) -> bool {
    agents
        .iter()
        .any(|agent| &agent.key == key && is_active_status(agent.status))
}

/// Whether Desk's authoritative settings let the live note channel run.
///
/// Before the first snapshot there is no setting to obey; the daemon serves that snapshot
/// before it can emit a note.
pub(crate) fn live_notes_enabled(settings: Option<&Settings>) -> bool {
    settings.is_none_or(|settings| settings.syntax_notes_live)
}

/// Drops the shown candidate when a snapshot or settings update turns the channel off.
///
/// The daemon stops emitting on the same setting, but a note it sent before the update can
/// still be on screen; Desk obeys the setting too, including in Activity. Caps and Close mutes
/// belong to live turns and survive an off/on cycle. Returns whether the panel must repaint.
pub(crate) fn apply_live_setting(
    model: &mut SyntaxNoteModel,
    msg: &ServerMsg,
    enabled: bool,
    now_ms: u64,
) -> bool {
    let settings_msg = matches!(msg, ServerMsg::Snapshot { .. } | ServerMsg::Settings { .. });
    if enabled || !settings_msg {
        return false;
    }
    model.drop_shown(now_ms)
}

/// Admits one received note only while Desk's authoritative settings allow the channel.
pub(crate) fn admit_live_note(
    model: &mut SyntaxNoteModel,
    note: &SyntaxNote,
    live: &BTreeSet<AgentKey>,
    window_visible: bool,
    glossary: &SyntaxGlossaryModel,
    enabled: bool,
    now_ms: u64,
) -> bool {
    enabled && model.on_note(note.clone(), live, window_visible, glossary, now_ms)
}

/// Applies authoritative turn endings before the rest of a batch can start a new turn.
///
/// A snapshot is the whole live state, so a key missing from it (or no longer active) has
/// finished too. The candidate and its pending frame go together.
pub(crate) fn end_shown_turn(model: &mut SyntaxNoteModel, msg: &ServerMsg, now_ms: u64) -> bool {
    if let Some(key) = ended_turn(msg) {
        model.retain_turns(|active| active != key);
        return model.shown_key() == Some(key) && model.drop_shown(now_ms);
    }
    if let ServerMsg::Snapshot { agents, .. } = msg {
        model.retain_turns(|key| snapshot_keeps(agents, key));
        let ended = model
            .shown_key()
            .is_some_and(|key| !snapshot_keeps(agents, key));
        return ended && model.drop_shown(now_ms);
    }
    false
}

/// Confirms the presented frame and reports whether the panel must repaint.
///
/// A refused frame leaves the note visible but un-acked: only a fresh paint can supply
/// evidence that matches the current dictionary, so the caller must request one. A prune (an
/// ended turn or a hidden window) also asks for a repaint. An already-acked note never asks for
/// another paint just because a later presentation landed in the slot.
pub(crate) fn settle_visible_note(
    model: &mut SyntaxNoteModel,
    live: &BTreeSet<AgentKey>,
    window_visible: bool,
    glossary: &SyntaxGlossaryModel,
    lang: UiLang,
    now_ms: u64,
) -> (Option<ClientMsg>, bool) {
    if !model.is_showing() {
        return (None, false);
    }
    let had_frame = model.frame_pending();
    let awaiting = model.awaiting_ack();
    let ack = model.confirm_frame(live, window_visible, glossary, lang);
    let refused =
        had_frame && awaiting && window_visible && model.is_showing() && model.awaiting_ack();
    let pruned = model.prune(live, window_visible, now_ms);
    (ack, pruned || refused)
}

impl DeskView {
    /// Replaces the installed dictionary from a snapshot or an incremental message.
    ///
    /// The shown note is re-filtered only when a dictionary actually arrived, not on every
    /// inbox message.
    pub(super) fn on_glossary_msg(&mut self, msg: &ServerMsg) -> bool {
        if apply_glossary_msg(&mut self.syntax_glossary, self.block_diff.as_mut(), msg) {
            self.syntax_notes
                .prune_glossary(&self.syntax_glossary, now_ms());
            true
        } else {
            false
        }
    }

    /// Routes the messages the note channel reads: notes to admit, cards that finish a turn.
    ///
    /// The live setting is authoritative on Desk too: a settings update or snapshot that turns
    /// it off prunes the shown candidate, and no note is admitted until it comes back on.
    pub(super) fn on_syntax_msg(
        &mut self,
        msg: &ServerMsg,
        surface: WindowSurface,
        now: u64,
    ) -> bool {
        let mut dirty = end_shown_turn(&mut self.syntax_notes, msg, now);
        let enabled = live_notes_enabled(self.ctl.model.settings());
        dirty |= apply_live_setting(&mut self.syntax_notes, msg, enabled, now);
        match msg {
            ServerMsg::Card { item } if item.status != CardStatus::Open => {
                self.syntax_notes.mark_card_known(&item.card_id, now);
            }
            ServerMsg::Cards { items, .. } => {
                for card in items.iter().filter(|card| card.status != CardStatus::Open) {
                    self.syntax_notes.mark_card_known(&card.card_id, now);
                }
            }
            ServerMsg::SyntaxNote { note } => {
                let live = self.live_activity_keys(now, surface.width);
                dirty |= admit_live_note(
                    &mut self.syntax_notes,
                    note,
                    &live,
                    surface.visible,
                    &self.syntax_glossary,
                    enabled,
                    now,
                );
            }
            _ => {}
        }
        dirty
    }

    /// Confirms a presented panel frame, then drops a note whose row, turn, or window is gone.
    pub(super) fn settle_syntax_notes(&mut self, surface: WindowSurface, now: u64) -> bool {
        if !self.syntax_notes.is_showing() {
            return false;
        }
        let live = self.live_activity_keys(now, surface.width);
        let (ack, repaint) = settle_visible_note(
            &mut self.syntax_notes,
            &live,
            surface.visible,
            &self.syntax_glossary,
            self.ctl.ui_lang,
            now,
        );
        if let Some(msg) = ack {
            self.send_card_msg(msg);
        }
        repaint
    }

    /// Closes the note the user clicked: one ack for the frame it already showed, then the
    /// closed ack. A newer note that replaced it between paint and click is left alone.
    pub(super) fn close_syntax_note(
        &mut self,
        note_id: &str,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let now = now_ms();
        if self.syntax_notes.shown_id() != Some(note_id) {
            return;
        }
        let width = f32::from(window.viewport_size().width);
        let live = self.live_activity_keys(now, width);
        if let Some(msg) = self.syntax_notes.confirm_frame(
            &live,
            window_visible(window),
            &self.syntax_glossary,
            self.ctl.ui_lang,
        ) {
            self.send_card_msg(msg);
        }
        if let Some(msg) =
            self.syntax_notes
                .close_if(note_id, &self.syntax_glossary, self.ctl.ui_lang, now)
        {
            self.send_card_msg(msg);
            cx.notify();
        }
    }

    /// Reveals the answer to the visible recall note: the click flushes the frame the panel
    /// already drew through the normal `Rendered` confirmation, then sends one reveal ack. The
    /// daemon accepts a reveal only after the recall presentation it recorded, so a stale frame
    /// or an explanation sends nothing and the panel repaints instead.
    pub(super) fn reveal_syntax_answer(
        &mut self,
        note_id: &str,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        if self.syntax_notes.shown_id() != Some(note_id) {
            return;
        }
        let now = now_ms();
        let width = f32::from(window.viewport_size().width);
        let live = self.live_activity_keys(now, width);
        if let Some(msg) = self.syntax_notes.confirm_frame(
            &live,
            window_visible(window),
            &self.syntax_glossary,
            self.ctl.ui_lang,
        ) {
            self.send_card_msg(msg);
        }
        let revealed = if self
            .syntax_notes
            .shown_mode(&self.syntax_glossary, self.ctl.ui_lang)
            == NoteMode::Recall
        {
            self.syntax_notes.reveal(note_id, now)
        } else {
            // The dictionary fell back, so the question is no longer on screen.
            None
        };
        if let Some(msg) = revealed {
            self.send_card_msg(msg);
        }
        // A refused reveal leaves the question on screen, and a frame refused above needs a
        // fresh paint before it can be confirmed.
        cx.notify();
    }

    /// Keys of the live activity rows the workspace draws right now.
    ///
    /// Empty off the Activity page or behind a modal overlay: a note can only reach the frame
    /// inside a visible live row, so nothing is admitted while another tab, screen, filter, or
    /// overlay hides that row.
    fn live_activity_keys(&self, now: u64, width: f32) -> BTreeSet<AgentKey> {
        let placement = self
            .workspace_state
            .inspector_placement(width, self.ctl.view);
        if !activity_is_drawn(self.ctl.view, self.active_tab(), placement) {
            return BTreeSet::new();
        }
        let scope = self.workspace_state.project.clone();
        let rows = self.cards.activity(
            self.ctl.ui_lang,
            (scope.as_ref(), self.workspace_state.session.as_deref()),
            self.ctl.model.agents(),
            &self.linger,
            now,
        );
        live_keys(&ActivityGroups::new(rows), self.activity_filter)
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use rocky_proto::pipe::{
        AgentKey, AgentStatus, ClientMsg, RepoInfo, ServerMsg, Status, StatusOp,
    };
    use rocky_proto::settings::Settings;
    use rocky_proto::syntax::{NoteEvent, NoteMode, SyntaxNote};

    use super::{
        activity_is_drawn, admit_live_note, apply_glossary_msg, apply_live_setting, end_shown_turn,
        ended_turn, live_notes_enabled, settle_visible_note, snapshot_keeps,
    };
    use crate::card_detail_model::DiffModel;
    use crate::cards_model::InspectorPlacement;
    use crate::settings_view::View;
    use crate::syntax_glossary_model::SyntaxGlossaryModel;
    use crate::syntax_note_model::SyntaxNoteModel;
    use crate::ui::title_bar::Tab;

    #[test]
    fn notes_are_admitted_only_while_the_activity_list_is_visible() {
        for view in [View::Agents, View::CardDetail] {
            assert!(
                activity_is_drawn(view, Tab::Agents, None),
                "no inspector: {view:?}"
            );
            assert!(
                activity_is_drawn(view, Tab::Agents, Some(InspectorPlacement::Side)),
                "side inspector keeps the list: {view:?}"
            );
            assert!(
                !activity_is_drawn(view, Tab::Agents, Some(InspectorPlacement::Overlay)),
                "the overlay covers the list: {view:?}"
            );
            assert!(!activity_is_drawn(view, Tab::Flow, None), "{view:?}");
            assert!(!activity_is_drawn(view, Tab::Settings, None), "{view:?}");
        }
        for view in [
            View::BlockDiff,
            View::Settings,
            View::Onboarding,
            View::Removed,
        ] {
            for tab in [Tab::Agents, Tab::Flow, Tab::Settings] {
                assert!(!activity_is_drawn(view, tab, None), "{view:?} {tab:?}");
                assert!(
                    !activity_is_drawn(view, tab, Some(InspectorPlacement::Overlay)),
                    "{view:?} {tab:?}"
                );
            }
        }
    }

    fn key() -> AgentKey {
        AgentKey {
            session_id: "s1".to_string(),
            agent_id: String::new(),
        }
    }

    fn status_msg(status: Status) -> ServerMsg {
        ServerMsg::Status {
            op: StatusOp::Upsert,
            agent: AgentStatus {
                key: key(),
                agent_type: None,
                status,
                action: None,
                summary: None,
                description: None,
                failures: 0,
                last_event_ms: 1_000,
                quiet_10m: false,
                repo: RepoInfo {
                    root: Some("/repo".to_string()),
                    main_root: None,
                    name: "repo".to_string(),
                    branch: None,
                },
                prompt: None,
                harness: None,
            },
        }
    }

    fn note(id: &str, card_id: &str, emitted_ms: u64) -> SyntaxNote {
        SyntaxNote {
            note_id: id.to_string(),
            key: key(),
            card_id: card_id.to_string(),
            file_rel: "src/main.rs".to_string(),
            edit_ms: emitted_ms.saturating_sub(10),
            emitted_ms,
            line_no: 12,
            line: "let value = 1;".to_string(),
            notes: vec![rocky_proto::pipe::DiffSyntaxNote {
                concept: 20,
                span: [4, 9],
                symbol: None,
            }],
            recall: None,
            relations: Vec::new(),
        }
    }

    fn served_model(concept: u8) -> SyntaxGlossaryModel {
        let mut model = SyntaxGlossaryModel::new();
        model.replace(served_glossary(Some(concept)));
        model
    }

    fn served_recall_model(concept: u8) -> SyntaxGlossaryModel {
        let mut glossary = served_glossary(Some(concept));
        for entry in &mut glossary.entries {
            entry.recall = Some(localized("What is this?", "Apa ini?"));
        }
        let mut model = SyntaxGlossaryModel::new();
        model.replace(glossary);
        model
    }

    fn note_with_recall(id: &str, card_id: &str, emitted_ms: u64, concept: u8) -> SyntaxNote {
        let mut note = note(id, card_id, emitted_ms);
        note.recall = Some(concept);
        note
    }

    #[test]
    fn a_refused_frame_asks_for_a_repaint_and_the_fresh_frame_reveals_its_answer() {
        let mut model = SyntaxNoteModel::new();
        let live = BTreeSet::from([key()]);
        let glossary = served_recall_model(20);
        assert!(model.on_note(
            note_with_recall("n1", "c1", 1_000, 20),
            &live,
            true,
            &glossary,
            1_005
        ));

        // A frame painted under the explanation, while the dictionary now draws recall: the
        // stale mode cannot be confirmed.
        let slot = model.frames();
        assert!(slot.record(
            slot.revision(),
            "n1",
            &key(),
            &[20],
            NoteMode::Explain,
            1_040
        ));
        let (ack, repaint) = settle_visible_note(
            &mut model,
            &live,
            true,
            &glossary,
            crate::i18n::UiLang::En,
            1_050,
        );
        assert!(ack.is_none(), "the stale frame is refused");
        assert!(repaint, "the refusal must request a fresh paint");
        assert!(model.is_showing());
        assert!(model.awaiting_ack());

        // The fresh paint records the mode the dictionary actually draws, and its ack lets the
        // reveal use the answer the question asked about.
        let slot = model.frames();
        assert!(slot.record(
            slot.revision(),
            "n1",
            &key(),
            &[20],
            NoteMode::Recall,
            1_060
        ));
        let (ack, repaint) = settle_visible_note(
            &mut model,
            &live,
            true,
            &glossary,
            crate::i18n::UiLang::En,
            1_070,
        );
        let ack = ack.expect("the fresh recall frame is acked");
        match ack {
            ClientMsg::SyntaxNoteAck {
                event,
                mode,
                concepts,
                ..
            } => {
                assert_eq!(event, NoteEvent::Rendered);
                assert_eq!(mode, NoteMode::Recall);
                assert_eq!(concepts, Some(vec![20]));
            }
            other => panic!("not a syntax-note ack: {other:?}"),
        }
        assert!(!repaint, "an acknowledged note needs no further paint");
        assert!(model.reveal("n1", 1_080).is_some());
    }

    #[test]
    fn a_finish_ends_the_turn_and_a_new_turn_in_the_same_batch_keeps_only_its_note() {
        let mut model = SyntaxNoteModel::new();
        let live = BTreeSet::from([key()]);
        let glossary = served_model(20);
        assert!(model.on_note(note("n1", "c1", 1_000), &live, true, &glossary, 1_000));
        let slot = model.frames();
        let scheduled = slot.revision();

        // Status::Done arrives first: the candidate and its pending frame end here.
        assert!(end_shown_turn(&mut model, &status_msg(Status::Done), 1_010));
        assert!(
            !slot.record(scheduled, "n1", &key(), &[20], NoteMode::Explain, 1_015),
            "a frame painted before the finish is revoked"
        );

        // The same key starts a new turn later in the batch.
        assert_eq!(ended_turn(&status_msg(Status::Working)), None);
        assert!(!end_shown_turn(
            &mut model,
            &status_msg(Status::Working),
            1_020
        ));
        assert!(
            !model.on_note(note("n1", "c1", 1_000), &live, true, &glossary, 1_025),
            "the previous turn's note stays gone"
        );
        assert!(model.on_note(note("n2", "c2", 1_030), &live, true, &glossary, 1_035));
        assert_eq!(
            model.visible_for(&key()).map(|note| note.note_id.as_str()),
            Some("n2")
        );
    }

    #[test]
    fn ended_turn_covers_finish_stop_and_remove_only() {
        for status in [Status::Done, Status::Failed, Status::Idle, Status::Ended] {
            assert_eq!(ended_turn(&status_msg(status)), Some(&key()), "{status:?}");
        }
        for status in [Status::Working, Status::NeedsYou] {
            assert_eq!(ended_turn(&status_msg(status)), None, "{status:?}");
        }
        let removed = ServerMsg::Status {
            op: StatusOp::Remove,
            agent: match status_msg(Status::Working) {
                ServerMsg::Status { agent, .. } => agent,
                other => panic!("fixture is a status: {other:?}"),
            },
        };
        assert_eq!(ended_turn(&removed), Some(&key()));
    }

    #[test]
    fn snapshot_keeps_only_agents_that_are_still_running() {
        let running = match status_msg(Status::Working) {
            ServerMsg::Status { agent, .. } => agent,
            other => panic!("fixture is a status: {other:?}"),
        };
        let idle = match status_msg(Status::Idle) {
            ServerMsg::Status { agent, .. } => agent,
            other => panic!("fixture is a status: {other:?}"),
        };
        assert!(snapshot_keeps(std::slice::from_ref(&running), &running.key));
        assert!(!snapshot_keeps(std::slice::from_ref(&idle), &idle.key));
        assert!(!snapshot_keeps(&[], &running.key));
    }

    fn localized(en: &str, id: &str) -> rocky_proto::pipe::LocalizedText {
        rocky_proto::pipe::LocalizedText {
            en: en.to_string(),
            id: id.to_string(),
        }
    }

    fn served_glossary(concept: Option<u8>) -> rocky_proto::pipe::SyntaxGlossary {
        let Some(concept) = concept else {
            return rocky_proto::pipe::SyntaxGlossary::default();
        };
        rocky_proto::pipe::SyntaxGlossary {
            packs: vec![rocky_proto::pipe::PackInfo {
                id: "rust".into(),
                version: "1.0.0".into(),
                pinned: true,
            }],
            entries: vec![rocky_proto::pipe::GlossaryEntry {
                concept,
                pack: "rust@1.0.0".into(),
                title: localized("Option type", "Tipe Option"),
                summary: localized("Summary", "Ringkasan"),
                best_practice: localized("Practice", "Praktik"),
                recall: None,
                link: "https://example.com/docs".into(),
            }],
        }
    }

    fn snapshot(syntax: rocky_proto::pipe::SyntaxGlossary) -> ServerMsg {
        ServerMsg::Snapshot {
            agents: Vec::new(),
            aggregate: Status::Idle,
            health: Default::default(),
            settings: Default::default(),
            repo_pending: Vec::new(),
            translate: Default::default(),
            syntax,
            inbox: Default::default(),
            knowledge_revision: 0,
        }
    }

    fn settings(live: bool) -> Settings {
        Settings {
            syntax_notes_live: live,
            ..Default::default()
        }
    }

    fn settings_msg(live: bool) -> ServerMsg {
        ServerMsg::Settings {
            settings: settings(live),
        }
    }

    fn snapshot_with_settings(live: bool) -> ServerMsg {
        ServerMsg::Snapshot {
            agents: Vec::new(),
            aggregate: Status::Idle,
            health: Default::default(),
            settings: settings(live),
            repo_pending: Vec::new(),
            translate: Default::default(),
            syntax: Default::default(),
            inbox: Default::default(),
            knowledge_revision: 0,
        }
    }

    fn confirm(model: &mut SyntaxNoteModel, id: &str, live: &BTreeSet<AgentKey>, at_ms: u64) {
        let slot = model.frames();
        let glossary = served_model(20);
        assert!(slot.record(
            slot.revision(),
            id,
            &key(),
            model.known_concepts(),
            NoteMode::Explain,
            at_ms
        ));
        assert!(
            model
                .confirm_frame(live, true, &glossary, crate::i18n::UiLang::En)
                .is_some()
        );
    }

    #[test]
    fn a_disabled_settings_update_prunes_the_note_and_keeps_the_turns_cap() {
        let mut model = SyntaxNoteModel::new();
        let live = BTreeSet::from([key()]);
        let glossary = served_model(20);

        for (id, at) in [("n1", 1_000), ("n2", 62_000)] {
            assert!(admit_live_note(
                &mut model,
                &note(id, "c1", at),
                &live,
                true,
                &glossary,
                true,
                at + 5
            ));
            confirm(&mut model, id, &live, at + 10);
        }

        // The setting turns off while a newer candidate is on screen.
        assert!(admit_live_note(
            &mut model,
            &note("n3", "c2", 123_000),
            &live,
            true,
            &glossary,
            true,
            123_005
        ));
        assert!(!live_notes_enabled(Some(&settings(false))));
        assert!(apply_live_setting(
            &mut model,
            &settings_msg(false),
            false,
            123_010
        ));
        assert!(
            !model.is_showing(),
            "a disabled update prunes the candidate"
        );
        assert!(
            model
                .confirm_frame(&live, true, &glossary, crate::i18n::UiLang::En)
                .is_none()
        );

        // Nothing is admitted while the setting is off, whatever the daemon sent.
        assert!(!admit_live_note(
            &mut model,
            &note("n4", "c2", 124_000),
            &live,
            true,
            &glossary,
            false,
            124_005
        ));
        assert!(!model.is_showing());

        // Back on: the first turn's confirmed charges still cap it, and a new turn shows.
        assert!(live_notes_enabled(Some(&settings(true))));
        assert!(!apply_live_setting(
            &mut model,
            &settings_msg(true),
            true,
            124_010
        ));
        assert!(
            !admit_live_note(
                &mut model,
                &note("n5", "c1", 194_000),
                &live,
                true,
                &glossary,
                true,
                194_005
            ),
            "the confirmed cap survived the off/on cycle"
        );
        assert!(admit_live_note(
            &mut model,
            &note("n6", "c2", 194_010),
            &live,
            true,
            &glossary,
            true,
            194_015
        ));
    }

    #[test]
    fn a_disabled_settings_update_keeps_a_close_mute() {
        let mut model = SyntaxNoteModel::new();
        let live = BTreeSet::from([key()]);
        let glossary = served_model(20);
        assert!(admit_live_note(
            &mut model,
            &note("n1", "c1", 1_000),
            &live,
            true,
            &glossary,
            true,
            1_005
        ));
        confirm(&mut model, "n1", &live, 1_010);
        assert!(
            model
                .close(&glossary, crate::i18n::UiLang::En, 1_100)
                .is_some()
        );

        // A snapshot turns the channel off while another turn's note is on screen.
        assert!(admit_live_note(
            &mut model,
            &note("n2", "c2", 62_000),
            &live,
            true,
            &glossary,
            true,
            62_005
        ));
        confirm(&mut model, "n2", &live, 62_010);
        assert!(apply_live_setting(
            &mut model,
            &snapshot_with_settings(false),
            false,
            123_000
        ));
        assert!(
            !model.is_showing(),
            "a disabled snapshot prunes the candidate"
        );
        assert!(!apply_live_setting(
            &mut model,
            &snapshot_with_settings(true),
            true,
            124_000
        ));

        assert!(
            !admit_live_note(
                &mut model,
                &note("n3", "c1", 184_000),
                &live,
                true,
                &glossary,
                true,
                184_005
            ),
            "the Close mute survived the off/on cycle"
        );
        assert!(admit_live_note(
            &mut model,
            &note("n4", "c2", 184_010),
            &live,
            true,
            &glossary,
            true,
            184_015
        ));
    }

    #[test]
    fn snapshot_and_incremental_messages_replace_the_dictionary() {
        let mut model = SyntaxGlossaryModel::new();
        assert!(apply_glossary_msg(
            &mut model,
            None,
            &snapshot(served_glossary(Some(20)))
        ));
        assert!(model.entry(20).is_some());
        assert_eq!(model.packs().len(), 1);

        assert!(apply_glossary_msg(
            &mut model,
            None,
            &ServerMsg::SyntaxGlossary {
                glossary: served_glossary(None),
            }
        ));
        assert!(model.entry(20).is_none());
        assert!(model.packs().is_empty());
    }

    #[test]
    fn a_removed_pack_closes_its_open_note() {
        let mut model = SyntaxGlossaryModel::new();
        let (mut diff, _) = DiffModel::open("card".into(), 7, 1);
        diff.on_diff(
            1,
            vec![rocky_proto::pipe::DiffLine {
                kind: rocky_proto::pipe::DiffLineKind::Added,
                text: "value: Option<T>;".into(),
                syntax_notes: vec![rocky_proto::pipe::DiffSyntaxNote {
                    concept: 20,
                    span: [7, 13],
                    symbol: None,
                }],
            }],
            0,
            1,
            false,
        );
        assert!(apply_glossary_msg(
            &mut model,
            Some(&mut diff),
            &snapshot(served_glossary(Some(20)))
        ));
        diff.toggle_syntax_note(0, 0);
        assert_eq!(diff.open_syntax_note(), Some((0, 0)));

        assert!(apply_glossary_msg(
            &mut model,
            Some(&mut diff),
            &ServerMsg::SyntaxGlossary {
                glossary: served_glossary(None),
            }
        ));
        assert_eq!(diff.open_syntax_note(), None);
        assert!(diff.visible_syntax_notes(0, &model).is_empty());
    }
}
