//! Wire and storage types for change card v1 records.

use serde::{Deserialize, Serialize};

/// Current wire and JSONL schema version for change cards.
pub const CARD_VERSION: u32 = 1;

/// Maximum number of change blocks included in a single card record.
pub const MAX_BLOCKS: usize = 30;

/// Maximum number of timeline flow steps included in a single card record.
pub const MAX_FLOW_STEPS: usize = 100;

/// Maximum number of distinct read paths included in a single card record.
pub const MAX_READS: usize = 40;

/// Relative significance of a change block or card.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Importance {
    None,
    Low,
    Medium,
    High,
}

/// Kind of symbol associated with a change block.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SymbolKind {
    Function,
    Method,
    Class,
    Struct,
    Enum,
    Trait,
    Interface,
    Type,
    Const,
    Test,
    Key,
}

/// Identified symbol within a changed file.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct BlockSymbol {
    pub kind: SymbolKind,
    pub name: String,
    pub container: Option<String>,
    pub exported: bool,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub nth: u32,
}

fn is_zero(value: &u32) -> bool {
    *value == 0
}

/// Closed catalog of structured change fact labels serialized onto blocks.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(tag = "id", content = "args", rename_all = "snake_case")]
pub enum Label {
    ParamsChanged {
        added: u32,
        removed: u32,
        changed: u32,
    },
    ReturnTypeChanged {},
    SymbolRemoved {},
    SymbolAdded {},
    SymbolRenamed {
        from: String,
    },
    GuardAdded {},
    ConditionChanged {},
    BranchAdded {},
    BranchRemoved {},
    ErrorHandlingAdded {},
    ErrorHandlingRemoved {},
    LoopAdded {},
    LoopRemoved {},
    ReturnChanged {},
    CallAdded {
        name: String,
    },
    CallRemoved {
        name: String,
    },
    AwaitChanged {
        added: u32,
        removed: u32,
    },
    BodyChanged {},
    ValueChanged {
        name: String,
        before: String,
        after: String,
    },
    ConfigChanged {
        key: String,
        before: Option<String>,
        after: Option<String>,
    },
    DepAdded {
        name: String,
        version: String,
    },
    DepRemoved {
        name: String,
    },
    DepVersion {
        name: String,
        before: String,
        after: String,
    },
    ImportAdded {
        module: String,
    },
    ImportRemoved {
        module: String,
    },
    TestAdded {
        name: String,
    },
    TestRemoved {
        name: String,
    },
    TestSkipped {
        name: String,
    },
    TestOnly {
        name: String,
    },
    FileNew {},
    FileDeleted {},
    FileRenamed {
        from: String,
    },
    FormatOnly {},
    Rewrite {
        pct: u32,
    },
    LockfileChanged {},
    LinesChanged {
        added: u32,
        removed: u32,
    },
    TooLarge {},
    NotCaptured {},
}

/// Lifecycle state of the turn represented by a card.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CardStatus {
    Open,
    Done,
    Failed,
}

/// Tool category that produced a change block.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BlockVia {
    Edit,
    Bash,
}

/// Bash execution metadata attached to blocks attributed to a shell command.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct BashInfo {
    pub cmd: String,
    pub candidates: u32,
}

/// Agent explanation excerpt associated with an attributed block.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Quote {
    pub text: String,
    pub shared: bool,
}

/// Single semantic or file-level change block within a card.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Block {
    pub seq: u32,
    pub path: String,
    pub symbol: Option<BlockSymbol>,
    pub labels: Vec<Label>,
    pub importance: Importance,
    pub via: BlockVia,
    pub tool_use_ids: Vec<String>,
    pub bash: Option<BashInfo>,
    pub before: Option<String>,
    pub after: Option<String>,
    pub recorded: bool,
    pub line: Option<u32>,
    pub added: Option<u32>,
    pub removed: Option<u32>,
    pub quote: Option<Quote>,
}

/// Kind of timeline step in a card's execution flow.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FlowKind {
    Cmd,
    Edit,
}

/// One chronological Bash or edit action observed during the turn.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct FlowStep {
    pub kind: FlowKind,
    pub text: String,
    pub ok: bool,
    pub dur_ms: u64,
    pub seqs: Vec<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end_ms: Option<u64>,
    /// PreToolUse cwd, omitted when it equals the card root.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_use_id: Option<String>,
    /// Bounded tool `description`; absent under `desk/tool-text-off`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub desc: Option<String>,
}

/// Detected behavioral pattern across a card's execution flow.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "pattern", rename_all = "snake_case")]
pub enum Sequence {
    FixAfterFail {
        command: String,
        exit_code: i32,
        edit_seqs: Vec<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error_names: Option<String>,
    },
}

/// Overall capture completeness of a card.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CoverageState {
    Full,
    Partial,
}

/// Specific reason a card's capture or attribution coverage is partial.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CoverageReason {
    DaemonGap,
    CaptureLate,
    CaptureOff,
    TooLarge,
    TranscriptUnreadable,
    TurnUnclosed,
}

