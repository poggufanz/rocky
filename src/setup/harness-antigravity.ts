import { existsSync } from "node:fs";
import { dirname, join } from "node:path";
import type { SetupClientAdapter } from "./clients.js";
import { toGeminiEntry } from "./harness-gemini-cli.js";
import type { HarnessMcpDispatchDeps } from "./harness-mcp-dispatch.js";
import { createJsonMcpAdapter } from "./harness-mcp-shared.js";

export function antigravityMcpPaths(home: string): [string, string] {
  const gemini = join(home, ".gemini");
  return [join(gemini, "antigravity", "mcp_config.json"), join(gemini, "config", "mcp_config.json")];
}

export function resolveAntigravityMcpPath(home: string, fileExists: (path: string) => boolean = existsSync): string {
  const [ide, cli] = antigravityMcpPaths(home);
  const useCli = !fileExists(dirname(ide))
    && (fileExists(dirname(cli)) || fileExists(join(home, ".gemini", "antigravity-cli")));
  return useCli ? cli : ide;
}

export function createHarnessAntigravityAdapter(deps: HarnessMcpDispatchDeps): SetupClientAdapter {
  const home = deps.home ?? deps.platform.home;
  const target = resolveAntigravityMcpPath(home);
  return createJsonMcpAdapter(deps, {
    id: "antigravity",
    label: "Antigravity",
    executableNames: ["agy"],
    target,
    alternateTargets: antigravityMcpPaths(home).filter((path) => path !== target),
    containerKey: "mcpServers",
    toEntry: toGeminiEntry,
  });
}
