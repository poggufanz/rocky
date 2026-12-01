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
//! and supported `PostToolUse` command results, the exit code and up to one
//! bounded, redacted error line survive. Completion error lines require an
//! explicit nonzero exit code. The tool-text marker drops the error line, and interrupts
//! drop both fields. `UserPromptSubmit.prompt` and Codex `Stop.last_assistant_message`
//! pass through [`bound_prompt`]: redacted, controls other than `\n` and `\t`
//! mapped to spaces, at most
//! [`PROMPT_MAX_CHARS`](crate::redact::PROMPT_MAX_CHARS) characters, and absent
//! when the `desk/cards-off` marker exists.

use std::sync::OnceLock;

use regex_lite::Regex;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Value, value::RawValue};

use crate::failure::{
    has_vendor_result_error, integer_code, is_command_tool, parse_command_failure,
    parse_vendor_command_failure, parse_vendor_command_result,
};
use crate::redact::{bound_prompt, bound_tool_text};

pub const STDIN_CAP: usize = 8 * 1024 * 1024;
pub const ID_CAP: usize = 256;
pub const PATH_CAP: usize = 4096;

/// Cursor reports a shell completion on both its native and keyed tool hooks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CursorShellEvent {
    AfterShellExecution,
    ToolCompletion,
}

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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cursor_shell_event: Option<CursorShellEvent>,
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

#[derive(Default, Deserialize)]
struct Raw<'a> {
    hook_event_name: Option<String>,
    #[serde(skip)]
    configured_event: Option<&'a str>,
    session_id: Option<String>,
    #[serde(default, deserialize_with = "string_or_ignored")]
    turn_id: Option<String>,
    #[serde(default, deserialize_with = "string_or_ignored")]
    prompt_id: Option<String>,
    #[serde(default, deserialize_with = "string_or_ignored")]
    generation_id: Option<String>,
    cwd: Option<String>,
    agent_id: Option<String>,
    agent_type: Option<String>,
    tool_name: Option<String>,
    tool_use_id: Option<String>,
    transcript_path: Option<String>,
    agent_transcript_path: Option<String>,
    notification_type: Option<String>,
    #[serde(borrow)]
    tool_input: Option<&'a RawValue>,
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

#[derive(Default, Deserialize)]
struct RawToolInput {
    file_path: Option<String>,
    notebook_path: Option<String>,
    #[serde(default, deserialize_with = "string_or_ignored")]
    path: Option<String>,
    #[serde(default, rename = "filePath", deserialize_with = "string_or_ignored")]
    camel_file_path: Option<String>,
    command: Option<Value>,
    cmd: Option<Value>,
    description: Option<Value>,
}

// Canonical fields in Raw take precedence when a vendor provides both forms.
#[derive(Deserialize)]
struct VendorFields<'a> {
    #[serde(
        alias = "hookEventName",
        alias = "eventName",
        alias = "event_name",
        alias = "hook"
    )]
    event: Option<String>,
    #[serde(rename = "hookName")]
    cline_event: Option<String>,
    parent_agent_id: Option<String>,
    #[serde(rename = "sessionId")]
    session_id: Option<String>,
    #[serde(default, rename = "agentId", deserialize_with = "string_or_ignored")]
    agent_id: Option<String>,
    #[serde(default, rename = "agentType", deserialize_with = "string_or_ignored")]
    agent_type: Option<String>,
    #[serde(
        default,
        rename = "transcriptPath",
        deserialize_with = "string_or_ignored"
    )]
    transcript_path: Option<String>,
    #[serde(default, deserialize_with = "string_or_ignored")]
    source: Option<String>,
    #[serde(default, rename = "stopReason", deserialize_with = "string_or_ignored")]
    stop_reason: Option<String>,
    conversation_id: Option<String>,
    #[serde(alias = "taskId")]
    task_id: Option<String>,
    #[serde(rename = "toolName", alias = "tool")]
    tool_name: Option<String>,
    #[serde(rename = "toolUseId", alias = "toolCallId")]
    tool_use_id: Option<String>,
    #[serde(borrow, alias = "workspaceRoots")]
    workspace_roots: Option<&'a RawValue>,
    #[serde(borrow, rename = "toolArgs", alias = "toolInput")]
    tool_input: Option<&'a RawValue>,
    #[serde(
        borrow,
        rename = "toolResult",
        alias = "tool_result",
        alias = "tool_output"
    )]
    tool_response: Option<&'a RawValue>,
    #[serde(borrow)]
    tool_call: Option<&'a RawValue>,
    #[serde(borrow, rename = "userPromptSubmit")]
    cline_prompt: Option<&'a RawValue>,
    #[serde(default, deserialize_with = "string_or_ignored")]
    error_message: Option<String>,
    #[serde(default, deserialize_with = "string_or_ignored")]
    status: Option<String>,
    #[serde(borrow, rename = "exitCode")]
    exit_code: Option<&'a RawValue>,
    command: Option<Value>,
    #[serde(alias = "filePath")]
    file_path: Option<String>,
}

#[derive(Default, Deserialize)]
struct ClineToolCall<'a> {
    id: Option<String>,
    name: Option<String>,
    #[serde(borrow)]
    input: Option<&'a RawValue>,
    error: Option<String>,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct AntigravityFields {
    conversation_id: Option<String>,
    workspace_paths: Option<Vec<String>>,
    step_idx: Option<u64>,
    tool_call: Option<AntigravityToolCall>,
    termination_reason: Option<String>,
}

