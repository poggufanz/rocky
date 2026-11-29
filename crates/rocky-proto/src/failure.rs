//! Command failure parsing for hook events.

use std::sync::OnceLock;

use regex_lite::Regex;
use serde::Deserialize;
use serde_json::value::RawValue;

use crate::redact::bound_tool_text;

/// Maximum bytes of raw `error` text inspected for exit code and head line.
pub const ERROR_SCAN_BYTES: usize = 16 * 1024;

const SIGNAL_PATTERN: &str = "(?i)error|exception|fail|fatal|cannot|unable|not found|missing|denied|refused|invalid|unexpected|undefined|panic|traceback";

/// Lines that name one failing check (assertion marks, TAP `not ok`, expected/actual,
/// panics). Preferred over `SIGNAL_PATTERN`, which also matches runner summaries such as
/// `1 failing` that say less about what broke.
const ASSERTION_PATTERN: &str =
    r"(?i)^(✗|✘|✖|×|not ok\b)|\bexpected\b|\bassert|\bpanicked\b|^error(\[|:)";

fn signal_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(SIGNAL_PATTERN).expect("signal pattern is valid"))
}

fn assertion_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(ASSERTION_PATTERN).expect("assertion pattern is valid"))
}

fn parse_exit_code_line(line: &str, vendor: bool) -> Option<i32> {
    let rest = line
        .strip_prefix("Exit code: ")
        .or_else(|| line.strip_prefix("Exit code "))
        .or_else(|| {
            if vendor {
                line.strip_prefix("Exit Code: ")
            } else {
                None
            }
        })?;
    let digits = rest.strip_prefix('-').unwrap_or(rest);
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    rest.parse::<i32>().ok()
}

/// Returns `true` for the command-executing tools whose failure output we parse.
pub fn is_command_tool(tool_name: &str) -> bool {
    canonical_command_tool(tool_name).is_some()
}

pub(crate) fn canonical_command_tool(name: &str) -> Option<&'static str> {
    match name {
        "Bash" | "bash" | "run_shell_command" | "Shell" | "shell" | "execute" | "Execute"
        | "terminal" | "run_command" => Some("Bash"),
        "PowerShell" | "powershell" => Some("PowerShell"),
        "exec_command" => Some("exec_command"),
        "functions.exec_command" => Some("functions.exec_command"),
        "shell_command" => Some("shell_command"),
        _ => None,
    }
}

#[derive(Deserialize)]
struct VendorResult<'a> {
    #[serde(borrow, alias = "exitCode", alias = "Exit Code")]
    exit_code: Option<&'a RawValue>,
    #[serde(borrow)]
    metadata: Option<&'a RawValue>,
    #[serde(borrow)]
    data: Option<&'a RawValue>,
    #[serde(borrow, alias = "Stderr")]
    stderr: Option<&'a RawValue>,
    #[serde(borrow)]
    error: Option<&'a RawValue>,
    #[serde(borrow, alias = "resultType")]
    result_type: Option<&'a RawValue>,
    #[serde(
        borrow,
        rename = "llmContent",
        alias = "textResultForLlm",
        alias = "text_result_for_llm"
    )]
    text: Option<&'a RawValue>,
}

pub(crate) fn integer_code(raw: &RawValue) -> Option<i32> {
    serde_json::from_str(raw.get()).ok()
}

pub(crate) fn has_vendor_result_error(result: &RawValue) -> bool {
    serde_json::from_str::<VendorResult<'_>>(result.get())
        .ok()
        .and_then(|fields| fields.error)
        .is_some_and(|error| error.get().starts_with(['{', '"']))
}

pub(crate) fn parse_vendor_command_result(
    result: &RawValue,
    keep_text: bool,
) -> (Option<i32>, Option<String>) {
    let encoded = json_string(result);
    let json = encoded.as_deref().unwrap_or_else(|| result.get());
    let Ok(fields) = serde_json::from_str::<VendorResult<'_>>(json) else {
        return encoded
            .as_deref()
            .map(|text| parse_vendor_command_failure(text, keep_text))
            .unwrap_or_default();
    };
    let code = fields.exit_code.and_then(integer_code).or_else(|| {
        [fields.metadata, fields.data]
            .into_iter()
            .flatten()
            .filter_map(|nested| serde_json::from_str::<VendorResult<'_>>(nested.get()).ok())
            .find_map(|nested| nested.exit_code.and_then(integer_code))
    });
    // Copilot's successful result includes display text, which may be shell output.
    if fields.result_type.and_then(json_string).as_deref() == Some("success") {
        return (code, None);
    }
    let text = if code.is_none() || keep_text {
        fields.text.and_then(json_string)
    } else {
        None
    };
    let (text_code, body) = text.as_deref().map(vendor_text_outcome).unwrap_or_default();
    let head = if keep_text {
        let stderr = fields.stderr.and_then(json_string);
        let text = stderr.as_deref().filter(|s| !s.is_empty()).unwrap_or(body);
        parse_vendor_command_failure(text, true).1
    } else {
        None
    };
    (code.or(text_code), head)
}

