import { join } from "node:path";
import type { McpRegistration } from "./clients.js";
import { validateDefaultParent } from "./config-path.js";
import type { HarnessMcpDispatchDeps } from "./harness-mcp-dispatch.js";
import { createJsonMcpAdapter, entryToStoredRegistration } from "./harness-mcp-shared.js";
import { readJsoncObject } from "./json-config.js";

export type PiExtensionHost = "pi" | "omp";
type PathInputs = { env: NodeJS.ProcessEnv; home: string };

export function piAgentDir(id: PiExtensionHost, { env, home }: PathInputs, location?: string): string {
  if (id === "omp") {
    const root = location || env.OMP_HOME;
    return root ? join(root, "agent") : env.PI_CODING_AGENT_DIR || join(home, env.PI_CONFIG_DIR || ".omp", "agent");
  }
  return location || env.PI_AGENT_DIR || env.PI_CODING_AGENT_DIR || join(home, ".pi", "agent");
}

export function piMcpPath(input: PathInputs, location?: string): string {
  return join(piAgentDir("pi", input, location), "mcp.json");
}

export function hasPiMcpAdapter(agentDir: string): boolean {
  const settings = readJsoncObject(join(agentDir, "settings.json"));
  if (settings.status !== "valid") return false;
  const { packages, extensions } = settings.value;
  return [packages, extensions].some((entries) => Array.isArray(entries) && entries.some((entry) => {
    const source = typeof entry === "string" ? entry : entry?.source;
    return typeof source === "string" && /(?:^|[/:\\])pi-mcp-adapter(?:$|[@/\\.#])/u.test(source);
  }));
}

export function fromPiEntry(entry: unknown): McpRegistration | undefined {
  const stored = entryToStoredRegistration(entry);
  if (!stored) return undefined;
  // Only Rocky's registration variables establish ownership or go into setup history.
  const env = Object.fromEntries(Object.entries(stored.env)
    .filter(([key]) => key === "ROCKY_HOME" || key === "ROCKY_MCP_EXPOSURE"));
  return { ...stored, env };
}

export function toPiEntry(registration: McpRegistration, existing?: unknown): Record<string, unknown> {
  const prior = existing as { env?: Record<string, string> } | undefined;
  return {
    ...prior,
    command: registration.command,
    args: [...registration.args],
    env: { ...prior?.env, ...registration.env },
  };
}

export function createHarnessPiAdapter(deps: HarnessMcpDispatchDeps) {
  const input = { env: deps.env ?? process.env, home: deps.home ?? deps.platform.home };
  const agentDir = piAgentDir("pi", input);
  const target = piMcpPath(input);
  const checkParent = () => validateDefaultParent(agentDir, { home: input.home, platform: deps.platform.platform });
  return createJsonMcpAdapter(deps, {
    id: "pi",
    label: "Pi",
    executableNames: [],
    available: (mode) => checkParent() !== undefined || hasPiMcpAdapter(agentDir)
      || (mode === "remove" && deps.platform.fileExists(target)),
    missingDetail: "pi-mcp-adapter is not configured in Pi settings",
    get target() {
      const refusal = checkParent();
      if (refusal === undefined) return target;
      const detail = `Pi MCP config path refused at ${target} (${refusal})`;
      return { inspectDetail: detail, mutationDetail: detail };
    },
    containerKey: "mcpServers",
    fromEntry: fromPiEntry,
    toEntry: toPiEntry,
  });
}
