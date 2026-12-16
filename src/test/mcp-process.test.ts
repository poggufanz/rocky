import assert from "node:assert/strict";
import { spawn, spawnSync, type ChildProcessWithoutNullStreams } from "node:child_process";
import {
  appendFileSync,
  lstatSync,
  mkdirSync,
  mkdtempSync,
  readFileSync,
  readdirSync,
  readlinkSync,
  rmSync,
  writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join, relative } from "node:path";
import { createInterface } from "node:readline";
import { PACKAGE_NAME, PACKAGE_VERSION } from "../core/package-info.js";
import test from "node:test";
import { fileURLToPath } from "node:url";
import { singleFlightRecallAi } from "../ai/recall-ai.js";
import type { RecallWithAiPort } from "../ai/port.js";
import type { MemoryRecord } from "../core/memory-read.js";
import { createMemoryQueries, type MemoryQueries, type RecallHit } from "../core/memory-query.js";
import { MAX_FIELD_BYTES } from "../mcp/privacy.js";
import { createToolRegistry } from "../mcp/tools.js";

const repoRoot = join(dirname(fileURLToPath(import.meta.url)), "..", "..");
const cli = join(repoRoot, "dist", "index.js");
const fixtureMemory = join(repoRoot, "test", "fixtures", "mcp", "memory.jsonl");
const slowFetch = join(repoRoot, "test", "fixtures", "mcp", "slow-fetch.cjs");

// Hang guard only -- every use below bounds how long a spawned child (or a
// single protocol round trip with one) may take before the wait gives up;
// none of these values are assertions about correctness. On a loaded
// windows-latest CI runner, Node startup plus CLI initialization alone can
// exceed the previous 2_000ms bound, turning a healthy child into a false
// timeout. 20s per operation is generous enough to absorb that contention
// while still catching a genuine hang; PROCESS_HANG_GUARD_MS's own callers
// use node:test's per-test { timeout } to allow enough headroom for tests
// that perform several such operations in sequence.
const PROCESS_HANG_GUARD_MS = 20_000;
const modernMeta = {
  "io.modelcontextprotocol/protocolVersion": "2026-07-28",
  "io.modelcontextprotocol/clientCapabilities": {},
  "io.modelcontextprotocol/clientInfo": { name: "rocky-process-test", version: "1.0.0" },
};

function maximumRawHit(index: number): RecallHit {
  const field = String(index).repeat(MAX_FIELD_BYTES);
  return {
    failure: {
      kind: "failure", id: field, ts: index, cwd: field, cmd: field, exitCode: 1,
      fingerprint: field, signature: [field], excerpt: field,
    },
    fix: {
      kind: "fix", id: field, ts: index, cwd: field, cmd: field, failureIds: [field],
    },
    score: 1,
  };
}

interface JsonRpcResponse {
  jsonrpc: "2.0";
  id: string | number | null;
  result?: Record<string, unknown>;
  error?: { code: number; message: string };
}

interface SnapshotEntry {
  path: string;
  type: "directory" | "file" | "symlink" | "other";
  bytes: string;
  mtimeNs: string;
}

function seedHome(t: test.TestContext): string {
  const home = mkdtempSync(join(tmpdir(), "rocky-mcp-process-"));
  t.after(() => rmSync(home, { recursive: true, force: true }));
  mkdirSync(join(home, "nested", "sentinels"), { recursive: true });
  writeFileSync(join(home, "memory.jsonl"), readFileSync(fixtureMemory));
  writeFileSync(join(home, "config.json"), JSON.stringify({
    version: 1,
    ai: { enabled: false },
  }) + "\n");
  writeFileSync(join(home, "pending"), "pending-sentinel\n");
  writeFileSync(join(home, "guard.rules"), "^rm -rf\\tguard sentinel\n");
  writeFileSync(join(home, "nested", "sentinels", "unrelated.bin"), Buffer.from([0, 1, 2, 255]));
  return home;
}

function isAdvisoryIndexPath(path: string): boolean {
  const base = path.split("/").pop() ?? path;
  const winBase = base.split("\\").pop() ?? base;
  return winBase === "memory.idx.jsonl" || winBase.endsWith(".lock") || winBase.includes(".tmp.");
}

