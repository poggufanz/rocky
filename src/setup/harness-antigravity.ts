import { existsSync } from "node:fs";
import { join } from "node:path";
import type { SetupClientAdapter } from "./clients.js";
import { toGeminiEntry } from "./harness-gemini-cli.js";
import type { HarnessMcpDispatchDeps } from "./harness-mcp-dispatch.js";
import { createJsonMcpAdapter } from "./harness-mcp-shared.js";

export function resolveAntigravityMcpPath(home: string, fileExists: (path: string) => boolean = existsSync): string {
  const gemini = join(home, ".gemini");
  const ide = join(gemini, "antigravity");
  const cli = join(gemini, "config");
  const useCli = !fileExists(ide) && (fileExists(cli) || fileExists(join(gemini, "antigravity-cli")));
  return join(useCli ? cli : ide, "mcp_config.json");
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