/// Capture completeness indicator and qualifying gaps for a card.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Coverage {
    pub state: CoverageState,
    pub reasons: Vec<CoverageReason>,
}

/// Persisted and streamed change card v1 record for one agent turn.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Card {
    pub v: u32,
    pub card_id: String,
    pub rev: u32,
    pub repo_id: String,
    pub root: String,
    pub main_root: Option<String>,
    pub branch: Option<String>,
    pub session_id: String,
    pub agent_id: String,
    pub agent_type: String,
    pub parent_card_id: Option<String>,
    pub started_ms: u64,
    pub ended_ms: Option<u64>,
    pub status: CardStatus,
    pub prompt: String,
    pub prompt_truncated: bool,
    pub importance: Importance,
    pub blocks: Vec<Block>,
    #[serde(default)]
    pub more_count: u32,
    pub flow: Vec<FlowStep>,
    #[serde(default)]
    pub flow_more: u32,
    pub outside_count: u64,
    pub coverage: Coverage,
    /// Distinct files the agent read with the Read tool, in first-read order,
    /// as display paths. Omitted when empty so older records stay byte-identical.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reads: Vec<String>,
    /// Distinct read paths beyond [`MAX_READS`].
    #[serde(default, skip_serializing_if = "is_zero")]
    pub reads_more: u32,
    /// Matched pattern summary detected from the turn's flow, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sequence: Option<Sequence>,
    /// Working directory of the turn when known (including non-git workspaces).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
}

/// How a card prompt should be shown when a harness envelope, not a person, started the turn.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PromptKind {
    /// An ordinary prompt; show it as is.
    Plain,
    /// A background task notification envelope.
    TaskNotification,
    /// A cross-session message envelope.
    CrossSession,
    /// A slash command envelope: the command name (with its leading `/`) and its arguments.
    SlashCommand { name: String, args: String },
}

/// Classifies a card prompt as plain user text or a Claude Code harness envelope.
pub fn classify_prompt(prompt: &str) -> PromptKind {
    let trimmed = prompt.trim_start();
    if trimmed.starts_with("<cross-session-message") {
        return PromptKind::CrossSession;
    }
    if trimmed.starts_with("<task-notification>") {
        return PromptKind::TaskNotification;
    }
    if trimmed.starts_with("<command-name>") || trimmed.starts_with("<command-message>") {
        let Some(raw_name) = extract_tag(trimmed, "<command-name>", "</command-name>") else {
            return PromptKind::Plain;
        };
        if raw_name.is_empty() {
            return PromptKind::Plain;
        }
        let name = if raw_name.starts_with('/') {
            raw_name.to_string()
        } else {
            format!("/{raw_name}")
        };
        let args = extract_tag(trimmed, "<command-args>", "</command-args>")
            .unwrap_or_default()
            .to_string();
        return PromptKind::SlashCommand { name, args };
    }
    PromptKind::Plain
}

fn extract_tag<'a>(text: &'a str, open: &str, close: &str) -> Option<&'a str> {
    let start = text.find(open)? + open.len();
    let rest = &text[start..];
    let end = rest.find(close)?;
    Some(rest[..end].trim())
}

/// Origin of a recorded prompt after deterministic harness-envelope stripping.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PromptOrigin {
    User,
    SubAgent {
        source: String,
        thread_id: Option<String>,
    },
    SystemHarness {
        source: String,
    },
    SlashCommand {
        name: String,
    },
}

/// Structured result of stripping deterministic harness wrappers and leading
/// generic role preambles from a raw prompt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedPrompt {
    pub origin: PromptOrigin,
    pub stripped_wrappers: Vec<String>,
    pub clean_body: String,
    pub role_preamble: Option<String>,
    pub task_body: String,
}