function snapshotTree(root: string): SnapshotEntry[] {
  const entries: SnapshotEntry[] = [];
  const visit = (path: string): void => {
    if (path !== root && isAdvisoryIndexPath(path)) return;
    const stat = lstatSync(path, { bigint: true });
    const type = stat.isDirectory() ? "directory" : stat.isFile() ? "file" : stat.isSymbolicLink() ? "symlink" : "other";
    entries.push({
      path: relative(root, path) || ".",
      type,
      bytes: type === "file"
        ? readFileSync(path).toString("base64")
        : type === "symlink" ? Buffer.from(readlinkSync(path), "utf8").toString("base64") : "",
      // Directory mtimes move when an advisory sidecar is (re)built; the
      // file list above already proves no user state was added or removed.
      mtimeNs: type === "directory" ? "" : stat.mtimeNs.toString(),
    });
    if (type === "directory") {
      for (const name of readdirSync(path).sort()) visit(join(path, name));
    }
  };
  visit(root);
  return entries;
}

function modernRequest(id: string, method: string, params: Record<string, unknown> = {}): Record<string, unknown> {
  return { jsonrpc: "2.0", id, method, params: { _meta: modernMeta, ...params } };
}

function legacyRequest(id: string, method: string, params: Record<string, unknown> = {}): Record<string, unknown> {
  return { jsonrpc: "2.0", id, method, params };
}

function waitForChildCompletion(child: ChildProcessWithoutNullStreams): Promise<{
  code: number | null;
  signal: NodeJS.Signals | null;
}> {
  return new Promise((resolve, reject) => {
    child.once("error", reject);
    child.once("close", (code, signal) => resolve({ code, signal }));
  });
}

class McpCliProcess {
  readonly child: ChildProcessWithoutNullStreams;
  readonly stdoutLines: string[] = [];
  private readonly lineIterator: AsyncIterator<string>;
  private readonly stdoutChunks: Buffer[] = [];
  private readonly stderrChunks: Buffer[] = [];
  private readonly closed: Promise<{ code: number | null; signal: NodeJS.Signals | null }>;

  constructor(
    home: string,
    exposure = "sanitized",
    preload?: string,
    writeSetting?: "off",
    proposeRuleSetting?: "off",
    extraEnv: Record<string, string | undefined> = {},
  ) {
    this.child = spawn(process.execPath, [
      ...(preload === undefined ? [] : ["--require", preload]),
      cli, "mcp",
    ], {
      cwd: repoRoot,
      env: {
        ...process.env,
        ROCKY_HOME: home,
        ROCKY_MCP_EXPOSURE: exposure,
        ROCKY_MCP_WRITE: writeSetting,
        ...(proposeRuleSetting === undefined ? {} : { ROCKY_PROPOSE_RULE: proposeRuleSetting }),
        ...extraEnv,
      },
      stdio: ["pipe", "pipe", "pipe"],
    });
    this.lineIterator = createInterface({ input: this.child.stdout, crlfDelay: Infinity })[Symbol.asyncIterator]();
    this.child.stdout.on("data", (chunk: Buffer) => this.stdoutChunks.push(Buffer.from(chunk)));
    this.child.stderr.on("data", (chunk: Buffer) => this.stderrChunks.push(Buffer.from(chunk)));
    this.closed = waitForChildCompletion(this.child);
  }

  notify(message: Record<string, unknown>): void {
    this.child.stdin.write(`${JSON.stringify(message)}\n`);
  }

  async request(message: Record<string, unknown>): Promise<JsonRpcResponse> {
    this.notify(message);
    return this.nextResponse();
  }

  async nextResponse(): Promise<JsonRpcResponse> {
    const next = await withTimeout(this.lineIterator.next(), PROCESS_HANG_GUARD_MS, "MCP response");
    assert.equal(next.done, false, `server closed before response; stderr: ${this.stderr()}`);
    const line = next.value ?? "";
    this.stdoutLines.push(line);
    let parsed: unknown;
    assert.doesNotThrow(() => { parsed = JSON.parse(line); }, `stdout is not JSON: ${line}`);
    assert.equal(typeof parsed, "object");
    assert.notEqual(parsed, null);
    return parsed as JsonRpcResponse;
  }

  async close(): Promise<{ code: number | null; signal: NodeJS.Signals | null }> {
    this.child.stdin.end();
    return withTimeout(this.closed, PROCESS_HANG_GUARD_MS, "MCP EOF close");
  }

  stderr(): string {
    return Buffer.concat(this.stderrChunks).toString("utf8");
  }

  assertJsonOnlyStdout(): void {
    const output = Buffer.concat(this.stdoutChunks).toString("utf8");
    assert.ok(output.endsWith("\n"), "protocol responses must be newline framed");
    const lines = output.split("\n").filter((line) => line.length > 0);
    assert.equal(lines.length, this.stdoutLines.length, "unexpected protocol stdout line");
    for (const line of lines) {
      assert.doesNotThrow(() => JSON.parse(line), `stdout is not JSON: ${line}`);
    }
  }
}

