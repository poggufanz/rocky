import { loadHarnessDecoder } from "../harnesses/index.js";
import { asFields, textField } from "../harnesses/shared/field-extract.js";
import type { ListeningHookFields } from "../harnesses/types.js";
import { handleToolResult, TOOL_RESULT_STDIN_CAP_BYTES } from "./tool-result-hook.js";

export { TOOL_RESULT_STDIN_CAP_BYTES };

export async function copilotAgentHook(
  harness: "copilot-cli" | "vscode",
  stdin: Uint8Array,
  configuredEvent: string | undefined,
  started: number,
  recordListening?: (fields: ListeningHookFields) => void | Promise<void>,
  personal = false,
  listenConsent?: (harness: string) => boolean,
): Promise<string> {
  let allow = configuredEvent === "preToolUse" || configuredEvent === "PreToolUse";
  try {
    const payload = asFields(JSON.parse(Buffer.from(stdin).toString("utf8")));
    const decoder = await loadHarnessDecoder(harness);
    const decoded = payload === undefined ? undefined : decoder?.decodeHook({ ...payload, configuredEvent });
    if (decoded !== undefined && decoder !== undefined) {
      allow ||= decoded.eventName === "PreToolUse";
      const cwd = personal ? textField(payload, 4096, "cwd") : undefined;
      const event = decoded.eventName;
      const matchedRepoHook = cwd !== undefined && event !== undefined
        && (await import("../setup/copilot-hooks.js")).copilotRepoOwnsEvent(cwd, event,
          textField(payload, 256, "tool_name", "toolName", "tool"), listenConsent);
      if (!matchedRepoHook) {
        await recordListening?.(decoded.listening);
        if (!allow && (event === "PostToolUse" || event === "PostToolUseFailure")) {
          await handleToolResult(decoder, decoded, started);
        }
      }
    }
  } catch {
    // Capture errors must leave Copilot free to continue.
  }
  return allow ? '{"permissionDecision":"allow"}' : "";
}
