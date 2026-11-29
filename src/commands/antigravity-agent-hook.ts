import { antigravityDecoder } from "../harnesses/decoders/antigravity.js";
import { asFields } from "../harnesses/shared/field-extract.js";
import { ANTIGRAVITY_RESPONSES, type AntigravityHookEvent } from "../harnesses/antigravity-events.js";
import type { ListeningHookFields } from "../harnesses/types.js";

export async function antigravityAgentHook(
  stdin: Uint8Array,
  event: AntigravityHookEvent,
  recordListening?: (fields: ListeningHookFields) => void | Promise<void>,
): Promise<string> {
  const response = ANTIGRAVITY_RESPONSES[event];
  if (recordListening === undefined) return response;
  try {
    const payload = asFields(JSON.parse(Buffer.from(stdin).toString("utf8")));
    if (payload !== undefined) {
      const decoded = antigravityDecoder.decodeHook({ ...payload, hook_event_name: event });
      if (decoded?.sessionId !== undefined) await recordListening(decoded.listening);
    }
  } catch {
    // Any capture failure preserves the configured event's response.
  }
  return response;
}
