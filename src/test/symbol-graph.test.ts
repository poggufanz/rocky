import test, { type TestContext } from "node:test";
import assert from "node:assert/strict";
import { mkdirSync, mkdtempSync, realpathSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { createToolRegistry } from "../mcp/tools.js";
import { disabledRecallWithAi } from "../ai/port.js";
import { createMemoryQueries } from "../core/memory-query.js";
import { proposeRuleHook } from "../commands/propose-rule.js";

interface Answer {
  id: string;
  snippet: string;
  score: number;
  anchorStatus?: string;
  lifecycle?: { supersededBy?: string; retired?: boolean; promoted?: boolean };
  evidence?: { status: string; path?: string; unknown?: string };
}

function checkout(t: TestContext) {
  const prior = process.env;
  const old = process.cwd();
  const root = realpathSync.native(mkdtempSync(join(tmpdir(), "rocky-graph-")));
  const cwd = join(root, "project");
  const store = join(root, "store");
  mkdirSync(join(cwd, ".git"), { recursive: true });
  process.chdir(cwd);
  process.env = { ...prior, HOME: join(root, "home"), ROCKY_HOME: store, ROCKY_MCP_WRITE: "1", ROCKY_PROPOSE_RULE: "1" };
  mkdirSync(join(root, "home"), { recursive: true });
  t.after(() => {
    process.chdir(old);
    process.env = prior;
    rmSync(root, { force: true, recursive: true });
  });
  const put = (relPath: string, text: string) => {
    const abs = join(cwd, relPath);
    mkdirSync(dirname(abs), { recursive: true });
    writeFileSync(abs, text + "\n");
  };
  let session = 0;
  const registry = () => {
    const key = "session-" + ++session;
    const env = { ...process.env, ROCKY_AGENT_SESSION: key, ROCKY_WRAPPED_AGENT: key + ":codex" };
    return createToolRegistry({
      exposure: "sanitized",
      memory: createMemoryQueries(),
      recallWithAi: disabledRecallWithAi,
      writeToolsEnabled: true,
      proposeRuleEnabled: true,
      proposeRuleBroker: {
        propose: async (payload) => JSON.parse(proposeRuleHook(Buffer.from(JSON.stringify(payload)), { cwd, env, now: Date.now() - (500 - session) * 1000 })),
      },
    });
  };
  const propose = async (path: string, text: string, claim: string, supersedes?: string) => {
    put(path, text);
    const input = { claim, files: [path], quotes: [{ path, text }], ...(supersedes ? { supersedes } : {}) };
    const result = await registry().call("propose_rule", input, new AbortController().signal);
    const body = result.structuredContent;
    assert.equal(body.recorded, true, JSON.stringify(body));
    assert.equal(body.citations, 1);
    assert.equal(typeof body.id, "string");
    return String(body.id);
  };
  const search = async (query: string, limit = 3) => {
    const result = await registry().call("search_knowledge", { query, limit }, new AbortController().signal);
    return result.structuredContent.items as Answer[];
  };
  return { cwd, store, put, propose, search };
}

test("TS 2-hop aliased import + barrel re-export defeats 3-import distractor fanout with honest wire evidence", async (t) => {
  const { put, propose, search } = checkout(t);
  const targetId = await propose(
    "src/pkg/leaf_alpha.ts",
    "export function alphaLeafCheck(n: number): boolean {\n  return n <= 12;\n}",
    "alphaLeafCheck enforces the upper bound n <= 12 for admission.",
  );
  const distractorA = await propose(
    "src/pkg/distractor_a.ts",
    "export function betaUnusedOne(n: number): boolean {\n  return n >= 5;\n}",
    "betaUnusedOne checks the minimum pending threshold when n >= 5.",
  );
  const distractorB = await propose(
    "src/pkg/distractor_b.ts",
    "export function gammaUnusedTwo(n: number): boolean {\n  return n === 0;\n}",
    "gammaUnusedTwo requires zero pending units during admission checks.",
  );
  // Barrel re-export with 2 unused distractor re-exports
  put(
    "src/pkg/relay/index.ts",
    [
      "export { betaUnusedOne as exportedBeta } from '../distractor_a.js';",
      "export { alphaLeafCheck as relayedAlpha } from '../leaf_alpha.js';",
      "export { gammaUnusedTwo as exportedGamma } from '../distractor_b.js';",
    ].join("\n"),
  );
  // Caller importing 3 aliases, invoking ONLY the aliased relay
  put(
    "src/pkg/entry_ts.ts",
    [
      "import { betaUnusedOne as localUnusedA } from './distractor_a.js';",
      "import { relayedAlpha as invokeRelay } from './relay/index.js';",
      "import { gammaUnusedTwo as localUnusedB } from './distractor_b.js';",
      "export function outerEntryDispatch(pending: number): boolean {",
      "  return invokeRelay(pending);",
      "}",
    ].join("\n"),
  );

  const hits = await search("Timeouts happen inside outerEntryDispatch during failover", 3);
  assert.equal(hits[0]?.id, targetId);
  assert.equal(hits[0]?.anchorStatus, "fresh");
  assert.equal(hits[0]?.evidence, undefined);
  assert.equal(hits.some((h) => h.id === distractorA || h.id === distractorB), false);
});

test("JS 3-hop ESM + barrel re-export and CommonJS require resolve exact target without distractor leakage", async (t) => {
  const { put, propose, search } = checkout(t);
  const targetId = await propose(
    "src/jsmod/core_rule.js",
    "export function coreQuotaGate(items) {\n  return items < 64;\n}",
    "coreQuotaGate rejects incoming batches when items reach 64 or more.",
  );
  const noiseId = await propose(
    "src/jsmod/noise_rule.js",
    "export function noiseHelperGate(items) {\n  return items > 1;\n}",
    "noiseHelperGate checks non-empty incoming batches with items > 1.",
  );
  put(
    "src/jsmod/barrel/index.js",
    [
      "export { noiseHelperGate as noiseExport } from '../noise_rule.js';",
      "export { coreQuotaGate as gateAlias } from '../core_rule.js';",
    ].join("\n"),
  );
  put(
    "src/jsmod/mid_layer.js",
    [
      "import { noiseHelperGate as skipNoise } from './noise_rule.js';",
      "import { gateAlias as callBarrel } from './barrel/index.js';",
      "export function middleWrapperJs(items) {",
      "  return callBarrel(items);",
      "}",
    ].join("\n"),
  );
  put(
    "src/jsmod/outer_layer.js",
    [
      "import { noiseHelperGate as dropNoise } from './noise_rule.js';",
      "import { middleWrapperJs as stepMiddle } from './mid_layer.js';",
      "export function outerHandlerJs(items) {",
      "  return stepMiddle(items);",
      "}",
    ].join("\n"),
  );

  const hits = await search("Callbacks stall inside outerHandlerJs under load", 3);
  assert.equal(hits[0]?.id, targetId);
  assert.equal(hits[0]?.anchorStatus, "fresh");
  assert.equal(hits[0]?.evidence, undefined);
  assert.equal(hits.some((h) => h.id === noiseId), false);

  // CommonJS require 2-hop
  const cjsTarget = await propose(
    "src/cjsmod/leaf.cjs",
    "function cjsLeafGuard(v) {\n  return v !== 0;\n}\nmodule.exports = { cjsLeafGuard };",
    "cjsLeafGuard forbids zero values in legacy CommonJS worker.",
  );
  put(
    "src/cjsmod/caller.cjs",
    [
      "const { cjsLeafGuard: runGuard } = require('./leaf.cjs');",
      "function outerCjsBridge(v) {",
      "  return runGuard(v);",
      "}",
      "module.exports = { outerCjsBridge };",
    ].join("\n"),
  );
  const cjsHits = await search("Investigate outerCjsBridge failing on empty payload", 3);
  assert.equal(cjsHits[0]?.id, cjsTarget);
  assert.equal(cjsHits[0]?.anchorStatus, "fresh");
  assert.equal(cjsHits[0]?.evidence, undefined);
});

test("Rust 3-hop use super:: aliases and pub use barrel re-export reach exact target", async (t) => {
  const { put, propose, search } = checkout(t);
  const targetId = await propose(
    "src/engine/leaf_guard.rs",
    "pub fn verify_frame_window(units: i32) -> bool {\n    units <= 32\n}",
    "verify_frame_window caps buffered frame windows at 32 units.",
  );
  const noiseA = await propose(
    "src/engine/noise_one.rs",
    "pub fn check_idle_counter(units: i32) -> bool {\n    units > 0\n}",
    "check_idle_counter requires a positive unit count in the engine.",
  );
  const noiseB = await propose(
    "src/engine/noise_two.rs",
    "pub fn drain_stale_queue(units: i32) -> bool {\n    units == 0\n}",
    "drain_stale_queue triggers when the buffered queue has zero entries.",
  );
  // Rust barrel with pub use super::... as ...
  put(
    "src/engine/reexport_hub.rs",
    [
      "pub use super::noise_one::check_idle_counter as hub_noise_a;",
      "pub use super::leaf_guard::verify_frame_window as hub_window_gate;",
      "pub use super::noise_two::drain_stale_queue as hub_noise_b;",
    ].join("\n"),
  );
  put(
    "src/engine/mid_stage.rs",
    [
      "use super::noise_one::check_idle_counter as unused_one;",
      "use super::reexport_hub::hub_window_gate as invoke_hub_gate;",
      "use super::noise_two::drain_stale_queue as unused_two;",
      "pub fn forward_frame_stage(units: i32) -> bool {",
      "    invoke_hub_gate(units)",
      "}",
    ].join("\n"),
  );
  put(
    "src/engine/entry_stage.rs",
    [
      "use super::noise_two::drain_stale_queue as skip_two;",
      "use super::mid_stage::forward_frame_stage as call_mid_stage;",
      "use super::noise_one::check_idle_counter as skip_one;",
      "pub fn schedule_frame_ingress(units: i32) -> bool {",
      "    call_mid_stage(units)",
      "}",
    ].join("\n"),
  );

  const hits = await search("Events disappear inside schedule_frame_ingress after failover", 3);
  assert.equal(hits[0]?.id, targetId);
  assert.equal(hits[0]?.anchorStatus, "fresh");
  assert.equal(hits[0]?.evidence, undefined);
  assert.equal(hits.some((h) => h.id === noiseA || h.id === noiseB), false);
});

test("Python 3-hop relative imports and module-scope re-export reach exact target", async (t) => {
  const { put, propose, search } = checkout(t);
  const targetId = await propose(
    "src/pypkg/leaf_policy.py",
    "def enforce_slot_budget(pending_units):\n    return pending_units < 16",
    "enforce_slot_budget rejects submissions once pending_units reaches 16.",
  );
  const noiseId = await propose(
    "src/pypkg/distractor_policy.py",
    "def check_spare_budget(pending_units):\n    return pending_units >= 0",
    "check_spare_budget verifies non-negative pending units in policy.",
  );
  // Module-scope re-export without def
  put(
    "src/pypkg/barrel_bridge.py",
    [
      "from .distractor_policy import check_spare_budget as unused_spare_alias",
      "from .leaf_policy import enforce_slot_budget as exported_slot_alias",
    ].join("\n"),
  );
  put(
    "src/pypkg/mid_router.py",
    [
      "from .distractor_policy import check_spare_budget as skip_spare",
      "from .barrel_bridge import exported_slot_alias as invoke_slot_alias",
      "def route_slot_request(pending_units):",
      "    return invoke_slot_alias(pending_units)",
    ].join("\n"),
  );
  put(
    "src/pypkg/entry_router.py",
    [
      "from .distractor_policy import check_spare_budget as ignore_spare",
      "from .mid_router import route_slot_request as call_mid_router",
      "def handle_slot_ingress(pending_units):",
      "    return call_mid_router(pending_units)",
    ].join("\n"),
  );

  const hits = await search("What blocks handle_slot_ingress during recovery?", 3);
  assert.equal(hits[0]?.id, targetId);
  assert.equal(hits[0]?.anchorStatus, "fresh");
  assert.equal(hits[0]?.evidence, undefined);
  assert.equal(hits.some((h) => h.id === noiseId), false);
});

test("Graph-reached records preserve standing/evidence honesty (invalidation + supersession) and cycle safety", async (t) => {
  const { put, propose, search } = checkout(t);

  // 1. Invalidated target reached via 2-hop chain must report evidence.status === "invalidated"
  const origLeaf = "export function validateShardLimit(n: number): boolean {\n  return n <= 20;\n}";
  const invTargetId = await propose(
    "src/honesty/leaf_inv.ts",
    origLeaf,
    "validateShardLimit allows up to 20 items (n <= 20) per batch.",
  );
  put("src/honesty/mid_inv.ts", "import { validateShardLimit as runCheck } from './leaf_inv.js';\nexport function midShardCheck(n: number): boolean {\n  return runCheck(n);\n}");
  put("src/honesty/entry_inv.ts", "import { midShardCheck as callMid } from './mid_inv.js';\nexport function entryShardCheck(n: number): boolean {\n  return callMid(n);\n}");
  // Flip predicate in leaf
  put("src/honesty/leaf_inv.ts", origLeaf.replace("<= 20", "> 20"));

  const invHits = await search("Investigate entryShardCheck rejecting small batches", 3);
  assert.equal(invHits[0]?.id, invTargetId);
  assert.equal(invHits[0]?.anchorStatus, "drifted");
  assert.equal(invHits[0]?.evidence?.status, "invalidated");

  // 2. Superseded target reached via 2-hop chain must return the newer active replacement at rank 1
  const oldSrc = "export function applyQueueCeiling(n: number): boolean {\n  return n < 10;\n}";
  const oldId = await propose("src/honesty/leaf_sup.ts", oldSrc, "applyQueueCeiling keeps active queues strictly below 10 items.");
  const newSrc = "export function applyQueueCeiling(n: number): boolean {\n  return n < 50;\n}";
  const newId = await propose("src/honesty/leaf_sup.ts", newSrc, "applyQueueCeiling now keeps active queues strictly below 50 items.", oldId);
  put("src/honesty/entry_sup.ts", "import { applyQueueCeiling as runCeiling } from './leaf_sup.js';\nexport function entryQueueCeiling(n: number): boolean {\n  return runCeiling(n);\n}");

  const supHits = await search("Why does entryQueueCeiling accept 25 items?", 3);
  assert.equal(supHits[0]?.id, newId);
  assert.equal(supHits[0]?.anchorStatus, "fresh");
  assert.equal(supHits[0]?.evidence, undefined);

  // 3. Cyclic mutually recursive functions must terminate cleanly without hanging
  put("src/honesty/cycle_a.ts", "import { cycleBetaFn as goB } from './cycle_b.js';\nexport function cycleAlphaFn(n: number): number {\n  return goB(n);\n}");
  put("src/honesty/cycle_b.ts", "import { cycleAlphaFn as goA } from './cycle_a.js';\nexport function cycleBetaFn(n: number): number {\n  return goA(n);\n}");
  const cycleHits = await search("Debug infinite loop in cycleAlphaFn", 3);
  assert.ok(Array.isArray(cycleHits));
});

test("Gating: direct exact match, in-place rename, and live file edit stay sound", async (t) => {
  const { put, propose, search } = checkout(t);

  // Direct exact match must stay top-1 without being overridden by callees
  const calleeId = await propose(
    "src/gate/callee.ts",
    "export function innerGateRule(x: number): boolean {\n  return x > 0;\n}",
    "innerGateRule requires strictly positive numeric values on input.",
  );
  const callerId = await propose(
    "src/gate/caller.ts",
    "import { innerGateRule as runInner } from './callee.js';\nexport function directCallerRule(x: number): boolean {\n  return runInner(x);\n}",
    "directCallerRule delegates directly to innerGateRule with tracing.",
  );
  const directHits = await search("directCallerRule", 3);
  assert.equal(directHits[0]?.id, callerId);
  assert.notEqual(directHits[0]?.id, calleeId);

  // In-place rename must remain evidence.status === "renamed"
  const origRename = "export function legacyTokenCheck(x: number): boolean {\n  return x <= 8;\n}";
  const renameId = await propose(
    "src/gate/renamed_file.ts",
    origRename,
    "legacyTokenCheck limits request tokens to at most 8 per window.",
  );
  put("src/gate/renamed_file.ts", origRename.replace("legacyTokenCheck", "modernTokenCheck"));
  const renameHits = await search("modernTokenCheck", 3);
  assert.equal(renameHits[0]?.id, renameId);
  assert.equal(renameHits[0]?.anchorStatus, "drifted");
  assert.equal(renameHits[0]?.evidence?.status, "renamed");

  // Live edit adding a new wrapper after an earlier query must be picked up immediately
  const liveLeafId = await propose(
    "src/gate/live_leaf.ts",
    "export function liveLeafPolicy(x: number): boolean {\n  return x >= 3;\n}",
    "liveLeafPolicy requires at least 3 healthy replicas before commit.",
  );
  const beforeEdit = await search("Investigate newlyAddedWrapper failure", 3);
  assert.equal(beforeEdit.some((h) => h.id === liveLeafId), false);

  put(
    "src/gate/live_wrapper.ts",
    "import { liveLeafPolicy as callPolicy } from './live_leaf.js';\nexport function newlyAddedWrapper(x: number): boolean {\n  return callPolicy(x);\n}",
  );
  const afterEdit = await search("Investigate newlyAddedWrapper failure", 3);
  assert.equal(afterEdit[0]?.id, liveLeafId);
  assert.equal(afterEdit[0]?.anchorStatus, "fresh");
  assert.equal(afterEdit[0]?.evidence, undefined);
});
