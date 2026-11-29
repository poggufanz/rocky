import { asFields, field, parseFields, textField } from "../shared/field-extract.js";
import { createFlatJsonDecoder } from "../shared/flat-json-decoder.js";
import { exitCodeField, resultText, withExitEvidence, withShellSkip } from "../shared/tool-outcome.js";

export const CURSOR_PROMPT_RESPONSE = '{"continue":true}';

export const cursorDecoder = createFlatJsonDecoder({
  id: "cursor",
  fields: { session: ["conversation_id", "session_id", "sessionId"] },
  eventNames: {
    beforeSubmitPrompt: "UserPromptSubmit",
    preToolUse: "PreToolUse",
    afterShellExecution: "PostToolUse",
    postToolUse: "PostToolUse",
    postToolUseFailure: "PostToolUseFailure",
    stop: "Stop",
  },
  shellTools: ["Shell"],
  shellEvents: ["afterShellExecution"],
  readOutcome(record, event, shellTool) {
    if (!shellTool) return undefined;
    const input = asFields(field(record, "tool_input"));
    const command = textField(input, 32_768, "command") ?? textField(record, 32_768, "command");
    if (command === undefined) return undefined;
    const nativeEvent = textField(record, 256, "hook_event_name", "hookEventName", "event");
    const outputField = field(record, "output");
    const rawOutput = nativeEvent === "afterShellExecution" ? undefined
      : field(record, "tool_output") ?? asFields(outputField);
    const text = resultText(rawOutput);
    const output = text === undefined ? asFields(rawOutput) : parseFields(text);
    const failed = event === "PostToolUseFailure";
    return withShellSkip(withExitEvidence({
      command,
      cwd: textField(input, 4096, "working_directory") ?? textField(record, 4096, "cwd"),
      toolUseId: textField(record, 256, "tool_use_id"),
      exitCodeSource: "unknown",
      output: resultText(field(output, "stderr")) || resultText(field(record, "error_message"))
        || resultText(field(output, "stdout")) || (output === undefined ? text : undefined)
        || resultText(outputField),
      isError: failed,
      interrupted: field(record, "is_interrupt") === true,
      edits: [],
    }, exitCodeField(record) ?? exitCodeField(output)));
  },
  renderSyncResponse(noteText) {
    return JSON.stringify({ additional_context: noteText });
  },
});
