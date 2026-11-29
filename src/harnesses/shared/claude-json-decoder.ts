import { createJsonHookDecoder, type JsonHookDecoderOptions } from "./json-hook-decoder.js";

export function createClaudeJsonDecoder(options: JsonHookDecoderOptions) {
  return createJsonHookDecoder({
    session: ["session_id", "sessionId"],
    event: ["hook_event_name", "hookEventName"],
    tool: ["tool_name", "toolName"],
  }, { shellTools: ["Bash", "PowerShell"], ...options });
}
