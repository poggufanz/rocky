import { join } from "node:path";
import type { McpRegistration, SetupClientAdapter } from "./clients.js";
import type { PlatformServices } from "./platform.js";
import type { ProcessRunner } from "./process.js";
import { createJsonMcpAdapter } from "./harness-mcp-shared.js";

export interface HarnessClaudeCodeDeps {
  runner: ProcessRunner;
  platform: PlatformServices;
  env?: NodeJS.ProcessEnv;
  home?: string;
  userConfigPath?: string;
  projectConfigPath?: string;
  scope?: "user" | "project";
}

export function toClaudeEntry(registration: McpRegistration): Record<string, unknown> {
  return {
    type: "stdio",
    command: registration.command,
    args: [...registration.args],
    env: { ...registration.env },
  };
}

export function claudeCodeMcpConfigPath(env: NodeJS.ProcessEnv, home: string): string {
  const configured = env.CLAUDE_CONFIG_DIR;
  return configured !== undefined && configured.length > 0
    ? join(configured, ".claude.json")
    : join(home, ".claude.json");
}

export function createHarnessClaudeCodeAdapter(deps: HarnessClaudeCodeDeps): SetupClientAdapter {
  const scope = deps.scope ?? "user";
  const configPath = scope === "project"
    ? deps.projectConfigPath
    : deps.userConfigPath ?? claudeCodeMcpConfigPath(deps.env ?? process.env, deps.home ?? deps.platform.home);
  return createJsonMcpAdapter(deps, {
    id: "claude-code",
    label: "Claude Code",
    executableNames: ["claude"],
    target: configPath ?? {
      inspectDetail: "Claude Code scope is ambiguous: no User or Project config explicitly resolved",
      mutationDetail: "Claude Code scope is ambiguous; refusing to guess a config path",
    },
    containerKey: "mcpServers",
    // Let setup print its legacy host failure diagnostic for a malformed container.
    throwOnMalformedContainerRemoval: true,
    toEntry: toClaudeEntry,
    listArgs: ["mcp", "list", "--scope", scope],
  });
}
