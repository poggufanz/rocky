import { parseExitCodeHeader } from "../../core/tool-result.js";
import { asFields, field, parseFields, textField } from "../shared/field-extract.js";
import { createFlatJsonDecoder } from "../shared/flat-json-decoder.js";
import { exitCodeField, resultText, withExitEvidence, withShellSkip } from "../shared/tool-outcome.js";

const EVENT_NAMES = {
  sessionStart: "SessionStart",
  userPromptSubmitted: "UserPromptSubmit",
  preToolUse: "PreToolUse",
  postToolUse: "PostToolUse",
  postToolUseFailure: "PostToolUseFailure",
  sessionEnd: "SessionEnd",
} as const;

export const COPILOT_HOOK_EVENTS = Object.keys(EVENT_NAMES);

export function createCopilotDecoder(id: "copilot-cli" | "vscode") {
  return createFlatJsonDecoder({
    id,
    eventNames: EVENT_NAMES,
    fields: { event: ["hook_event_name", "hookEventName", "event", "configuredEvent"] },
    shellTools: ["bash", "powershell", "Bash", "PowerShell", "run_in_terminal"],
    readOutcome(record, event, shellTool) {
      if (!shellTool) return undefined;
      const args = field(record, "toolArgs") ?? field(record, "tool_input");
      const input = typeof args === "string" ? parseFields(args) : asFields(args);
      const command = textField(input, 32_768, "command");
      if (command === undefined) return undefined;
      const result = asFields(field(record, "toolResult") ?? field(record, "tool_result") ?? field(record, "tool_response"));
      const error = resultText(field(record, "error"));
      const header = error === undefined ? undefined : parseExitCodeHeader(error.replace(/^Exit code: /u, "Exit code "));
      return withShellSkip(withExitEvidence({
        command,
        cwd: textField(record, 4096, "cwd"),
        toolUseId: textField(record, 256, "toolUseId", "tool_use_id"),
        exitCodeSource: "unknown",
        output: error ?? resultText(field(result, "textResultForLlm") ?? field(result, "text_result_for_llm")),
        isError: event === "PostToolUseFailure",
        edits: [],
      }, exitCodeField(result) ?? exitCodeField(record), header));
    },
  });
}
