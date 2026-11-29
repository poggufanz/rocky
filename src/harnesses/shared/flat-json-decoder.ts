import { createJsonHookDecoder, type JsonHookDecoderOptions } from "./json-hook-decoder.js";

export function createFlatJsonDecoder(options: JsonHookDecoderOptions) {
  return createJsonHookDecoder({
    session: ["session_id", "sessionId"],
    event: ["hook_event_name", "hookEventName", "event"],
    tool: ["tool_name", "toolName", "tool"],
  }, options);
}