/// Deterministically parses harness envelopes (`[T3 Code: ...]`, `[Orca: ...]`,
/// `<t3_code_instructions>`, `<user_request>`, `<system>`, `<cross-session-message>`,
/// `<task-notification>`, slash command envelopes) and separates up to 2 leading
/// generic role preamble lines (`Act as (a|an|the) ...`, `You are (a|an|the) ...`).
pub fn parse_prompt_envelope(raw: &str) -> ParsedPrompt {
    const T3_PREFIX: &str = "[T3 Code:";
    const ORCA_COLON_PREFIX: &str = "[Orca:";
    const ORCA_RULES_PREFIX: &str = "[Orca rules update]";
    const T3_INSTR_OPEN: &str = "<t3_code_instructions>";
    const T3_INSTR_CLOSE: &str = "</t3_code_instructions>";
    const USER_REQ_OPEN: &str = "<user_request>";
    const USER_REQ_CLOSE: &str = "</user_request>";
    const SYSTEM_OPEN: &str = "<system>";
    const SYSTEM_CLOSE: &str = "</system>";
    const CROSS_SESSION_PREFIX: &str = "<cross-session-message";
    const CROSS_SESSION_CLOSE: &str = "</cross-session-message>";
    const TASK_NOTIF_OPEN: &str = "<task-notification>";
    const TASK_NOTIF_CLOSE: &str = "</task-notification>";

    let mut origin = PromptOrigin::User;
    let mut stripped_wrappers = Vec::new();
    let mut rest = raw.trim_start();
    let mut slash_override: Option<String> = None;

    loop {
        let before = rest;

        if rest.starts_with(T3_PREFIX) {
            let Some(end) = rest.find(']') else {
                break;
            };
            let wrapper = &rest[..=end];
            stripped_wrappers.push(wrapper.to_string());
            if origin == PromptOrigin::User {
                let thread_id = extract_quoted_token(wrapper);
                origin = PromptOrigin::SubAgent {
                    source: "T3 Code".to_string(),
                    thread_id,
                };
            }
            rest = rest[end + 1..].trim_start();
        } else if rest.starts_with(ORCA_COLON_PREFIX) {
            let Some(header_end) = rest.find(']') else {
                break;
            };
            let after_header = &rest[header_end + 1..];
            let trimmed_after = after_header.trim_start_matches([' ', '\t', '\r', '\n']);
            if trimmed_after.starts_with("<<<") {
                let fence_offset = rest.len() - trimmed_after.len();
                let after_open = &rest[fence_offset + 3..];
                if let Some(close_rel) = find_orca_fence_close(after_open) {
                    let block_end = fence_offset + 3 + close_rel + 3;
                    stripped_wrappers.push(rest[..block_end].trim_end().to_string());
                    rest = rest[block_end..].trim_start();
                } else {
                    stripped_wrappers.push(rest.trim_end().to_string());
                    rest = "";
                }
            } else {
                stripped_wrappers.push(rest[..=header_end].to_string());
                rest = rest[header_end + 1..].trim_start();
            }
            if origin == PromptOrigin::User {
                origin = PromptOrigin::SystemHarness {
                    source: "Orca".to_string(),
                };
            }
        } else if rest.starts_with(ORCA_RULES_PREFIX) {
            stripped_wrappers.push(ORCA_RULES_PREFIX.to_string());
            if origin == PromptOrigin::User {
                origin = PromptOrigin::SystemHarness {
                    source: "Orca".to_string(),
                };
            }
            rest = rest[ORCA_RULES_PREFIX.len()..].trim_start();
        } else if rest.starts_with(T3_INSTR_OPEN) {
            if let Some(close_idx) = rest.find(T3_INSTR_CLOSE) {
                let end = close_idx + T3_INSTR_CLOSE.len();
                stripped_wrappers.push(rest[..end].to_string());
                rest = rest[end..].trim_start();
            } else {
                stripped_wrappers.push(rest.trim_end().to_string());
                rest = "";
            }
            if origin == PromptOrigin::User {
                origin = PromptOrigin::SystemHarness {
                    source: "T3 Code".to_string(),
                };
            }
        } else if let Some(after_open) = rest.strip_prefix(USER_REQ_OPEN) {
            stripped_wrappers.push(USER_REQ_OPEN.to_string());
            if let Some((inner, trailing)) = after_open.split_once(USER_REQ_CLOSE) {
                let trailing_trimmed = trailing.trim();
                if trailing_trimmed.starts_with(T3_INSTR_OPEN)
                    || trailing_trimmed.starts_with(SYSTEM_OPEN)
                {
                    stripped_wrappers.push(trailing_trimmed.to_string());
                }
                rest = inner.trim_start();
            } else {
                rest = after_open.trim_start();
            }
        } else if rest.starts_with(SYSTEM_OPEN) {
            if let Some(close_idx) = rest.find(SYSTEM_CLOSE) {
                let end = close_idx + SYSTEM_CLOSE.len();
                stripped_wrappers.push(rest[..end].to_string());
                rest = rest[end..].trim_start();
            } else {
                stripped_wrappers.push(rest.trim_end().to_string());
                rest = "";
            }
            if origin == PromptOrigin::User {
                origin = PromptOrigin::SystemHarness {
                    source: "System".to_string(),
                };
            }
        } else if rest.starts_with(CROSS_SESSION_PREFIX) {
            if let Some(open_end) = rest.find('>') {
                let after_open = &rest[open_end + 1..];
                if let Some((inner, trailing)) = after_open.split_once(CROSS_SESSION_CLOSE) {
                    if trailing.trim().is_empty() {
                        stripped_wrappers.push(rest[..=open_end].to_string());
                        rest = inner.trim_start();
                    } else {
                        let block_end = open_end + 1 + inner.len() + CROSS_SESSION_CLOSE.len();
                        stripped_wrappers.push(rest[..block_end].to_string());
                        rest = trailing.trim_start();
                    }
                } else {
                    stripped_wrappers.push(rest[..=open_end].to_string());
                    rest = after_open.trim_start();
                }
                if origin == PromptOrigin::User {
                    origin = PromptOrigin::SystemHarness {
                        source: "Cross-session".to_string(),
                    };
                }
            } else {
                break;
            }
        } else if rest.starts_with(TASK_NOTIF_OPEN) {
            if let Some(close_idx) = rest.find(TASK_NOTIF_CLOSE) {
                let end = close_idx + TASK_NOTIF_CLOSE.len();
                stripped_wrappers.push(rest[..end].to_string());
                rest = rest[end..].trim_start();
            } else {
                stripped_wrappers.push(rest.trim_end().to_string());
                rest = "";
            }
            if origin == PromptOrigin::User {
                origin = PromptOrigin::SystemHarness {
                    source: "Task notification".to_string(),
                };
            }
        } else if rest.starts_with("<command-name>") || rest.starts_with("<command-message>") {
            if let PromptKind::SlashCommand { name, args } = classify_prompt(rest) {
                stripped_wrappers.push(rest.trim().to_string());
                if origin == PromptOrigin::User {
                    origin = PromptOrigin::SlashCommand { name: name.clone() };
                }
                let formatted = if args.is_empty() {
                    name
                } else {
                    format!("{name} {args}")
                };
                slash_override = Some(formatted);
                rest = "";
                break;
            } else {
                break;
            }
        } else {
            break;
        }

        if rest.len() == before.len() {
            break;
        }
    }

    // Strip a trailing <t3_code_instructions>...</t3_code_instructions> block if present.
    let mut clean_slice = rest.trim();
    if let Some(idx) = clean_slice.find(T3_INSTR_OPEN) {
        let before_tag = clean_slice[..idx].trim_end();
        let tail = clean_slice[idx..].trim();
        if !before_tag.is_empty()
            && (tail.ends_with(T3_INSTR_CLOSE) || !tail.contains(T3_INSTR_CLOSE))
        {
            stripped_wrappers.push(tail.to_string());
            clean_slice = before_tag;
        }
    }

    let clean_body = slash_override.unwrap_or_else(|| clean_slice.to_string());
    let (role_preamble, task_body) = split_role_preamble(&clean_body);

    ParsedPrompt {
        origin,
        stripped_wrappers,
        clean_body,
        role_preamble,
        task_body,
    }
}

