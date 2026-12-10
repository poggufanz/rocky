import assert from "node:assert/strict";
import { mkdirSync, mkdtempSync, readFileSync, realpathSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";
import { disabledRecallWithAi } from "../ai/port.js";
import {
  computeFileAnchor,
  evaluateRationaleStanding,
  foldRationaleLifecycle,
  type CachedFileRead,
} from "../core/anchor-status.js";
import { discoverRelatedAndRepoInvariants, rationalesForFileWithStanding } from "../core/dictionary.js";
import { createMemoryQueries } from "../core/memory-query.js";
import {
  loadMemoryChecked,
  MAX_MEMORY_FILE_BYTES,
  type FailureRecord,
  type FixRecord,
  type MemoryRecord,
  type RationaleFileAnchor,
  type RationaleRecord,
  type TripleRecord,
} from "../core/memory-read.js";
import type { CardsForFile } from "../desk/cards-read.js";
import { MAX_RESPONSE_BYTES } from "../mcp/privacy.js";
import { createToolRegistry } from "../mcp/tools.js";

const MCP_READ_PAYLOAD_BUDGET_BYTES = 1_800;
const NOW = 1_700_000_000_000;
const repoRoot = join(dirname(fileURLToPath(import.meta.url)), "..", "..");

const emptyCards = (): CardsForFile => ({
  cards: [],
  matched: new Map(),
  coverage: { complete: true, skipped: 0 },
});

function withTempWorkspace<T>(prefix: string, body: (root: string) => Promise<T> | T): Promise<T> {
  const root = realpathSync.native(mkdtempSync(join(tmpdir(), prefix)));
  return Promise.resolve()
    .then(() => body(root))
    .finally(() => {
      rmSync(root, { recursive: true, force: true });
    });
}

function makeRepresentativeRecords(workspaceDir: string, targetRel: string): MemoryRecord[] {
  const anchor = computeFileAnchor(workspaceDir, targetRel);
  assert.ok(anchor !== undefined, "representative fixture file must produce a valid anchor");

  const failure1: FailureRecord = {
    kind: "failure",
    id: "fail-rep-1",
    ts: NOW - 120_000,
    cwd: workspaceDir,
    cmd: "npm test -- auth-token",
    exitCode: 1,
    fingerprint: "a1b2c3d4e5f60708",
    fingerprintV: 2,
    signature: ["error: auth token expired in middleware"],
    excerpt: "Error: auth token expired in middleware",
    origin: "run",
  };
  const failure2: FailureRecord = {
    kind: "failure",
    id: "fail-rep-2",
    ts: NOW - 60_000,
    cwd: workspaceDir,
    cmd: "npm test -- auth-token",
    exitCode: 1,
    fingerprint: "a1b2c3d4e5f60708",
    fingerprintV: 2,
    signature: ["error: auth token expired in middleware"],
    excerpt: "Error: auth token expired in middleware",
    resolvedBy: "fix-rep-1",
    origin: "run",
  };
  const fix1: FixRecord = {
    kind: "fix",
    id: "fix-rep-1",
    ts: NOW - 30_000,
    cwd: workspaceDir,
    cmd: "npm test -- auth-token",
    failureIds: ["fail-rep-2"],
  };
  const triple: TripleRecord = {
    kind: "triple",
    id: "triple-rep-1",
    ts: NOW - 45_000,
    cwd: workspaceDir,
    platform: process.platform,
    schemaV: 1,
    agent: "codex",
    origin: "agent-hook",
    intent: { text: "keep auth middleware clock skew bounded" },
    rationale: { text: "refresh before expiry", tags: ["auth"], source: "transcript" },
    mechanism: {
      files: [{ path: targetRel, plusMinus: [2, 1], props: ["clockSkewMs"], provenance: "tool-observed" }],
      truncatedFiles: 0,
      baseline: "captured",
      coverageStatus: "complete",
    },
  };
  const rationale: RationaleRecord = {
    kind: "rationale",
    id: "rat-rep-1",
    ts: NOW - 20_000,
    v: 1,
    cwd: workspaceDir,
    source: "human",
    agent: "human",
    rationale_fidelity: "summary",
    excerpt: "Keep clockSkewMs <= 30s so expired tokens fail closed.",
    files: [targetRel],
    anchors: [anchor],
    citations: [{ path: targetRel, snippetHash: "0".repeat(32), witnessTokens: ["clockSkewMs"] }],
  };
  return [failure1, failure2, fix1, triple, rationale];
}

test("MCP read tools stay within the <= 1,800 B UTF-8 payload cap for representative fixtures", async () => {
  await withTempWorkspace("rocky-mcp-payload-cap-", async (root) => {
    const workspaceDir = join(root, "workspace");
    const rockyHome = join(root, "rocky-home");
    mkdirSync(join(workspaceDir, "src"), { recursive: true });
    mkdirSync(rockyHome, { recursive: true });

    const targetRel = "src/auth.ts";
    writeFileSync(join(workspaceDir, targetRel), "export const clockSkewMs = 30_000;\n", "utf8");
    const records = makeRepresentativeRecords(workspaceDir, targetRel);
    writeFileSync(
      join(rockyHome, "memory.jsonl"),
      `${records.map((r) => JSON.stringify(r)).join("\n")}\n`,
      "utf8",
    );

    const previousHome = process.env.ROCKY_HOME;
    process.env.ROCKY_HOME = rockyHome;
    try {
      const registry = createToolRegistry({
        writeToolsEnabled: false,
        exposure: "sanitized",
        memory: createMemoryQueries(),
        recallWithAi: disabledRecallWithAi,
        cards: emptyCards,
      });
      const signal = new AbortController().signal;

      const checks: Array<{
        tool: string;
        args: Record<string, unknown>;
        assertPopulated: (body: Record<string, unknown>) => void;
      }> = [
        {
          tool: "why_file",
          args: { path: join(workspaceDir, targetRel), limit: 3 },
          assertPopulated: (body) => assert.ok(Array.isArray(body.rationales) && body.rationales.length > 0, "why_file must return rationales"),
        },
        {
          tool: "recall",
          args: { query: "auth token expired", limit: 3 },
          assertPopulated: (body) => assert.ok(Array.isArray(body.items) && body.items.length > 0, "recall must return items"),
        },
        {
          tool: "search_knowledge",
          args: { query: "clockSkewMs", limit: 3 },
          assertPopulated: (body) => assert.ok(Array.isArray(body.items) && body.items.length > 0, "search_knowledge must return items"),
        },
        {
          tool: "attempt_history",
          args: { fingerprint: "a1b2c3d4e5f60708", limit: 3, attempts: 3 },
          assertPopulated: (body) => assert.ok(Array.isArray(body.entries) && body.entries.length > 0, "attempt_history must return entries"),
        },
        {
          tool: "stats",
          args: {},
          assertPopulated: (body) => assert.ok(typeof body.failures === "number" && body.failures > 0, "stats must report failures"),
        },
      ];

      for (const { tool, args, assertPopulated } of checks) {
        const result = await registry.call(tool, args, signal);
        assertPopulated(result.structuredContent);
        const textBytes = Buffer.byteLength(result.content[0].text, "utf8");
        const structuredBytes = Buffer.byteLength(JSON.stringify(result.structuredContent), "utf8");
        assert.ok(
          textBytes <= MCP_READ_PAYLOAD_BUDGET_BYTES,
          `${tool} text payload ${textBytes} B exceeded ${MCP_READ_PAYLOAD_BUDGET_BYTES} B budget`,
        );
        assert.ok(
          structuredBytes <= MCP_READ_PAYLOAD_BUDGET_BYTES,
          `${tool} structuredContent payload ${structuredBytes} B exceeded ${MCP_READ_PAYLOAD_BUDGET_BYTES} B budget`,
        );
      }
    } finally {
      if (previousHome === undefined) delete process.env.ROCKY_HOME;
      else process.env.ROCKY_HOME = previousHome;
    }
  });
});

test("bounded per-query file-read counts stay <= distinct files across 500 anchored rationales", async () => {
  await withTempWorkspace("rocky-file-read-cap-", (root) => {
    const distinctFiles = 10;
    const totalRationales = 500;
    mkdirSync(join(root, "src"), { recursive: true });

    const relFiles: string[] = [];
    const anchors: RationaleFileAnchor[] = [];
    for (let i = 0; i < distinctFiles; i += 1) {
      const rel = `src/mod_${i}.ts`;
      const next = `./mod_${(i + 1) % distinctFiles}.js`;
      writeFileSync(
        join(root, rel),
        `import { token_${(i + 1) % distinctFiles} } from "${next}";\nexport const token_${i} = ${i};\n`,
        "utf8",
      );
      const anchor = computeFileAnchor(root, rel);
      assert.ok(anchor !== undefined);
      relFiles.push(rel);
      anchors.push(anchor);
    }

    const records: RationaleRecord[] = Array.from({ length: totalRationales }, (_, i) => {
      const idx = i % distinctFiles;
      const rel = relFiles[idx]!;
      return {
        kind: "rationale",
        id: `rat-${i}`,
        ts: NOW - (totalRationales - i) * 1_000,
        v: 1,
        cwd: root,
        source: i % 2 === 0 ? "human" : "propose",
        agent: "codex",
        rationale_fidelity: "summary",
        excerpt: `Invariant for token_${idx} (#${i})`,
        files: [rel],
        anchors: [anchors[idx]!],
        citations: [{ path: rel, snippetHash: "0".repeat(32), witnessTokens: [`token_${idx}`] }],
      };
    });

    const lifecycle = foldRationaleLifecycle(records);

    // 1. Direct standing evaluation across all 500 records reads each distinct file at most once.
    const standingCache = new Map<string, CachedFileRead>();
    for (const record of records) {
      const standing = evaluateRationaleStanding(record, lifecycle, root, standingCache);
      assert.equal(standing.status, "fresh");
    }
    assert.equal(standingCache.size, distinctFiles, "evaluateRationaleStanding must read each distinct file once");

    // 2. Shared cache across rationalesForFileWithStanding + discoverRelatedAndRepoInvariants stays bounded.
    const queryCache = new Map<string, CachedFileRead>();
    const direct = rationalesForFileWithStanding(records, relFiles[0]!, root, NOW, 5, {
      fileCache: queryCache,
    });
    assert.equal(direct.entries.length, 5);
    assert.equal(queryCache.size, 1, "direct file lookup should only read the target file once");

    const discovery = discoverRelatedAndRepoInvariants(records, relFiles[0]!, root, NOW, direct.entries, {
      fileCache: queryCache,
    });
    assert.ok(discovery.related.length <= 3);
    assert.ok(discovery.repoIndex.length <= 15);
    assert.ok(
      queryCache.size <= distinctFiles,
      `per-query fileCache grew to ${queryCache.size} reads for ${distinctFiles} distinct files`,
    );
  });
});

test("large synthetic fixtures enforce bounded record truncation across MCP read tools and memory loader", async () => {
  await withTempWorkspace("rocky-truncation-cap-", async (root) => {
    const workspaceDir = join(root, "workspace");
    const rockyHome = join(root, "rocky-home");
    mkdirSync(join(workspaceDir, "src"), { recursive: true });
    mkdirSync(rockyHome, { recursive: true });

    const targetRel = "src/large.ts";
    writeFileSync(join(workspaceDir, targetRel), "export const largeToken = 1;\n", "utf8");
    const anchor = computeFileAnchor(workspaceDir, targetRel)!;

    // 500 synthetic records (250 rationales + 250 failures) with oversized excerpts.
    const records: MemoryRecord[] = [];
    for (let i = 0; i < 250; i += 1) {
      records.push({
        kind: "rationale",
        id: `big-rat-${i}`,
        ts: NOW - (500 - i) * 1_000,
        v: 1,
        cwd: workspaceDir,
        source: "human",
        agent: "human",
        rationale_fidelity: "summary",
        excerpt: `largeToken invariant #${i} ${"x".repeat(400)}`,
        files: [targetRel],
        anchors: [anchor],
        citations: [{ path: targetRel, snippetHash: "0".repeat(32), witnessTokens: ["largeToken"] }],
      });
      records.push({
        kind: "failure",
        id: `big-fail-${i}`,
        ts: NOW - (250 - i) * 1_000,
        cwd: workspaceDir,
        cmd: `npm test -- large-case-${i}`,
        exitCode: 1,
        fingerprint: (i % 5).toString(16).padStart(16, "0"),
        fingerprintV: 2,
        signature: [`error: large synthetic failure ${i} largeToken`],
        excerpt: `Error: large synthetic failure ${i} ${"y".repeat(600)}`,
        origin: "run",
      });
    }

    const registry = createToolRegistry({
      writeToolsEnabled: false,
      exposure: "sanitized",
      memory: createMemoryQueries(() => records),
      recallWithAi: disabledRecallWithAi,
      cards: emptyCards,
    });
    const signal = new AbortController().signal;

    const whyRes = await registry.call("why_file", { path: join(workspaceDir, targetRel), limit: 3 }, signal);
    const whyBody = whyRes.structuredContent as { rationales: unknown[] };
    assert.ok(whyBody.rationales.length <= 3, "why_file must respect limit bound");
    assert.ok(Buffer.byteLength(JSON.stringify(whyRes), "utf8") <= MAX_RESPONSE_BYTES);

    const recallRes = await registry.call("recall", { query: "large synthetic failure", limit: 3 }, signal);
    const recallBody = recallRes.structuredContent as { items: unknown[] };
    assert.ok(recallBody.items.length <= 3, "recall must respect limit bound");
    assert.ok(Buffer.byteLength(JSON.stringify(recallRes), "utf8") <= MAX_RESPONSE_BYTES);

    const searchRes = await registry.call("search_knowledge", { query: "largeToken", limit: 4 }, signal);
    const searchBody = searchRes.structuredContent as { items: unknown[] };
    assert.ok(searchBody.items.length <= 4, "search_knowledge must respect limit bound");
    assert.ok(Buffer.byteLength(JSON.stringify(searchRes), "utf8") <= MAX_RESPONSE_BYTES);

    const attemptRes = await registry.call("attempt_history", { fingerprint: "0".repeat(16), limit: 2, attempts: 3 }, signal);
    const attemptBody = attemptRes.structuredContent as { entries: Array<{ attempts: unknown[] }> };
    assert.ok(attemptBody.entries.length <= 2, "attempt_history must respect entry limit bound");
    for (const entry of attemptBody.entries) {
      assert.ok(entry.attempts.length <= 3, "attempt_history must respect per-entry attempt bound");
    }
    assert.ok(Buffer.byteLength(JSON.stringify(attemptRes), "utf8") <= MAX_RESPONSE_BYTES);

    // Over-cap file-size fixture discloses incomplete/truncated coverage cleanly.
    const overCapPath = join(rockyHome, "over-cap.jsonl");
    const bigLine = `${JSON.stringify({
      kind: "failure",
      id: "over-cap-0",
      ts: NOW,
      cwd: workspaceDir,
      cmd: "node over-cap.mjs",
      exitCode: 1,
      fingerprint: "0".repeat(16),
      fingerprintV: 2,
      signature: ["over-cap"],
      excerpt: "z".repeat(800 * 1024),
    })}\n`;
    const repeats = Math.ceil((MAX_MEMORY_FILE_BYTES + 1) / Buffer.byteLength(bigLine, "utf8"));
    writeFileSync(overCapPath, bigLine.repeat(repeats), "utf8");
    const loaded = loadMemoryChecked(overCapPath, NOW);
    assert.equal(loaded.coverage.complete, false, "over-cap store must report incomplete coverage");
    assert.ok(loaded.coverage.truncated >= 1, "over-cap store must report truncated count >= 1");
    assert.ok(loaded.coverage.bytesScanned <= MAX_MEMORY_FILE_BYTES, "bytesScanned must stay <= MAX_MEMORY_FILE_BYTES");
  });
});

test("benchmarks workflow pins all actions to 40-char SHAs and wires required triggers and commands", () => {
  const workflowPath = join(repoRoot, ".github", "workflows", "benchmarks.yml");
  const text = readFileSync(workflowPath, "utf8");

  // Every uses: reference must be pinned to a full 40-character commit SHA.
  const usesLines = text.split(/\r?\n/u).filter((line) => /^\s*-?\s*uses:\s+/u.test(line));
  assert.ok(usesLines.length >= 4, "benchmarks.yml must reference pinned GitHub Actions");
  for (const line of usesLines) {
    assert.match(
      line,
      /uses:\s+[A-Za-z0-9_.-]+\/[A-Za-z0-9_.-]+@[0-9a-f]{40}(?:\s+#.*)?$/u,
      `unpinned action reference in benchmarks.yml: ${line.trim()}`,
    );
  }

  // Required triggers and perf-label PR gate.
  assert.match(text, /\bschedule:\s*/u);
  assert.match(text, /\bworkflow_dispatch:\s*/u);
  assert.match(text, /\bpull_request:\s*/u);
  assert.ok(text.includes("contains(github.event.pull_request.labels.*.name, 'perf')"));

  // Required runner, Node 22, throw-fetch preload, and benchmark commands.
  assert.ok(text.includes("runs-on: ubuntu-latest"));
  assert.match(text, /node-version:\s*22\b/u);
  assert.ok(text.includes("test/fixtures/throw-fetch.cjs"));
  for (const command of [
    "npm run benchmark:warm-reads",
    "npm run benchmark:attempts",
    "npm run benchmark:mcp",
    "npm run benchmark:memory-query",
    "npm run benchmark:memory-budget",
    "cargo test --release -p rockyd --test cards_engine typical_load_under_500ms -- --ignored",
  ]) {
    assert.ok(text.includes(command), `benchmarks.yml missing command: ${command}`);
  }

  // Keep the 56 KiB Rust wire-cap test active (not ignored) in protocol_v11.rs.
  const protocolTest = readFileSync(join(repoRoot, "crates", "rockyd", "tests", "protocol_v11.rs"), "utf8");
  const idx = protocolTest.indexOf("fn knowledge_wire_guard_caps_list_and_detail_below_56kib");
  assert.ok(idx !== -1, "protocol_v11.rs must keep knowledge_wire_guard_caps_list_and_detail_below_56kib");
  const preceding = protocolTest.slice(Math.max(0, idx - 80), idx);
  assert.ok(!preceding.includes("#[ignore]"), "56 KiB wire-cap test must stay active (not #[ignore])");
});