async function waitFor(predicate: () => boolean, label: string): Promise<void> {
  const deadline = Date.now() + PROCESS_HANG_GUARD_MS;
  while (!predicate()) {
    if (Date.now() >= deadline) throw new Error(`${label} exceeded ${PROCESS_HANG_GUARD_MS}ms`);
    await new Promise<void>((resolve) => setTimeout(resolve, 10));
  }
}

function slowFetchPrompt(stderr: string): Record<string, unknown> {
  const prefix = "SLOW_FETCH_PROMPT_BASE64 ";
  const line = stderr.split("\n").find((value) => value.startsWith(prefix));
  assert.notEqual(line, undefined, "slow fetch did not capture an AI prompt");
  return JSON.parse(Buffer.from(line!.slice(prefix.length), "base64").toString("utf8")) as Record<string, unknown>;
}

async function withTimeout<T>(promise: Promise<T>, timeoutMs: number, label: string): Promise<T> {
  let timer: ReturnType<typeof setTimeout> | undefined;
  try {
    return await Promise.race([
      promise,
      new Promise<T>((_resolve, reject) => {
        timer = setTimeout(() => reject(new Error(`${label} exceeded ${timeoutMs}ms`)), timeoutMs);
      }),
    ]);
  } finally {
    if (timer !== undefined) clearTimeout(timer);
  }
}

function assertToolCatalog(response: JsonRpcResponse): void {
  assert.deepEqual((response.result?.tools as { name: string }[]).map((tool) => tool.name), [
    "recall", "recent_failures", "stats", "search_knowledge", "fetch_record", "why_file", "teach_lookup",
    "attempt_history", "note_expectation", "propose_rule",
  ]);
  assert.equal(JSON.stringify(response).includes('"cwd"'), false);
}

function structured(response: JsonRpcResponse): Record<string, unknown> {
  assert.ok(response.result !== undefined, JSON.stringify(response));
  assert.equal("structuredContent" in response.result, false, "wire tools/call must omit structuredContent by default");
  const content = response.result.content as readonly [{ type: "text"; text: string }];
  assert.ok(Array.isArray(content) && content.length === 1 && content[0]?.type === "text");
  const value = JSON.parse(content[0].text) as unknown;
  assert.equal(typeof value, "object");
  assert.notEqual(value, null);
  return value as Record<string, unknown>;
}

const calls = [
  ["recall", { query: "missing module" }],
  ["recent_failures", {}],
  ["stats", {}],
  ["search_knowledge", { query: "missing module" }],
  ["fetch_record", { id: "fixture-failure-resolved" }],
  ["why_file", { path: "src/app.css", limit: 1 }],
] as const;

test("compiled CLI serves modern discovery, listing, and every read-only tool without mutating state", { timeout: PROCESS_HANG_GUARD_MS * 3 }, async (t) => {
  const home = seedHome(t);
  const before = snapshotTree(home);
  const server = new McpCliProcess(home);
  t.after(() => { server.child.kill(); });

  const discovery = await server.request(modernRequest("modern-discover", "server/discover"));
  assert.deepEqual(discovery.result?.supportedVersions, ["2026-07-28"]);
  assert.deepEqual(discovery.result?._meta, {
    "io.modelcontextprotocol/serverInfo": { name: PACKAGE_NAME, version: PACKAGE_VERSION },
  });
  assertToolCatalog(await server.request(modernRequest("modern-list", "tools/list")));

  const responses = new Map<string, JsonRpcResponse>();
  for (const [name, args] of calls) {
    responses.set(name, await server.request(modernRequest(`modern-${name}`, "tools/call", { name, arguments: args })));
  }
  assert.equal((structured(responses.get("stats")!).failures), 2);
  const disabledAi = await server.request(modernRequest("modern-ai-disabled", "tools/call", {
    name: "recall_with_ai", arguments: { query: "missing module" },
  }));
  assert.deepEqual(disabledAi.error, { code: -32602, message: "Invalid params" });
  const disabledListening = await server.request(modernRequest("modern-listening-disabled", "tools/call", {
    name: "activity_recent", arguments: { repo: "/work/repo" },
  }));
  assert.deepEqual(disabledListening.error, { code: -32602, message: "Invalid params" });
  assert.equal(JSON.stringify([...responses.values()]).includes("fixture-secret-value"), false);
  assert.equal(JSON.stringify([...responses.values()]).includes("/private/rocky"), false);

  const exit = await server.close();
  assert.deepEqual(exit, { code: 0, signal: null });
  assert.equal(server.stderr(), "");
  assert.ok(server.stdoutLines.length > 0);
  server.assertJsonOnlyStdout();
  assert.deepEqual(snapshotTree(home), before);
});

