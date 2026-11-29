import { loadHarnessDecoder } from "../harnesses/index.js";
import type { PluginHarnessId } from "../harnesses/plugin-harness.js";
import type { ListeningHookFields } from "../harnesses/types.js";
import { handleToolResult } from "./tool-result-hook.js";

export async function pluginAgentHook(
  id: PluginHarnessId,
  stdin: Uint8Array,
  started: number,
  recordListening?: (fields: ListeningHookFields) => Promise<void>,
): Promise<string> {
  const payload: unknown = JSON.parse(Buffer.from(stdin).toString("utf8"));
  const decoder = await loadHarnessDecoder(id);
  const decoded = decoder?.decodeHook(payload);
  if (decoded && decoder) {
    await recordListening?.(decoded.listening);
    if (decoded.shellTool) await handleToolResult(decoder, decoded, started);
  }
  return "";
}