#[derive(Default, Deserialize)]
struct AntigravityToolCall {
    name: Option<String>,
    args: Option<AntigravityToolArgs>,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "PascalCase")]
struct AntigravityToolArgs {
    cwd: Option<String>,
    command_line: Option<Value>,
    target_file: Option<String>,
}

#[derive(Deserialize)]
struct ClinePrompt {
    prompt: Option<Value>,
}

#[derive(Deserialize)]
struct ResultFields<'a> {
    #[serde(borrow)]
    exit_code: Option<&'a RawValue>,
    #[serde(borrow)]
    metadata: Option<&'a RawValue>,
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

enum HarnessWireFamily {
    ClaudeJson,
    GeminiJson,
    FlatJson,
    PluginNormalized,
    Generic,
}

impl HarnessWireFamily {
    fn for_harness(harness: &str) -> Self {
        match harness {
            "claude-code" | "codex" | "droid" | "auggie" | "openclaude" | "charm" => {
                Self::ClaudeJson
            }
            "gemini-cli" | "antigravity" | "qwen-code" => Self::GeminiJson,
            "cursor" | "devin" | "vscode" | "copilot-cli" | "cline" | "kilocode" | "kiro"
            | "rovo-dev" => Self::FlatJson,
            "opencode" | "pi" | "omp" => Self::PluginNormalized,
            _ => Self::Generic,
        }
    }
}

#[derive(PartialEq)]
enum Dialect {
    Claude,
    Codex,
    Cursor,
    Vendor,
    Plugin,
}

pub fn parse_hook_payload_for(
    harness: &str,
    bytes: &[u8],
    capture: Capture,
) -> Result<HookEvent, DropReason> {
    parse_hook_payload_for_with_event(harness, bytes, capture, None)
}

/// Uses the configured event name as a fallback for payloads without one.
pub fn parse_hook_payload_for_with_event(
    harness: &str,
    bytes: &[u8],
    capture: Capture,
    configured_event: Option<&str>,
) -> Result<HookEvent, DropReason> {
    if bytes.len() > STDIN_CAP {
        return Err(DropReason::Oversize);
    }
    let family = HarnessWireFamily::for_harness(harness);
    if matches!(family, HarnessWireFamily::PluginNormalized) {
        return parse_plugin_normalized(bytes, capture);
    }
    let mut raw: Raw<'_> = serde_json::from_slice(bytes).map_err(|_| DropReason::Parse)?;
    raw.configured_event = configured_event.filter(|event| !event.is_empty());
    match family {
        HarnessWireFamily::ClaudeJson => parse_claude_family(harness, raw, capture),
        HarnessWireFamily::GeminiJson => parse_gemini_family(harness, raw, bytes, capture),
        HarnessWireFamily::FlatJson => parse_flat_family(harness, raw, bytes, capture),
        HarnessWireFamily::Generic => parse_generic_family(raw, capture),
        HarnessWireFamily::PluginNormalized => unreachable!(),
    }
}

fn parse_claude_family(
    harness: &str,
    raw: Raw<'_>,
    capture: Capture,
) -> Result<HookEvent, DropReason> {
    let dialect = match harness {
        "claude-code" => Dialect::Claude,
        "codex" => Dialect::Codex,
        _ => Dialect::Vendor,
    };
    let input = raw
        .tool_input
        .map(|input| serde_json::from_str(input.get()))
        .transpose()
        .map_err(|_| DropReason::Parse)?
        .unwrap_or_default();
    project_hook(raw, input, capture, dialect)
}

fn parse_gemini_family(
    harness: &str,
    raw: Raw<'_>,
    bytes: &[u8],
    capture: Capture,
) -> Result<HookEvent, DropReason> {
    let failed = raw.tool_response.is_some_and(has_vendor_result_error);
    parse_vendor_family(harness, raw, bytes, capture, |name| match name {
        "BeforeAgent" => "UserPromptSubmit",
        "BeforeTool" => "PreToolUse",
        "AfterTool" if failed => "PostToolUseFailure",
        "AfterTool" => "PostToolUse",
        "AfterToolFailure" => "PostToolUseFailure",
        "AfterAgent" => "Stop",
        _ => name,
    })
}

fn parse_flat_family(
    harness: &str,
    raw: Raw<'_>,
    bytes: &[u8],
    capture: Capture,
) -> Result<HookEvent, DropReason> {
    parse_vendor_family(harness, raw, bytes, capture, |name| match name {
        "sessionStart" | "TaskStart" | "agent_start" | "agent_resume" => "SessionStart",
        "beforeSubmitPrompt" | "userPromptSubmit" | "userPromptSubmitted" | "prompt_submit" => {
            "UserPromptSubmit"
        }
        "preToolUse" | "beforeShellExecution" | "tool_call" => "PreToolUse",
        "postToolUse"
        | "afterShellExecution"
        | "afterFileEdit"
        | "PostFileSave"
        | "tool_result" => "PostToolUse",
        "postToolUseFailure" => "PostToolUseFailure",
        "stop" | "agentStop" | "AgentStop" | "TaskComplete" | "TaskCancel" | "agent_end" => "Stop",
        "agent_error" => "StopFailure",
        "subagentStart" => "SubagentStart",
        "subagentStop" => "SubagentStop",
        "interrupt" | "agent_abort" => "Interrupt",
        "sessionEnd" | "session_shutdown" => "SessionEnd",
        _ => name,
    })
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PluginFields<'a> {
    event_name: Option<String>,
    session_id: Option<String>,
    #[serde(rename = "hook_event_name")]
    legacy_event_name: Option<String>,
    #[serde(rename = "session_id")]
    legacy_session_id: Option<String>,
    turn_id: Option<String>,
    cwd: Option<String>,
    tool_name: Option<String>,
    tool_use_id: Option<String>,
    command: Option<String>,
    file_path: Option<String>,
    #[serde(borrow)]
    exit_code: Option<&'a RawValue>,
    error_head: Option<String>,
}

