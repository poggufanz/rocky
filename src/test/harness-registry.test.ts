import test from "node:test";
import assert from "node:assert/strict";
import {
  HARNESS_IDS,
  HARNESS_REGISTRY,
  getHarnessDefinition,
  isHarnessId,
  surfacesFor,
  type HarnessEvidence,
  type HarnessFamily,
  type HarnessId,
} from "../setup/harness-registry.js";

test("registry preserves the existing ID order and appends generic", () => {
  assert.deepEqual(HARNESS_IDS, [
    "claude-code", "codex", "opencode", "antigravity", "cursor", "devin",
    "omp", "pi", "dsh", "vscode", "copilot-cli", "gemini-cli", "generic",
  ]);
  assert.equal(isHarnessId("claude-desktop"), false);
  assert.equal(isHarnessId("codex"), true);
  assert.equal(isHarnessId("generic"), true);
});

test("all harnesses declare their family and Desk support", () => {
  const families = {
    "claude-json": ["claude-code", "codex"],
    "gemini-json": ["antigravity", "gemini-cli"],
    "flat-json": ["cursor", "devin", "vscode", "copilot-cli"],
    "js-plugin": ["opencode", "omp", "pi"],
    "toml-yaml": [],
    "mcp-only": ["dsh"],
    generic: ["generic"],
  } satisfies Record<HarnessFamily, readonly HarnessId[]>;

  for (const [family, ids] of Object.entries(families)) {
    assert.deepEqual(HARNESS_REGISTRY.filter((def) => def.family === family).map((def) => def.id), ids);
  }
  assert.deepEqual(HARNESS_REGISTRY.filter((def) => def.deskSupported).map((def) => def.id), [
    "claude-code", "codex", "opencode", "antigravity", "cursor", "omp", "pi", "vscode", "copilot-cli",
    "gemini-cli", "generic",
  ]);
  assert.equal(getHarnessDefinition("cursor").matrix.rockyStatus, "documented");
  assert.equal(getHarnessDefinition("antigravity").matrix.rockyStatus, "documented");
  assert.equal(getHarnessDefinition("copilot-cli").matrix.rockyStatus, "probe-required");
  assert.equal(getHarnessDefinition("vscode").matrix.rockyStatus, "unverified");
  for (const id of ["opencode", "omp", "pi"] as const) {
    assert.equal(getHarnessDefinition(id).matrix.rockyStatus, "documented");
  }
  assert.deepEqual(surfacesFor("pi"), ["cli"]);
});

test("registry exposes literal MCP configuration hints", () => {
  const claude = getHarnessDefinition("claude-code");
  assert.deepEqual(claude.envVars, ["CLAUDE_CONFIG_DIR"]);
  assert.deepEqual(claude.mcpConfigPathHints, ["~/.claude.json", "$CLAUDE_CONFIG_DIR/.claude.json"]);

  const devin = getHarnessDefinition("devin");
  assert.deepEqual(devin.envVars, []);
  assert.deepEqual(devin.mcpConfigPathHints, ["~/.config/devin/config.json", "%APPDATA%\\devin\\config.json"]);
});

test("generic describes a CLI fallback with manual MCP configuration", () => {
  const generic = getHarnessDefinition("generic");
  assert.equal(generic.label, "Any other CLI agent");
  assert.deepEqual(surfacesFor("generic"), ["cli"]);
  assert.deepEqual(generic.envVars, []);
  assert.deepEqual(generic.mcpConfigPathHints, []);
  assert.equal(generic.matrix.configFormat, "none");
  assert.equal(generic.matrix.syncResponse, "unsupported");
  assert.equal(generic.matrix.rockyStatus, "documented");
});

test("one evidence row per (id, surface)", () => {
  for (const def of HARNESS_REGISTRY) {
    assert.deepEqual(surfacesFor(def.id), def.surfaces);
    assert.ok(def.surfaces.length >= 1);
  }
  assert.deepEqual(surfacesFor("antigravity"), ["cli", "ide"]);
  assert.deepEqual(surfacesFor("cursor"), ["cli", "ide"]);
  assert.deepEqual(surfacesFor("vscode"), ["local"]);
  assert.deepEqual(surfacesFor("dsh"), ["profile"]);
  assert.deepEqual(surfacesFor("codex"), ["cli"]);
});

test("evidence row carries discovery facts, mutation result is a separate type", () => {
  const row: HarnessEvidence = {
    id: "codex",
    surface: "cli",
    detectionStatus: "unknown",
    capabilities: { mcp: "unverified", listening: "unverified" },
    verificationMarkers: {},
  };
  assert.equal(row.detectionStatus, "unknown");
  assert.equal("outcome" in row, false);
});