test("compiled MCP command honors both write toggles and propose_rule kill switches", { timeout: PROCESS_HANG_GUARD_MS * 4 }, async (t) => {
  for (const setting of ["enabled", "environment", "sentinel", "propose-env-off", "propose-sentinel-off"] as const) {
    await t.test(setting, async (subtest) => {
      const home = seedHome(subtest);
      if (setting === "sentinel") writeFileSync(join(home, "mcp-write-off"), "");
      if (setting === "propose-sentinel-off") writeFileSync(join(home, "propose-rule-off"), "");
      const before = snapshotTree(home);
      const server = new McpCliProcess(
        home,
        "sanitized",
        undefined,
        setting === "environment" ? "off" : undefined,
        setting === "propose-env-off" ? "off" : undefined,
      );
      try {
        const { result } = await server.request(modernRequest("list", "tools/list"));
        const definitions = result?.tools as { name: string }[];
        const names = definitions.map((d) => d.name);
        if (setting === "enabled") {
          assert.equal(definitions.length, 10);
          assert.equal(names.includes("propose_rule"), true);
        } else if (setting === "propose-env-off" || setting === "propose-sentinel-off") {
          assert.equal(definitions.length, 9);
          assert.equal(names.includes("note_expectation"), true);
          assert.equal(names.includes("propose_rule"), false);
          const proposeRes = await server.request(modernRequest("propose", "tools/call", {
            name: "propose_rule",
            arguments: {
              claim: "Retries stay capped at three because the upstream API bans bursts.",
              files: ["src/retry.ts"],
              quotes: [{ path: "src/retry.ts", text: "const MAX_RETRIES = 3;" }],
            },
          }));
          assert.deepEqual(proposeRes.error, { code: -32602, message: "Invalid params" });
        } else {
          assert.equal(definitions.length, 8);
          assert.equal(names.includes("note_expectation"), false);
          assert.equal(names.includes("propose_rule"), false);
        }
        const response = await server.request(modernRequest("note", "tools/call", {
          name: "note_expectation", arguments: { text: "The next run should pass." },
        }));
        if (setting === "enabled" || setting === "propose-env-off" || setting === "propose-sentinel-off") {
          assert.equal(structured(response).recorded, true);
        } else {
          assert.deepEqual(response.error, { code: -32602, message: "Invalid params" });
          assert.deepEqual(snapshotTree(home), before);
        }
      } finally {
        await server.close();
      }
    });
  }
});

test("MCP keeps stats responsive during one local-AI request and sends strictest sanitized evidence", { timeout: PROCESS_HANG_GUARD_MS * 3 }, async (t) => {
  const home = seedHome(t);
  writeFileSync(join(home, "config.json"), JSON.stringify({
    version: 1,
    ai: { enabled: true, provider: "ollama", model: "test-model", exposure: "sanitized" },
  }) + "\n");
  const before = snapshotTree(home);
  const server = new McpCliProcess(home, "raw", slowFetch);

  server.notify(modernRequest("ai-first", "tools/call", {
    name: "recall_with_ai", arguments: { query: "missing module" },
  }));
  await waitFor(() => server.stderr().includes("SLOW_FETCH_PROMPT_BASE64 "), "slow local AI request start");

  const prompt = JSON.stringify(slowFetchPrompt(server.stderr()));
  assert.doesNotMatch(prompt, /"cwd"|"excerpt"|\/private\/rocky|fixture-secret-value|Bearer fixture-secret-value/);

  server.notify(modernRequest("ai-busy", "tools/call", {
    name: "recall_with_ai", arguments: { query: "missing module" },
  }));
  server.notify(modernRequest("responsive-stats", "tools/call", { name: "stats", arguments: {} }));

  const responses = new Map<string | number | null, JsonRpcResponse>();
  const first = await server.nextResponse();
  const second = await server.nextResponse();
  responses.set(first.id, first);
  responses.set(second.id, second);

  const busy = responses.get("ai-busy");
  const stats = responses.get("responsive-stats");
  assert.equal(structured(busy!).aiStatus, "busy");
  assert.deepEqual(structured(busy!).rankedCandidateIds, ["c1"]);
  assert.equal(structured(stats!).failures, 2);

  server.notify({ jsonrpc: "2.0", method: "notifications/cancelled", params: { requestId: "ai-first" } });
  const exit = await server.close();
  assert.deepEqual(exit, { code: 0, signal: null });
  server.assertJsonOnlyStdout();
  assert.deepEqual(snapshotTree(home), before);
});

