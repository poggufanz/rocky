import type { HarnessId } from "../setup/harness-registry.js";
import type { HarnessDecoder } from "./types.js";

export async function loadHarnessDecoder(id: HarnessId): Promise<HarnessDecoder | undefined> {
  switch (id) {
    case "claude-code": return (await import("./decoders/claude-code.js")).claudeCodeDecoder;
    case "codex": return (await import("./decoders/codex.js")).codexDecoder;
    case "dsh": return (await import("./decoders/dsh.js")).dshDecoder;
    case "gemini-cli": return (await import("./decoders/gemini-cli.js")).geminiCliDecoder;
    case "pi": return (await import("./decoders/pi.js")).piDecoder;
    case "omp": return (await import("./decoders/omp.js")).ompDecoder;
    case "opencode": return (await import("./decoders/opencode.js")).opencodeDecoder;
    case "antigravity": return (await import("./decoders/antigravity.js")).antigravityDecoder;
    case "cursor": return (await import("./decoders/cursor.js")).cursorDecoder;
    case "copilot-cli":
    case "vscode": return (await import("./decoders/copilot-cli.js")).createCopilotDecoder(id);
    default: return undefined;
  }
}
