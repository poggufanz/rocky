//! Paged unified diff of one change card block.

use rocky_proto::pipe::{ClientMsg, DiffLine, DiffLineKind, DiffSyntaxNote};

use super::handle_ack;
use crate::syntax_glossary_model::SyntaxGlossaryModel;

/// Load state of an opened paged block diff.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DiffState {
    Loading,
    Page {
        lines: Vec<DiffLine>,
        page: u32,
        pages: u32,
    },
    Missing,
    NotFound,
}

/// Pure request/reply state machine for one block's paged unified diff.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffModel {
    card_id: String,
    seq: u32,
    page: u32,
    known_pages: Option<u32>,
    pending_id: Option<u64>,
    reopened: bool,
    syntax_notes_enabled: bool,
    open_syntax_note: Option<(usize, usize)>,
    state: DiffState,
}

impl DiffModel {
    /// Opens the diff at page `0` and returns the model with the outgoing `BlockDiff` request.
    pub fn open(card_id: String, seq: u32, id: u64) -> (DiffModel, ClientMsg) {
        let msg = ClientMsg::BlockDiff {
            id,
            card_id: card_id.clone(),
            seq,
            page: 0,
        };
        let model = Self {
            card_id,
            seq,
            page: 0,
            known_pages: None,
            pending_id: Some(id),
            reopened: false,
            syntax_notes_enabled: true,
            open_syntax_note: None,
            state: DiffState::Loading,
        };
        (model, msg)
    }

    /// Resets to `Loading`, re-requests `seq` and `page` after reconnect, and marks `NotFound` to close views.
    pub fn reopen(&mut self, id: u64) -> ClientMsg {
        self.pending_id = Some(id);
        self.reopened = true;
        self.state = DiffState::Loading;
        self.open_syntax_note = None;
        ClientMsg::BlockDiff {
            id,
            card_id: self.card_id.clone(),
            seq: self.seq,
            page: self.page,
        }
    }

    /// Pending request id awaiting a `BlockDiff` or `Ack` reply.
    pub fn pending_id(&self) -> Option<u64> {
        self.pending_id
    }

    /// True if a reconnect re-open ended with `DiffState::NotFound`.
    pub fn reopened_not_found(&self) -> bool {
        self.reopened && self.state == DiffState::NotFound
    }

    /// Requests another `page` when total pages are known and `page < pages`.
    pub fn go(&mut self, page: u32, id: u64) -> Option<ClientMsg> {
        let pages = self.known_pages?;
        if page >= pages {
            return None;
        }
        self.page = page;
        self.pending_id = Some(id);
        self.reopened = false;
        self.state = DiffState::Loading;
        self.open_syntax_note = None;
        Some(ClientMsg::BlockDiff {
            id,
            card_id: self.card_id.clone(),
            seq: self.seq,
            page,
        })
    }

    /// Applies a `ServerMsg::BlockDiff` reply if `id` matches the active pending request.
    pub fn on_diff(
        &mut self,
        id: u64,
        mut lines: Vec<DiffLine>,
        page: u32,
        pages: u32,
        missing: bool,
    ) {
        if self.pending_id != Some(id) {
            return;
        }
        self.pending_id = None;
        self.reopened = false;
        if missing {
            self.known_pages = None;
            self.state = DiffState::Missing;
            return;
        }
        self.page = page;
        self.known_pages = Some(pages);
        for line in &mut lines {
            if line.kind != DiffLineKind::Added {
                line.syntax_notes.clear();
                continue;
            }
            line.syntax_notes.retain(|note| {
                let [start, end] = note.span;
                start < end && line.text.get(start as usize..end as usize).is_some()
            });
            line.syntax_notes.truncate(3);
        }
        self.state = DiffState::Page { lines, page, pages };
    }

    /// Applies an `Ack` reply for the pending diff request; failures transition to `NotFound`.
    pub fn on_ack(&mut self, id: u64, ok: bool) {
        if handle_ack(&mut self.pending_id, id, ok) {
            self.known_pages = None;
            self.state = DiffState::NotFound;
        }
    }

