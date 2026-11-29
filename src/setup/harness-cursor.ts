import { join } from "node:path";
import type { McpRegistration, SetupClientAdapter } from "./clients.js";
import type { HarnessMcpDispatchDeps } from "./harness-mcp-dispatch.js";
import { createJsonMcpAdapter } from "./harness-mcp-shared.js";

export const CURSOR_EXECUTABLES = ["cursor-agent", "cursor", "agent"] as const;

export function isCursorInstallPath(realPath: string): boolean {
  const components = realPath.toLowerCase().split(/[\\/]/u);
  const executable = components.pop()?.replace(/\.(?:exe|cmd|com)$/u, "");
  return executable === "cursor" || executable === "cursor-agent"
    || components.some((part, index) => part === ".cursor" || part === "cursor-agent" || part === "cursor.app"
      || (part === "cursor" && components[index - 1] === "programs"));
}

export function resolveCursorMcpPath(home: string): string {
  return join(home, ".cursor", "mcp.json");
}

export function toCursorEntry({ command, args, env }: McpRegistration): Record<string, unknown> {
  return { command, args, env };
}

export function createHarnessCursorAdapter(deps: HarnessMcpDispatchDeps): SetupClientAdapter {
  return createJsonMcpAdapter(deps, {
    id: "cursor",
    label: "Cursor",
    executableNames: CURSOR_EXECUTABLES,
    acceptExecutablePath: (name, realPath) => name !== "agent" || isCursorInstallPath(realPath),
    target: resolveCursorMcpPath(deps.home ?? deps.platform.home),
    containerKey: "mcpServers",
    toEntry: toCursorEntry,
  });
}
