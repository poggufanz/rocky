import { isSafeSessionId } from "../../core/agent-session.js";
import { asFields, textField } from "../shared/field-extract.js";
import { createPluginEventDecoder } from "../shared/plugin-event-decoder.js";
import { exitCodeField } from "../shared/tool-outcome.js";
import type { HarnessDecoder } from "../types.js";

const events = new Set([
  "SessionStart", "SessionEnd", "UserPromptSubmit", "Stop", "PreToolUse", "PostToolUse", "PostToolUseFailure",
]);
const decoder = createPluginEventDecoder({
  id: "opencode",
  shellTools: ["bash", "powershell", "shell"],
  readOutcome(record, event, shellTool) {
    if (!shellTool) return undefined;
    const exitCode = exitCodeField(record);
    return {
      command: textField(record, 4096, "command"),
      cwd: textField(record, 4096, "cwd"),
      toolUseId: textField(record, 256, "toolUseId"),
      output: textField(record, 2048, "errorHead"),
      isError: event === "PostToolUseFailure",
      exitCode,
      exitCodeSource: exitCode === undefined ? "unknown" : "structured",
      edits: [],
    };
  },
});

export const opencodeDecoder: HarnessDecoder = {
  ...decoder,
  decodeHook(raw) {
    const record = asFields(raw);
    const event = textField(record, 256, "eventName");
    const sessionId = textField(record, 256, "sessionId");
    if (event === undefined || !events.has(event) || !isSafeSessionId(sessionId)) return undefined;
    const decoded = decoder.decodeHook(record);
    if (decoded === undefined) return undefined;
    const { nativeId, toolName, ts } = decoded.listening;
    // Plugin metadata conveys activity. It carries no file or repository claims.
    decoded.listening = { sessionId, nativeId, toolName, ts };
    return decoded;
  },
};
