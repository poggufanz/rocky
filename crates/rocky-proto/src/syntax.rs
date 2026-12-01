//! Live syntax notes: a daemon-emitted annotation on one place in a card's file.

use serde::{Deserialize, Serialize};

use crate::pipe::AgentKey;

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
    pub text: String,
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
    use crate::pipe::{AgentKey, ClientMsg, ServerMsg, decode, encode};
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
            text: "missing semicolon".into(),
        }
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
        };
        let line = encode(&msg);
        assert!(line.contains(r#""type":"syntax_note_ack""#), "{line}");
        assert!(line.contains(r#""event":"rendered""#), "{line}");
        let back: ClientMsg = decode(&line).unwrap();
        assert_eq!(back, msg);
    }
}
