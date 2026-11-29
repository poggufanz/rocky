import { cursorDecoder, CURSOR_PROMPT_RESPONSE } from "../harnesses/decoders/cursor.js";
import { asFields, textField } from "../harnesses/shared/field-extract.js";
import { handleToolResult, TOOL_RESULT_STDIN_CAP_BYTES } from "./tool-result-hook.js";

export { TOOL_RESULT_STDIN_CAP_BYTES };

export async function cursorAgentHook(
  stdin: Uint8Array, promptHook: boolean, listening: boolean, started: number,
): Promise<string> {
  let response = promptHook ? CURSOR_PROMPT_RESPONSE : "{}";
  try {
    const payload: unknown = JSON.parse(Buffer.from(stdin).toString("utf8"));
    const decoded = cursorDecoder.decodeHook(payload);
    if (decoded === undefined) return response;
    if (decoded.eventName === "UserPromptSubmit") response = CURSOR_PROMPT_RESPONSE;
    if (listening) {
      const { handleListenEvent } = await import("../listening/hook-ingress.js");
      await handleListenEvent(["listen-event", "cursor", "--surface", "local"], stdin, { hostConsent: true });
    }
    const nativeEvent = textField(asFields(payload), 256, "hook_event_name", "hookEventName", "event");
    // Cursor also emits afterShellExecution for Shell. Use the generic completion once.
    if (!promptHook && (nativeEvent === "postToolUse" || nativeEvent === "postToolUseFailure")) {
      return await handleToolResult(cursorDecoder, decoded, started);
    }
  } catch {
    // A malformed or unreadable event must leave prompt submission enabled.
  }
  return response;
}
