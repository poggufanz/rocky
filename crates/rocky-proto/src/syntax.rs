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
    /// Concept whose recall question the note asks; `None` means explain mode.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recall: Option<u8>,
    /// What the paths on `line` point at in the repo, in source order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub relations: Vec<SyntaxRelation>,
}

/// One path written on a live syntax note line and what it resolved to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct SyntaxRelation {
    /// Simple identifier paths use canonical `::` joining; complex syntax keeps the trimmed
    /// written source. Before AST discovery, a `Partial` may quote the trimmed target range.
    pub path: String,
    /// Byte span of the written occurrence in the note's shown line. A grouped `use` leaf
    /// carries its own leaf span while `path` is the reconstructed imported name.
    pub span: [u32; 2],
    pub outcome: RelationOutcome,
}

/// The result of resolving one written path.
///
/// `RelatedItem` stays inline to keep the planned wire shape; a note builds at most a few
/// of these, so the largest variant's size is not worth an extra indirection.
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum RelationOutcome {
    /// `target` is the type, trait, or free item the path names.
    /// `item_name` is the associated item or variant segment, when the path has one;
    /// `item` is its definition when found in the files checked.
    Resolved {
        target: RelatedItem,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        item_name: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        item: Option<RelatedItem>,
        possible: bool,
    },
    /// Two or more definitions matched; at most `MAX_CANDIDATES`, in file order.
    Candidates {
        items: Vec<RelatedItem>,
    },
    /// The path leaves the repo: `std`/`core`/`alloc`, the std prelude, or a non-path dependency.
    External {
        crate_name: String,
    },
    NotFound {
        files_checked: u32,
    },
    Partial {
        files_checked: u32,
    },
}

/// One definition in the repo that a written path names.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct RelatedItem {
    pub name: String,
    pub kind: ItemKind,
    /// `impl` header text up to `{`, whitespace collapsed, at most 80 chars.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner: Option<String>,
    pub file_rel: String,
    /// 1-based line of the item's name.
    pub line: u32,
    /// First sentence of the `///` lines directly above the item (attributes skipped),
    /// verbatim, at most `DOC_CHARS` chars.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub doc: Option<String>,
    /// True when read from the working tree rather than the captured edit.
    pub working_tree: bool,
    /// Lowercase hex SHA-256 of the source bytes the item was read from.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content_sha256: Option<String>,
}

/// The kind of definition a written path or associated segment names.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ItemKind {
    Struct,
    Enum,
    Union,
    Trait,
    TypeAlias,
    Function,
    Const,
    Static,
    Module,
    Macro,
    Variant,
}

/// Returns the lowercase hex SHA-256 digest of `bytes`.
pub fn sha256_hex(bytes: &[u8]) -> String {
    use std::fmt::Write;

    use sha2::{Digest, Sha256};

    let digest = Sha256::digest(bytes);
    let mut hex = String::with_capacity(64);
    for byte in digest {
        let _ = write!(hex, "{byte:02x}");
    }
    hex
}

/// What the desk did with one syntax note.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NoteEvent {
    Rendered,
    AnswerRevealed,
    Closed,
}

/// The mode a desk drew one syntax note in: the explanation, or a recall question.
#[derive(Default, Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NoteMode {
    /// The note shows the explanation directly.
    #[default]
    Explain,
    /// The note asks the recall question first.
    Recall,
}

#[cfg(test)]
mod tests {
    use crate::pipe::{AgentKey, ClientMsg, DiffSyntaxNote, ServerMsg, decode, encode};
    use crate::syntax::{
        ItemKind, NoteEvent, NoteMode, RelatedItem, RelationOutcome, SyntaxNote, SyntaxRelation,
    };

    fn item(name: &str, kind: ItemKind, line: u32) -> RelatedItem {
        RelatedItem {
            name: name.into(),
            kind,
            owner: None,
            file_rel: "src/theme.rs".into(),
            line,
            doc: None,
            working_tree: false,
            content_sha256: Some("a".repeat(64)),
        }
    }