test("MCP tool registry returns busy without queuing and only accepts a fully valid AI reorder", async () => {
  const records: MemoryRecord[] = [
    {
      kind: "failure", id: "candidate-one", ts: 1, cwd: "/private/one", cmd: "needle first", exitCode: 1,
      fingerprint: "first", signature: ["needle"], excerpt: "first",
    },
    {
      kind: "failure", id: "candidate-two", ts: 2, cwd: "/private/two", cmd: "needle second", exitCode: 1,
      fingerprint: "second", signature: ["needle"], excerpt: "second",
    },
  ];
  let finishFirst: ((value: Awaited<ReturnType<RecallWithAiPort["run"]>>) => void) | undefined;
  const deferred: RecallWithAiPort = {
    async run() {
      return await new Promise((resolve) => { finishFirst = resolve; });
    },
  };
  const registry = createToolRegistry({
    writeToolsEnabled: false,
    exposure: "sanitized",
    memory: createMemoryQueries(() => records),
    recallWithAi: singleFlightRecallAi(deferred),
  });
  const first = registry.call("recall_with_ai", { query: "needle" }, new AbortController().signal);
  const busy = await registry.call("recall_with_ai", { query: "needle" }, new AbortController().signal);
  const stats = await registry.call("stats", {}, new AbortController().signal);
  assert.equal(busy.structuredContent.aiStatus, "busy");
  assert.deepEqual(busy.structuredContent.rankedCandidateIds, ["c1", "c2"]);
  assert.equal(stats.structuredContent.failures, 2);
  finishFirst?.({ aiStatus: "used", rankedCandidateIds: ["c2", "c1"] });
  assert.deepEqual((await first).structuredContent.rankedCandidateIds, ["c2", "c1"]);

  const reordered = await createToolRegistry({
    writeToolsEnabled: false,
    exposure: "sanitized",
    memory: createMemoryQueries(() => records),
    recallWithAi: { async run() { return { aiStatus: "used", rankedCandidateIds: ["c2", "c1"] }; } },
  }).call("recall_with_ai", { query: "needle" }, new AbortController().signal);
  assert.deepEqual((reordered.structuredContent.items as { candidateId: string }[]).map((item) => item.candidateId), ["c2", "c1"]);

  for (const outcome of [
    {
      aiStatus: "used" as const,
      rankedCandidateIds: ["c2", "not-a-candidate"],
      evidenceRefs: ["c2.failure"],
      act: "known_fix" as const,
      confidence: 0.9,
      explanation: "must be discarded",
    },
    {
      aiStatus: "used" as const,
      rankedCandidateIds: ["c2", "c2"],
      evidenceRefs: ["c2.failure"],
      act: "known_fix" as const,
      confidence: 0.9,
      explanation: "must be discarded",
    },
    {
      aiStatus: "used" as const,
      rankedCandidateIds: ["c2", "c1"],
      evidenceRefs: ["c2.failure", "outside.failure"],
      act: "known_fix" as const,
      confidence: 0.9,
      explanation: "must be discarded",
    },
  ]) {
    const rejected = await createToolRegistry({
      writeToolsEnabled: false,
      exposure: "sanitized",
      memory: createMemoryQueries(() => records),
      recallWithAi: { async run() { return outcome; } },
    }).call("recall_with_ai", { query: "needle" }, new AbortController().signal);
    assert.equal(rejected.structuredContent.aiStatus, "invalid_output");
    assert.deepEqual(rejected.structuredContent.rankedCandidateIds, ["c1", "c2"]);
    assert.deepEqual((rejected.structuredContent.items as { candidateId: string }[]).map((item) => item.candidateId), ["c1", "c2"]);
    for (const field of ["act", "confidence", "explanation", "evidenceRefs"]) {
      assert.equal(field in rejected.structuredContent, false, `${field} survived invalid used outcome`);
    }
  }
});

