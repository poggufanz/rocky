/**
 * Closed v1 harness identity + evidence contract.
 * Data only: no filesystem, process, or network access from this module.
 */

export type HarnessId =
  | "claude-code" | "codex" | "opencode" | "antigravity" | "cursor"
  | "devin" | "omp" | "pi" | "dsh" | "vscode" | "copilot-cli" | "gemini-cli" | "generic";

export type HarnessFamily =
  | "claude-json" | "gemini-json" | "flat-json" | "js-plugin"
  | "toml-yaml" | "mcp-only" | "generic";

export type HarnessSurface = "cli" | "ide" | "local" | "profile";

export type DetectionStatus = "binary" | "app" | "config-only" | "not-found" | "unknown";
export type CapabilityStatus = "documented" | "verified" | "unverified" | "unavailable";

export type RockyHarnessStatus = "verified" | "probe-required" | "documented" | "unverified";

export interface HarnessCapabilityMatrixEntry {
  configFormat: "json" | "plugin" | "toml-manual" | "none";
  vendorDocumented: string;
  versionSurface: string;
  syncResponse: "supported" | "probe-required" | "unsupported";
  rockyStatus: RockyHarnessStatus;
  verifiedVersion?: string;
}

export interface HarnessEvidence {
  id: HarnessId;
  surface?: HarnessSurface;
  detectionStatus: DetectionStatus;
  evidencePath?: string;
  observedVersion?: string;
  capabilities: { mcp: CapabilityStatus; listening: CapabilityStatus };
  verificationMarkers: { mcp?: string; listening?: string };
}

export interface HarnessDefinition {
  readonly id: HarnessId;
  readonly label: string;
  readonly family: HarnessFamily;
  readonly surfaces: readonly HarnessSurface[];
  readonly deskSupported: boolean;
  /** Environment variable names used or planned for harness discovery. */
  readonly envVars: readonly string[];
  /** Literal candidate paths for MCP configuration. */
  readonly mcpConfigPathHints: readonly string[];
  readonly evidenceHints: readonly string[];
  readonly capabilityLabels: readonly string[];
  readonly markerNames: { readonly mcp: string; readonly listening: string };
  readonly matrix: HarnessCapabilityMatrixEntry;
}

/**
 * Mutation outcome for a configured target. Separate from HarnessEvidence:
 * applying a mutation result MUST never overwrite discovery evidence.
 */
export interface HarnessOperationResult {
  readonly id: HarnessId;
  readonly surface?: HarnessSurface;
  readonly outcome:
    | "configured" | "already-configured" | "checked" | "removed"
    | "requires-consent" | "unsupported" | "blocked" | "conflict" | "failed";
  readonly detail?: string;
}

