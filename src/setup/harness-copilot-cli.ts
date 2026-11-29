import { join } from "node:path";
import type { McpRegistration, SetupClientAdapter } from "./clients.js";
import type { PlatformServices } from "./platform.js";
import type { ProcessRunner } from "./process.js";
import { createJsonMcpAdapter } from "./harness-mcp-shared.js";

export const COPILOT_MCP_CONFIG = "mcp-config.json";

export interface HarnessCopilotDeps {
  runner: ProcessRunner;
  platform: PlatformServices;
  env?: NodeJS.ProcessEnv;
  home?: string;
  configPath?: string;
}

export function toCopilotEntry(registration: McpRegistration): Record<string, unknown> {
  return {
    type: "local",
    command: registration.command,
    args: [...registration.args],
    env: { ...registration.env },
  };
}

export function resolveCopilotConfigPath(input: {
  env: NodeJS.ProcessEnv;
  home: string;
  platform: NodeJS.Platform;
  appData?: string;
}): string {
  if (typeof input.env.COPILOT_HOME === "string" && input.env.COPILOT_HOME.length > 0) {
    return join(input.env.COPILOT_HOME, COPILOT_MCP_CONFIG);
  }
  return join(input.home, ".copilot", COPILOT_MCP_CONFIG);
}

function configPathFor(deps: HarnessCopilotDeps): string {
  if (deps.configPath !== undefined) return deps.configPath;
  return resolveCopilotConfigPath({
    env: deps.env ?? process.env,
    home: deps.home ?? deps.platform.home,
    platform: deps.platform.platform,
    appData: deps.platform.appData,
  });
}

export function createHarnessCopilotAdapter(deps: HarnessCopilotDeps): SetupClientAdapter {
  return createJsonMcpAdapter(deps, {
    id: "copilot-cli",
    label: "Copilot",
    executableNames: ["copilot"],
    target: configPathFor(deps),
    containerKey: "mcpServers",
    toEntry: toCopilotEntry,
    listArgs: ["mcp", "list"],
  });
}