fn extract_quoted_token(text: &str) -> Option<String> {
    let start = text.find('"')? + 1;
    let rest = &text[start..];
    let end = rest.find('"')?;
    let token = rest[..end].trim();
    if token.is_empty() {
        None
    } else {
        Some(token.to_string())
    }
}

fn find_orca_fence_close(after_open: &str) -> Option<usize> {
    let bytes = after_open.as_bytes();
    let mut i = 0;
    while i + 3 <= bytes.len() {
        if &bytes[i..i + 3] == b">>>" {
            let at_line_start = i == 0 || bytes[i - 1] == b'\n' || bytes[i - 1] == b'\r';
            let at_line_end =
                i + 3 == bytes.len() || bytes[i + 3] == b'\n' || bytes[i + 3] == b'\r';
            if at_line_start && at_line_end {
                return Some(i);
            }
        }
        i += 1;
    }
    after_open.find(">>>")
}

fn is_role_preamble_line(line: &str) -> bool {
    let trimmed = line.trim_start();
    let Some(rest) = strip_ascii_prefix_ci(trimmed, "act as ")
        .or_else(|| strip_ascii_prefix_ci(trimmed, "you are "))
    else {
        return false;
    };
    strip_ascii_prefix_ci(rest, "a ").is_some()
        || strip_ascii_prefix_ci(rest, "an ").is_some()
        || strip_ascii_prefix_ci(rest, "the ").is_some()
}

fn strip_ascii_prefix_ci<'a>(text: &'a str, prefix: &str) -> Option<&'a str> {
    if text.len() < prefix.len() || !text.is_char_boundary(prefix.len()) {
        return None;
    }
    let head = &text[..prefix.len()];
    if head.eq_ignore_ascii_case(prefix) {
        Some(&text[prefix.len()..])
    } else {
        None
    }
}

fn split_role_preamble(clean_body: &str) -> (Option<String>, String) {
    let trimmed = clean_body.trim();
    if trimmed.is_empty() {
        return (None, String::new());
    }

    let lines: Vec<&str> = trimmed.lines().collect();
    if !is_role_preamble_line(lines[0]) {
        return (None, trimmed.to_string());
    }

    // Single-line (or first-line) inline sentence split:
    // e.g. "Act as the review sub-agent for this task. Audit 20 proposed rules."
    if let Some((first_sentence, rest_of_line)) = split_first_sentence(lines[0])
        && !rest_of_line.is_empty()
        && !is_role_preamble_line(rest_of_line)
    {
        let mut task_parts = vec![rest_of_line];
        task_parts.extend_from_slice(&lines[1..]);
        let task_body = task_parts.join("\n").trim().to_string();
        return (Some(first_sentence.trim().to_string()), task_body);
    }

    let mut preamble_lines = vec![lines[0].trim()];
    let mut idx = 1usize;
    while idx < lines.len() && lines[idx].trim().is_empty() {
        idx += 1;
    }
    if idx < lines.len() && is_role_preamble_line(lines[idx]) {
        preamble_lines.push(lines[idx].trim());
        idx += 1;
    }
    while idx < lines.len() && lines[idx].trim().is_empty() {
        idx += 1;
    }

    let task_body = lines[idx..].join("\n").trim().to_string();
    (Some(preamble_lines.join("\n")), task_body)
}