    pub fn syntax_notes(&self, row: usize) -> &[DiffSyntaxNote] {
        if let DiffState::Page { lines, .. } = &self.state
            && self.syntax_notes_enabled
            && let Some(line) = lines.get(row)
        {
            return &line.syntax_notes;
        }
        &[]
    }

    /// Notes on `row` whose concepts have served text, keeping their raw note indices.
    pub fn visible_syntax_notes(
        &self,
        row: usize,
        glossary: &SyntaxGlossaryModel,
    ) -> Vec<(usize, &DiffSyntaxNote)> {
        self.syntax_notes(row)
            .iter()
            .enumerate()
            .filter(|(_, note)| glossary.entry(note.concept).is_some())
            .collect()
    }

    /// Clears an open note whose concept no longer has served text.
    pub fn prune_syntax_notes_selection(&mut self, glossary: &SyntaxGlossaryModel) {
        let Some((row, note)) = self.open_syntax_note else {
            return;
        };
        let known = self
            .syntax_notes(row)
            .get(note)
            .is_some_and(|note| glossary.entry(note.concept).is_some());
        if !known {
            self.open_syntax_note = None;
        }
    }

    pub fn open_syntax_note(&self) -> Option<(usize, usize)> {
        self.open_syntax_note
    }

    pub fn toggle_syntax_note(&mut self, row: usize, note: usize) {
        if self.syntax_notes(row).get(note).is_some() {
            self.open_syntax_note =
                (self.open_syntax_note != Some((row, note))).then_some((row, note));
        }
    }

    /// Updates visibility immediately and reports whether the preference changed.
    pub fn set_syntax_notes_enabled(&mut self, enabled: bool) -> bool {
        let changed = self.syntax_notes_enabled != enabled;
        self.syntax_notes_enabled = enabled;
        if !enabled {
            self.open_syntax_note = None;
        }
        changed
    }

    /// Use the first page on reconnect if the saved preference changed pagination.
    pub fn on_reconnect_settings(&mut self, syntax_notes: bool) -> bool {
        if self.set_syntax_notes_enabled(syntax_notes) {
            self.page = 0;
            self.known_pages = None;
            self.pending_id = None;
            self.state = DiffState::Loading;
            true
        } else {
            false
        }
    }

    /// Current diff load state.
    pub fn state(&self) -> &DiffState {
        &self.state
    }

    /// Identifier of the card targeted by this diff model.
    pub fn card_id(&self) -> &str {
        &self.card_id
    }

    /// Block sequence number targeted by this diff model.
    pub fn seq(&self) -> u32 {
        self.seq
    }