fn json_string(raw: &RawValue) -> Option<String> {
    raw.get().strip_prefix('"')?;
    serde_json::from_str(raw.get()).ok()
}

fn vendor_text_outcome(text: &str) -> (Option<i32>, &str) {
    let prefix = scan_prefix(text);
    let Some(output) = prefix.strip_prefix("Output: ") else {
        let code = prefix
            .lines()
            .next()
            .and_then(|line| parse_exit_code_line(line.trim(), true));
        return (code, prefix);
    };
    // Gemini appends the exit code just before optional process metadata.
    if prefix.len() == text.len() {
        let mut body = output.trim_end_matches(['\r', '\n']);
        while let Some((before, line)) = body.rsplit_once('\n') {
            let line = line.trim_end_matches('\r');
            if line.starts_with("Exit Code: ") {
                let head = before.trim_end_matches('\r');
                return (
                    parse_exit_code_line(line, true),
                    if head == "(empty)" { "" } else { head },
                );
            }
            if !matches!(
                line.split_once(": ").map(|(label, _)| label),
                Some("Signal" | "Background PIDs" | "Process Group PGID")
            ) {
                break;
            }
            body = before;
        }
    }
    (None, output)
}

fn scan_prefix(text: &str) -> &str {
    let mut end = text.len().min(ERROR_SCAN_BYTES);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

/// Extract an optional exit code and bounded, redacted head error line from `error`.
pub fn parse_command_failure(error: &str, keep_text: bool) -> (Option<i32>, Option<String>) {
    parse_failure(error, keep_text, false)
}

pub(crate) fn parse_vendor_command_failure(
    error: &str,
    keep_text: bool,
) -> (Option<i32>, Option<String>) {
    parse_failure(error, keep_text, true)
}

fn parse_failure(error: &str, keep_text: bool, vendor: bool) -> (Option<i32>, Option<String>) {
    let mut lines = scan_prefix(error)
        .split('\n')
        .map(|line| line.strip_suffix('\r').unwrap_or(line).trim());

    let mut first_remaining: Option<&str> = None;
    let mut envelope = false;
    let exit_code = match lines.next() {
        Some(first) => {
            if let Some(code) = parse_exit_code_line(first, vendor) {
                envelope = first.starts_with("Exit code: ")
                    || (vendor && first.starts_with("Exit Code: "));
                Some(code)
            } else {
                first_remaining = Some(first);
                None
            }
        }
        None => None,
    };

    if !keep_text {
        return (exit_code, None);
    }

    let mut fallback: Option<&str> = None;
    let mut signal: Option<&str> = None;
    let mut assertion: Option<&str> = None;
    for line in first_remaining.into_iter().chain(lines) {
        if line.is_empty() || (envelope && line.starts_with("Wall time: ")) {
            continue;
        }
        if std::mem::take(&mut envelope) && line == "Output:" {
            continue;
        }
        if assertion_regex().is_match(line) {
            assertion = Some(line);
            break;
        }
        if signal.is_none() && signal_regex().is_match(line) {
            signal = Some(line);
        }
        fallback = Some(line);
    }

    let error_head = assertion
        .or(signal)
        .or(fallback)
        .map(|line| bound_tool_text(line).0);
    (exit_code, error_head)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::redact::TOOL_TEXT_MAX_CHARS;

    #[test]
    fn exit_code_from_first_line() {
        let (code, head) =
            parse_command_failure("Exit code 1\nError: Cannot find module 'express'", true);
        assert_eq!(code, Some(1));
        assert_eq!(head.as_deref(), Some("Error: Cannot find module 'express'"));
    }
    #[test]
    fn signal_line_beats_banner() {
        let e = "Exit code 1\n> rocky@1.0.0 test\n> node scripts/test.mjs\n✗ auth.test.ts rejects expired session: expected 401, got 200\n1 failing";
        assert_eq!(
            parse_command_failure(e, true).1.as_deref(),
            Some("✗ auth.test.ts rejects expired session: expected 401, got 200")
        );
    }
    #[test]
    fn assertion_line_beats_runner_summary_after_it() {
        let e = "Exit code 1\nnot ok 3 - rejects expired token\n# tests 12\n# fail 1";
        assert_eq!(
            parse_command_failure(e, true).1.as_deref(),
            Some("not ok 3 - rejects expired token")
        );
    }
    #[test]
    fn rust_panic_line_beats_test_result_summary() {
        let e = "Exit code 101\nrunning 3 tests\nthread 'parses' panicked at src/lib.rs:9:5:\ntest result: FAILED. 2 passed; 1 failed";
        assert_eq!(
            parse_command_failure(e, true).1.as_deref(),
            Some("thread 'parses' panicked at src/lib.rs:9:5:")
        );
    }
    #[test]
    fn summary_line_still_chosen_when_nothing_stronger() {
        let e = "Exit code 1\n> rocky@1.0.0 test\n1 failing";
        assert_eq!(
            parse_command_failure(e, true).1.as_deref(),
            Some("1 failing")
        );
    }
    #[test]
    fn signal_line_beats_trailing_non_signal() {
        let e = "Exit code 1\n> rocky@1.0.0 test\nError: auth.test.ts expired token\nsee log for details";
        assert_eq!(
            parse_command_failure(e, true).1.as_deref(),
            Some("Error: auth.test.ts expired token")
        );
    }
    #[test]
    fn falls_back_to_last_non_empty_line() {
        assert_eq!(
            parse_command_failure("Exit code 3\nfirst\nlast\n\n", true)
                .1
                .as_deref(),
            Some("last")
        );
    }
    #[test]
    fn crlf_is_handled() {
        let (code, head) =
            parse_command_failure("Exit code 2\r\nfatal: not a git repository\r\n", true);
        assert_eq!(code, Some(2));
        assert_eq!(head.as_deref(), Some("fatal: not a git repository"));
    }
    #[test]
    fn no_exit_line_still_picks_head() {
        let (code, head) = parse_command_failure(
            "Get-Item : Cannot find path 'C:\\x' because it does not exist.",
            true,
        );
        assert_eq!(code, None);
        assert!(head.unwrap().starts_with("Get-Item : Cannot find path"));
    }
    #[test]
    fn secret_on_signal_line_is_redacted() {
        let (_, head) = parse_command_failure(
            "Exit code 1\nerror: curl -H \"Authorization: Bearer abcdefghijklmnop\" failed",
            true,
        );
        let head = head.unwrap();
        assert!(!head.contains("abcdefghijklmnop"), "{head}");
    }
    #[test]
    fn huge_multibyte_output_is_bounded() {
        // 12-byte prefix + 3-byte chars ensures ERROR_SCAN_BYTES (16 KiB) lands mid-character.
        let e = format!("Exit code 1\n{}", "€".repeat(40 * 1024));
        let (code, head) = parse_command_failure(&e, true);
        assert_eq!(code, Some(1));
        let head = head.unwrap();
        assert!(head.chars().count() <= TOOL_TEXT_MAX_CHARS);
        assert!(!head.is_empty());
    }
    #[test]
    fn keep_text_false_drops_head_keeps_code() {
        assert_eq!(
            parse_command_failure("Exit code 1\nerror: x", false),
            (Some(1), None)
        );
    }
    #[test]
    fn command_tools_only() {
        assert!(is_command_tool("Bash") && is_command_tool("PowerShell"));
        assert!(!is_command_tool("Edit") && !is_command_tool("read_file"));
        for tool in [
            "run_shell_command",
            "shell",
            "execute",
            "Execute",
            "bash",
            "terminal",
            "run_command",
        ] {
            assert!(is_command_tool(tool), "{tool}");
            assert_eq!(canonical_command_tool(tool), Some("Bash"));
        }
    }

    #[test]
    fn codex_command_tools_are_recognized() {
        for tool in ["exec_command", "functions.exec_command", "shell_command"] {
            assert!(is_command_tool(tool), "{tool}");
        }
    }

    #[test]
    fn codex_exit_code_and_assertion_are_parsed() {
        assert_eq!(
            parse_command_failure("Exit code: 1\nOutput:\nAssertionError: boom\n", true),
            (Some(1), Some("AssertionError: boom".to_owned()))
        );
    }

    #[test]
    fn codex_silent_failure_keeps_only_exit_code() {
        for text in [
            "Exit code: 1\nOutput:\n",
            "Exit code: 1\nWall time: 0.1 seconds\nOutput:\n",
            "Exit code: 1\n\nWall time: 0.1 seconds\n\nOutput:\n",
        ] {
            assert_eq!(parse_command_failure(text, true), (Some(1), None));
        }
    }

    #[test]
    fn only_the_codex_envelope_marker_is_skipped() {
        for text in [
            "Exit code: 1\nOutput:\nOutput:\n",
            "Exit code: 1\n\nOutput:\nOutput:\n",
            "Exit code: 1\nWall time: 0.1 seconds\nOutput:\nOutput:\n",
            "Exit code 1\nOutput:\n",
            "Exit code 1\nWall time: 0.1 seconds\nOutput:\n",
            "Exit code: 1\nordinary text\nOutput:\n",
        ] {
            assert_eq!(
                parse_command_failure(text, true),
                (Some(1), Some("Output:".to_owned()))
            );
        }
    }
}