test("MCP keeps sparse projected IDs aligned with original AI candidates", async () => {
  const third: RecallHit = {
    failure: {
      kind: "failure", id: "third", ts: 3, cwd: "/work", cmd: "original third command", exitCode: 1,
      fingerprint: "third-fingerprint", signature: ["needle"], excerpt: "third excerpt",
    },
    score: 1,
  };
  const hits = [maximumRawHit(1), maximumRawHit(2), third];
  const memory: MemoryQueries = {
    recall() { return hits; },
    recentFailures() { return []; },
    stats() { return { failures: 3, fixEvents: 2, resolved: 2, unresolved: 1 }; },
    searchKnowledge() { return []; },
    fetchRecord() { return undefined; },
    whyFile() { return []; },
  };
  const result = await createToolRegistry({
    writeToolsEnabled: false,
    exposure: "raw",
    memory,
    recallWithAi: {
      async run() {
        return {
          aiStatus: "used",
          rankedCandidateIds: ["c3"],
          evidenceRefs: ["c3.failure"],
          act: "unresolved",
          confidence: 0.9,
          explanation: "Third failure is strongest match.",
        };
      },
    },
  }).call("recall_with_ai", { query: "needle", limit: 3 }, new AbortController().signal);

  assert.equal(result.structuredContent.aiStatus, "used");
  assert.deepEqual(
    (result.structuredContent.items as { candidateId: string; command: string }[])
      .map(({ candidateId, command }) => [candidateId, command]),
    [["c3", "original third command"]],
  );
  assert.deepEqual(result.structuredContent.rankedCandidateIds, ["c3"]);
  assert.deepEqual(result.structuredContent.evidenceRefs, ["c3.failure"]);
});

test("MCP rejects a used ranking that includes a known but unhanded sparse candidate", async () => {
  const first: RecallHit = {
    failure: {
      kind: "failure", id: "first", ts: 1, cwd: "/work", cmd: "original first command", exitCode: 1,
      fingerprint: "first-fingerprint", signature: ["needle"], excerpt: "first excerpt",
    },
    score: 1,
  };
  const third: RecallHit = {
    failure: {
      kind: "failure", id: "third", ts: 3, cwd: "/work", cmd: "original third command", exitCode: 1,
      fingerprint: "third-fingerprint", signature: ["needle"], excerpt: "third excerpt",
    },
    score: 1,
  };
  const hits = [first, maximumRawHit(2), third];
  const memory: MemoryQueries = {
    recall() { return hits; },
    recentFailures() { return []; },
    stats() { return { failures: 3, fixEvents: 2, resolved: 2, unresolved: 1 }; },
    searchKnowledge() { return []; },
    fetchRecord() { return undefined; },
    whyFile() { return []; },
  };
  let handedCandidateIds: string[] | undefined;
  const result = await createToolRegistry({
    writeToolsEnabled: false,
    exposure: "raw",
    memory,
    recallWithAi: {
      async run(input) {
        handedCandidateIds = input.candidateIds === undefined ? undefined : [...input.candidateIds];
        return {
          aiStatus: "used" as const,
          rankedCandidateIds: ["c1", "c2"],
          evidenceRefs: ["c1.failure"],
          act: "unresolved" as const,
          confidence: 0.9,
          explanation: "must be discarded",
        };
      },
    },
  }).call("recall_with_ai", { query: "needle", limit: 3 }, new AbortController().signal);

  assert.deepEqual(handedCandidateIds, ["c1", "c3"]);
  assert.equal(result.structuredContent.aiStatus, "invalid_output");
  assert.deepEqual(
    (result.structuredContent.items as { candidateId: string }[]).map((item) => item.candidateId),
    ["c1"],
  );
  assert.deepEqual(result.structuredContent.rankedCandidateIds, ["c1"]);
  for (const field of ["act", "confidence", "explanation", "evidenceRefs"]) {
    assert.equal(field in result.structuredContent, false, `${field} survived invalid used outcome`);
  }
});

