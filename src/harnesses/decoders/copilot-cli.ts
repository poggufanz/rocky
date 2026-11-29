import { parseExitCodeHeader } from "../../core/tool-result.js";
import { asFields, field, parseFields, textField } from "../shared/field-extract.js";
import { createFlatJsonDecoder } from "../shared/flat-json-decoder.js";
import { exitCodeField, resultText, withExitEvidence, withShellSkip } from "../shared/tool-outcome.js";
import type { NormalizedToolOutcome } from "../types.js";

const EVENT_NAMES = {
  sessionStart: "SessionStart",
  userPromptSubmitted: "UserPromptSubmit",
  preToolUse: "PreToolUse",
  postToolUse: "PostToolUse",
  postToolUseFailure: "PostToolUseFailure",
  agentStop: "Stop",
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
      const outcome: NormalizedToolOutcome = {
        command,
        cwd: textField(record, 4096, "cwd"),
        toolUseId: textField(record, 256, "toolUseId", "tool_use_id"),
        exitCodeSource: "unknown",
        edits: [],
      };
      if (field(record, "is_interrupt") === true) return withShellSkip({ ...outcome, interrupted: true });
      const result = asFields(field(record, "toolResult") ?? field(record, "tool_result") ?? field(record, "tool_response"));
      const error = resultText(field(record, "error"));
      const text = resultText(field(result, "textResultForLlm") ?? field(result, "text_result_for_llm"));
      const successful = (field(result, "resultType") ?? field(result, "result_type")) === "success";
      const exitHeader = (value: string | undefined) => value === undefined ? undefined
        : parseExitCodeHeader(value.replace(/^[ \t]*Exit [Cc]ode: /u, "Exit code "));
      // A successful result's display text can be arbitrary command output.
      const header = exitHeader(successful ? undefined : text) ?? exitHeader(error);
      return withShellSkip(withExitEvidence({
        ...outcome,
        output: error ?? text,
        isError: event === "PostToolUseFailure",
      }, exitCodeField(record) ?? exitCodeField(result), header));
    },
  });
}
