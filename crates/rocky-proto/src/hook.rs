//! Allowlisted hook payload parsing.
//!
//! Only the fields in [`HookEvent`] survive; everything else from the hook
//! payload (diffs and any tool input that is not captured below) is dropped
//! before serialization. The tool `command` and `description` are captured
//! through [`bound_tool_text`]: redacted, controls mapped to spaces, at most
//! [`TOOL_TEXT_MAX_CHARS`](crate::redact::TOOL_TEXT_MAX_CHARS) characters, and
//! absent when the `desk/tool-text-off` marker exists. For `apply_patch`, only
//! the target path is extracted from tool input text, and a Codex completion
//! may supply an exit code. On `PostToolUseFailure`
//! and Codex `PostToolUse` for a command tool, the exit code and up to one
//! bounded, redacted error line survive. Codex error lines require an explicit
//! nonzero exit code. The tool-text marker drops the error line, and interrupts
//! drop both fields. `UserPromptSubmit.prompt` and Codex `Stop.last_assistant_message`
//! pass through [`bound_prompt`]: redacted, controls other than `\n` and `\t`
//! mapped to spaces, at most
//! [`PROMPT_MAX_CHARS`](crate::redact::PROMPT_MAX_CHARS) characters, and absent
//! when the `desk/cards-off` marker exists.

use std::sync::OnceLock;

use regex_lite::Regex;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Value, value::RawValue};

use crate::failure::{is_command_tool, parse_command_failure};
use crate::redact::{bound_prompt, bound_tool_text};

pub const STDIN_CAP: usize = 8 * 1024 * 1024;
pub const ID_CAP: usize = 256;
pub const PATH_CAP: usize = 4096;

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct HookEvent {
    pub hook_event_name: String,
    pub session_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agent_type: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_use_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub transcript_path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agent_transcript_path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub notification_type: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_assistant_message: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_head: Option<String>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub truncated: bool,
}

/// Which optional payload text fields to retain during parsing.
#[derive(Debug, Clone, Copy)]
pub struct Capture {
    pub tool_text: bool,
    pub prompt: bool,
}

fn is_false(b: &bool) -> bool {
    !b
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DropReason {
    Oversize,
    Parse,
}

#[derive(Deserialize)]
struct Raw<'a> {
    hook_event_name: String,
    session_id: String,
    #[serde(default, deserialize_with = "string_or_ignored")]
    turn_id: Option<String>,
    cwd: Option<String>,
    agent_id: Option<String>,
    agent_type: Option<String>,
    tool_name: Option<String>,
    tool_use_id: Option<String>,
    transcript_path: Option<String>,
    agent_transcript_path: Option<String>,
    notification_type: Option<String>,
    tool_input: Option<RawToolInput>,
    prompt: Option<Value>,
    #[serde(default, deserialize_with = "string_or_ignored")]
    last_assistant_message: Option<String>,
    error: Option<Value>,
    #[serde(borrow)]
    exit_code: Option<&'a RawValue>,
    #[serde(borrow)]
    tool_response: Option<&'a RawValue>,
    is_interrupt: Option<bool>,
}

#[derive(Deserialize)]
struct RawToolInput {
    file_path: Option<String>,
    notebook_path: Option<String>,
    command: Option<Value>,
    cmd: Option<Value>,
    description: Option<Value>,
}

#[derive(Deserialize)]
struct ResultFields<'a> {
    #[serde(borrow)]
    exit_code: Option<&'a RawValue>,
    #[serde(borrow)]
    metadata: Option<&'a RawValue>,
}

fn integer_code(raw: &RawValue) -> Option<i32> {
    serde_json::from_str(raw.get()).ok()
}

fn structured_exit_code(raw: &RawValue) -> Option<i32> {
    let fields: ResultFields<'_> = serde_json::from_str(raw.get()).ok()?;
    fields.exit_code.and_then(integer_code).or_else(|| {
        let metadata: ResultFields<'_> = serde_json::from_str(fields.metadata?.get()).ok()?;
        metadata.exit_code.and_then(integer_code)
    })
}

fn string_or_ignored<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<String>, D::Error> {
    // Borrow the raw JSON so structured values are skipped without building a tree.
    let json = <&RawValue>::deserialize(deserializer)?.get();
    if json.starts_with('"') {
        serde_json::from_str(json)
            .map(Some)
            .map_err(serde::de::Error::custom)
    } else {
        Ok(None)
    }
}

fn truncate(s: &str, cap: usize) -> (&str, bool) {
    if s.len() <= cap {
        return (s, false);
    }
    let mut end = cap;
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    (&s[..end], true)
}