test("compiled CLI serves a separate legacy lifecycle and reloads externally appended memory", { timeout: PROCESS_HANG_GUARD_MS * 3 }, async (t) => {
  const home = seedHome(t);
  const server = new McpCliProcess(home);
  t.after(() => { server.child.kill(); });

  const initialized = await server.request({
    jsonrpc: "2.0",
    id: "legacy-initialize",
    method: "initialize",
    params: {
      protocolVersion: "2025-11-25",
      capabilities: {},
      clientInfo: { name: "rocky-process-test", version: "1.0.0" },
    },
  });
  assert.equal(initialized.result?.protocolVersion, "2025-11-25");
  server.notify({ jsonrpc: "2.0", method: "notifications/initialized", params: {} });
  assert.deepEqual((await server.request(legacyRequest("legacy-ping", "ping"))).result, {});
  assertToolCatalog(await server.request(legacyRequest("legacy-list", "tools/list")));

  const initialStats = structured(await server.request(legacyRequest("legacy-stats-before", "tools/call", {
    name: "stats", arguments: {},
  })));
  assert.equal(initialStats.failures, 2);

  appendFileSync(join(home, "memory.jsonl"), JSON.stringify({
    kind: "failure",
    id: "externally-appended",
    ts: 1700000003000,
    cwd: "/external/private/path",
    cmd: "node external.js",
    exitCode: 1,
    fingerprint: "external-fingerprint",
    signature: ["ExternalError"],
    excerpt: "external append",
  }) + "\n");
  const afterExternalAppend = snapshotTree(home);

  const responses = new Map<string, JsonRpcResponse>();
  for (const [name, args] of calls) {
    responses.set(name, await server.request(legacyRequest(`legacy-${name}`, "tools/call", { name, arguments: args })));
  }
  assert.equal(structured(responses.get("stats")!).failures, 3);
  assert.equal(JSON.stringify([...responses.values()]).includes("/external/private/path"), false);

  const exit = await server.close();
  assert.deepEqual(exit, { code: 0, signal: null });
  assert.equal(server.stderr(), "");
  server.assertJsonOnlyStdout();
  assert.deepEqual(snapshotTree(home), afterExternalAppend);
});

test("MCP usage diagnostics sanitize adversarial argv without adding protocol output", () => {
  const home = mkdtempSync(join(tmpdir(), "rocky-mcp-usage-home-"));
  try {
    const hostile = "junk\u001b[2J\u0007\u009b2J\u202e\u2066\nforged";
    const result = spawnSync(process.execPath, [cli, "mcp", hostile], {
      cwd: repoRoot,
      env: { ...process.env, ROCKY_HOME: home },
      input: "",
      encoding: "utf8",
      timeout: PROCESS_HANG_GUARD_MS,
      windowsHide: true,
    });

    assert.equal(result.error, undefined, String(result.error));
    assert.equal(result.signal, null);
    assert.equal(result.status, 2, result.stderr);
    assert.equal(result.stdout, "");
    assert.equal(result.stderr.split("\n").length, 3, result.stderr);
    assert.match(result.stderr, /usage: rocky mcp\n$/u);
    const withoutFraming = result.stderr.replace(/\n/gu, "");
    assert.doesNotMatch(withoutFraming, /[\u0000-\u001f\u007f-\u009f\u061c\u200e\u200f\u202a-\u202e\u2066-\u2069]/u);
  } finally {
    rmSync(home, { recursive: true, force: true });
  }
});

test("uppercase RAW exposure fails before protocol output with one concise diagnostic", { timeout: PROCESS_HANG_GUARD_MS + 10_000 }, async (t) => {
  const home = seedHome(t);
  const result = spawnSync(process.execPath, [cli, "mcp"], {
    cwd: repoRoot,
    env: { ...process.env, ROCKY_HOME: home, ROCKY_MCP_EXPOSURE: "RAW" },
    input: "",
    encoding: "utf8",
    timeout: PROCESS_HANG_GUARD_MS,
  });

  assert.equal(result.error, undefined);
  assert.equal(result.status, 1);
  assert.equal(result.stdout, "");
  assert.match(result.stderr, /^rocky: Invalid exposure: RAW\.\n$/);
});

test("help advertises MCP as a stream-only command", () => {
  const result = spawnSync(process.execPath, [cli, "--help", "--all"], { cwd: repoRoot, encoding: "utf8" });
  assert.equal(result.status, 0, result.stderr);
  assert.match(result.stdout, /rocky mcp\s+serve read-only memory tools over stdio\./);
});

