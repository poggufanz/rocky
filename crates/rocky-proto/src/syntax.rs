//! Live syntax notes: a daemon-emitted annotation on one place in a card's file.

use serde::{Deserialize, Serialize};

use crate::pipe::{AgentKey, DiffSyntaxNote};

/// One syntax note the daemon sends for a place in a card's file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyntaxNote {
    pub note_id: String,
    /// Agent whose edit produced the note.
    pub key: AgentKey,
    pub card_id: String,
    /// Repo-relative path of the file the note points at.
    pub file_rel: String,
    /// Edit time the note describes, in Unix milliseconds.
    pub edit_ms: u64,
    /// When the daemon emitted the note, in Unix milliseconds.
    pub emitted_ms: u64,
    /// 1-based line number in the after-file.
    pub line_no: u32,
    /// The added line, trimmed and at most 200 characters.
    pub line: String,
    /// Concept notes on `line`, spans relative to the trimmed line.
    pub notes: Vec<DiffSyntaxNote>,
}

/// What the desk did with one syntax note.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NoteEvent {
    Rendered,
    Closed,
}

#[cfg(test)]
mod tests {
    use crate::pipe::{AgentKey, ClientMsg, DiffSyntaxNote, ServerMsg, decode, encode};
    use crate::syntax::{NoteEvent, SyntaxNote};

    fn key() -> AgentKey {
        AgentKey {
            session_id: "s1".into(),
            agent_id: String::new(),
        }
    }

    fn note() -> SyntaxNote {
        SyntaxNote {
            note_id: "n1".into(),
            key: key(),
            card_id: "c1".into(),
            file_rel: "src/main.rs".into(),
            edit_ms: 1_700_000_000_000,
            emitted_ms: 1_700_000_000_120,
            line_no: 3,
            line: "matcher?: unknown;".into(),
            notes: vec![DiffSyntaxNote {
                concept: 0,
                span: [7, 8],
                symbol: None,
            }],
        }
    }

    #[test]
    fn syntax_note_round_trips_with_concepts() {
        let note = note();
        let json = serde_json::to_string(&note).unwrap();
        assert!(json.contains(r#""line_no":3"#), "{json}");
        assert!(json.contains(r#""line":"matcher?: unknown;""#), "{json}");
        assert!(
            json.contains(r#""notes":[{"concept":0,"span":[7,8]}]"#),
            "{json}"
        );
        assert!(!json.contains(r#""text""#), "{json}");
        let back: SyntaxNote = serde_json::from_str(&json).unwrap();
        assert_eq!(back, note);
    }

    #[test]
    fn settings_default_live_notes_on() {
        let settings: crate::settings::Settings =
            serde_json::from_str(r#"{"history":false}"#).unwrap();
        assert!(settings.syntax_notes_live);
    }

    #[test]
    fn server_syntax_note_round_trips() {
        let msg = ServerMsg::SyntaxNote { note: note() };
        let line = encode(&msg);
        assert!(line.contains(r#""type":"syntax_note""#), "{line}");
        let back: ServerMsg = decode(&line).unwrap();
        assert_eq!(back, msg);
    }

    #[test]
    fn client_ack_round_trips() {
        let msg = ClientMsg::SyntaxNoteAck {
            note_id: "n1".into(),
            event: NoteEvent::Rendered,
            at_ms: 1_700_000_000_200,
            live: true,
            concepts: Some(vec![0]),
        };
        let line = encode(&msg);
        assert!(line.contains(r#""type":"syntax_note_ack""#), "{line}");
        assert!(line.contains(r#""event":"rendered""#), "{line}");
        assert!(line.contains(r#""concepts":[0]"#), "{line}");
        let back: ClientMsg = decode(&line).unwrap();
        assert_eq!(back, msg);
    }

    #[test]
    fn ack_without_concepts_decodes_as_the_legacy_whole_note() {
        let line = r#"{"v":7,"type":"syntax_note_ack","note_id":"n1","event":"rendered","at_ms":1,"live":true}"#;
        let back: ClientMsg = decode(line).unwrap();
        assert_eq!(
            back,
            ClientMsg::SyntaxNoteAck {
                note_id: "n1".into(),
                event: NoteEvent::Rendered,
                at_ms: 1,
                live: true,
                concepts: None,
            }
        );
    }
}