fn cut(s: String, cap: usize, truncated: &mut bool) -> String {
    let (t, c) = truncate(&s, cap);
    *truncated |= c;
    t.to_owned()
}

fn cut_opt(s: Option<String>, cap: usize, truncated: &mut bool) -> Option<String> {
    s.map(|v| cut(v, cap, truncated))
}

/// Redact, bound, and flag one optional text value.
fn bound_text(
    value: Option<&str>,
    truncated: &mut bool,
    bound_fn: fn(&str) -> (String, bool),
) -> Option<String> {
    let (text, cut) = bound_fn(value?);
    *truncated |= cut;
    Some(text)
}

fn extract_apply_patch_target(patch: &str) -> Option<String> {
    static MARKER: OnceLock<Regex> = OnceLock::new();
    let marker = MARKER.get_or_init(|| {
        Regex::new(r"^[ \t]*\*\*\*[ \t]+(?:(?:Update|Add|Delete)[ \t]+File|Move[ \t]+to):(.*)$")
            .expect("apply_patch marker pattern is valid")
    });
    patch.lines().find_map(|line| {
        let path = marker.captures(line)?.get(1)?.as_str().trim();
        (!path.is_empty() && !path.starts_with("@@") && !path.chars().any(char::is_control))
            .then(|| path.to_owned())
    })
}

pub fn parse_hook_payload(bytes: &[u8], capture: Capture) -> Result<HookEvent, DropReason> {
    parse_hook_payload_for("claude-code", bytes, capture)
}

pub fn parse_hook_payload_for(
    harness: &str,
    bytes: &[u8],
    capture: Capture,
) -> Result<HookEvent, DropReason> {
    let raw: Raw<'_> = serde_json::from_slice(bytes).map_err(|_| DropReason::Parse)?;
    let mut truncated = false;
    let codex = harness == "codex";
    let command_tool = raw.tool_name.as_deref().is_some_and(is_command_tool);
    let patch_tool = raw.tool_name.as_deref() == Some("apply_patch");
    let (target_path, command, cmd, description) = raw
        .tool_input
        .map(|t| {
            (
                t.file_path.or(t.notebook_path),
                t.command,
                t.cmd,
                t.description,
            )
        })
        .unwrap_or_default();
    let command = command.as_ref().and_then(Value::as_str).or_else(|| {
        if codex && command_tool {
            cmd.as_ref().and_then(Value::as_str)
        } else {
            None
        }
    });
    let description = description.as_ref().and_then(Value::as_str);
    let (target_path, command, description) = if patch_tool {
        let patch_target = command.and_then(extract_apply_patch_target);
        (patch_target.or(target_path), None, None)
    } else if capture.tool_text {
        (
            target_path,
            bound_text(command, &mut truncated, bound_tool_text),
            bound_text(description, &mut truncated, bound_tool_text),
        )
    } else {
        (target_path, None, None)
    };
    let prompt = if capture.prompt && raw.hook_event_name == "UserPromptSubmit" {
        bound_text(
            raw.prompt.as_ref().and_then(Value::as_str),
            &mut truncated,
            bound_prompt,
        )
    } else {
        None
    };
    let last_assistant_message = if codex && capture.prompt && raw.hook_event_name == "Stop" {
        bound_text(
            raw.last_assistant_message.as_deref(),
            &mut truncated,
            bound_prompt,
        )
    } else {
        None
    };
    let codex_result = codex && raw.hook_event_name == "PostToolUse";
    let response_text = raw
        .tool_response
        .filter(|response| {
            codex_result && (command_tool || patch_tool) && response.get().starts_with('"')
        })
        .and_then(|response| serde_json::from_str::<String>(response.get()).ok());
    let failure = match raw.hook_event_name.as_str() {
        "PostToolUseFailure" => raw.error.as_ref().and_then(Value::as_str),
        "PostToolUse" if codex_result => response_text.as_deref(),
        _ => None,
    };
    let (exit_code, error_head) =
        if raw.is_interrupt != Some(true) && (command_tool || (codex_result && patch_tool)) {
            let (text_code, head) = failure
                .map(|text| parse_command_failure(text, command_tool && capture.tool_text))
                .unwrap_or_default();
            let code = if codex_result {
                raw.exit_code
                    .and_then(integer_code)
                    .or_else(|| raw.tool_response.and_then(structured_exit_code))
                    .or(text_code)
            } else {
                text_code
            };
            (code, head)
        } else {
            (None, None)
        };
    let error_head =
        error_head.filter(|_| !codex_result || exit_code.is_some_and(|code| code != 0));
    Ok(HookEvent {
        hook_event_name: cut(raw.hook_event_name, ID_CAP, &mut truncated),
        session_id: cut(raw.session_id, ID_CAP, &mut truncated),
        turn_id: cut_opt(
            raw.turn_id.filter(|id| codex && !id.is_empty()),
            ID_CAP,
            &mut truncated,
        ),
        cwd: cut_opt(raw.cwd, PATH_CAP, &mut truncated),
        agent_id: cut_opt(raw.agent_id, ID_CAP, &mut truncated),
        agent_type: cut_opt(raw.agent_type, ID_CAP, &mut truncated),
        tool_name: cut_opt(raw.tool_name, ID_CAP, &mut truncated),
        tool_use_id: cut_opt(raw.tool_use_id, ID_CAP, &mut truncated),
        transcript_path: cut_opt(raw.transcript_path, PATH_CAP, &mut truncated),
        agent_transcript_path: cut_opt(raw.agent_transcript_path, PATH_CAP, &mut truncated),
        notification_type: cut_opt(raw.notification_type, ID_CAP, &mut truncated),
        target_path: cut_opt(target_path, PATH_CAP, &mut truncated),
        command,
        description,
        prompt,
        last_assistant_message,
        exit_code,
        error_head,
        truncated,
    })
}

