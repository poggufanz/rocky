import { join } from "node:path";
import type { SetupClientAdapter } from "./clients.js";
import { toGeminiEntry } from "./harness-gemini-cli.js";
import type { HarnessMcpDispatchDeps } from "./harness-mcp-dispatch.js";
import { createJsonMcpAdapter } from "./harness-mcp-shared.js";

export function resolveAntigravityMcpPath(home: string): string {
  return join(home, ".gemini", "antigravity", "mcp_config.json");
}

export function createHarnessAntigravityAdapter(deps: HarnessMcpDispatchDeps): SetupClientAdapter {
  return createJsonMcpAdapter(deps, {
    id: "antigravity",
    label: "Antigravity",
    executableNames: ["agy"],
    target: resolveAntigravityMcpPath(deps.home ?? deps.platform.home),
    containerKey: "mcpServers",
    toEntry: toGeminiEntry,
  });
}