fn split_first_sentence(line: &str) -> Option<(&str, &str)> {
    let trimmed = line.trim();
    for (idx, ch) in trimmed.char_indices() {
        if matches!(ch, '.' | '!' | '?') {
            let end = idx + ch.len_utf8();
            if end > 160 {
                return None;
            }
            let after = &trimmed[end..];
            if after.starts_with(' ') {
                let rest = after.trim_start();
                if !rest.is_empty() {
                    return Some((&trimmed[..end], rest));
                }
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn label_and_symbol_nth_serde() {
        let sym_zero = BlockSymbol {
            kind: SymbolKind::Function,
            name: "applyDiscount".to_string(),
            container: None,
            exported: false,
            nth: 0,
        };
        let v_zero = serde_json::to_value(&sym_zero).unwrap();
        assert!(!v_zero.as_object().unwrap().contains_key("nth"));

        let sym_nth = BlockSymbol { nth: 2, ..sym_zero };
        let v_nth = serde_json::to_value(&sym_nth).unwrap();
        assert_eq!(v_nth["nth"], 2);
        let back: BlockSymbol = serde_json::from_value(v_nth).unwrap();
        assert_eq!(back.nth, 2);

        let label = Label::SymbolAdded {};
        let v_lbl = serde_json::to_value(&label).unwrap();
        assert_eq!(v_lbl, serde_json::json!({"id": "symbol_added", "args": {}}));

        let reasons = vec![
            CoverageReason::DaemonGap,
            CoverageReason::CaptureLate,
            CoverageReason::CaptureOff,
            CoverageReason::TooLarge,
            CoverageReason::TranscriptUnreadable,
            CoverageReason::TurnUnclosed,
        ];
        let v_reasons = serde_json::to_value(&reasons).unwrap();
        assert_eq!(
            v_reasons,
            serde_json::json!([
                "daemon_gap",
                "capture_late",
                "capture_off",
                "too_large",
                "transcript_unreadable",
                "turn_unclosed"
            ])
        );
    }

    #[test]
    fn classify_prompt_handles_envelopes_and_plain_prompts() {
        assert_eq!(
            classify_prompt("<task-notification>\n<task-id>x</task-id>\n</task-notification>"),
            PromptKind::TaskNotification
        );
        assert_eq!(
            classify_prompt("  \n\t<task-notification>\n<task-id>x</task-id>"),
            PromptKind::TaskNotification
        );

        assert_eq!(
            classify_prompt(
                "<command-name>/compact</command-name>\n<command-message>compact</command-message>\n<command-args></command-args>"
            ),
            PromptKind::SlashCommand {
                name: "/compact".to_string(),
                args: String::new(),
            }
        );
        assert_eq!(
            classify_prompt(
                "\n <command-message>review</command-message>\n<command-name>/review</command-name>\n<command-args>64 --fast</command-args>"
            ),
            PromptKind::SlashCommand {
                name: "/review".to_string(),
                args: "64 --fast".to_string(),
            }
        );
        assert_eq!(
            classify_prompt("<command-name>compact</command-name>"),
            PromptKind::SlashCommand {
                name: "/compact".to_string(),
                args: String::new(),
            }
        );

        assert_eq!(
            classify_prompt("<command-name></command-name>"),
            PromptKind::Plain
        );
        assert_eq!(
            classify_prompt("<command-name>   \n</command-name>"),
            PromptKind::Plain
        );
        assert_eq!(classify_prompt("<command-name>/x"), PromptKind::Plain);
        assert_eq!(
            classify_prompt("<command-message>review</command-message>"),
            PromptKind::Plain
        );

        assert_eq!(classify_prompt("Fix the bug in cart.ts"), PromptKind::Plain);
        assert_eq!(
            classify_prompt("Please explain what <task-notification> means"),
            PromptKind::Plain
        );
        assert_eq!(
            classify_prompt("see <command-name>/x</command-name>"),
            PromptKind::Plain
        );

        assert_eq!(
            classify_prompt(
                "  \n\t<cross-session-message from=\"sess-1\" sender=\"coordinator\">\nhello\n</cross-session-message>"
            ),
            PromptKind::CrossSession
        );
        assert_eq!(
            classify_prompt("<cross-session-message from=\"other\">ping"),
            PromptKind::CrossSession
        );
        assert_eq!(
            classify_prompt("Please explain <cross-session-message from=\"x\">"),
            PromptKind::Plain
        );
    }

    #[derive(serde::Deserialize)]
    struct PromptKindVector {
        prompt: String,
        kind: String,
        name: Option<String>,
        args: Option<String>,
    }

    #[test]
    fn classify_prompt_matches_shared_vectors() {
        use std::collections::HashSet;

        let raw = include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../fixtures/cards/prompt-kinds.json"
        ));
        let vectors: Vec<PromptKindVector> =
            serde_json::from_str(raw).expect("parse shared prompt-kinds vectors");
        assert!(!vectors.is_empty(), "shared prompt-kinds vectors are empty");

        let mut seen_kinds = HashSet::new();
        for (idx, v) in vectors.iter().enumerate() {
            let expected = match v.kind.as_str() {
                "plain" => {
                    assert!(
                        v.name.is_none() && v.args.is_none(),
                        "vector {idx}: plain must not specify name or args"
                    );
                    PromptKind::Plain
                }
                "task_notification" => {
                    assert!(
                        v.name.is_none() && v.args.is_none(),
                        "vector {idx}: task_notification must not specify name or args"
                    );
                    PromptKind::TaskNotification
                }
                "cross_session" => {
                    assert!(
                        v.name.is_none() && v.args.is_none(),
                        "vector {idx}: cross_session must not specify name or args"
                    );
                    PromptKind::CrossSession
                }
                "slash_command" => {
                    let name = v
                        .name
                        .clone()
                        .unwrap_or_else(|| panic!("vector {idx}: slash_command missing name"));
                    let args = v
                        .args
                        .clone()
                        .unwrap_or_else(|| panic!("vector {idx}: slash_command missing args"));
                    PromptKind::SlashCommand { name, args }
                }
                other => panic!("vector {idx}: unexpected kind {other:?}"),
            };

            assert_eq!(
                classify_prompt(&v.prompt),
                expected,
                "vector {idx}: prompt={:?}",
                v.prompt
            );
            seen_kinds.insert(v.kind.as_str());
        }

        for required in [
            "plain",
            "task_notification",
            "cross_session",
            "slash_command",
        ] {
            assert!(
                seen_kinds.contains(required),
                "shared prompt-kinds vectors missing kind {required:?}"
            );
        }
    }

    #[test]
    fn flow_step_without_new_fields_deserializes() {
        let step: FlowStep = serde_json::from_str(
            r#"{"kind":"cmd","text":"npm test","ok":false,"dur_ms":5,"seqs":[]}"#,
        )
        .expect("deserialize legacy FlowStep");
        assert_eq!(step.kind, FlowKind::Cmd);
        assert_eq!(step.text, "npm test");
        assert!(!step.ok);
        assert_eq!(step.dur_ms, 5);
        assert!(step.seqs.is_empty());
        assert_eq!(step.exit_code, None);
        assert_eq!(step.error, None);

        let serialized = serde_json::to_string(&step).expect("serialize FlowStep");
        assert!(
            !serialized.contains("exit_code"),
            "unexpected exit_code key: {serialized}"
        );
        assert!(
            !serialized.contains("error"),
            "unexpected error key: {serialized}"
        );
    }

    #[test]
    fn old_v1_card_json_round_trips_byte_identical() {
        // Serialized v1 card from rocky-desk card_detail_model::tests::timeline_steps_with_subs_and_facts
        // with legacy cmd and edit flow steps (no start_ms, end_ms, cwd, tool_use_id, or desc keys).
        let old_line = concat!(
            r#"{"v":1,"card_id":"c1","rev":1,"repo_id":"repo-1","root":"/work/rocky","#,
            r#""main_root":"/work/rocky","branch":"feat/cards","session_id":"sess-1","agent_id":"","#,
            r#""agent_type":"","parent_card_id":null,"started_ms":1000,"ended_ms":90000,"#,
            r#""status":"done","prompt":"Fix discount calculation","prompt_truncated":false,"#,
            r#""importance":"medium","blocks":["#,
            r#"{"seq":1,"path":"src/auth.rs","symbol":{"kind":"function","name":"login","container":null,"exported":false},"labels":[{"id":"guard_added","args":{}}],"importance":"medium","via":"edit","tool_use_ids":["tu-1"],"bash":null,"before":"sha-before","after":"sha-after","recorded":true,"line":42,"added":3,"removed":1,"quote":null},"#,
            r#"{"seq":2,"path":"src/auth.rs","symbol":null,"labels":[{"id":"return_changed","args":{}}],"importance":"medium","via":"edit","tool_use_ids":["tu-2"],"bash":null,"before":"sha-before","after":"sha-after","recorded":true,"line":null,"added":3,"removed":1,"quote":null},"#,
            r#"{"seq":3,"path":"src/auth.rs","symbol":null,"labels":[{"id":"body_changed","args":{}}],"importance":"medium","via":"edit","tool_use_ids":["tu-3"],"bash":null,"before":"sha-before","after":"sha-after","recorded":true,"line":null,"added":null,"removed":null,"quote":null},"#,
            r#"{"seq":4,"path":"src/auth.rs","symbol":null,"labels":[{"id":"loop_added","args":{}}],"importance":"medium","via":"edit","tool_use_ids":["tu-4"],"bash":null,"before":"sha-before","after":"sha-after","recorded":true,"line":99,"added":3,"removed":1,"quote":null}"#,
            r#"],"more_count":0,"flow":["#,
            r#"{"kind":"cmd","text":"cargo test\n-p rocky-desk","ok":true,"dur_ms":8000,"seqs":[]},"#,
            r#"{"kind":"edit","text":"src/auth.rs › login","ok":false,"dur_ms":65000,"seqs":[1,999,2,3,4]}"#,
            r#"],"flow_more":0,"outside_count":0,"coverage":{"state":"full","reasons":[]}}"#,
        );
        let card: Card = serde_json::from_str(old_line).expect("deserialize old v1 card line");
        assert_eq!(card.blocks.len(), 4);
        assert_eq!(card.flow.len(), 2);
        for step in &card.flow {
            assert_eq!(step.start_ms, None);
            assert_eq!(step.end_ms, None);
            assert_eq!(step.cwd, None);
            assert_eq!(step.tool_use_id, None);
            assert_eq!(step.desc, None);
        }
        let reserialized = serde_json::to_string(&card).expect("reserialize old v1 card");
        assert_eq!(reserialized, old_line);
    }

    #[test]
    fn flow_step_with_all_five_new_fields_round_trips() {
        let step = FlowStep {
            kind: FlowKind::Cmd,
            text: "npm test".to_string(),
            ok: false,
            dur_ms: 300,
            seqs: Vec::new(),
            exit_code: Some(1),
            error: Some("Error: boom".to_string()),
            start_ms: Some(1_100),
            end_ms: Some(1_400),
            cwd: Some("/repo/packages/api".to_string()),
            tool_use_id: Some("toolu_01abc".to_string()),
            desc: Some("Run tests".to_string()),
        };
        let encoded = serde_json::to_string(&step).expect("serialize FlowStep");
        let decoded: FlowStep = serde_json::from_str(&encoded).expect("deserialize FlowStep");
        assert_eq!(decoded, step);
    }

    #[test]
    fn flow_step_with_only_tool_use_id_omits_other_optional_keys() {
        let step = FlowStep {
            kind: FlowKind::Edit,
            text: "src/a.ts".to_string(),
            ok: true,
            dur_ms: 50,
            seqs: vec![1],
            exit_code: None,
            error: None,
            start_ms: None,
            end_ms: None,
            cwd: None,
            tool_use_id: Some("toolu_only".to_string()),
            desc: None,
        };
        let val = serde_json::to_value(&step).expect("serialize FlowStep to Value");
        let obj = val.as_object().expect("FlowStep serializes as JSON object");
        assert_eq!(
            obj.get("tool_use_id").and_then(|v| v.as_str()),
            Some("toolu_only")
        );
        for omitted in ["start_ms", "end_ms", "cwd", "desc"] {
            assert!(
                !obj.contains_key(omitted),
                "expected {omitted:?} to be omitted, got: {val}"
            );
        }
    }

    #[test]
    fn card_sequence_serde_round_trip() {
        let base_json = serde_json::json!({
            "v": 1,
            "card_id": "c-1",
            "rev": 1,
            "repo_id": "r-1",
            "root": "/repo",
            "main_root": null,
            "branch": null,
            "session_id": "s-1",
            "agent_id": "a-1",
            "agent_type": "",
            "parent_card_id": null,
            "started_ms": 1,
            "ended_ms": 2,
            "status": "done",
            "prompt": "fix tests",
            "prompt_truncated": false,
            "importance": "low",
            "blocks": [],
            "flow": [],
            "outside_count": 0,
            "coverage": { "state": "full", "reasons": [] }
        });

        let mut card: Card =
            serde_json::from_value(base_json).expect("deserialize card without sequence");
        assert_eq!(card.sequence, None);

        let serialized_none = serde_json::to_value(&card).expect("serialize card with None");
        assert!(
            !serialized_none
                .as_object()
                .unwrap()
                .contains_key("sequence"),
            "sequence key should be omitted when None"
        );

        let seq = Sequence::FixAfterFail {
            command: "npm test".to_string(),
            exit_code: 1,
            edit_seqs: vec![1, 2],
            error_names: Some("auth.ts".to_string()),
        };
        let seq_val = serde_json::to_value(&seq).expect("serialize Sequence");
        assert_eq!(
            seq_val,
            serde_json::json!({
                "pattern": "fix_after_fail",
                "command": "npm test",
                "exit_code": 1,
                "edit_seqs": [1, 2],
                "error_names": "auth.ts"
            })
        );
        let seq_back: Sequence = serde_json::from_value(seq_val).expect("deserialize Sequence");
        assert_eq!(seq_back, seq);

        let seq_no_err = Sequence::FixAfterFail {
            command: "npm test".to_string(),
            exit_code: 1,
            edit_seqs: vec![1],
            error_names: None,
        };
        let seq_no_err_val =
            serde_json::to_value(&seq_no_err).expect("serialize Sequence without error_names");
        assert!(
            !seq_no_err_val
                .as_object()
                .unwrap()
                .contains_key("error_names"),
            "error_names key should be omitted when None"
        );

        card.sequence = Some(seq);
        let card_with_seq = serde_json::to_value(&card).expect("serialize card with sequence");
        let card_back: Card =
            serde_json::from_value(card_with_seq).expect("deserialize card with sequence");
        assert_eq!(card_back.sequence, card.sequence);
    }

    #[test]
    fn card_cwd_serde_is_backwards_compatible() {
        let legacy_json = serde_json::json!({
            "v": 1,
            "card_id": "card-legacy",
            "rev": 1,
            "repo_id": "_none",
            "root": "",
            "main_root": null,
            "branch": null,
            "session_id": "sess-1",
            "agent_id": "",
            "agent_type": "",
            "parent_card_id": null,
            "started_ms": 1_000,
            "ended_ms": 2_000,
            "status": "done",
            "prompt": "hello",
            "prompt_truncated": false,
            "importance": "low",
            "blocks": [],
            "flow": [],
            "outside_count": 0,
            "coverage": { "state": "full", "reasons": [] }
        });

        let mut card: Card =
            serde_json::from_value(legacy_json).expect("deserialize legacy card without cwd");
        assert_eq!(card.cwd, None);

        let val_none = serde_json::to_value(&card).expect("serialize card with cwd=None");
        assert!(
            !val_none.as_object().unwrap().contains_key("cwd"),
            "cwd must be omitted when None"
        );

        card.cwd = Some("C:/Users/dev/scratch-folder".to_string());
        let val_some = serde_json::to_value(&card).expect("serialize card with cwd=Some");
        assert_eq!(val_some["cwd"], "C:/Users/dev/scratch-folder");
        let back: Card = serde_json::from_value(val_some).expect("round-trip card with cwd");
        assert_eq!(back.cwd.as_deref(), Some("C:/Users/dev/scratch-folder"));
    }

    #[test]
    fn parse_prompt_envelope_handles_t3_orca_xml_and_role_preambles() {
        // 1. T3 Code + <t3_code_instructions> + <user_request> + role preamble
        let nested = concat!(
            "[T3 Code: the agent in T3 thread \"thread-9a8b\" sent this message, not the user.]\n",
            "<t3_code_instructions>Follow repo rules.</t3_code_instructions>\n",
            "<user_request>\n",
            "Act as the review sub-agent for this task.\n\n",
            "Audit 20 proposed codebase invariant rules (Rater 1).\n",
            "</user_request>"
        );
        let parsed = parse_prompt_envelope(nested);
        assert_eq!(
            parsed.origin,
            PromptOrigin::SubAgent {
                source: "T3 Code".to_string(),
                thread_id: Some("thread-9a8b".to_string()),
            }
        );
        assert_eq!(parsed.stripped_wrappers.len(), 3);
        assert_eq!(
            parsed.role_preamble.as_deref(),
            Some("Act as the review sub-agent for this task.")
        );
        assert_eq!(
            parsed.task_body,
            "Audit 20 proposed codebase invariant rules (Rater 1)."
        );

        // 2. Multiline [Orca: ... <<< ... >>>] + [Orca rules update]
        let orca = concat!(
            "[Orca: your other chats active in the last 48 h, newest first.]\n",
            "<<<\n",
            "- chat-1: working on UI\n",
            "- chat-2: testing\n",
            ">>>\n",
            "[Orca rules update]\n",
            "You are an expert Rust engineer.\n",
            "You are a careful reviewer.\n\n",
            "Fix the flaky timeout in rockyd."
        );
        let parsed_orca = parse_prompt_envelope(orca);
        assert_eq!(
            parsed_orca.origin,
            PromptOrigin::SystemHarness {
                source: "Orca".to_string(),
            }
        );
        assert_eq!(parsed_orca.stripped_wrappers.len(), 2);
        assert_eq!(
            parsed_orca.role_preamble.as_deref(),
            Some("You are an expert Rust engineer.\nYou are a careful reviewer.")
        );
        assert_eq!(parsed_orca.task_body, "Fix the flaky timeout in rockyd.");

        // 3. Single-line role preamble + task on same line
        let inline = "act as a security auditor. Check redact.ts for CRLF bypasses.";
        let parsed_inline = parse_prompt_envelope(inline);
        assert_eq!(parsed_inline.origin, PromptOrigin::User);
        assert!(parsed_inline.stripped_wrappers.is_empty());
        assert_eq!(
            parsed_inline.role_preamble.as_deref(),
            Some("act as a security auditor.")
        );
        assert_eq!(
            parsed_inline.task_body,
            "Check redact.ts for CRLF bypasses."
        );

        // 4. <system>, <cross-session-message>, <task-notification>, and slash command
        let sys = "<system>Internal policy</system>\nUpdate README";
        let parsed_sys = parse_prompt_envelope(sys);
        assert_eq!(
            parsed_sys.origin,
            PromptOrigin::SystemHarness {
                source: "System".to_string(),
            }
        );
        assert_eq!(parsed_sys.clean_body, "Update README");

        let cross =
            "<cross-session-message from=\"s1\">\nPing from coordinator\n</cross-session-message>";
        let parsed_cross = parse_prompt_envelope(cross);
        assert_eq!(
            parsed_cross.origin,
            PromptOrigin::SystemHarness {
                source: "Cross-session".to_string(),
            }
        );
        assert_eq!(parsed_cross.clean_body, "Ping from coordinator");

        let slash = "<command-name>/review</command-name>\n<command-args>64 --fast</command-args>";
        let parsed_slash = parse_prompt_envelope(slash);
        assert_eq!(
            parsed_slash.origin,
            PromptOrigin::SlashCommand {
                name: "/review".to_string(),
            }
        );
        assert_eq!(parsed_slash.clean_body, "/review 64 --fast");
    }
}
