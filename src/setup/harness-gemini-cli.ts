import { join } from "node:path";
import type { McpRegistration, SetupClientAdapter } from "./clients.js";
import type { PlatformServices } from "./platform.js";
import type { ProcessRunner } from "./process.js";
import { createJsonMcpAdapter } from "./harness-mcp-shared.js";

export interface HarnessGeminiDeps {
  runner: ProcessRunner;
  platform: PlatformServices;
  env?: NodeJS.ProcessEnv;
  home?: string;
  settingsPath?: string;
}

export function toGeminiEntry(registration: McpRegistration): Record<string, unknown> {
  return {
    command: registration.command,
    args: [...registration.args],
    env: { ...registration.env },
  };
}

export function resolveGeminiSettingsPath(input: {
  env: NodeJS.ProcessEnv;
  home: string;
  platform: NodeJS.Platform;
  appData?: string;
}): string {
  if (typeof input.env.GEMINI_SETTINGS === "string" && input.env.GEMINI_SETTINGS.length > 0) return input.env.GEMINI_SETTINGS;
  if (input.platform === "win32" && typeof input.appData === "string") {
    return join(input.appData, "gemini", "settings.json");
  }
  return join(input.home, ".gemini", "settings.json");
}

function settingsPathFor(deps: HarnessGeminiDeps): string {
  if (deps.settingsPath !== undefined) return deps.settingsPath;
  return resolveGeminiSettingsPath({
    env: deps.env ?? process.env,
    home: deps.home ?? deps.platform.home,
    platform: deps.platform.platform,
    appData: deps.platform.appData,
  });
}

export function createHarnessGeminiAdapter(deps: HarnessGeminiDeps): SetupClientAdapter {
  return createJsonMcpAdapter(deps, {
    id: "gemini-cli",
    label: "Gemini",
    executableNames: ["gemini"],
    target: settingsPathFor(deps),
    configNoun: "settings",
    containerKey: "mcpServers",
    toEntry: toGeminiEntry,
    listArgs: ["mcp", "list"],
  });
}