    /// Zero-based page index currently requested or displayed by this diff model.
    pub fn page(&self) -> u32 {
        self.page
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rocky_proto::pipe::{GlossaryEntry, LocalizedText, SyntaxGlossary};

    use crate::syntax_glossary_model::SyntaxGlossaryModel;

    fn served_glossary(concepts: &[u8]) -> SyntaxGlossaryModel {
        let mut model = SyntaxGlossaryModel::new();
        model.replace(SyntaxGlossary {
            packs: Vec::new(),
            entries: concepts
                .iter()
                .map(|&concept| GlossaryEntry {
                    concept,
                    pack: "rust@1.0.0".to_string(),
                    title: LocalizedText {
                        en: "Title".to_string(),
                        id: "Judul".to_string(),
                    },
                    summary: LocalizedText {
                        en: "Summary".to_string(),
                        id: "Ringkasan".to_string(),
                    },
                    best_practice: LocalizedText {
                        en: "Practice".to_string(),
                        id: "Praktik".to_string(),
                    },
                    recall: None,
                    link: "https://example.com/docs".to_string(),
                })
                .collect(),
        });
        model
    }

    #[test]
    fn syntax_notes_follow_setting_and_expansion_resets_on_navigation() {
        let (mut model, _) = DiffModel::open("card".into(), 1, 1);
        let note = DiffSyntaxNote {
            concept: 0,
            span: [7, 8],
            symbol: Some([0, 7]),
        };
        let lines = vec![
            DiffLine {
                kind: DiffLineKind::Added,
                text: "matcher?: unknown;".into(),
                syntax_notes: vec![note.clone()],
            },
            DiffLine {
                kind: DiffLineKind::Removed,
                text: "matcher?: string;".into(),
                syntax_notes: vec![note.clone()],
            },
            DiffLine {
                kind: DiffLineKind::Context,
                text: "matcher?: string;".into(),
                syntax_notes: vec![note.clone()],
            },
            DiffLine {
                kind: DiffLineKind::Added,
                text: "é?".into(),
                syntax_notes: vec![
                    DiffSyntaxNote {
                        span: [1, 2],
                        ..note.clone()
                    },
                    DiffSyntaxNote {
                        concept: 99,
                        span: [2, 3],
                        ..note.clone()
                    },
                ],
            },
        ];
        model.on_diff(1, lines.clone(), 0, 2, false);
        assert_eq!(model.syntax_notes(0), &[note]);
        assert!(model.syntax_notes(1).is_empty());
        assert!(model.syntax_notes(2).is_empty());
        assert_eq!(model.syntax_notes(3).len(), 1);
        model.toggle_syntax_note(0, 0);
        assert_eq!(model.open_syntax_note(), Some((0, 0)));
        model.toggle_syntax_note(0, 0);
        assert_eq!(model.open_syntax_note(), None);
        model.toggle_syntax_note(0, 0);
        model.set_syntax_notes_enabled(false);
        assert!(model.syntax_notes(0).is_empty());
        assert_eq!(model.open_syntax_note(), None);
        model.set_syntax_notes_enabled(true);
        model.toggle_syntax_note(0, 0);
        assert!(model.go(1, 2).is_some());
        assert_eq!(model.open_syntax_note(), None);
        model.on_diff(2, lines, 1, 2, false);
        model.toggle_syntax_note(0, 0);
        model.reopen(3);
        assert_eq!(model.open_syntax_note(), None);
    }

    #[test]
    fn unknown_concepts_produce_no_visible_notes() {
        let glossary = served_glossary(&[0]);
        let (mut model, _) = DiffModel::open("card".into(), 1, 1);
        model.on_diff(
            1,
            vec![DiffLine {
                kind: DiffLineKind::Added,
                text: "matcher?: unknown;".into(),
                syntax_notes: vec![
                    DiffSyntaxNote {
                        concept: 99,
                        span: [7, 8],
                        symbol: Some([0, 7]),
                    },
                    DiffSyntaxNote {
                        concept: 0,
                        span: [10, 17],
                        symbol: None,
                    },
                ],
            }],
            0,
            1,
            false,
        );

        let visible: Vec<_> = model
            .visible_syntax_notes(0, &glossary)
            .into_iter()
            .map(|(index, note)| (index, note.concept))
            .collect();
        assert_eq!(visible, vec![(1, 0)], "the raw note index is preserved");
    }

    #[test]
    fn glossary_change_clears_a_selection_whose_concept_is_gone() {
        let glossary = served_glossary(&[0]);
        let (mut model, _) = DiffModel::open("card".into(), 1, 1);
        model.on_diff(
            1,
            vec![DiffLine {
                kind: DiffLineKind::Added,
                text: "matcher?: unknown;".into(),
                syntax_notes: vec![DiffSyntaxNote {
                    concept: 0,
                    span: [7, 8],
                    symbol: Some([0, 7]),
                }],
            }],
            0,
            1,
            false,
        );
        model.toggle_syntax_note(0, 0);
        assert_eq!(model.open_syntax_note(), Some((0, 0)));

        model.prune_syntax_notes_selection(&glossary);
        assert_eq!(model.open_syntax_note(), Some((0, 0)));

        model.prune_syntax_notes_selection(&served_glossary(&[]));
        assert_eq!(model.open_syntax_note(), None);
        assert!(
            model
                .visible_syntax_notes(0, &served_glossary(&[]))
                .is_empty()
        );
    }
}