fn parse_plugin_normalized(bytes: &[u8], capture: Capture) -> Result<HookEvent, DropReason> {
    let plugin: PluginFields<'_> = serde_json::from_slice(bytes).map_err(|_| DropReason::Parse)?;
    let name = plugin
        .event_name
        .or(plugin.legacy_event_name)
        .ok_or(DropReason::Parse)?;
    if !matches!(
        name.as_str(),
        "PreToolUse"
            | "PostToolUse"
            | "PostToolUseFailure"
            | "UserPromptSubmit"
            | "Stop"
            | "StopFailure"
            | "SessionStart"
            | "SessionEnd"
    ) {
        return Err(DropReason::Parse);
    }
    let tool = plugin.tool_name.map(|tool| match tool.as_str() {
        "edit" => "Edit".to_owned(),
        "write" => "Write".to_owned(),
        "multiedit" => "MultiEdit".to_owned(),
        _ => tool,
    });
    let result = matches!(name.as_str(), "PostToolUse" | "PostToolUseFailure");
    let edit =
        name == "PostToolUse" && matches!(tool.as_deref(), Some("Edit" | "Write" | "MultiEdit"));
    let shell = result
        && tool.as_deref().is_some_and(|tool| {
            is_command_tool(tool) || matches!(tool, "bash" | "powershell" | "shell")
        });
    let input = RawToolInput {
        file_path: plugin.file_path.filter(|_| edit),
        command: plugin.command.filter(|_| shell).map(Value::String),
        ..RawToolInput::default()
    };
    let raw = Raw {
        hook_event_name: Some(name),
        session_id: plugin
            .session_id
            .or(plugin.legacy_session_id)
            .filter(|id| !id.is_empty()),
        turn_id: plugin.turn_id,
        cwd: plugin.cwd,
        tool_name: tool,
        tool_use_id: plugin.tool_use_id,
        exit_code: plugin.exit_code.filter(|_| shell),
        error: plugin.error_head.filter(|_| shell).map(Value::String),
        ..Raw::default()
    };
    project_hook(raw, input, capture, Dialect::Plugin)
}

fn parse_generic_family(raw: Raw<'_>, capture: Capture) -> Result<HookEvent, DropReason> {
    let input = raw
        .tool_input
        .and_then(vendor_tool_input)
        .unwrap_or_default();
    project_hook(raw, input, capture, Dialect::Vendor)
}

fn vendor_tool_input(input: &RawValue) -> Option<RawToolInput> {
    if input.get().starts_with('"') {
        let json: String = serde_json::from_str(input.get()).ok()?;
        serde_json::from_str(&json).ok()
    } else {
        serde_json::from_str(input.get()).ok()
    }
}

fn infer_copilot_event(raw: &Raw<'_>, vendor: &VendorFields<'_>) -> Option<&'static str> {
    vendor.session_id.as_ref()?;
    if vendor.tool_name.is_some() {
        return Some(if raw.error.as_ref().is_some_and(Value::is_string) {
            "PostToolUseFailure"
        } else if vendor.tool_response.is_some() {
            "PostToolUse"
        } else {
            "PreToolUse"
        });
    }
    match (vendor.stop_reason.as_deref(), vendor.source.as_deref()) {
        (Some("end_turn"), _) if vendor.agent_id.is_some() || raw.agent_id.is_some() => {
            Some("SubagentStop")
        }
        (Some("end_turn"), _) => Some("Stop"),
        (_, Some("startup" | "resume" | "new")) => Some("SessionStart"),
        _ => None,
    }
}

