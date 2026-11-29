import { join } from "node:path";
import type { HarnessMcpDispatchDeps } from "./harness-mcp-dispatch.js";
import { createJsonMcpAdapter } from "./harness-mcp-shared.js";
import { toGeminiEntry } from "./harness-gemini-cli.js";
import { readJsoncObject } from "./json-config.js";

export type PiExtensionHost = "pi" | "omp";
type PathInputs = { env: NodeJS.ProcessEnv; home: string };

export function piAgentDir(id: PiExtensionHost, { env, home }: PathInputs, location?: string): string {
  if (id === "omp") {
    const root = location || env.OMP_HOME;
    return root ? join(root, "agent") : env.PI_CODING_AGENT_DIR || join(home, ".omp", "agent");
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

export function createHarnessPiAdapter(deps: HarnessMcpDispatchDeps) {
  const input = { env: deps.env ?? process.env, home: deps.home ?? deps.platform.home };
  const agentDir = piAgentDir("pi", input);
  const target = piMcpPath(input);
  return createJsonMcpAdapter(deps, {
    id: "pi",
    label: "Pi",
    executableNames: [],
    available: (mode) => hasPiMcpAdapter(agentDir) || (mode === "remove" && deps.platform.fileExists(target)),
    missingDetail: "pi-mcp-adapter is not configured in Pi settings",
    target,
    containerKey: "mcpServers",
    toEntry: toGeminiEntry,
  });
}