    #[test]
    fn relation_round_trips() {
        let relation = SyntaxRelation {
            path: "ThemePalette::dark".into(),
            span: [10, 27],
            outcome: RelationOutcome::Resolved {
                target: item("ThemePalette", ItemKind::Struct, 1),
                item_name: Some("dark".into()),
                item: Some(RelatedItem {
                    owner: Some("impl ThemePalette".into()),
                    doc: Some("Builds the dark palette.".into()),
                    ..item("dark", ItemKind::Function, 4)
                }),
                possible: false,
            },
        };
        let json = serde_json::to_string(&relation).unwrap();
        assert!(json.contains(r#""outcome":"resolved""#), "{json}");
        assert!(json.contains(r#""kind":"struct""#), "{json}");
        assert!(json.contains(r#""item_name":"dark""#), "{json}");
        assert!(json.contains(r#""working_tree":false"#), "{json}");
        assert!(json.contains(r#""content_sha256":"aaaa"#), "{json}");
        let back: SyntaxRelation = serde_json::from_str(&json).unwrap();
        assert_eq!(back, relation);
    }

    #[test]
    fn related_item_without_optional_fields_decodes() {
        let json = r#"{"name":"ThemePalette","kind":"struct","file_rel":"src/theme.rs","line":1,"working_tree":false}"#;
        let item: RelatedItem = serde_json::from_str(json).unwrap();
        assert_eq!(item.owner, None);
        assert_eq!(item.doc, None);
        assert_eq!(item.content_sha256, None);
    }

    #[test]
    fn note_without_relations_omits_field() {
        let json = serde_json::to_string(&note()).unwrap();
        assert!(!json.contains(r#""relations""#), "{json}");
        assert!(!json.contains(r#""recall""#), "{json}");
        let legacy = r#"{"note_id":"n1","key":{"session_id":"s1","agent_id":""},"card_id":"c1","file_rel":"src/main.rs","edit_ms":1,"emitted_ms":2,"line_no":3,"line":"x","notes":[]}"#;
        let back: SyntaxNote = serde_json::from_str(legacy).unwrap();
        assert!(back.relations.is_empty());
        assert_eq!(back.recall, None);
    }

    #[test]
    fn recall_note_round_trips() {
        let note = SyntaxNote {
            recall: Some(20),
            ..note()
        };
        let json = serde_json::to_string(&note).unwrap();
        assert!(json.contains(r#""recall":20"#), "{json}");
        let back: SyntaxNote = serde_json::from_str(&json).unwrap();
        assert_eq!(back, note);
    }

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
            recall: None,
            relations: Vec::new(),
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
            mode: NoteMode::Explain,
        };
        let line = encode(&msg);
        assert!(line.contains(r#""type":"syntax_note_ack""#), "{line}");
        assert!(line.contains(r#""event":"rendered""#), "{line}");
        assert!(line.contains(r#""concepts":[0]"#), "{line}");
        assert!(line.contains(r#""mode":"explain""#), "{line}");
        let back: ClientMsg = decode(&line).unwrap();
        assert_eq!(back, msg);
    }

    #[test]
    fn answer_revealed_round_trips() {
        let msg = ClientMsg::SyntaxNoteAck {
            note_id: "n1".into(),
            event: NoteEvent::AnswerRevealed,
            at_ms: 1_700_000_000_300,
            live: true,
            concepts: Some(vec![20]),
            mode: NoteMode::Recall,
        };
        let line = encode(&msg);
        assert!(line.contains(r#""event":"answer_revealed""#), "{line}");
        assert!(line.contains(r#""mode":"recall""#), "{line}");
        let back: ClientMsg = decode(&line).unwrap();
        assert_eq!(back, msg);
    }

    #[test]
    fn ack_mode_defaults_to_explain() {
        let line = format!(
            r#"{{"v":{},"type":"syntax_note_ack","note_id":"n1","event":"rendered","at_ms":1,"live":true}}"#,
            crate::pipe::PROTOCOL_VERSION
        );
        let back: ClientMsg = decode(&line).unwrap();
        assert_eq!(
            back,
            ClientMsg::SyntaxNoteAck {
                note_id: "n1".into(),
                event: NoteEvent::Rendered,
                at_ms: 1,
                live: true,
                concepts: None,
                mode: NoteMode::Explain,
            }
        );
    }

    #[test]
    fn ack_without_concepts_decodes_as_the_legacy_whole_note() {
        let line = format!(
            r#"{{"v":{},"type":"syntax_note_ack","note_id":"n1","event":"rendered","at_ms":1,"live":true}}"#,
            crate::pipe::PROTOCOL_VERSION
        );
        let back: ClientMsg = decode(&line).unwrap();
        assert_eq!(
            back,
            ClientMsg::SyntaxNoteAck {
                note_id: "n1".into(),
                event: NoteEvent::Rendered,
                at_ms: 1,
                live: true,
                concepts: None,
                mode: NoteMode::Explain,
            }
        );
    }
}