fn parse_vendor_family<'a>(
    harness: &str,
    mut raw: Raw<'a>,
    bytes: &'a [u8],
    capture: Capture,
    event_name: impl FnOnce(&str) -> &str,
) -> Result<HookEvent, DropReason> {
    let vendor: VendorFields<'_> = serde_json::from_slice(bytes).map_err(|_| DropReason::Parse)?;
    let is_antigravity = harness == "antigravity";
    let antigravity: AntigravityFields = if is_antigravity {
        serde_json::from_slice(bytes).map_err(|_| DropReason::Parse)?
    } else {
        AntigravityFields::default()
    };
    let original_name = raw
        .configured_event
        .filter(|_| is_antigravity)
        .or(raw.hook_event_name.as_deref())
        .or(vendor.event.as_deref())
        .or(vendor.cline_event.as_deref())
        .or(raw.configured_event)
        .or_else(|| {
            if harness == "copilot-cli" {
                infer_copilot_event(&raw, &vendor)
            } else {
                None
            }
        })
        .ok_or(DropReason::Parse)?;
    let cline_tool = match original_name {
        "tool_call" => vendor.tool_call,
        "tool_result" => vendor.tool_response,
        _ => None,
    }
    .and_then(|tool| serde_json::from_str::<ClineToolCall<'_>>(tool.get()).ok())
    .unwrap_or_default();
    let normalized = match (harness, original_name, vendor.status.as_deref()) {
        ("antigravity", "Stop", _)
            if antigravity.termination_reason.as_deref() == Some("error") =>
        {
            "StopFailure"
        }
        ("antigravity", "PostToolUse", _)
            if raw
                .error
                .as_ref()
                .and_then(Value::as_str)
                .is_some_and(|error| !error.is_empty()) =>
        {
            "PostToolUseFailure"
        }
        ("cursor", "stop" | "Stop", Some("aborted")) => "Interrupt",
        ("cursor", "stop" | "Stop", Some("error")) => "StopFailure",
        (_, "tool_result", _) if cline_tool.error.is_some() => "PostToolUseFailure",
        _ => event_name(original_name),
    };
    let cursor_diagnostic = capture.tool_text
        && raw.is_interrupt != Some(true)
        && harness == "cursor"
        && normalized == "PostToolUseFailure";
    let cursor_shell_event = match (harness, original_name) {
        ("cursor", "afterShellExecution") => Some(CursorShellEvent::AfterShellExecution),
        ("cursor", "postToolUse" | "postToolUseFailure" | "PostToolUse" | "PostToolUseFailure") => {
            Some(CursorShellEvent::ToolCompletion)
        }
        _ => None,
    };
    raw.agent_id = raw.agent_id.or(vendor.agent_id);
    raw.agent_type = raw.agent_type.or(vendor.agent_type);
    raw.transcript_path = raw.transcript_path.or(vendor.transcript_path);
    if matches!(harness, "cline" | "kilocode")
        && vendor.cline_event.is_some()
        && vendor.parent_agent_id.is_none()
    {
        raw.agent_id = None;
    }
    if original_name == "prompt_submit" {
        raw.prompt = raw.prompt.or_else(|| {
            serde_json::from_str::<ClinePrompt>(vendor.cline_prompt?.get())
                .ok()?
                .prompt
        });
    }
    raw.session_id = raw
        .session_id
        .or(vendor.session_id)
        .or(vendor.conversation_id)
        .or(antigravity.conversation_id)
        .or(vendor.task_id);
    let antigravity_tool = antigravity.tool_call.unwrap_or_default();
    let antigravity_args = antigravity_tool.args.unwrap_or_default();
    raw.cwd = raw.cwd.or_else(|| {
        if let Some(cwd) = antigravity_args.cwd.or_else(|| {
            let [root] = antigravity.workspace_paths?.try_into().ok()?;
            Some(root)
        }) {
            return Some(cwd);
        }
        let [root] = serde_json::from_str::<[String; 1]>(vendor.workspace_roots?.get()).ok()?;
        Some(root)
    });
    raw.tool_name = raw
        .tool_name
        .or(vendor.tool_name)
        .or(cline_tool.name)
        .or_else(|| match antigravity_tool.name.as_deref() {
            Some("write_to_file") => Some("Write".to_owned()),
            Some("replace_file_content" | "multi_replace_file_content") => Some("Edit".to_owned()),
            _ => antigravity_tool.name,
        })
        .or_else(|| match original_name {
            "beforeShellExecution" | "afterShellExecution" => Some("Bash".to_owned()),
            "afterFileEdit" | "PostFileSave" => Some("Edit".to_owned()),
            _ => None,
        });
    raw.tool_use_id = raw
        .tool_use_id
        .or(vendor.tool_use_id)
        .or(cline_tool.id)
        .or_else(|| antigravity.step_idx.map(|step| format!("step-{step}")));
    raw.tool_response = raw.tool_response.or(vendor.tool_response);
    raw.exit_code = raw.exit_code.or(vendor.exit_code);
    let mut input = raw
        .tool_input
        .or(vendor.tool_input)
        .or(cline_tool.input)
        .and_then(vendor_tool_input)
        .unwrap_or_default();
    input.command = input.command.or(vendor.command);
    if is_antigravity && raw.tool_name.as_deref() == Some("run_command") {
        input.command = input.command.or(antigravity_args.command_line);
    }
    input.file_path = input.file_path.or(vendor.file_path);
    if is_antigravity
        && normalized == "PostToolUse"
        && matches!(raw.tool_name.as_deref(), Some("Write" | "Edit"))
    {
        input.file_path = input.file_path.or(antigravity_args.target_file);
    }
    raw.hook_event_name = Some(normalized.to_owned());
    let dialect = if harness == "cursor" {
        Dialect::Cursor
    } else {
        Dialect::Vendor
    };
    let mut event = project_hook(raw, input, capture, dialect)?;
    if event.tool_name.as_deref().is_some_and(is_command_tool) {
        event.cursor_shell_event = cursor_shell_event;
    }
    if cursor_diagnostic && event.error_head.is_none() {
        let line = vendor
            .error_message
            .as_deref()
            .and_then(|text| text.lines().find(|line| !line.trim().is_empty()));
        event.error_head = bound_text(line, &mut event.truncated, bound_tool_text);
    }
    Ok(event)
}

fn project_hook(
    mut raw: Raw<'_>,
    input: RawToolInput,
    capture: Capture,
    dialect: Dialect,
) -> Result<HookEvent, DropReason> {
    let name = raw
        .hook_event_name
        .or_else(|| raw.configured_event.map(str::to_owned))
        .ok_or(DropReason::Parse)?;
    let session_id = raw.session_id.ok_or(DropReason::Parse)?;
    let codex = dialect == Dialect::Codex;
    let vendor = matches!(dialect, Dialect::Cursor | Dialect::Vendor | Dialect::Plugin);
    let turn_id = match dialect {
        Dialect::Claude => raw.prompt_id,
        Dialect::Cursor => raw.generation_id,
        Dialect::Codex | Dialect::Plugin => raw.turn_id,
        Dialect::Vendor => None,
    };
    if vendor && let Some(tool) = &mut raw.tool_name {
        let canonical = match tool.as_str() {
            "write_file" => Some("Write"),
            "replace" | "edit_file" | "str_replace_editor" => Some("Edit"),
            "bash" | "run_shell_command" | "Shell" | "shell" | "execute" | "Execute"
            | "terminal" | "run_command" | "run_commands" => Some("Bash"),
            "powershell" => Some("PowerShell"),
            _ => None,
        };
        if let Some(canonical) = canonical
            && canonical != tool
        {
            *tool = canonical.to_owned();
        }
    }
    let mut truncated = false;
    let command_tool = raw.tool_name.as_deref().is_some_and(is_command_tool);
    let patch_tool = raw.tool_name.as_deref() == Some("apply_patch");
    let target_path = input.file_path.or(input.notebook_path).or_else(|| {
        if vendor {
            input.path.or(input.camel_file_path)
        } else {
            None
        }
    });
    let command = input.command.as_ref().and_then(Value::as_str).or_else(|| {
        if (codex || vendor) && command_tool {
            input.cmd.as_ref().and_then(Value::as_str)
        } else {
            None
        }
    });
    let description = input.description.as_ref().and_then(Value::as_str);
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
    let prompt = if capture.prompt && name == "UserPromptSubmit" {
        bound_text(
            raw.prompt.as_ref().and_then(Value::as_str),
            &mut truncated,
            bound_prompt,
        )
    } else {
        None
    };
    let last_assistant_message = if codex && capture.prompt && name == "Stop" {
        bound_text(
            raw.last_assistant_message.as_deref(),
            &mut truncated,
            bound_prompt,
        )
    } else {
        None
    };
    let codex_result = codex && name == "PostToolUse";
    let vendor_result = vendor && matches!(name.as_str(), "PostToolUse" | "PostToolUseFailure");
    let response_text = raw
        .tool_response
        .filter(|response| {
            codex_result && (command_tool || patch_tool) && response.get().starts_with('"')
        })
        .and_then(|response| serde_json::from_str::<String>(response.get()).ok());
    let failure = match name.as_str() {
        "PostToolUseFailure" => raw.error.as_ref().and_then(Value::as_str),
        "PostToolUse" if codex_result => response_text.as_deref(),
        _ => None,
    };
    let (exit_code, error_head) = if raw.is_interrupt != Some(true)
        && (command_tool || ((codex_result || vendor_result) && patch_tool))
    {
        let keep_text = command_tool && capture.tool_text;
        let (text_code, head) = failure
            .map(|text| {
                if vendor {
                    parse_vendor_command_failure(text, keep_text)
                } else {
                    parse_command_failure(text, keep_text)
                }
            })
            .unwrap_or_default();
        if vendor_result {
            let (result_code, result_head) = raw
                .tool_response
                .map(|result| parse_vendor_command_result(result, keep_text))
                .unwrap_or_default();
            (
                raw.exit_code
                    .and_then(integer_code)
                    .or(result_code)
                    .or(text_code),
                head.or(result_head),
            )
        } else if codex_result {
            (
                raw.exit_code
                    .and_then(integer_code)
                    .or_else(|| raw.tool_response.and_then(structured_exit_code))
                    .or(text_code),
                head,
            )
        } else {
            (text_code, head)
        }
    } else {
        (None, None)
    };
    let completion = codex_result || (vendor_result && name == "PostToolUse");
    let error_head = error_head.filter(|_| !completion || exit_code.is_some_and(|code| code != 0));
    Ok(HookEvent {
        hook_event_name: cut(name, ID_CAP, &mut truncated),
        session_id: cut(session_id, ID_CAP, &mut truncated),
        turn_id: cut_opt(turn_id.filter(|id| !id.is_empty()), ID_CAP, &mut truncated),
        cwd: cut_opt(raw.cwd, PATH_CAP, &mut truncated),
        agent_id: cut_opt(raw.agent_id, ID_CAP, &mut truncated),
        agent_type: cut_opt(raw.agent_type, ID_CAP, &mut truncated),
        tool_name: cut_opt(raw.tool_name, ID_CAP, &mut truncated),
        tool_use_id: cut_opt(raw.tool_use_id, ID_CAP, &mut truncated),
        cursor_shell_event: None,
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
    use crate::hook::{Capture, DropReason, ID_CAP, PATH_CAP, STDIN_CAP, parse_hook_payload};
    use crate::redact::{PROMPT_MAX_CHARS, TOOL_TEXT_MAX_CHARS};
    use serde_json::{Value, json};

    const ALL_CAPTURE: Capture = Capture {
        tool_text: true,
        prompt: true,
    };

    fn parse(harness: &str, json: Value, capture: Capture) -> super::HookEvent {
        parse_hook_payload_for(harness, &serde_json::to_vec(&json).unwrap(), capture).unwrap()
    }

    #[test]
    fn plugin_harnesses_accept_wrap_and_plugin_lifecycle_payloads() {
        for harness in ["opencode", "pi", "omp"] {
            for name in ["SessionStart", "Stop"] {
                for payload in [
                    json!({"hook_event_name": name, "session_id": "wrap_session"}),
                    json!({"eventName": name, "sessionId": "wrap_session"}),
                    json!({"eventName": name, "sessionId": "wrap_session", "hook_event_name": name, "session_id": "wrap_session"}),
                ] {
                    let event = parse(harness, payload, ALL_CAPTURE);
                    assert_eq!(event.hook_event_name, name);
                    assert_eq!(event.session_id, "wrap_session");
                }
            }
        }
    }

    #[test]
    fn claude_family_preserves_existing_tool_names_and_normalizes_vendor_tools() {
        let event =
            json!({"hook_event_name":"PreToolUse", "session_id":"s", "tool_name":"exec_command"});
        for harness in ["claude-code", "codex"] {
            assert_eq!(
                parse(harness, event.clone(), ALL_CAPTURE)
                    .tool_name
                    .as_deref(),
                Some("exec_command")
            );
        }
        for (native, expected) in [
            ("Execute", "Bash"),
            ("write_file", "Write"),
            ("replace", "Edit"),
            ("edit_file", "Edit"),
            ("str_replace_editor", "Edit"),
            ("apply_patch", "apply_patch"),
        ] {
            let mut event = event.clone();
            event["tool_name"] = json!(native);
            assert_eq!(
                parse("droid", event, ALL_CAPTURE).tool_name.as_deref(),
                Some(expected),
                "{native}"
            );
        }
    }

    #[test]
    fn gemini_family_normalizes_events_and_redacts_prompt_and_tool_text() {
        for (native, expected) in [
            ("SessionStart", "SessionStart"),
            ("BeforeAgent", "UserPromptSubmit"),
            ("BeforeTool", "PreToolUse"),
            ("AfterTool", "PostToolUse"),
            ("AfterToolFailure", "PostToolUseFailure"),
            ("AfterAgent", "Stop"),
            ("Interrupt", "Interrupt"),
            ("SessionEnd", "SessionEnd"),
        ] {
            let raw = json!({
                "hookEventName": native, "sessionId": "s", "toolName": "run_shell_command",
                "tool_input": {"command":"curl -H 'Authorization: Bearer abcdefghijklmnop' https://example.test"},
                "prompt":"use ghp_abcdefghijklmnopqrstuvwxyz0123456789 now",
            });
            for harness in ["gemini-cli", "antigravity", "qwen-code"] {
                let event = parse(harness, raw.clone(), ALL_CAPTURE);
                assert_eq!(event.hook_event_name, expected);
                assert_eq!(event.tool_name.as_deref(), Some("Bash"));
                assert!(
                    !event
                        .command
                        .as_deref()
                        .unwrap()
                        .contains("abcdefghijklmnop")
                );
                assert_eq!(event.prompt.is_some(), expected == "UserPromptSubmit");
                if let Some(prompt) = event.prompt {
                    assert!(prompt.contains("[redacted github token]"));
                }
            }
        }
    }

    #[test]
    fn flat_family_accepts_native_envelopes() {
        for (harness, raw, expected_name, expected_session) in [
            (
                "cursor",
                json!({"hook_event_name":"sessionStart", "conversation_id":"c", "workspace_roots":["/repo"]}),
                "SessionStart",
                "c",
            ),
            (
                "copilot-cli",
                json!({"sessionId":"c", "timestamp":1768473000000_i64, "cwd":"/repo", "toolName":"bash", "toolArgs":"{\"command\":\"echo hello\"}"}),
                "PreToolUse",
                "c",
            ),
            (
                "cline",
                json!({"hookName":"agent_start", "clineVersion":"1.0.0", "timestamp":"2026-01-15T10:30:00Z", "taskId":"c", "workspaceRoots":["/repo"], "userId":"user", "agent_id":"root", "parent_agent_id":null}),
                "SessionStart",
                "c",
            ),
            (
                "devin",
                json!({"hook_event_name":"PostToolUse", "event":"stop", "session_id":"native", "sessionId":"alternate"}),
                "PostToolUse",
                "native",
            ),
        ] {
            let event = parse(harness, raw, ALL_CAPTURE);
            assert_eq!(event.hook_event_name, expected_name);
            assert_eq!(event.session_id, expected_session);
            if matches!(harness, "cursor" | "cline") {
                assert_eq!(event.cwd.as_deref(), Some("/repo"));
                assert_eq!(event.agent_id, None);
            } else if harness == "copilot-cli" {
                assert_eq!(event.tool_name.as_deref(), Some("Bash"));
                assert_eq!(event.command.as_deref(), Some("echo hello"));
                assert_eq!(event.tool_use_id, None);
            }
        }
    }

    #[test]
    fn copilot_native_tool_hooks_infer_phase_only_when_unnamed() {
        let pre = json!({"sessionId":"s", "timestamp":1768473000000_i64, "cwd":"/repo", "toolName":"bash", "toolArgs":{"command":"node --version"}});
        let mut post = pre.clone();
        post["toolResult"] =
            json!({"resultType":"success", "textResultForLlm":"Exit code: 7\nerror: example"});
        let mut failed = pre;
        failed["error"] = json!("command timed out");
        for (raw, expected) in [
            (post, "PostToolUse"),
            (failed, "PostToolUseFailure"),
            (
                json!({"hookEventName":"PreToolUse", "sessionId":"s", "toolName":"bash", "error":"extra field"}),
                "PreToolUse",
            ),
            (
                json!({"hook_event_name":"PreToolUse", "session_id":"s", "tool_name":"Bash", "tool_input":{"command":"node --version"}}),
                "PreToolUse",
            ),
            (
                json!({"hook_event_name":"PostToolUse", "session_id":"s", "tool_name":"Bash", "tool_result":{"result_type":"success","text_result_for_llm":"Exit code: 7\nerror: example"}}),
                "PostToolUse",
            ),
        ] {
            let event = parse("copilot-cli", raw, ALL_CAPTURE);
            assert_eq!(event.hook_event_name, expected);
            assert_eq!(event.exit_code, None);
            if expected == "PostToolUse" {
                assert_eq!(event.error_head, None);
            }
        }
    }

    #[test]
    fn lowercase_bash_is_a_vendor_only_command_alias() {
        let raw = json!({
            "hook_event_name": "PostToolUseFailure", "session_id": "s",
            "tool_name": "bash", "error": "Exit code: 2\nerror: command failed",
        });
        for harness in ["claude-code", "codex"] {
            let event = parse(harness, raw.clone(), ALL_CAPTURE);
            assert_eq!(event.tool_name.as_deref(), Some("bash"), "{harness}");
            assert_eq!(
                (event.exit_code, event.error_head),
                (None, None),
                "{harness}"
            );
        }
        let event = parse("droid", raw, ALL_CAPTURE);
        assert_eq!(event.tool_name.as_deref(), Some("Bash"));
        assert_eq!(event.exit_code, Some(2));
        assert_eq!(event.error_head.as_deref(), Some("error: command failed"));
    }

    #[test]
    fn vendor_shell_results_keep_only_bounded_redacted_failure_evidence() {
        for (harness, raw) in [
            (
                "gemini-cli",
                json!({"hook_event_name":"AfterTool", "session_id":"s", "tool_name":"run_shell_command", "tool_response":{"llmContent":"Output: some output\nerror: ghp_abcdefghijklmnopqrstuvwxyz0123456789\nExit Code: 7\nProcess Group PGID: 12"}}),
            ),
            (
                "cursor",
                json!({"hook_event_name":"postToolUse", "conversation_id":"s", "tool_name":"Shell", "tool_output":"{\"exitCode\":7,\"stderr\":\"error: ghp_abcdefghijklmnopqrstuvwxyz0123456789\",\"stdout\":\"PRIVATE_OUTPUT\"}"}),
            ),
            (
                "copilot-cli",
                json!({"event":"postToolUse", "sessionId":"s", "toolName":"powershell", "toolResult":{"textResultForLlm":"Exit code: 7\nerror: ghp_abcdefghijklmnopqrstuvwxyz0123456789"}}),
            ),
            (
                "generic",
                json!({"hook_event_name":"PostToolUseFailure", "session_id":"s", "tool_name":"terminal", "exit_code":7, "error":"error: ghp_abcdefghijklmnopqrstuvwxyz0123456789"}),
            ),
        ] {
            let event = parse(harness, raw.clone(), ALL_CAPTURE);
            assert_eq!(event.exit_code, Some(7), "{harness}");
            assert_eq!(
                event.error_head.as_deref(),
                Some("error: [redacted github token]"),
                "{harness}"
            );
            assert!(
                !serde_json::to_string(&event)
                    .unwrap()
                    .contains("PRIVATE_OUTPUT")
            );

            let off = Capture {
                tool_text: false,
                prompt: false,
            };
            let event = parse(harness, raw.clone(), off);
            assert_eq!(
                (event.exit_code, event.error_head),
                (Some(7), None),
                "{harness}"
            );

            let mut interrupted = raw;
            interrupted["is_interrupt"] = json!(true);
            let event = parse(harness, interrupted, ALL_CAPTURE);
            assert_eq!(
                (event.exit_code, event.error_head),
                (None, None),
                "{harness}"
            );
        }
    }

    #[test]
    fn successful_or_unknown_vendor_completion_does_not_retain_output() {
        for exit_code in [json!(0), Value::Null, json!("7"), json!(1i64 << 32)] {
            let raw = json!({
                "hook_event_name":"afterShellExecution", "conversation_id":"s", "command":"echo hi",
                "exitCode":exit_code, "output":"Exit code: 7\nerror: example",
            });
            let event = parse("cursor", raw, ALL_CAPTURE);
            assert_eq!(event.hook_event_name, "PostToolUse");
            assert_eq!(event.tool_name.as_deref(), Some("Bash"));
            assert_eq!(event.command.as_deref(), Some("echo hi"));
            assert_eq!(event.exit_code, (exit_code == json!(0)).then_some(0));
            assert_eq!(event.error_head, None);
        }
        let native = json!({"hook_event_name":"afterShellExecution", "conversation_id":"s", "command":"echo hi", "duration":12, "sandbox":false, "output":"{\"exitCode\":7,\"stderr\":\"error: example\"}"});
        let event = parse("cursor", native, ALL_CAPTURE);
        assert_eq!((event.exit_code, event.error_head), (None, None));
    }

    #[test]
    fn cursor_shell_completion_identity_survives_spool_serialization() {
        use super::{CursorShellEvent, HookEvent};

        for (name, expected) in [
            ("afterShellExecution", CursorShellEvent::AfterShellExecution),
            ("postToolUse", CursorShellEvent::ToolCompletion),
            ("postToolUseFailure", CursorShellEvent::ToolCompletion),
        ] {
            let raw = json!({"hook_event_name":name,"conversation_id":"s","tool_name":"Shell"});
            let event = parse("cursor", raw, ALL_CAPTURE);
            assert_eq!(event.cursor_shell_event, Some(expected));
            let wire = serde_json::to_vec(&event).unwrap();
            assert_eq!(serde_json::from_slice::<HookEvent>(&wire).unwrap(), event);
        }
        let old = serde_json::from_value::<HookEvent>(
            json!({"hook_event_name":"PostToolUse","session_id":"s","tool_name":"Bash"}),
        )
        .unwrap();
        assert_eq!(old.cursor_shell_event, None);
        assert!(
            serde_json::to_value(old)
                .unwrap()
                .get("cursor_shell_event")
                .is_none()
        );
    }

    #[test]
    fn cursor_failure_diagnostic_is_bounded_redacted_and_gated() {
        let mut raw = json!({
            "hook_event_name":"postToolUseFailure", "conversation_id":"s", "tool_name":"Shell", "tool_use_id":"t",
            "error_message":format!("error: ghp_abcdefghijklmnopqrstuvwxyz0123456789 {}\nPRIVATE_SECOND_LINE", "é".repeat(250)),
            "failure_type":"timeout", "is_interrupt":false,
        });
        let event = parse("cursor", raw.clone(), ALL_CAPTURE);
        assert_eq!(event.hook_event_name, "PostToolUseFailure");
        assert_eq!(event.exit_code, None);
        assert!(event.truncated);
        let head = event.error_head.unwrap();
        assert!(head.starts_with("error: [redacted github token]"));
        assert_eq!(head.chars().count(), TOOL_TEXT_MAX_CHARS);
        assert!(!head.contains("PRIVATE_SECOND_LINE"));

        raw["error_message"] = json!("Exit code: 7");
        let event = parse("cursor", raw.clone(), ALL_CAPTURE);
        assert_eq!(event.exit_code, None);
        assert_eq!(event.error_head.as_deref(), Some("Exit code: 7"));
        let off = Capture {
            tool_text: false,
            prompt: true,
        };
        assert_eq!(parse("cursor", raw.clone(), off).error_head, None);
        raw["is_interrupt"] = json!(true);
        assert_eq!(parse("cursor", raw, ALL_CAPTURE).error_head, None);
    }

    #[test]
    fn codex_does_not_treat_vendor_exit_spelling_as_a_result() {
        let raw = json!({
            "hook_event_name":"PostToolUse", "session_id":"s", "tool_name":"exec_command",
            "tool_response":"Exit Code: 7\nerror: example",
        });
        let legacy = parse("codex", raw.clone(), ALL_CAPTURE);
        assert_eq!((legacy.exit_code, legacy.error_head), (None, None));
        let vendor = parse("generic", raw, ALL_CAPTURE);
        assert_eq!(
            (vendor.exit_code, vendor.error_head.as_deref()),
            (Some(7), Some("error: example"))
        );
    }

    #[test]
    fn generic_lifecycle_accepts_canonical_fields_and_preserves_caps() {
        for harness in ["generic", "custom-wrapper"] {
            for name in [
                "SessionStart",
                "UserPromptSubmit",
                "PreToolUse",
                "PostToolUse",
                "PostToolUseFailure",
                "Stop",
                "Interrupt",
                "SessionEnd",
            ] {
                let event = parse(
                    harness,
                    json!({
                        "hook_event_name":name, "session_id":"x".repeat(ID_CAP + 1),
                        "cwd":"é".repeat(PATH_CAP), "optional":{"private":"omit"}, "tool_input":false,
                    }),
                    ALL_CAPTURE,
                );
                assert_eq!(event.hook_event_name, name);
                assert_eq!(event.session_id.len(), ID_CAP);
                assert_eq!(event.cwd.as_deref().unwrap().len(), PATH_CAP);
                assert!(event.truncated);
                assert!(!serde_json::to_string(&event).unwrap().contains("omit"));
            }
        }
        assert_eq!(
            parse_hook_payload_for("generic", br#"{"hook_event_name":"Stop"}"#, ALL_CAPTURE),
            Err(DropReason::Parse)
        );
        assert_eq!(
            parse_hook_payload_for("generic", &vec![b' '; STDIN_CAP + 1], ALL_CAPTURE),
            Err(DropReason::Oversize)
        );
    }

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
