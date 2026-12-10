import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { mkdtempSync, readFileSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import test from "node:test";
import { disabledRecallWithAi } from "../ai/port.js";
import {
  MCP_TOOL_CATALOG,
  MCP_TOOL_CATALOG_CONTRACT,
  MCP_TOOL_CATALOG_VERSION,
  createToolRegistry,
} from "../mcp/tools.js";
import { JSON_RPC_ERROR, LEGACY_PROTOCOL_VERSION, MODERN_PROTOCOL_VERSION } from "../mcp/protocol.js";
import type { MemoryQueries } from "../core/memory-query.js";
import type { McpRegistration } from "../setup/clients.js";
import { checkMcpRegistration } from "../setup/health.js";
import { processRunner, type ProcessResult, type ProcessRunner, type ProcessSession } from "../setup/process.js";

const packageRoot = join(dirname(fileURLToPath(import.meta.url)), "..", "..");

const expectedCatalog = [
  "recall",
  "recent_failures",
  "stats",
  "recall_with_ai",
  "search_knowledge",
  "fetch_record",
  "why_file",
  "teach_lookup",
  "activity_recent",
  "activity_for_file",
  "bundles_list",
  "bundle_get",
  "session_timeline",
  "attempt_history",
  "note_expectation",
] as const;

class ModernHealthSession implements ProcessSession {
  private readonly lines: string[] = [];

  constructor(private readonly tools: readonly unknown[]) {}

  async writeLine(line: string): Promise<void> {
    const message = JSON.parse(line) as { id?: string | number; method: string };
    if (message.method === "server/discover") {
      this.lines.push(JSON.stringify({
        jsonrpc: "2.0",
        id: message.id,
        result: {
          supportedVersions: [MODERN_PROTOCOL_VERSION],
          capabilities: { tools: { listChanged: false } },
        },
      }));
      return;
    }
    if (message.method === "tools/list") {
      this.lines.push(JSON.stringify({
        jsonrpc: "2.0",
        id: message.id,
        result: {
          tools: this.tools.map((tool) => typeof tool === "string" ? { name: tool } : tool),
        },
      }));
      return;
    }
    throw new Error(`unexpected health method: ${message.method}`);
  }

  async readLine(): Promise<string | undefined> {
    return this.lines.shift();
  }

  end(): void {
  }

  kill(): void {
  }

  async wait(): Promise<ProcessResult> {
    return { status: 0, stdout: "", stderr: "" };
  }
}

function fakeModernRunner(tools: readonly unknown[]): ProcessRunner & { session: ModernHealthSession } {
  const session = new ModernHealthSession(tools);
  return {
    session,
    async run() {
      throw new Error("batch runner must not be used for protocol health");
    },
    async openSession() {
      return session;
    },
  };
}

class LegacyHealthSession implements ProcessSession {
  private readonly lines: string[] = [];

  constructor(private readonly tools: readonly unknown[]) {}

  async writeLine(line: string): Promise<void> {
    const message = JSON.parse(line) as { id?: string | number; method: string };
    if (message.method === "server/discover") {
      this.lines.push(JSON.stringify({
        jsonrpc: "2.0",
        id: message.id,
        error: { code: JSON_RPC_ERROR.METHOD_NOT_FOUND, message: "Method not found" },
      }));
      return;
    }
    if (message.method === "initialize") {
      this.lines.push(JSON.stringify({
        jsonrpc: "2.0",
        id: message.id,
        result: {
          protocolVersion: LEGACY_PROTOCOL_VERSION,
          capabilities: { tools: { listChanged: false } },
        },
      }));
      return;
    }
    if (message.method === "notifications/initialized") return;
    if (message.method === "ping") {
      this.lines.push(JSON.stringify({ jsonrpc: "2.0", id: message.id, result: {} }));
      return;
    }
    if (message.method === "tools/list") {
      this.lines.push(JSON.stringify({
        jsonrpc: "2.0",
        id: message.id,
        result: {
          tools: this.tools.map((tool) => typeof tool === "string" ? { name: tool } : tool),
        },
      }));
      return;
    }
    throw new Error(`unexpected legacy health method: ${message.method}`);
  }

  async readLine(): Promise<string | undefined> {
    return this.lines.shift();
  }

  end(): void {}

  kill(): void {}

  async wait(): Promise<ProcessResult> {
    return { status: 0, stdout: "", stderr: "" };
  }
}

function fakeLegacyRunner(tools: readonly unknown[]): ProcessRunner {
  const sessions = [new LegacyHealthSession(tools), new LegacyHealthSession(tools)];
  return {
    async run() {
      throw new Error("batch runner must not be used for protocol health");
    },
    async openSession() {
      const session = sessions.shift();
      assert.ok(session, "legacy health opened more sessions than expected");
      return session;
    },
  };
}

const registration: McpRegistration = {
  name: "rocky",
  command: process.execPath,
  args: [join(packageRoot, "dist", "index.js"), "mcp"],
  env: { ROCKY_MCP_EXPOSURE: "sanitized" },
};

test("MCP catalog exports one frozen fifteen-tool contract and registry order follows it", () => {
  assert.equal(MCP_TOOL_CATALOG_CONTRACT.version, MCP_TOOL_CATALOG_VERSION);
  assert.strictEqual(MCP_TOOL_CATALOG_CONTRACT.tools, MCP_TOOL_CATALOG);
  assert.equal(Object.isFrozen(MCP_TOOL_CATALOG_CONTRACT), true);
  assert.equal(Object.isFrozen(MCP_TOOL_CATALOG_CONTRACT.tools), true);
  const { writeTools } = MCP_TOOL_CATALOG_CONTRACT;
  assert.deepEqual(writeTools, ["note_expectation"]);
  assert.equal(Object.isFrozen(writeTools), true);
  assert.equal(Reflect.set(MCP_TOOL_CATALOG_CONTRACT, "version", 2), false);
  assert.throws(() => (MCP_TOOL_CATALOG as unknown as string[]).push("mutated"), TypeError);
  assert.equal(MCP_TOOL_CATALOG_VERSION, 1);
  assert.deepEqual([...MCP_TOOL_CATALOG.slice(0, 8)], [...expectedCatalog.slice(0, 8)]);
  assert.deepEqual([...MCP_TOOL_CATALOG], [...expectedCatalog]);
  const registry = createToolRegistry({
    writeToolsEnabled: true,
    exposure: "sanitized",
    memory: {} as MemoryQueries,
    recallWithAi: disabledRecallWithAi,
  });
  assert.deepEqual(registry.list().map((definition) => definition.name), expectedCatalog);
  const teach = registry.list().find((definition) => definition.name === "teach_lookup");
  assert.ok(teach !== undefined);
  assert.match(teach.description, /change card/i);
  const note = registry.list().at(-1);
  assert.ok(note);
  assert.equal(note.name, "note_expectation");
  assert.equal(note.description,
    "Before re-running a failing command, you may record what you expect to pass. Stored as your statement; Rocky only records what ran next.");
  assert.deepEqual(note.annotations, {
    readOnlyHint: false,
    destructiveHint: false,
    idempotentHint: false,
    openWorldHint: false,
  });
  for (const definition of registry.list().slice(0, -1)) {
    assert.equal(definition.annotations.readOnlyHint, true, definition.name);
    assert.equal(definition.annotations.idempotentHint, true, definition.name);
  }
});

test("health rejects four-tool servers and accepts the catalog plus foreign extras", async () => {
  const old = fakeModernRunner(expectedCatalog.slice(0, 4));
  const oldResult = await checkMcpRegistration(registration, old, 250);
  assert.equal(oldResult.healthy, false);
  assert.match(oldResult.detail, /incomplete|upgrade/i);

  const modern = fakeModernRunner([...expectedCatalog, "foreign_tool"]);
  const modernResult = await checkMcpRegistration(registration, modern, 250);
  assert.equal(modernResult.healthy, true);
  assert.equal(modernResult.era, "modern");
});

test("health requires all read tools and allows a missing write tool in both eras", async (t) => {
  const readTools = expectedCatalog.slice(0, -1);
  for (const [era, runner] of [["modern", fakeModernRunner], ["legacy", fakeLegacyRunner]] as const) {
    await t.test(era, async () => {
      const readOnly = await checkMcpRegistration(registration, runner(readTools), 250);
      assert.equal(readOnly.healthy, true, readOnly.detail);
      assert.equal(readOnly.era, era);
      const incomplete = await checkMcpRegistration(
        registration, runner(expectedCatalog.filter((name) => name !== "attempt_history")), 250,
      );
      assert.equal(incomplete.healthy, false);
      assert.equal(incomplete.era, era);
    });
  }
});

test("health rejects duplicate, malformed, and case-variant descriptors in both eras", async (t) => {
  const valid = expectedCatalog.map((name) => ({ name }));
  const cases: Array<{ name: string; tools: readonly unknown[]; healthy: boolean }> = [
    { name: "duplicate required", tools: [...valid, { name: "recall" }], healthy: false },
    { name: "duplicate foreign", tools: [...valid, { name: "foreign_tool" }, { name: "foreign_tool" }], healthy: false },
    { name: "missing name", tools: [...valid, { title: "not a tool descriptor" }], healthy: false },
    { name: "null descriptor", tools: [...valid, null], healthy: false },
    { name: "case variant", tools: [{ name: "Recall" }, ...valid.slice(1)], healthy: false },
    { name: "unique foreign extra", tools: [...valid, { name: "foreign_tool" }], healthy: true },
  ];

  for (const entry of cases) {
    await t.test(`modern ${entry.name}`, async () => {
      const result = await checkMcpRegistration(registration, fakeModernRunner(entry.tools), 250);
      assert.equal(result.healthy, entry.healthy, result.detail);
      assert.equal(result.era, "modern");
    });
    await t.test(`legacy ${entry.name}`, async () => {
      const result = await checkMcpRegistration(registration, fakeLegacyRunner(entry.tools), 250);
      assert.equal(result.healthy, entry.healthy, result.detail);
      assert.equal(result.era, "legacy");
    });
  }
});

test("setup status contract names host/MCP registration and agent-hook scope, not spool or model health", () => {
  const indexSource = readFileSync(join(packageRoot, "src", "index.ts"), "utf8");
  const setupSource = readFileSync(join(packageRoot, "src", "commands", "setup.ts"), "utf8");
  const readme = readFileSync(join(packageRoot, "docs", "reference.md"), "utf8");
  const scope = /host\/MCP registration via rocky setup --check\s+and\s+agent-hook state\/capability/u;
  const sources: Array<readonly [string, string]> = [["help source", indexSource], ["setup output", setupSource], ["behavior reference", readme]];
  for (const [label, value] of sources) {
    assert.match(value, scope, `${label} must state the same setup status scope`);
    assert.match(value, /spool and Ollama\/model health\s+are not\s+checked/iu, `${label} must disclose excluded health`);
  }
  const help = spawnSync(process.execPath, [join(packageRoot, "dist", "index.js"), "--help", "--all"], {
    cwd: packageRoot,
    encoding: "utf8",
    env: { ...process.env, NODE_TEST_CONTEXT: undefined },
  });
  assert.equal(help.status, 0, help.stderr);
  assert.match(`${help.stdout}${help.stderr}`, scope);
  assert.match(`${help.stdout}${help.stderr}`, /spool and Ollama\/model health\s+are not\s+checked/iu);
});

test("isolated real rocky MCP child process passes catalog health", { timeout: 10_000 }, async (t) => {
  const root = mkdtempSync(join(tmpdir(), "rocky-mcp-health-"));
  t.after(() => rmSync(root, { recursive: true, force: true }));
  const result = await checkMcpRegistration({
    ...registration,
    env: { ...registration.env, ROCKY_HOME: join(root, ".rocky") },
  }, {
    ...processRunner,
    async openSession(command, args, options) {
      assert.equal(command, process.execPath);
      assert.deepEqual(args, registration.args);
      return processRunner.openSession!(command, args, options);
    },
  }, 3_000);
  assert.equal(result.healthy, true, result.detail);
  assert.equal(result.era, "modern");
});

test("MCP catalog exports frozen optionalTools and health accepts core read tools without optional or write tools", async (t) => {
  const { optionalTools, writeTools, tools } = MCP_TOOL_CATALOG_CONTRACT;
  assert.equal(Object.isFrozen(optionalTools), true);
  assert.deepEqual([...optionalTools], [
    "recall_with_ai",
    "activity_recent",
    "activity_for_file",
    "bundles_list",
    "bundle_get",
    "session_timeline",
  ]);
  const optionalSet = new Set<string>([...optionalTools, ...writeTools]);
  const coreReadTools = tools.filter((name) => !optionalSet.has(name));
  assert.deepEqual(coreReadTools, [
    "recall",
    "recent_failures",
    "stats",
    "search_knowledge",
    "fetch_record",
    "why_file",
    "teach_lookup",
    "attempt_history",
  ]);

  for (const [era, runner] of [["modern", fakeModernRunner], ["legacy", fakeLegacyRunner]] as const) {
    await t.test(era, async () => {
      const coreOnly = await checkMcpRegistration(registration, runner(coreReadTools), 250);
      assert.equal(coreOnly.healthy, true, coreOnly.detail);
      assert.equal(coreOnly.era, era);

      const missingCore = await checkMcpRegistration(
        registration,
        runner(coreReadTools.filter((name) => name !== "why_file")),
        250,
      );
      assert.equal(missingCore.healthy, false);
      assert.equal(missingCore.era, era);
    });
  }
});

test("createToolRegistry gates listening and AI tools when disabled and rejects disabled calls while keeping in-process structuredContent", async () => {
  const gated = createToolRegistry({
    writeToolsEnabled: false,
    listeningToolsEnabled: false,
    aiToolsEnabled: false,
    exposure: "sanitized",
    memory: {
      recall: () => [],
      recentFailures: () => [],
      stats: () => ({ failures: 1, fixEvents: 0, resolved: 0, unresolved: 1 }),
      searchKnowledge: () => [],
      fetchRecord: () => undefined,
      whyFile: () => [],
    },
    recallWithAi: disabledRecallWithAi,
  });
  const names = gated.list().map((d) => d.name);
  assert.deepEqual(names, [
    "recall",
    "recent_failures",
    "stats",
    "search_knowledge",
    "fetch_record",
    "why_file",
    "teach_lookup",
    "attempt_history",
  ]);
  const signal = new AbortController().signal;
  await assert.rejects(() => gated.call("recall_with_ai", { query: "x" }, signal), /unknown tool/);
  await assert.rejects(() => gated.call("activity_recent", { repo: "/work/repo" }, signal), /unknown tool/);
  const stats = await gated.call("stats", {}, signal);
  assert.equal(stats.structuredContent.failures, 1);
  assert.deepEqual(JSON.parse(stats.content[0].text), stats.structuredContent);
});