test("child completion waits for inherited stdout and stderr pipes before trailing-output audit", { timeout: PROCESS_HANG_GUARD_MS + 10_000 }, async () => {
  const grandchildScript = [
    "setTimeout(() => {",
    "  process.stdout.write('trailing text\\n');",
    "  process.stderr.write('trailing diagnostic\\n');",
    "}, 100);",
  ].join("\n");
  const childScript = [
    "const { spawn } = require('node:child_process');",
    `const tail = spawn(process.execPath, ['-e', ${JSON.stringify(grandchildScript)}], { detached: true, stdio: ['ignore', 1, 2] });`,
    "tail.unref();",
    "process.stdout.write('{\"jsonrpc\":\"2.0\"}\\n');",
  ].join("\n");
  const child = spawn(process.execPath, ["-e", childScript], { stdio: ["pipe", "pipe", "pipe"] });
  let stdout = "";
  let stderr = "";
  let stdoutEnded = false;
  let stderrEnded = false;
  child.stdout.setEncoding("utf8");
  child.stderr.setEncoding("utf8");
  child.stdout.on("data", (chunk: string) => { stdout += chunk; });
  child.stderr.on("data", (chunk: string) => { stderr += chunk; });
  child.stdout.once("end", () => { stdoutEnded = true; });
  child.stderr.once("end", () => { stderrEnded = true; });

  const completed = await withTimeout(waitForChildCompletion(child), PROCESS_HANG_GUARD_MS, "fixture child close");

  assert.deepEqual(completed, { code: 0, signal: null });
  assert.equal(stdoutEnded, true, "completion preceded stdout EOF");
  assert.equal(stderrEnded, true, "completion preceded stderr EOF");
  assert.match(stdout, /trailing text\n$/);
  assert.match(stderr, /trailing diagnostic\n$/);
});

test("compiled CLI gates listening and AI tools by capability, keeps tools/list compact, and honors ROCKY_MCP_WIRE_STRUCTURED_CONTENT=1", { timeout: PROCESS_HANG_GUARD_MS * 4 }, async (t) => {
  const inactiveHome = seedHome(t);
  for (const era of ["modern", "legacy"] as const) {
    await t.test(`inactive ${era}`, async () => {
      const server = new McpCliProcess(inactiveHome, "sanitized", undefined, undefined, "off");
      try {
        if (era === "legacy") {
          await server.request({
            jsonrpc: "2.0",
            id: "init",
            method: "initialize",
            params: { protocolVersion: "2025-11-25", capabilities: {}, clientInfo: { name: "test", version: "1.0.0" } },
          });
          server.notify({ jsonrpc: "2.0", method: "notifications/initialized", params: {} });
        }
        const listed = await server.request(
          era === "modern" ? modernRequest("list", "tools/list") : legacyRequest("list", "tools/list"),
        );
        const names = (listed.result?.tools as { name: string }[]).map((tool) => tool.name);
        assert.equal(names.includes("recall_with_ai"), false);
        assert.equal(names.includes("activity_recent"), false);
        assert.equal(names.includes("session_timeline"), false);
        if (era === "modern") {
          assert.equal(listed.result?.ttlMs, 60_000);
          assert.equal(listed.result?.cacheScope, "private");
        } else {
          assert.equal("ttlMs" in (listed.result ?? {}), false);
          assert.equal("cacheScope" in (listed.result ?? {}), false);
        }
        const listLine = server.stdoutLines.at(-1) ?? "";
        const listBytes = Buffer.byteLength(listLine, "utf8");
        assert.ok(listBytes < 5_800, `${era} tools/list was ${listBytes} B, expected < 5800 B`);
      } finally {
        await server.close();
      }
    });
  }

  await t.test("active listening consent and local AI advertise gated tools, and wire escape hatch restores structuredContent", async (subtest) => {
    const activeHome = seedHome(subtest);
    writeFileSync(join(activeHome, "config.json"), JSON.stringify({
      version: 1,
      ai: { enabled: true, provider: "ollama", model: "test-model", exposure: "sanitized" },
    }) + "\n");
    mkdirSync(join(activeHome, "listening"), { recursive: true });
    writeFileSync(join(activeHome, "listening", "repo-consents.json"), JSON.stringify({
      "/work/consented-repo": true,
    }) + "\n");
    const server = new McpCliProcess(activeHome, "sanitized", undefined, undefined, undefined, {
      ROCKY_MCP_WIRE_STRUCTURED_CONTENT: "1",
    });
    try {
      const listed = await server.request(modernRequest("list", "tools/list"));
      const names = (listed.result?.tools as { name: string }[]).map((tool) => tool.name);
      assert.equal(names.length, 16);
      for (const expected of [
        "recall_with_ai",
        "activity_recent",
        "activity_for_file",
        "bundles_list",
        "bundle_get",
        "session_timeline",
      ]) {
        assert.equal(names.includes(expected), true, `expected ${expected} to be advertised`);
      }
      const statsRes = await server.request(modernRequest("stats", "tools/call", { name: "stats", arguments: {} }));
      assert.ok(statsRes.result !== undefined);
      assert.equal((statsRes.result.structuredContent as Record<string, unknown>).failures, 2);
      const content = statsRes.result.content as readonly [{ type: "text"; text: string }];
      assert.deepEqual(JSON.parse(content[0].text), statsRes.result.structuredContent);
    } finally {
      await server.close();
    }
  });
});