#[cfg(test)]
mod tests {
    use crate::hook::parse_hook_payload_for;
    use crate::hook::{Capture, DropReason, ID_CAP, parse_hook_payload};
    use crate::redact::{PROMPT_MAX_CHARS, TOOL_TEXT_MAX_CHARS};
    use serde_json::{Value, json};

    const ALL_CAPTURE: Capture = Capture {
        tool_text: true,
        prompt: true,
    };

    const EDIT: &str = r#"{"session_id":"s1","hook_event_name":"PreToolUse","cwd":"C:\\r","tool_name":"Edit","tool_use_id":"t1",
 "tool_input":{"file_path":"C:\\r\\a.ts","old_string":"SECRET_OLD","new_string":"SECRET_NEW"},"prompt":"SECRET_PROMPT"}"#;
    #[test]
    fn forbidden_fields_never_serialize() {
        let e = parse_hook_payload(EDIT.as_bytes(), ALL_CAPTURE).unwrap();
        let out = serde_json::to_string(&e).unwrap();
        for s in [
            "SECRET_OLD",
            "SECRET_NEW",
            "SECRET_PROMPT",
            "old_string",
            "new_string",
            "prompt",
            "tool_input",
        ] {
            assert!(!out.contains(s), "{s} leaked: {out}");
        }
        assert_eq!(e.target_path.as_deref(), Some(r"C:\r\a.ts"));
    }
    #[test]
    fn bash_command_and_description_are_captured_redacted() {
        let raw = r#"{"session_id":"s","hook_event_name":"PreToolUse","tool_name":"Bash","tool_input":{"command":"curl -H \"Authorization: Bearer abcdefghijklmnop\" x","description":"Run x"}}"#;
        let e = parse_hook_payload(raw.as_bytes(), ALL_CAPTURE).unwrap();
        let command = e.command.as_deref().unwrap();
        assert!(
            command.contains("[redacted credential assignment]"),
            "{command}"
        );
        assert!(!command.contains("abcdefghijklmnop"), "{command}");
        assert_eq!(e.description.as_deref(), Some("Run x"));
    }
    #[test]
    fn tool_text_flag_off_drops_both_fields() {
        let raw = r#"{"session_id":"s","hook_event_name":"PreToolUse","tool_name":"Bash","tool_input":{"command":"curl -H \"Authorization: Bearer abcdefghijklmnop\" x","description":"Run x"}}"#;
        let e = parse_hook_payload(
            raw.as_bytes(),
            Capture {
                tool_text: false,
                prompt: true,
            },
        )
        .unwrap();
        assert!(e.command.is_none() && e.description.is_none());
        let out = serde_json::to_string(&e).unwrap();
        assert!(!out.contains("curl"), "{out}");
    }
    #[test]
    fn non_string_tool_text_is_dropped_not_fatal() {
        for raw in [
            r#"{"session_id":"s","hook_event_name":"PreToolUse","tool_name":"Bash","tool_input":{"command":5,"description":{"a":1}}}"#,
            r#"{"session_id":"s","hook_event_name":"PreToolUse","tool_name":"Bash","tool_input":{"command":null,"description":null}}"#,
        ] {
            let e = parse_hook_payload(raw.as_bytes(), ALL_CAPTURE).unwrap();
            assert!(e.command.is_none() && e.description.is_none());
        }
    }
    #[test]
    fn notebook_path_maps_to_target_path() {
        let raw = r#"{"session_id":"s","hook_event_name":"PostToolUse","tool_name":"NotebookEdit","tool_input":{"notebook_path":"C:\\n.ipynb"}}"#;
        assert_eq!(
            parse_hook_payload(raw.as_bytes(), ALL_CAPTURE)
                .unwrap()
                .target_path
                .as_deref(),
            Some(r"C:\n.ipynb")
        );
    }
    #[test]
    fn long_id_truncates_on_char_boundary() {
        let raw = format!(
            r#"{{"session_id":"{}","hook_event_name":"Stop"}}"#,
            "é".repeat(200)
        );
        let e = parse_hook_payload(raw.as_bytes(), ALL_CAPTURE).unwrap();
        assert!(e.session_id.len() <= ID_CAP && e.truncated);
    }
    #[test]
    fn missing_required_or_garbage_is_parse() {
        assert!(matches!(
            parse_hook_payload(br#"{"hook_event_name":"Stop"}"#, ALL_CAPTURE),
            Err(DropReason::Parse)
        ));
        assert!(matches!(
            parse_hook_payload(b"", ALL_CAPTURE),
            Err(DropReason::Parse)
        ));
        assert!(matches!(
            parse_hook_payload(&[0xff, 0xfe, 0x00], ALL_CAPTURE),
            Err(DropReason::Parse)
        ));
        assert!(matches!(
            parse_hook_payload(b"[1,2]", ALL_CAPTURE),
            Err(DropReason::Parse)
        ));
    }
    #[test]
    fn prompt_captured_only_on_user_prompt_submit() {
        let submit =
            r#"{"hook_event_name":"UserPromptSubmit","session_id":"s","prompt":"fix the cart"}"#;
        let e = parse_hook_payload(submit.as_bytes(), ALL_CAPTURE).unwrap();
        assert_eq!(e.prompt.as_deref(), Some("fix the cart"));

        let stop = r#"{"hook_event_name":"Stop","session_id":"s","prompt":"fix the cart"}"#;
        let e = parse_hook_payload(stop.as_bytes(), ALL_CAPTURE).unwrap();
        assert_eq!(e.prompt, None);
        let out = serde_json::to_string(&e).unwrap();
        assert!(!out.contains("prompt"), "{out}");
    }
    #[test]
    fn user_prompt_submit_still_drops_edit_content() {
        let raw = r#"{"hook_event_name":"UserPromptSubmit","session_id":"s","prompt":"fix it","tool_input":{"file_path":"a.ts","old_string":"SECRET_OLD","new_string":"SECRET_NEW","content":"SECRET_CONTENT"},"tool_response":"SECRET_RESPONSE","error":"SECRET_ERROR","is_interrupt":false}"#;
        let e = parse_hook_payload(raw.as_bytes(), ALL_CAPTURE).unwrap();
        assert_eq!(e.prompt.as_deref(), Some("fix it"));
        let out = serde_json::to_string(&e).unwrap();
        for forbidden in [
            "SECRET_OLD",
            "SECRET_NEW",
            "SECRET_CONTENT",
            "SECRET_RESPONSE",
            "SECRET_ERROR",
            "old_string",
            "new_string",
            "content",
            "tool_response",
            "error",
            "is_interrupt",
        ] {
            assert!(!out.contains(forbidden), "{forbidden} leaked: {out}");
        }
    }
    #[test]
    fn prompt_is_redacted() {
        let raw = r#"{"hook_event_name":"UserPromptSubmit","session_id":"s","prompt":"use ghp_abcdefghijklmnopqrstuvwxyz0123456789 now"}"#;
        let e = parse_hook_payload(raw.as_bytes(), ALL_CAPTURE).unwrap();
        let prompt = e.prompt.as_deref().unwrap();
        assert!(!prompt.contains("ghp_"), "{prompt}");
        assert!(prompt.contains("[redacted github token]"), "{prompt}");
    }
    #[test]
    fn prompt_is_cut_to_1000_chars() {
        let long = format!(
            r#"{{"hook_event_name":"UserPromptSubmit","session_id":"s","prompt":"{}"}}"#,
            "é".repeat(1500)
        );
        let e = parse_hook_payload(long.as_bytes(), ALL_CAPTURE).unwrap();
        assert_eq!(e.prompt.as_deref().unwrap().chars().count(), 1000);
        assert!(e.truncated);

        let short = format!(
            r#"{{"hook_event_name":"UserPromptSubmit","session_id":"s","prompt":"{}"}}"#,
            "é".repeat(999)
        );
        let e = parse_hook_payload(short.as_bytes(), ALL_CAPTURE).unwrap();
        assert_eq!(e.prompt.as_deref().unwrap().chars().count(), 999);
        assert!(!e.truncated);
    }
    #[test]
    fn prompt_keeps_newlines_maps_other_controls() {
        // Non-escape C0 controls map to spaces while \n and \t survive.
        let bel = r#"{"hook_event_name":"UserPromptSubmit","session_id":"s","prompt":"a\nb\tc\u0007d\re"}"#;
        let e = parse_hook_payload(bel.as_bytes(), ALL_CAPTURE).unwrap();
        assert_eq!(e.prompt.as_deref(), Some("a\nb\tc d e"));
        assert!(!e.truncated);

        // Escape sequences are stripped by boundary redaction before control mapping.
        let esc_fe = r#"{"hook_event_name":"UserPromptSubmit","session_id":"s","prompt":"a\nb\tc\u001bd\re"}"#;
        let e = parse_hook_payload(esc_fe.as_bytes(), ALL_CAPTURE).unwrap();
        assert_eq!(e.prompt.as_deref(), Some("a\nb\tc e"));

        let csi = r#"{"hook_event_name":"UserPromptSubmit","session_id":"s","prompt":"a\nb\tc\u001b[31md\re"}"#;
        let e = parse_hook_payload(csi.as_bytes(), ALL_CAPTURE).unwrap();
        assert_eq!(e.prompt.as_deref(), Some("a\nb\tcd e"));
    }
    #[test]
    fn prompt_secret_at_scan_cut_is_redacted() {
        let prompt = format!(
            "{}ghp_abcdefghijklmnopqrstuvwxyz0123456789",
            "x ".repeat(8190)
        );
        let raw = serde_json::to_vec(&serde_json::json!({
            "hook_event_name": "UserPromptSubmit",
            "session_id": "s",
            "prompt": prompt,
        }))
        .unwrap();
        let e = parse_hook_payload(&raw, ALL_CAPTURE).unwrap();
        let captured = e.prompt.as_deref().unwrap();
        assert!(!captured.contains("ghp_"), "{captured}");
        assert!(e.truncated);
    }
    #[test]
    fn non_string_prompt_is_ignored() {
        for prompt in [
            serde_json::json!(5),
            serde_json::json!({}),
            serde_json::json!([]),
            serde_json::Value::Null,
        ] {
            let raw = serde_json::to_vec(&serde_json::json!({
                "hook_event_name": "UserPromptSubmit",
                "session_id": "s",
                "prompt": prompt,
            }))
            .unwrap();
            let e = parse_hook_payload(&raw, ALL_CAPTURE).unwrap();
            assert_eq!(e.prompt, None);
        }
    }
    #[test]
    fn capture_prompt_false_drops_prompt() {
        let raw =
            r#"{"hook_event_name":"UserPromptSubmit","session_id":"s","prompt":"fix the cart"}"#;
        let e = parse_hook_payload(
            raw.as_bytes(),
            Capture {
                tool_text: true,
                prompt: false,
            },
        )
        .unwrap();
        assert_eq!(e.prompt, None);
        let out = serde_json::to_string(&e).unwrap();
        assert!(
            !out.contains("prompt") && !out.contains("fix the cart"),
            "{out}"
        );
    }

    #[test]
    fn post_tool_use_failure_bash_captures_exit_and_head() {
        let raw = r#"{"hook_event_name":"PostToolUseFailure","session_id":"s","tool_name":"Bash","tool_use_id":"t1","tool_input":{"command":"npm test"},"error":"Exit code 1\nError: Cannot find module 'express'\nSECRET_SECOND_LINE","is_interrupt":false}"#;
        let e = parse_hook_payload(raw.as_bytes(), ALL_CAPTURE).unwrap();
        assert_eq!(e.exit_code, Some(1));
        assert_eq!(
            e.error_head.as_deref(),
            Some("Error: Cannot find module 'express'")
        );
        let out = serde_json::to_string(&e).unwrap();
        assert!(
            !out.contains("SECRET_SECOND_LINE") && !out.contains("\"error\""),
            "{out}"
        );
    }

    #[test]
    fn interrupt_sets_nothing() {
        let raw = r#"{"hook_event_name":"PostToolUseFailure","session_id":"s","tool_name":"Bash","tool_use_id":"t1","tool_input":{"command":"npm test"},"error":"Exit code 1\nError: Cannot find module 'express'\nSECRET_SECOND_LINE","is_interrupt":true}"#;
        let e = parse_hook_payload(raw.as_bytes(), ALL_CAPTURE).unwrap();
        assert_eq!((e.exit_code, e.error_head), (None, None));
    }

    #[test]
    fn non_command_tool_sets_nothing() {
        let raw = r#"{"hook_event_name":"PostToolUseFailure","session_id":"s","tool_name":"Edit","tool_use_id":"t1","error":"String to replace not found","is_interrupt":false}"#;
        let e = parse_hook_payload(raw.as_bytes(), ALL_CAPTURE).unwrap();
        assert_eq!((e.exit_code, e.error_head), (None, None));
    }

    #[test]
    fn success_event_sets_nothing() {
        let raw = r#"{"hook_event_name":"PostToolUse","session_id":"s","tool_name":"Bash","tool_use_id":"t1","tool_input":{"command":"npm test"},"error":"Exit code 1\nError: oops"}"#;
        let e = parse_hook_payload(raw.as_bytes(), ALL_CAPTURE).unwrap();
        assert_eq!((e.exit_code, e.error_head), (None, None));
    }

    #[test]
    fn tool_text_off_keeps_exit_code_only() {
        let raw = r#"{"hook_event_name":"PostToolUseFailure","session_id":"s","tool_name":"Bash","tool_use_id":"t1","tool_input":{"command":"npm test"},"error":"Exit code 1\nError: Cannot find module 'express'","is_interrupt":false}"#;
        let e = parse_hook_payload(
            raw.as_bytes(),
            Capture {
                tool_text: false,
                prompt: true,
            },
        )
        .unwrap();
        assert_eq!(e.exit_code, Some(1));
        assert_eq!(e.error_head, None);
        assert_eq!(e.command, None);
    }

    #[test]
    fn non_string_error_is_dropped() {
        let raw = r#"{"hook_event_name":"PostToolUseFailure","session_id":"s","tool_name":"Bash","tool_use_id":"t1","error":{"a":1},"is_interrupt":false}"#;
        let e = parse_hook_payload(raw.as_bytes(), ALL_CAPTURE).unwrap();
        assert_eq!((e.exit_code, e.error_head), (None, None));
    }

    #[test]
    fn old_record_without_new_fields_deserializes() {
        let e: crate::hook::HookEvent =
            serde_json::from_str(r#"{"hook_event_name":"Stop","session_id":"s"}"#).unwrap();
        assert_eq!((e.exit_code, e.error_head), (None, None));
    }

    const CODEX_PATCH: &[u8] =
        include_bytes!("../../../src/test/fixtures/codex-hooks/live-0171-post-tool-use.json");
    const CODEX_STOP: &[u8] =
        include_bytes!("../../../src/test/fixtures/codex-hooks/live-0171-stop.json");

    #[test]
    fn claude_edit_survives_deeply_nested_tool_response() {
        let (open, close) = (r#"{"value":"#.repeat(150), "}".repeat(150));
        let raw = format!(
            r#"{{"tool_response":{open}"DEEP_RESPONSE"{close},"hook_event_name":"PostToolUse","session_id":"s","tool_name":"Edit","tool_input":{{"file_path":"sample.txt"}}}}"#,
        );
        let event = parse_hook_payload(raw.as_bytes(), ALL_CAPTURE).unwrap();
        assert_eq!(event.session_id, "s");
        assert_eq!(event.target_path.as_deref(), Some("sample.txt"));
        let wire = serde_json::to_string(&event).unwrap();
        assert!(!wire.contains("DEEP_RESPONSE"), "{wire}");
    }

    #[test]
    fn codex_stop_ignores_non_string_message_values() {
        let deep = format!("{}null{}", "[".repeat(150), "]".repeat(150));
        for value in [deep.as_str(), "null", "true", "1e400"] {
            let raw = format!(
                r#"{{"last_assistant_message":{value},"hook_event_name":"Stop","session_id":"s"}}"#,
            );
            let event = parse_hook_payload_for("codex", raw.as_bytes(), ALL_CAPTURE).unwrap();
            assert_eq!(event.last_assistant_message, None);
        }
    }

    #[test]
    fn live_codex_apply_patch_keeps_the_relative_path_only() {
        let event = parse_hook_payload_for("codex", CODEX_PATCH, ALL_CAPTURE).unwrap();
        assert_eq!(event.target_path.as_deref(), Some("sample.txt"));
        assert_eq!((event.exit_code, event.error_head), (Some(0), None));
        assert_eq!((event.command, event.description), (None, None));
    }

    #[test]
    fn codex_command_accepts_cmd_and_structured_exit_codes() {
        for fields in [
            json!({"exit_code": 7, "tool_response": {"payload": "PRIVATE_OUTPUT"}}),
            json!({"tool_response": {"exit_code": 7, "payload": "PRIVATE_OUTPUT"}}),
            json!({"tool_response": {"exit_code": "invalid", "metadata": {"exit_code": 7},
                "payload": "PRIVATE_OUTPUT"}}),
        ] {
            let mut raw = json!({
                "hook_event_name": "PostToolUse",
                "session_id": "s",
                "tool_name": "shell_command",
                "tool_input": {"cmd": "npm test"},
                "turn_id": "t-a",
            });
            raw.as_object_mut()
                .unwrap()
                .extend(fields.as_object().unwrap().clone());
            let bytes = serde_json::to_vec(&raw).unwrap();
            let event = parse_hook_payload_for("codex", &bytes, ALL_CAPTURE).unwrap();
            assert_eq!(event.command.as_deref(), Some("npm test"));
            assert_eq!(event.turn_id.as_deref(), Some("t-a"));
            assert_eq!(
                (event.exit_code, event.error_head.as_deref()),
                (Some(7), None)
            );
            let wire = serde_json::to_string(&event).unwrap();
            assert!(
                !wire.contains("PRIVATE_OUTPUT") && !wire.contains("tool_response"),
                "{wire}"
            );
        }
    }

    #[test]
    fn codex_patch_rejection_keeps_code_and_path_only() {
        let mut raw: Value = serde_json::from_slice(CODEX_PATCH).unwrap();
        raw["tool_response"] = json!("Exit code: 1\nOutput:\nError: PRIVATE_OUTPUT");
        let bytes = serde_json::to_vec(&raw).unwrap();
        let event = parse_hook_payload_for("codex", &bytes, ALL_CAPTURE).unwrap();
        assert_eq!(event.target_path.as_deref(), Some("sample.txt"));
        assert_eq!((event.exit_code, event.error_head), (Some(1), None));
        assert_eq!((event.command, event.description), (None, None));
    }

    #[test]
    fn claude_stop_never_serializes_assistant_text() {
        let raw = br#"{"hook_event_name":"Stop","session_id":"s","last_assistant_message":"PRIVATE_CLAUDE_TEXT"}"#;
        let event = parse_hook_payload_for("claude-code", raw, ALL_CAPTURE).unwrap();
        assert_eq!(event.last_assistant_message, None);
        let wire = serde_json::to_string(&event).unwrap();
        assert!(
            !wire.contains("last_assistant_message") && !wire.contains("PRIVATE_CLAUDE_TEXT"),
            "{wire}"
        );
    }

    #[test]
    fn codex_turn_id_is_bounded_and_optional_on_the_wire() {
        let raw = format!(
            r#"{{"hook_event_name":"Stop","session_id":"s","turn_id":"{}"}}"#,
            "é".repeat(ID_CAP)
        );
        let event = parse_hook_payload_for("codex", raw.as_bytes(), ALL_CAPTURE).unwrap();
        assert_eq!(event.turn_id.as_ref().unwrap().len(), ID_CAP);
        assert!(event.truncated);
        assert_eq!(
            serde_json::from_str::<crate::hook::HookEvent>(
                r#"{"hook_event_name":"Stop","session_id":"s"}"#
            )
            .unwrap()
            .turn_id,
            None
        );
    }

    #[test]
    fn codex_apply_patch_ignores_unicode_whitespace_only_path() {
        let raw = json!({
            "hook_event_name": "PostToolUse",
            "session_id": "s",
            "tool_name": "apply_patch",
            "tool_input": { "command": "*** Update File: \u{00a0}\n" },
        });
        let bytes = serde_json::to_vec(&raw).unwrap();
        let event = parse_hook_payload_for("codex", &bytes, ALL_CAPTURE).unwrap();
        assert_eq!(event.target_path, None);
    }

    #[test]
    fn codex_apply_patch_ignores_hunks_and_control_characters() {
        let mut raw: Value = serde_json::from_slice(CODEX_PATCH).unwrap();
        let patch = "*** Update File: @@ hunk\r\n*** Add File: bad\u{0007}path\r\n\
                     +*** Delete File: body.txt\r\n*** Move to: nested/new name.txt\r\n";
        raw["tool_input"] = json!({ "command": patch, "description": patch });
        let event =
            parse_hook_payload_for("codex", &serde_json::to_vec(&raw).unwrap(), ALL_CAPTURE)
                .unwrap();
        assert_eq!(event.target_path.as_deref(), Some("nested/new name.txt"));
        let wire = serde_json::to_string(&event).unwrap();
        for forbidden in ["command", "description", "body.txt", "tool_response"] {
            assert!(!wire.contains(forbidden), "{forbidden} leaked: {wire}");
        }
    }

    #[test]
    fn codex_command_exit_preserves_only_a_redacted_failure_head() {
        let mut raw = json!({
            "hook_event_name": "PostToolUse",
            "session_id": "s",
            "tool_name": "exec_command",
            "tool_input": { "command": "npm test" },
            "tool_response": "Exit code: 1\nOutput:\nError: failed\n",
        });
        let event =
            parse_hook_payload_for("codex", &serde_json::to_vec(&raw).unwrap(), ALL_CAPTURE)
                .unwrap();
        assert_eq!(event.exit_code, Some(1));
        assert_eq!(event.error_head.as_deref(), Some("Error: failed"));

        raw["tool_name"] = json!("shell_command");
        raw["tool_response"] = json!(format!(
            "Exit code: 1\nOutput:\nError: ghp_abcdefghijklmnopqrstuvwxyz0123456789 {}\nSECOND_LINE",
            "é".repeat(TOOL_TEXT_MAX_CHARS)
        ));
        let bytes = serde_json::to_vec(&raw).unwrap();
        let event = parse_hook_payload_for("codex", &bytes, ALL_CAPTURE).unwrap();
        assert_eq!(event.exit_code, Some(1));
        let head = event.error_head.as_deref().unwrap();
        assert!(head.starts_with("Error: [redacted github token]"), "{head}");
        assert_eq!(head.chars().count(), TOOL_TEXT_MAX_CHARS);
        let wire = serde_json::to_string(&event).unwrap();
        for forbidden in ["ghp_", "SECOND_LINE", "tool_response"] {
            assert!(!wire.contains(forbidden), "{forbidden} leaked: {wire}");
        }

        let event = parse_hook_payload_for(
            "codex",
            &bytes,
            Capture {
                tool_text: false,
                ..ALL_CAPTURE
            },
        )
        .unwrap();
        assert_eq!((event.exit_code, event.error_head), (Some(1), None));

        let event = parse_hook_payload_for("claude-code", &bytes, ALL_CAPTURE).unwrap();
        assert_eq!((event.exit_code, event.error_head), (None, None));

        raw["is_interrupt"] = json!(true);
        let event =
            parse_hook_payload_for("codex", &serde_json::to_vec(&raw).unwrap(), ALL_CAPTURE)
                .unwrap();
        assert_eq!((event.exit_code, event.error_head), (None, None));

        raw["is_interrupt"] = json!(false);
        raw["tool_response"] =
            json!("Exit code: 0\nOutput:\nError: example in successful output\n");
        let event =
            parse_hook_payload_for("codex", &serde_json::to_vec(&raw).unwrap(), ALL_CAPTURE)
                .unwrap();
        assert_eq!((event.exit_code, event.error_head), (Some(0), None));
    }

    #[test]
    fn live_codex_stop_message_obeys_prompt_capture() {
        let event = parse_hook_payload_for("codex", CODEX_STOP, ALL_CAPTURE).unwrap();
        assert_eq!(
            event.last_assistant_message.as_deref(),
            Some("`sample.txt` now says `hello`.")
        );

        let mut raw: Value = serde_json::from_slice(CODEX_STOP).unwrap();
        raw["last_assistant_message"] = json!(format!(
            "used ghp_abcdefghijklmnopqrstuvwxyz0123456789\n{}",
            "é".repeat(PROMPT_MAX_CHARS)
        ));
        let bytes = serde_json::to_vec(&raw).unwrap();
        let event = parse_hook_payload_for("codex", &bytes, ALL_CAPTURE).unwrap();
        let message = event.last_assistant_message.as_deref().unwrap();
        assert!(
            message.starts_with("used [redacted github token]\n"),
            "{message}"
        );
        assert_eq!(message.chars().count(), PROMPT_MAX_CHARS);
        assert!(event.truncated);

        let event = parse_hook_payload_for(
            "codex",
            &bytes,
            Capture {
                prompt: false,
                ..ALL_CAPTURE
            },
        )
        .unwrap();
        assert_eq!(event.last_assistant_message, None);
        assert!(!event.truncated);
        let wire = serde_json::to_string(&event).unwrap();
        assert!(!wire.contains("last_assistant_message"), "{wire}");

        raw["hook_event_name"] = json!("UserPromptSubmit");
        let event =
            parse_hook_payload_for("codex", &serde_json::to_vec(&raw).unwrap(), ALL_CAPTURE)
                .unwrap();
        assert_eq!(event.last_assistant_message, None);
    }
}
