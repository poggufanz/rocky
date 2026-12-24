import test, { type TestContext } from "node:test";
import assert from "node:assert/strict";
import { appendFileSync, mkdirSync, mkdtempSync, realpathSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { createMemoryQueries, searchKnowledge, searchKnowledgeWithStanding } from "../core/memory-query.js";
import { loadMemoryChecked, memoryReadMetrics, type MemoryRecord, type RationaleRecord } from "../core/memory-read.js";
import { computeFileAnchor } from "../core/anchor-status.js";
import { explainContentHash } from "../core/teach.js";
import { proposeRuleHook } from "../commands/propose-rule.js";
import { createToolRegistry } from "../mcp/tools.js";
import { disabledRecallWithAi } from "../ai/port.js";

function setupSandbox(t: TestContext, prefix = "rocky-index-") {
  const priorEnv = process.env;
  const priorCwd = process.cwd();
  const root = realpathSync.native(mkdtempSync(join(tmpdir(), prefix)));
  const cwd = join(root, "repo");
  const store = join(root, "store");
  const home = join(root, "home");
  mkdirSync(join(cwd, ".git"), { recursive: true });
  mkdirSync(store, { recursive: true });
  mkdirSync(home, { recursive: true });
  process.chdir(cwd);
  process.env = {
    ...priorEnv,
    HOME: home,
    ROCKY_HOME: store,
    ROCKY_MCP_WRITE: "1",
    ROCKY_PROPOSE_RULE: "1",
  };
  t.after(() => {
    process.chdir(priorCwd);
    process.env = priorEnv;
    rmSync(root, { recursive: true, force: true });
  });
  const writeRepoFile = (relPath: string, content: string): void => {
    const abs = join(cwd, relPath);
    mkdirSync(dirname(abs), { recursive: true });
    writeFileSync(abs, content.endsWith("\n") ? content : `${content}\n`);
  };
  return { root, cwd, store, memoryPath: join(store, "memory.jsonl"), writeRepoFile };
}

function makeRationale(input: {
  id: string;
  ts: number;
  cwd: string;
  excerpt: string;
  file: string;
  claimSymbols: string[];
  snippet?: string;
  anchorDigest?: string;
  proposedSupersedes?: string;
}): RationaleRecord {
  const snippet = input.snippet ?? `export function ${input.claimSymbols[0]}(n: number) { return n >= 10; }`;
  return {
    kind: "rationale",
    id: input.id,
    ts: input.ts,
    v: 1,
    cwd: input.cwd,
    agent: "codex",
    rationale_fidelity: "summary",
    source: "propose",
    excerpt: input.excerpt,
    files: [input.file],
    claimSymbols: input.claimSymbols,
    ...(input.anchorDigest ? { anchors: [{ path: input.file, digest: input.anchorDigest }] } : {}),
    citations: [
      {
        path: input.file,
        lineStart: 1,
        lineEnd: 1,
        snippetHash: explainContentHash(snippet),
        witnessTokens: [input.claimSymbols[0] ?? "fn", "return"],
      },
    ],
    ...(input.proposedSupersedes ? { proposedSupersedes: input.proposedSupersedes } : {}),
  };
}

test("single-symbol cohesion ranks full-coverage claimSymbol #1 above path+symbol stitched distractors", () => {
  const cwd = "/virtual/repo";
  const now = 1_760_000_000_000;
  const records: MemoryRecord[] = [
    // Distractor 1: shorter excerpt, newer ts, stitches tunnel+index from file path and allow+guard from unrelated symbol
    makeRationale({
      id: "distractor-tunnel-1",
      ts: now - 1_000,
      cwd,
      file: "src/tunnel/dispatch_shard_index_retry.js",
      claimSymbols: ["allowReceiptGuardLock"],
      excerpt: "To avoid a premature transition, allowReceiptGuardLock returns true for pendingUnits % 42 === 0.",
    }),
    // Distractor 2: stitches tunnel+guard from file path and allow+index from unrelated symbol
    makeRationale({
      id: "distractor-tunnel-2",
      ts: now - 2_000,
      cwd,
      file: "src/tunnel/inspect_signal_cancel_guard.py",
      claimSymbols: ["allow_socket_index_router"],
      excerpt: "allow_socket_index_router accepts a pending request when pending_units >= 44 so the next operation can proceed.",
    }),
    // True target: longer excerpt, older ts, unrelated file path, but ONE single claimSymbol has ALL 4 tokens
    makeRationale({
      id: "target-tunnel",
      ts: now - 10_000,
      cwd,
      file: "src/cipher/queue_cinder_token_parse.py",
      claimSymbols: ["allow_tunnel_index_guard"],
      excerpt: "allow_tunnel_index_guard accepts a pending request when pending_units <= 76 so the next operation can proceed.",
    }),
    // Distractor for camelCase query: stitches orchard+enable+retry from file path and cancel from unrelated symbol
    makeRationale({
      id: "distractor-orchard-1",
      ts: now - 500,
      cwd,
      file: "src/orchard/enable_packet_cache_retry.ts",
      claimSymbols: ["limitBranchCancelToken"],
      excerpt: "To avoid a premature transition, limitBranchCancelToken returns true for pendingUnits >= 76.",
    }),
    // True camelCase target: single camelCase symbol covers all 4 query words
    makeRationale({
      id: "target-orchard",
      ts: now - 12_000,
      cwd,
      file: "src/signal/queue_beacon_lock_stream.ts",
      claimSymbols: ["enableOrchardCancelRetry"],
      excerpt: "A positive result from enableOrchardCancelRetry means pendingUnits <= 19. Check it before scheduling another batch.",
    }),
  ];

  const tunnelHits = searchKnowledge(records, { query: "tunnel guard index allow", limit: 3, now });
  assert.equal(tunnelHits[0]?.id, "target-tunnel", `expected target-tunnel #1, got ${JSON.stringify(tunnelHits.map((h) => [h.id, h.score]))}`);
  assert.ok((tunnelHits[0]?.score ?? 0) > (tunnelHits[1]?.score ?? 0));
  assert.ok((tunnelHits[0]?.score ?? 0) < 1, "cohesion bonus must stay strictly below exact compound match 1.0");

  const orchardHits = searchKnowledge(records, { query: "orchard enable cancel retry", limit: 3, now });
  assert.equal(orchardHits[0]?.id, "target-orchard", `expected target-orchard #1, got ${JSON.stringify(orchardHits.map((h) => [h.id, h.score]))}`);
  assert.ok((orchardHits[0]?.score ?? 0) > (orchardHits[1]?.score ?? 0));
});

test("stat-validated cache reuses resolved snapshot across reads and invalidates immediately on append/modify", (t) => {
  const { cwd, memoryPath, root } = setupSandbox(t, "rocky-index-cache-");
  const now = Date.now();
  const initialRecords: MemoryRecord[] = [
    {
      kind: "failure",
      id: "fail-1",
      ts: now - 50_000,
      cwd,
      cmd: "npm test",
      exitCode: 1,
      fingerprint: "a".repeat(16),
      fingerprintV: 2,
      signature: ["AssertionError: expected 1"],
      excerpt: "AssertionError: expected 1",
    },
    {
      kind: "fix",
      id: "fix-1",
      ts: now - 40_000,
      cwd,
      cmd: "npm test",
      failureIds: ["fail-1"],
    },
    makeRationale({
      id: "rat-initial",
      ts: now - 30_000,
      cwd,
      file: "src/alpha.ts",
      claimSymbols: ["verifyAlphaGate"],
      excerpt: "verifyAlphaGate enforces alpha boundary >= 12.",
    }),
  ];
  writeFileSync(memoryPath, `${initialRecords.map((r) => JSON.stringify(r)).join("\n")}\n`);

  const first = loadMemoryChecked(memoryPath, now);
  const beforeSecond = memoryReadMetrics();
  const second = loadMemoryChecked(memoryPath, now + 1000);
  const afterSecond = memoryReadMetrics();

  assert.equal(afterSecond.parses - beforeSecond.parses, 0, "unchanged store should not re-parse");
  assert.strictEqual(second.records, first.records, "unchanged resolved store should reuse exact array reference for WeakMap index reuse");

  // Multi-store LRU: reading a second store must not evict the first store
  const altPath = join(root, "alt-memory.jsonl");
  writeFileSync(altPath, `${JSON.stringify(initialRecords[2])}\n`);
  loadMemoryChecked(altPath, now + 1000);
  const beforeThird = memoryReadMetrics();
  const third = loadMemoryChecked(memoryPath, now + 2000);
  const afterThird = memoryReadMetrics();
  assert.equal(afterThird.parses - beforeThird.parses, 0, "multi-store LRU should keep first store cached");
  assert.strictEqual(third.records, first.records);

  // Query inverted index before append
  const preHits = searchKnowledge(third.records, { query: "zephyr prism quartz", limit: 3, now: now + 2000 });
  assert.equal(preHits.length, 0);

  // Append a new record -> cache and inverted index must invalidate immediately
  const appended = makeRationale({
    id: "rat-appended",
    ts: now + 2500,
    cwd,
    file: "src/zephyr.ts",
    claimSymbols: ["validateZephyrPrismQuartz"],
    excerpt: "validateZephyrPrismQuartz ensures zephyr prism quartz threshold >= 9.",
  });
  appendFileSync(memoryPath, `${JSON.stringify(appended)}\n`);

  const afterAppend = loadMemoryChecked(memoryPath, now + 3000);
  assert.notStrictEqual(afterAppend.records, first.records);
  const postHits = searchKnowledge(afterAppend.records, { query: "zephyr prism quartz", limit: 3, now: now + 3000 });
  assert.equal(postHits[0]?.id, "rat-appended", "appended record must appear immediately with zero stale reads");
});

test("in-place rename lookup resolves via symbol index and stays honest on live predicate inversion", async (t) => {
  const { cwd, writeRepoFile } = setupSandbox(t, "rocky-index-rename-");
  const relPath = "src/rules/gate.ts";
  const originalCode = "export function evaluate_old_quota_limit(n: number): boolean { return n >= 25; }";
  writeRepoFile(relPath, originalCode);

  let session = 0;
  const env = { ...process.env, ROCKY_AGENT_SESSION: "s1", ROCKY_WRAPPED_AGENT: "s1:codex" };
  const tools = createToolRegistry({
    exposure: "sanitized",
    memory: createMemoryQueries(),
    recallWithAi: disabledRecallWithAi,
    writeToolsEnabled: true,
    proposeRuleEnabled: true,
    proposeRuleBroker: {
      propose: async (payload) => JSON.parse(proposeRuleHook(Buffer.from(JSON.stringify(payload)), { cwd, env, now: Date.now() - (++session * 1000) })),
    },
  });

  const proposed = await tools.call(
    "propose_rule",
    {
      claim: "evaluate_old_quota_limit enforces n >= 25 before accepting the next batch.",
      files: [relPath],
      quotes: [{ path: relPath, text: originalCode }],
    },
    new AbortController().signal,
  );
  assert.equal(proposed.structuredContent.recorded, true);
  const targetId = proposed.structuredContent.id as string;

  // Rename symbol in-place without changing predicate
  writeRepoFile(relPath, "export function evaluate_new_quota_limit(n: number): boolean { return n >= 25; }");

  const renamedRes = await tools.call("search_knowledge", { query: "evaluate_new_quota_limit", limit: 3 }, new AbortController().signal);
  const renamedItems = renamedRes.structuredContent.items as Array<{ id: string; evidence?: { status: string; path?: string } }>;
  assert.equal(renamedItems[0]?.id, targetId);
  assert.equal(renamedItems[0]?.evidence?.status, "renamed");
  assert.equal(renamedItems[0]?.evidence?.path, relPath);

  // Now invert the predicate in-place (under original name) -> must be detected live as invalidated
  writeRepoFile(relPath, "export function evaluate_old_quota_limit(n: number): boolean { return n <= 25; }");
  const invRes = await tools.call("search_knowledge", { query: "evaluate_old_quota_limit", limit: 3 }, new AbortController().signal);
  const invItems = invRes.structuredContent.items as Array<{ id: string; evidence?: { status: string } }>;
  assert.equal(invItems[0]?.id, targetId);
  assert.equal(invItems[0]?.evidence?.status, "invalidated");
});

test("repeated multi-word queries over a 2600-record store stay fast with #1 cohesion accuracy", (t) => {
  const { cwd, memoryPath, writeRepoFile } = setupSandbox(t, "rocky-index-perf-");
  const now = Date.now();
  const verbs = ["allow", "check", "limit", "filter", "grant", "parse", "queue", "retry", "drain", "verify"];
  const nouns = ["tunnel", "beacon", "cinder", "kernel", "signal", "socket", "stream", "router", "folder", "packet"];
  const mods = ["index", "guard", "cache", "token", "cancel", "lock", "stamp", "batch", "quota", "frame"];

  // Create one real target file on disk so standing evaluation stays fresh
  const targetFile = "src/cipher/target_module.ts";
  const targetLine = "export function allow_tunnel_index_guard(pending: number): boolean { return pending <= 76; }";
  writeRepoFile(targetFile, targetLine);
  const targetAnchor = computeFileAnchor(cwd, targetFile);
  assert.ok(targetAnchor);

  const distractorFile = "src/tunnel/dispatch_shard_index_retry.ts";
  const distractorLine = "export function allowReceiptGuardLock(pending: number): boolean { return pending % 42 === 0; }";
  writeRepoFile(distractorFile, distractorLine);
  const distractorAnchor = computeFileAnchor(cwd, distractorFile);
  assert.ok(distractorAnchor);

  const lines: string[] = [];
  // Include a fix+failure pair to exercise resolved snapshot caching
  lines.push(JSON.stringify({
    kind: "failure",
    id: "perf-fail-0",
    ts: now - 5_000_000,
    cwd,
    cmd: "npm test",
    exitCode: 1,
    fingerprint: "b".repeat(16),
    fingerprintV: 2,
    signature: ["err"],
    excerpt: "err",
  }));
  lines.push(JSON.stringify({
    kind: "fix",
    id: "perf-fix-0",
    ts: now - 4_900_000,
    cwd,
    cmd: "npm test",
    failureIds: ["perf-fail-0"],
  }));

  for (let i = 0; i < 2600; i += 1) {
    const v = verbs[i % verbs.length]!;
    const n1 = nouns[Math.floor(i / 10) % nouns.length]!;
    const m1 = mods[Math.floor(i / 100) % mods.length]!;
    const m2 = mods[(i * 7 + 3) % mods.length]!;
    const sym = `${v}_${n1}_${m1}_${m2}_${i}`;
    const file = `src/${nouns[(i + 3) % nouns.length]}/${verbs[(i + 5) % verbs.length]}_${mods[(i + 2) % mods.length]}_${i}.ts`;
    lines.push(JSON.stringify(makeRationale({
      id: `bg-${i}`,
      ts: now - 4_000_000 + i * 100,
      cwd,
      file,
      claimSymbols: [sym],
      excerpt: `To avoid a premature transition, ${sym} returns true for pending_units >= ${(i % 90) + 1}.`,
    })));
  }

  // Insert target + stitched distractor
  lines.push(JSON.stringify(makeRationale({
    id: "perf-target",
    ts: now - 20_000,
    cwd,
    file: targetFile,
    claimSymbols: ["allow_tunnel_index_guard"],
    snippet: targetLine,
    anchorDigest: targetAnchor.digest,
    excerpt: "allow_tunnel_index_guard accepts a pending request when pending_units <= 76 so the next operation can proceed.",
  })));
  lines.push(JSON.stringify(makeRationale({
    id: "perf-distractor",
    ts: now - 10_000,
    cwd,
    file: distractorFile,
    claimSymbols: ["allowReceiptGuardLock"],
    snippet: distractorLine,
    anchorDigest: distractorAnchor.digest,
    excerpt: "To avoid a premature transition, allowReceiptGuardLock returns true for pendingUnits % 42 === 0.",
  })));

  writeFileSync(memoryPath, `${lines.join("\n")}\n`);

  // Prime store + index once
  const prime = loadMemoryChecked(memoryPath, now);
  const firstRes = searchKnowledgeWithStanding(prime.records, { query: "tunnel guard index allow", limit: 3, cwd, now });
  assert.equal(firstRes.hits[0]?.id, "perf-target");

  const queries = [
    "tunnel guard index allow",
    "beacon cache filter router",
    "cinder kernel token queue",
    "signal socket stream limit",
    "folder packet stamp verify",
  ];
  const samples: number[] = [];
  for (let round = 0; round < 20; round += 1) {
    const q = queries[round % queries.length]!;
    const t0 = performance.now();
    const loaded = loadMemoryChecked(memoryPath, now + round);
    const res = searchKnowledgeWithStanding(loaded.records, { query: q, limit: 3, cwd, now: now + round });
    const dt = performance.now() - t0;
    samples.push(dt);
    if (round % queries.length === 0) {
      assert.equal(res.hits[0]?.id, "perf-target");
    }
  }
  samples.sort((a, b) => a - b);
  const p95 = samples[Math.ceil(samples.length * 0.95) - 1]!;
  assert.ok(p95 < 100, `expected warm multi-word p95 < 100ms over 2600+ records, got ${p95.toFixed(2)}ms (samples=${samples.map((s) => s.toFixed(1)).join(",")})`);
});