export const HARNESS_REGISTRY: readonly HarnessDefinition[] = [
  {
    id: "claude-code",
    label: "Claude Code",
    family: "claude-json",
    surfaces: ["cli"],
    deskSupported: true,
    envVars: ["CLAUDE_CONFIG_DIR"],
    mcpConfigPathHints: ["~/.claude.json", "$CLAUDE_CONFIG_DIR/.claude.json"],
    evidenceHints: ["claude CLI"],
    capabilityLabels: ["mcp", "listening"],
    markerNames: { mcp: "mcp-status", listening: "hook-event" },
    matrix: {
      configFormat: "json",
      vendorDocumented: "JSON ~/.claude/settings.json (SessionStart, UserPromptSubmit, PreToolUse, PostToolUse, PostToolUseFailure, Stop)",
      versionSurface: "CLI",
      syncResponse: "supported",
      rockyStatus: "verified",
    },
  },
  {
    id: "codex",
    label: "Codex CLI",
    family: "claude-json",
    surfaces: ["cli"],
    deskSupported: true,
    envVars: ["CODEX_HOME"],
    mcpConfigPathHints: ["~/.codex/config.toml", "$CODEX_HOME/config.toml"],
    evidenceHints: ["codex CLI"],
    capabilityLabels: ["mcp", "listening"],
    markerNames: { mcp: "mcp-list", listening: "hook-event" },
    matrix: {
      configFormat: "json",
      vendorDocumented: "$CODEX_HOME/hooks.json & .codex/hooks.json (JSON; trust via /hooks, sandbox --dangerously-bypass-hook-trust); inline [hooks] & notify in config.toml",
      versionSurface: "CLI (0.171.0)",
      syncResponse: "supported",
      rockyStatus: "verified",
      verifiedVersion: "0.171.0",
    },
  },
  {
    id: "opencode",
    label: "OpenCode",
    family: "js-plugin",
    surfaces: ["cli"],
    deskSupported: true,
    envVars: ["OPENCODE_CONFIG", "OPENCODE_CONFIG_DIR", "XDG_CONFIG_HOME"],
    mcpConfigPathHints: ["~/.config/opencode/opencode.json", "~/.config/opencode/opencode.jsonc", "%APPDATA%\\opencode\\opencode.json"],
    evidenceHints: ["opencode executable"],
    capabilityLabels: ["mcp", "listening"],
    markerNames: { mcp: "mcp-config", listening: "plugin-event" },
    matrix: {
      configFormat: "plugin",
      vendorDocumented: "Plugin auto-discovery .js/.ts (NOT .mjs): V1 tool.execute.before/after, V2 ctx.tool.hook(\"execute.before\"/\"execute.after\", ...)",
      versionSurface: "CLI (V1 / V2)",
      syncResponse: "probe-required",
      rockyStatus: "documented",
    },
  },
  {
    id: "antigravity",
    label: "Antigravity",
    family: "gemini-json",
    surfaces: ["cli", "ide"],
    deskSupported: true,
    envVars: [],
    mcpConfigPathHints: ["~/.gemini/config/mcp_config.json", "~/.gemini/antigravity/mcp_config.json"],
    evidenceHints: ["agy CLI", "IDE config"],
    capabilityLabels: ["mcp", "listening"],
    markerNames: { mcp: "mcp-config", listening: "hook-event" },
    matrix: {
      configFormat: "json",
      vendorDocumented: "JSON ~/.gemini/config/hooks.json & .agents/hooks.json (PreToolUse requires empty stdout; Stop requires {\"decision\":\"\"}; PostToolUse {})",
      versionSurface: "CLI / IDE",
      syncResponse: "unsupported",
      rockyStatus: "documented",
    },
  },
  {
    id: "cursor",
    label: "Cursor",
    family: "flat-json",
    surfaces: ["cli", "ide"],
    deskSupported: true,
    envVars: ["CURSOR_HOME"],
    mcpConfigPathHints: ["~/.cursor/mcp.json"],
    evidenceHints: ["agent CLI provenance", "IDE config"],
    capabilityLabels: ["mcp", "listening"],
    markerNames: { mcp: "mcp-status", listening: "hook-event" },
    matrix: {
      configFormat: "json",
      vendorDocumented: "JSON ~/.cursor/hooks.json (\"version\": 1, flat { command }; beforeSubmitPrompt requires {\"continue\":true}; afterShellExecution observational)",
      versionSurface: "CLI / IDE",
      syncResponse: "supported",
      rockyStatus: "documented",
    },
  },
  {
    id: "devin",
    label: "Devin CLI",
    family: "flat-json",
    surfaces: ["cli"],
    deskSupported: false,
    envVars: [],
    mcpConfigPathHints: ["~/.config/devin/config.json", "%APPDATA%\\devin\\config.json"],
    evidenceHints: ["devin CLI"],
    capabilityLabels: ["mcp", "listening"],
    markerNames: { mcp: "mcp-status", listening: "hook-event" },
    matrix: {
      configFormat: "json",
      vendorDocumented: "~/.config/devin/config.json / %APPDATA%\\devin\\config.json / .devin/hooks.v1.json (regex matcher; also reads Claude config → duplicate-hook risk)",
      versionSurface: "CLI",
      syncResponse: "probe-required",
      rockyStatus: "unverified",
    },
  },
  {
    id: "omp",
    label: "OMP",
    family: "js-plugin",
    surfaces: ["cli", "profile"],
    deskSupported: true,
    envVars: ["OMP_HOME", "PI_CONFIG_DIR", "PI_CODING_AGENT_DIR"],
    mcpConfigPathHints: ["~/.omp/agent/mcp.json", ".omp/mcp.json"],
    evidenceHints: ["omp command", "active profile"],
    capabilityLabels: ["mcp", "listening"],
    markerNames: { mcp: "mcp-list", listening: "hook-event" },
    matrix: {
      configFormat: "plugin",
      vendorDocumented: "Extensions in ~/.omp/agent/extensions (ExtensionAPI tool_call/tool_result)",
      versionSurface: "CLI / Profile",
      syncResponse: "probe-required",
      rockyStatus: "documented",
    },
  },
  {
    id: "pi",
    label: "Pi",
    family: "js-plugin",
    surfaces: ["cli"],
    deskSupported: true,
    envVars: ["PI_AGENT_DIR", "PI_CODING_AGENT_DIR"],
    mcpConfigPathHints: ["~/.pi/agent/mcp.json"],
    evidenceHints: ["pi CLI", "~/.pi/agent/"],
    capabilityLabels: ["mcp (with pi-mcp-adapter)", "listening"],
    markerNames: { mcp: "mcp-config", listening: "hook-event" },
    matrix: {
      configFormat: "plugin",
      vendorDocumented: "Extensions in ~/.pi/agent/extensions (ExtensionAPI tool_call/tool_result)",
      versionSurface: "CLI",
      syncResponse: "probe-required",
      rockyStatus: "documented",
    },
  },
  {
    id: "dsh",
    label: "DSH",
    family: "mcp-only",
    surfaces: ["profile"],
    deskSupported: false,
    envVars: [],
    mcpConfigPathHints: [],
    evidenceHints: ["dsh --version", "active profile", "dsh --dump-config"],
    capabilityLabels: ["mcp", "listening"],
    markerNames: { mcp: "mcp-client", listening: "hook-event" },
    matrix: {
      configFormat: "none",
      vendorDocumented: "Log-only (no hook installer in Wave 1 scope)",
      versionSurface: "Profile",
      syncResponse: "unsupported",
      rockyStatus: "verified",
    },
  },
  {
    id: "vscode",
    label: "VS Code Local",
    family: "flat-json",
    surfaces: ["local"],
    deskSupported: true,
    envVars: [],
    mcpConfigPathHints: [".vscode/mcp.json"],
    evidenceHints: ["VS Code Local session"],
    capabilityLabels: ["mcp", "listening"],
    markerNames: { mcp: "mcp-config", listening: "hook-event" },
    matrix: {
      configFormat: "json",
      vendorDocumented: "Multi-runtime surface sharing .github/hooks/*.json with Copilot CLI (must avoid double-registering)",
      versionSurface: "Local / IDE",
      syncResponse: "probe-required",
      rockyStatus: "unverified",
    },
  },
  {
    id: "copilot-cli",
    label: "Copilot CLI",
    family: "flat-json",
    surfaces: ["cli"],
    deskSupported: true,
    envVars: ["COPILOT_HOME"],
    mcpConfigPathHints: ["~/.copilot/mcp-config.json", "$COPILOT_HOME/mcp-config.json"],
    evidenceHints: ["copilot CLI"],
    capabilityLabels: ["mcp", "listening"],
    markerNames: { mcp: "mcp-list", listening: "hook-event" },
    matrix: {
      configFormat: "json",
      vendorDocumented: "JSON $COPILOT_HOME/hooks/*.json (default ~/.copilot/hooks/rocky.json, version: 1, bash/powershell; repo .github/hooks/*.json); preToolUse is fail-closed",
      versionSurface: "CLI",
      syncResponse: "probe-required",
      rockyStatus: "probe-required",
    },
  },
  {
    id: "gemini-cli",
    label: "Gemini CLI",
    family: "gemini-json",
    surfaces: ["cli"],
    deskSupported: true,
    envVars: ["GEMINI_SETTINGS"],
    mcpConfigPathHints: ["~/.gemini/settings.json"],
    evidenceHints: ["gemini CLI"],
    capabilityLabels: ["mcp", "listening"],
    markerNames: { mcp: "mcp-list", listening: "hook-event" },
    matrix: {
      configFormat: "json",
      vendorDocumented: "JSON ~/.gemini/settings.json (BeforeTool, AfterTool, BeforeAgent, AfterAgent, SessionStart; timeout in ms)",
      versionSurface: "CLI",
      syncResponse: "supported",
      rockyStatus: "verified",
      verifiedVersion: "0.49.0",
    },
  },
  {
    id: "generic",
    label: "Any other CLI agent",
    family: "generic",
    surfaces: ["cli"],
    deskSupported: true,
    envVars: [],
    mcpConfigPathHints: [],
    evidenceHints: [],
    capabilityLabels: ["mcp"],
    markerNames: { mcp: "mcp-config", listening: "hook-event" },
    matrix: {
      configFormat: "none",
      vendorDocumented: "Manual MCP stdio configuration",
      versionSurface: "CLI",
      syncResponse: "unsupported",
      rockyStatus: "documented",
    },
  },
];

export const HARNESS_IDS: readonly HarnessId[] = Object.freeze(HARNESS_REGISTRY.map(({ id }) => id));

export function isHarnessId(value: unknown): value is HarnessId {
  return typeof value === "string" && (HARNESS_IDS as readonly string[]).includes(value);
}

export function getHarnessDefinition(id: HarnessId): HarnessDefinition {
  const found = HARNESS_REGISTRY.find((entry) => entry.id === id);
  if (found === undefined) throw new Error(`unknown harness id: ${id}`);
  return found;
}

export function surfacesFor(id: HarnessId): readonly HarnessSurface[] {
  const found = HARNESS_REGISTRY.find((entry) => entry.id === id);
  return found === undefined ? [] : found.surfaces;
}
