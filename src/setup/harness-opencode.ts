import { join } from "node:path";
import type { McpRegistration, SetupClientAdapter } from "./clients.js";
import type { PlatformServices } from "./platform.js";
import type { ProcessRunner } from "./process.js";
import { createJsonMcpAdapter } from "./harness-mcp-shared.js";

export interface HarnessOpencodeDeps {
  runner: ProcessRunner;
  platform: PlatformServices;
  env?: NodeJS.ProcessEnv;
  home?: string;
  configPath?: string;
}

export function toOpencodeEntry(registration: McpRegistration, existing?: unknown): Record<string, unknown> {
  const disabled = typeof existing === "object" && existing !== null
    && Object.getOwnPropertyDescriptor(existing, "enabled")?.value === false;
  return {
    type: "local",
    command: [registration.command, ...registration.args],
    environment: { ...registration.env },
    ...(disabled ? { enabled: false } : {}),
  };
}

export function fromOpencodeEntry(entry: unknown): McpRegistration | undefined {
  if (typeof entry !== "object" || entry === null) return undefined;
  const record = entry as Record<string, unknown>;
  if (!Array.isArray(record.command) || !record.command.every((a) => typeof a === "string")) return undefined;
  const [command, ...args] = record.command as string[];
  if (command === undefined) return undefined;
  const env: Record<string, string> = {};
  if (record.environment !== undefined) {
    if (typeof record.environment !== "object" || record.environment === null) return undefined;
    for (const [k, v] of Object.entries(record.environment as Record<string, unknown>)) {
      if (typeof v !== "string") return undefined;
      env[k] = v;
    }
  }
  return { name: "rocky", command, args, env };
}

export function resolveOpencodeConfigPath(input: {
  env: NodeJS.ProcessEnv;
  home: string;
  platform: NodeJS.Platform;
  appData?: string;
}): string {
  if (typeof input.env.OPENCODE_CONFIG === "string" && input.env.OPENCODE_CONFIG.length > 0) return input.env.OPENCODE_CONFIG;
  if (input.platform === "win32" && typeof input.appData === "string") {
    return join(input.appData, "opencode", "opencode.json");
  }
  return join(input.home, ".config", "opencode", "opencode.json");
}

export function opencodePluginPath(input: { env: NodeJS.ProcessEnv; home: string }): string {
  const globalConfig = join(input.env.XDG_CONFIG_HOME || join(input.home, ".config"), "opencode");
  return join(input.env.OPENCODE_CONFIG_DIR || globalConfig, "plugins", "rocky-opencode.js");
}

function configPathFor(deps: HarnessOpencodeDeps): string {
  if (deps.configPath !== undefined) return deps.configPath;
  return resolveOpencodeConfigPath({
    env: deps.env ?? process.env,
    home: deps.home ?? deps.platform.home,
    platform: deps.platform.platform,
    appData: deps.platform.appData,
  });
}

export function createHarnessOpencodeAdapter(deps: HarnessOpencodeDeps): SetupClientAdapter {
  return createJsonMcpAdapter(deps, {
    id: "opencode",
    label: "OpenCode",
    executableNames: ["opencode"],
    target: configPathFor(deps),
    containerKey: "mcp",
    containerLabel: "mcp container",
    toEntry: toOpencodeEntry,
    fromEntry: fromOpencodeEntry,
  });
}
