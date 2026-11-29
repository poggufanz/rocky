import { isSafeSessionId } from "../../core/agent-session.js";
import { asFields, textField } from "./field-extract.js";
import { createJsonHookDecoder, type JsonHookDecoderOptions } from "./json-hook-decoder.js";
import type { PluginHarnessId } from "../plugin-harness.js";
import { exitCodeField, withShellSkip } from "./tool-outcome.js";
import type { HarnessDecoder } from "../types.js";

const events = new Set([
  "SessionStart", "SessionEnd", "UserPromptSubmit", "Stop", "PreToolUse", "PostToolUse", "PostToolUseFailure", "StopFailure",
]);
export function createPluginEventDecoder(options: JsonHookDecoderOptions): HarnessDecoder {
  return createJsonHookDecoder({
    session: ["sessionId"], event: ["eventName"], tool: ["toolName"],
  }, options);
}

export function createManagedPluginDecoder(id: PluginHarnessId): HarnessDecoder {
  const decoder = createPluginEventDecoder({
    id,
    shellTools: ["bash", "powershell", "shell"],
    readOutcome(record, event, shellTool) {
      if (!shellTool) return undefined;
      const exitCode = exitCodeField(record);
      return withShellSkip({
        command: textField(record, 4096, "command"),
        cwd: textField(record, 4096, "cwd"),
        toolUseId: textField(record, 256, "toolUseId"),
        output: textField(record, 2048, "errorHead"),
        isError: event === "PostToolUseFailure",
        exitCode,
        exitCodeSource: exitCode === undefined ? "unknown" : "structured",
        edits: [],
      });
    },
  });

  return {
    ...decoder,
    decodeHook(raw) {
      const record = asFields(raw);
      const event = textField(record, 256, "eventName");
      const sessionId = textField(record, 256, "sessionId");
      if (event === undefined || !events.has(event) || !isSafeSessionId(sessionId)) return undefined;
      const decoded = decoder.decodeHook(record);
      if (decoded === undefined) return undefined;
      const { nativeId, ts } = decoded.listening;
      // Plugin metadata conveys activity. It carries no file or repository claims.
      decoded.listening = { sessionId, nativeId, toolName: decoded.listening.toolName, ts };
      return decoded;
    },
  };
}
