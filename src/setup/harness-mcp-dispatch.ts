import type { HarnessId } from "./harness-registry.js";
import type { SetupClientAdapter } from "./clients.js";
import type { PlatformServices } from "./platform.js";
import type { ProcessRunner } from "./process.js";
import { createHarnessClaudeCodeAdapter } from "./harness-claude-code.js";
import { createHarnessCodexAdapter } from "./harness-codex.js";
import { createHarnessPiAdapter } from "./harness-pi.js";
import { createHarnessOpencodeAdapter } from "./harness-opencode.js";
import { createHarnessGeminiAdapter } from "./harness-gemini-cli.js";
import { createHarnessCopilotAdapter } from "./harness-copilot-cli.js";
import { createHarnessCursorAdapter } from "./harness-cursor.js";
import { createHarnessAntigravityAdapter } from "./harness-antigravity.js";

export interface HarnessMcpDispatchDeps {
  runner: ProcessRunner;
  platform: PlatformServices;
  env?: NodeJS.ProcessEnv;
  home?: string;
}

const adapterFactories: Partial<Record<HarnessId, (deps: HarnessMcpDispatchDeps) => SetupClientAdapter>> = {
  "claude-code": createHarnessClaudeCodeAdapter,
  codex: createHarnessCodexAdapter,
  opencode: createHarnessOpencodeAdapter,
  "gemini-cli": createHarnessGeminiAdapter,
  "copilot-cli": createHarnessCopilotAdapter,
  cursor: createHarnessCursorAdapter,
  antigravity: createHarnessAntigravityAdapter,
  pi: createHarnessPiAdapter,
};

/** Hosts with an MCP adapter; the setup picker offers only these. */
export const MCP_HARNESS_IDS = Object.freeze(Object.keys(adapterFactories) as HarnessId[]);

export function createHarnessMcpAdapters(
  ids: readonly HarnessId[],
  deps: HarnessMcpDispatchDeps,
): SetupClientAdapter[] {
  const adapters: SetupClientAdapter[] = [];
  for (const id of new Set(ids)) {
    if (!Object.hasOwn(adapterFactories, id)) continue;
    const createAdapter = adapterFactories[id];
    if (createAdapter !== undefined) adapters.push(createAdapter(deps));
  }
  return adapters;
}
