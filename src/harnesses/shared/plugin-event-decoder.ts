import { createJsonHookDecoder, type JsonHookDecoderOptions } from "./json-hook-decoder.js";

/** The managed plugin supplies canonical event, session, and tool names. */
export function createPluginEventDecoder(options: JsonHookDecoderOptions) {
  return createJsonHookDecoder({
    session: ["sessionId"],
    event: ["eventName"],
    tool: ["toolName"],
  }, options);
}
