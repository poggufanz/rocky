import { randomUUID } from "node:crypto";
import { isAbsolute } from "node:path";
import { batchKey } from "../agent/schema.js";
import { isSafeSessionId } from "../core/agent-session.js";
import { canonicalPath, isHookLifecyclePhase, pathIdentityHash, type GeminiLifecycleRecord, type TripleFile } from "../core/memory-read.js";
import { redactSecretsAtBoundary } from "../core/redact.js";
import { loadHarnessDecoder } from "../harnesses/index.js";
import type { ListeningHookFields } from "../harnesses/types.js";
import { handleToolResult, TOOL_RESULT_STDIN_CAP_BYTES } from "./tool-result-hook.js";

const AGENT = "gemini-cli";
const EMPTY_RESPONSE = "{}";
export { TOOL_RESULT_STDIN_CAP_BYTES as GEMINI_AGENT_STDIN_CAP_BYTES };

/** Store native observations locally and share the shell advisory handler. */
export async function geminiAgentHook(
  stdin: Uint8Array,
  started = performance.now(),
  recordListening?: (fields: ListeningHookFields) => Promise<void>,
): Promise<string> {
  try {
    if (stdin.byteLength > TOOL_RESULT_STDIN_CAP_BYTES) return EMPTY_RESPONSE;
    const payload: unknown = JSON.parse(Buffer.from(stdin).toString("utf8"));
    const decoder = await loadHarnessDecoder(AGENT);
    const decoded = decoder?.decodeHook(payload);
    if (!decoder || !decoded || !isSafeSessionId(decoded.sessionId)) return EMPTY_RESPONSE;
    const { eventName, sessionId } = decoded;
    await recordListening?.(decoded.listening);

    if (isHookLifecyclePhase(eventName)) {
      const event: GeminiLifecycleRecord = {
        v: 1, agent: AGENT, kind: "lifecycle", id: randomUUID(), ts: Date.now(), sessionId, phase: eventName,
      };
      try {
        const { recordGeminiLifecycle } = await import("../core/memory.js");
        recordGeminiLifecycle([event]);
      } catch {
        const { appendEvent } = await import("../agent/spool.js");
        appendEvent(batchKey(AGENT, sessionId, "lifecycle"), event);
      }
    } else if (decoded.shellTool) {
      return await handleToolResult(decoder, decoded, started);
    } else if (eventName === "PostToolUse") {
      const outcome = decoded.outcome;
      const cwd = outcome?.cwd;
      if (!outcome || !cwd || !isAbsolute(cwd) || /\p{Cc}/u.test(cwd) || outcome.edits.length === 0) return EMPTY_RESPONSE;
      const files = outcome.edits.flatMap(({ path }): TripleFile[] => {
        const display = canonicalPath(path, { platform: process.platform });
        return display ? [{
          path: redactSecretsAtBoundary(display), plusMinus: [0, 0], props: [], provenance: "tool-observed",
          identityHash: pathIdentityHash(path, { cwd, platform: process.platform }),
        }] : [];
      });
      if (files.length > 0) {
        // Gemini 0.49 does not supply a turn ID on tool hooks.
        const { recordTriple } = await import("../core/memory.js");
        recordTriple({
          agent: AGENT, cwd: redactSecretsAtBoundary(cwd),
          mechanism: { files, truncatedFiles: 0, baseline: "unknown", coverageStatus: "unknown" },
        });
      }
    }
  } catch {
    // Native hooks stay fail-open on malformed input or storage errors.
  }
  return EMPTY_RESPONSE;
}
