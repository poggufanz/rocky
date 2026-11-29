import { join } from "node:path";
import type { McpRegistration, SetupClientAdapter } from "./clients.js";
import type { HarnessMcpDispatchDeps } from "./harness-mcp-dispatch.js";
import { createJsonMcpAdapter } from "./harness-mcp-shared.js";

export const CURSOR_EXECUTABLES = ["cursor-agent", "cursor", "agent"] as const;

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
    target: resolveCursorMcpPath(deps.home ?? deps.platform.home),
    containerKey: "mcpServers",
    toEntry: toCursorEntry,
  });
}
