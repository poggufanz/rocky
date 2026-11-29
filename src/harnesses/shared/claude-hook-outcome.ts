import { parseExitCodeHeader, TOOL_RESULT_STDIN_CAP_BYTES } from "../../core/tool-result.js";
import type { NormalizedToolOutcome } from "../types.js";
import { asFields, field, textField, type Fields } from "./field-extract.js";
import { exitCodeField, resultText, withExitEvidence, withShellSkip } from "./tool-outcome.js";

export function readClaudeShellOutcome(raw: Fields, eventName: "PostToolUse" | "PostToolUseFailure"): NormalizedToolOutcome | undefined {
  const input = asFields(field(raw, "tool_input"));
  const response = asFields(field(raw, "tool_response"));
  const failure = eventName === "PostToolUseFailure";
  const rawError = field(raw, "error");
  const error = resultText(rawError);
  const header = failure && error !== undefined ? parseExitCodeHeader(error) : undefined;
  const malformedError = failure && rawError !== undefined && error === undefined;
  const outcome = withExitEvidence({
    command: textField(input, TOOL_RESULT_STDIN_CAP_BYTES, "command"),
    cwd: textField(raw, TOOL_RESULT_STDIN_CAP_BYTES, "cwd"),
    exitCodeSource: "unknown",
    ...(header !== undefined || malformedError ? { errorExitHeader: header ?? null } : {}),
    output: error ?? resultText(field(response, "stderr")),
    isError: failure,
    toolUseId: textField(raw, 256, "tool_use_id"),
    agentId: textField(raw, 256, "agent_id"),
    interrupted: (failure ? field(raw, "is_interrupt") : field(response, "interrupted")) === true,
    background: field(input, "run_in_background") === true,
    edits: [],
    // Claude's own Bash/PowerShell success hook is an explicit success signal.
  }, exitCodeField(response) ?? (failure ? undefined : 0), header);
  const classified = withShellSkip(outcome);
  if (malformedError && classified.skipReason === "no-exit-header") {
    return undefined;
  }
  return classified;
}
