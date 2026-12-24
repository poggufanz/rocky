import test, { type TestContext } from "node:test";
import assert from "node:assert/strict";
import { mkdirSync, mkdtempSync, readFileSync, realpathSync, renameSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { createToolRegistry } from "../mcp/tools.js";
import { disabledRecallWithAi } from "../ai/port.js";
import { createMemoryQueries } from "../core/memory-query.js";
import { proposeRuleHook } from "../commands/propose-rule.js";
import { recordRationale } from "../core/memory.js";
import { computeFileAnchor } from "../core/anchor-status.js";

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
  const root = realpathSync.native(mkdtempSync(join(tmpdir(), "rocky-evidence-")));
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
  const stripStoredPredicates = () => {
    const journalPath = join(store, "memory.jsonl");
    const lines = readFileSync(journalPath, "utf8").trimEnd().split("\n").map((line) => {
      const rec = JSON.parse(line) as { citations?: Array<Record<string, unknown>> };
      if (Array.isArray(rec.citations)) {
        for (const c of rec.citations) delete c.predicate;
      }
      return JSON.stringify(rec);
    });
    writeFileSync(journalPath, lines.join("\n") + "\n");
  };
  const search = async (query: string, limit = 3, includeAll = false) => {
    const result = await registry().call("search_knowledge", { query, limit, ...(includeAll ? { includeAll } : {}) }, new AbortController().signal);
    return result.structuredContent.items as Answer[];
  };
  return { cwd, store, put, propose, stripStoredPredicates, search };
}

test("drifted exact-symbol hits with evidence beat 10+ weak fresh distractors in top-3", async (t) => {
  const { cwd, put, propose, search } = checkout(t);
  // Seed 12 weak fresh distractors sharing sub-tokens (bridge, parse, guard, retry, ticket, cache)
  const distractors = [
    ["src/d01.ts", "bridgeParseStream", "bridgeParseStream handles bridge parse work for stream tasks."],
    ["src/d02.ts", "bridgeGuardCache", "bridgeGuardCache handles bridge guard cache lookups."],
    ["src/d03.ts", "parseRetryTicket", "parseRetryTicket handles parse retry ticket scheduling."],
    ["src/d04.ts", "guardRetryBridge", "guardRetryBridge checks guard retry bridge health."],
    ["src/d05.ts", "ticketBridgeParse", "ticketBridgeParse validates ticket bridge parse state."],
    ["src/d06.ts", "retryBridgeGuard", "retryBridgeGuard limits retry bridge guard pressure."],
    ["src/d07.ts", "cacheParseBridge", "cacheParseBridge caches parse bridge descriptors."],
    ["src/d08.ts", "streamBridgeRetry", "streamBridgeRetry drains stream bridge retry queues."],
    ["src/d09.ts", "bridgeTicketGuard", "bridgeTicketGuard guards bridge ticket admission."],
    ["src/d10.ts", "parseGuardBridge", "parseGuardBridge checks parse guard bridge quotas."],
    ["src/d11.ts", "retryTicketBridge", "retryTicketBridge queues retry ticket bridge batches."],
    ["src/d12.ts", "guardParseTicket", "guardParseTicket gates guard parse ticket limits."],
  ] as const;
  for (const [path, sym, claim] of distractors) {
    await propose(path, `export function ${sym}(n: number): boolean {\n  return n >= 10;\n}`, claim);
  }

  // Case A: invalidated exact-symbol hit must beat all 12 fresh distractors
  const invSrc = "export function bridgeParseGuardRetry(pendingUnits: number): boolean {\n  return pendingUnits <= 44;\n}";
  const invId = await propose(
    "src/inv.ts",
    invSrc,
    "A positive result from bridgeParseGuardRetry means pendingUnits <= 44.",
  );
  put("src/inv.ts", invSrc.replace("<= 44", "< 44"));
  const invHits = await search("bridgeParseGuardRetry", 3);
  assert.equal(invHits[0]?.id, invId);
  assert.equal(invHits[0]?.anchorStatus, "drifted");
  assert.equal(invHits[0]?.evidence?.status, "invalidated");
  assert.equal(invHits[0]?.evidence?.path, "src/inv.ts");

  // Case B: relocated exact-symbol hit must beat all 12 fresh distractors
  const movSrc = "export function bridgeTicketParseRetry(pendingUnits: number): boolean {\n  return pendingUnits >= 25;\n}";
  const movId = await propose(
    "src/old_loc.ts",
    movSrc,
    "A positive result from bridgeTicketParseRetry means pendingUnits >= 25.",
  );
  mkdirSync(join(cwd, "src/new_dir"), { recursive: true });
  renameSync(join(cwd, "src/old_loc.ts"), join(cwd, "src/new_dir/relocated.ts"));
  const movHits = await search("bridgeTicketParseRetry", 3);
  assert.equal(movHits[0]?.id, movId);
  assert.equal(movHits[0]?.anchorStatus, "drifted");
  assert.equal(movHits[0]?.evidence?.status, "relocated");
  assert.equal(movHits[0]?.evidence?.path, "src/new_dir/relocated.ts");

  // Case C: renamed exact-symbol hit must beat all 12 fresh distractors
  const renSrc = "export function bridgeGuardParseRetry(pendingUnits: number): boolean {\n  return pendingUnits % 12 === 0;\n}";
  const renId = await propose(
    "src/ren.ts",
    renSrc,
    "A positive result from bridgeGuardParseRetry means pendingUnits % 12 === 0.",
  );
  put("src/ren.ts", renSrc.replace("bridgeGuardParseRetry", "renamedBridgeTicketGuard"));
  const renHits = await search("bridgeGuardParseRetry", 3);
  assert.equal(renHits[0]?.id, renId);
  assert.equal(renHits[0]?.anchorStatus, "drifted");
  assert.equal(renHits[0]?.evidence?.status, "renamed");
  assert.equal(renHits[0]?.evidence?.path, "src/ren.ts");
});

test("same-file line shifts stay intact without relocated or invalidated evidence", async (t) => {
  const { put, propose, search } = checkout(t);
  const decl = "export interface ParsedWatch { readonly intervalMs: number; }";
  const initial = [
    "// header",
    "export const VERSION = 1;",
    decl,
    "export const FOOTER = true;",
  ].join("\n");
  put("src/flight/watch.ts", initial);
  const id = await propose(
    "src/flight/watch.ts",
    decl,
    "ParsedWatch is declared here. Review this definition when changing its callers.",
  );
  // Shift line down by 35 lines (beyond +/-25 line slack) inside the SAME file
  const padding = Array.from({ length: 35 }, (_, i) => `// shifted comment ${i}`).join("\n");
  put("src/flight/watch.ts", `${padding}\n${initial}`);
  const hits = await search("ParsedWatch", 3);
  assert.equal(hits[0]?.id, id);
  assert.equal(hits[0]?.anchorStatus, "drifted");
  assert.equal(hits[0]?.evidence, undefined);
});

test("Rust return arrow and all 6 predicate inversions invalidate", async (t) => {
  const { put, propose, search } = checkout(t);
  const cases: Array<[string, string, string, string, string]> = [
    ["rs_div.rs", "rs", "throttle_bridge_index_cache", "pending_units % 53 == 0", "pending_units % 53 != 0"],
    ["rs_const.rs", "rs", "handle_transit_lock_index", "pending_units >= 31", "pending_units >= 32"],
    ["py_bound.py", "py", "filter_spring_parse_stream", "pending_units <= 65", "pending_units < 65"],
    ["ts_ineq.ts", "ts", "verifyOrchardGuardLock", "pendingUnits >= 33", "pendingUnits < 33"],
    ["js_eq.js", "js", "retainCobaltRetryLock", "pendingUnits === 59", "pendingUnits !== 59"],
    ["py_neg.py", "py", "queue_signal_cancel_stream", "not (pending_units >= 68)", "(pending_units >= 68)"],
    ["rs_neg.rs", "rs", "reserve_socket_guard_lock", "!(pending_units >= 66)", "(pending_units >= 66)"],
  ];
  const makeCode = (lang: string, sym: string, expr: string) => {
    if (lang === "rs") return `pub fn ${sym}(pending_units: i32) -> bool {\n    ${expr}\n}`;
    if (lang === "py") return `def ${sym}(pending_units):\n    return ${expr}`;
    if (lang === "ts") return `export function ${sym}(pendingUnits: number): boolean {\n  return ${expr};\n}`;
    return `export function ${sym}(pendingUnits) {\n  return ${expr};\n}`;
  };
  const ids: Array<{ id: string; path: string; lang: string; sym: string; before: string; after: string }> = [];
  for (const [path, lang, sym, before, after] of cases) {
    const code = makeCode(lang, sym, before);
    const id = await propose(path, code, `A positive result from ${sym} means ${before}. Check before scheduling.`);
    ids.push({ id, path, lang, sym, before, after });
  }
  for (const item of ids) {
    // First confirm unmodified/shifted file is NOT invalidated
    const comment = item.lang === "py" ? "# note" : "// note";
    put(item.path, `${comment}\n${makeCode(item.lang, item.sym, item.before)}`);
    const benign = (await search(item.sym, 3)).find((x) => x.id === item.id);
    assert.ok(benign, `expected benign hit for ${item.sym}`);
    assert.equal(benign.evidence, undefined, `benign shift for ${item.sym} must not set evidence`);
    // Now invert predicate
    put(item.path, makeCode(item.lang, item.sym, item.after));
    const hit = (await search(item.sym, 3)).find((x) => x.id === item.id);
    assert.ok(hit, `expected invalidated hit for ${item.sym}`);
    assert.equal(hit.anchorStatus, "drifted");
    assert.equal(hit.evidence?.status, "invalidated", `${item.before} -> ${item.after}`);
    assert.equal(hit.evidence?.path, item.path);
  }
});

test("missing-file relocation scans beyond 200 files and deleted files stay stale/hidden", async (t) => {
  const { cwd, put, propose, search } = checkout(t);
  const src = "export function durableQueueCap(limit: number): boolean {\n  return limit <= 77;\n}";
  const id = await propose("src/origin/queue.ts", src, "durableQueueCap keeps queues at most limit <= 77.");
  // Create 220 distractor files in repo (exceeding old 40/160 file caps)
  for (let i = 0; i < 220; i += 1) {
    put(`src/noise/mod_${String(i).padStart(3, "0")}.ts`, `export function noiseFn${i}(x: number) { return x + ${i}; }`);
  }
  mkdirSync(join(cwd, "src/relocated/deep"), { recursive: true });
  renameSync(join(cwd, "src/origin/queue.ts"), join(cwd, "src/relocated/deep/queue_moved.ts"));
  const moved = (await search("durableQueueCap", 3)).find((x) => x.id === id);
  assert.ok(moved, "expected relocated hit beyond 200 files");
  assert.equal(moved.anchorStatus, "drifted");
  assert.equal(moved.evidence?.status, "relocated");
  assert.equal(moved.evidence?.path, "src/relocated/deep/queue_moved.ts");

  // Delete the file completely (walk finishes with !partial): must stay stale/hidden
  rmSync(join(cwd, "src/relocated/deep/queue_moved.ts"));
  const afterDelete = await search("durableQueueCap", 3);
  assert.ok(!afterDelete.some((x) => x.id === id), "deleted file in fully walked repo must remain stale/hidden");
});

test("in-place rename works for old-name and new-name queries across function/pub fn/def/const", async (t) => {
  const { put, propose, search } = checkout(t);
  const samples = [
    ["src/r_rs.rs", "pub fn check_packet_lock_stream(pending_units: i32) -> bool {\n    pending_units % 80 == 0\n}", "check_packet_lock_stream", "reject_vehicle_cancel_cache"],
    ["src/r_py.py", "def queue_parcel_index_lock(pending_units):\n    return pending_units <= 44", "queue_parcel_index_lock", "dispatch_compass_cache_retry"],
    ["src/r_const.ts", "export const allowPrintBatch = (pages: number) => pages <= 42;", "allowPrintBatch", "reserveSheetBatch"],
  ] as const;
  for (const [path, src, oldName, newName] of samples) {
    const id = await propose(path, src, `${oldName} checks the admission condition.`);
    put(path, src.replace(oldName, newName));
    for (const q of [oldName, newName]) {
      const hit = (await search(q, 3))[0];
      assert.equal(hit?.id, id, `expected rename hit for query ${q}`);
      assert.equal(hit?.anchorStatus, "drifted");
      assert.equal(hit?.evidence?.status, "renamed");
      assert.equal(hit?.evidence?.path, path);
    }
    // Mutating predicate alongside rename must NOT report renamed
    put(path, src.replace(oldName, newName).replace(/\d+/, "999"));
    assert.ok(!(await search(oldName, 3)).some((x) => x.id === id && x.evidence?.status === "renamed"));
  }
});

test("supersession successor inherits score to win top-1 over partial path-token distractor and reverts cleanly", async (t) => {
  const { put, propose, search } = checkout(t);
  const before = "pub fn filter_badge_parse_retry(pending_units: i32) -> bool {\n    !(pending_units >= 88)\n}";
  const after = "pub fn filter_badge_parse_retry(pending_units: i32) -> bool {\n    (pending_units >= 88)\n}";
  const oldId = await propose(
    "src/cobalt/reject_wagon_router_token.rs",
    before,
    "A positive result from filter_badge_parse_retry means !(pending_units >= 88).",
  );
  const newId = await propose(
    "src/cobalt/reject_wagon_router_token.rs",
    after,
    "A positive result from filter_badge_parse_retry means (pending_units >= 88).",
    oldId,
  );
  // Competing distractor whose file path splits almost all query tokens
  await propose(
    "src/material/filter_badge_retry_index.js",
    "export function filterCableParseStream(pendingUnits) {\n  return pendingUnits === 68;\n}",
    "A positive result from filterCableParseStream means pendingUnits === 68.",
  );

  const hits = await search("filter_badge_parse_retry", 3);
  assert.equal(hits[0]?.id, newId, "active supersession successor must rank #1 over path-token distractor");
  assert.ok(!hits.some((x) => x.id === oldId), "superseded predecessor must not surface unwarned");

  // Revert file back to old predicate: successor becomes invalidated and old support reopens as fresh #1
  put("src/cobalt/reject_wagon_router_token.rs", before);
  const reverted = await search("filter_badge_parse_retry", 3);
  assert.equal(reverted[0]?.id, oldId);
  assert.equal(reverted[0]?.anchorStatus, "fresh");
});

test("a function that survives only in a comment stays stale and hidden", async (t) => {
  const { put, propose, search } = checkout(t);
  const src = "export function capRetryBudget(attempts: number, jitterWindow: number): boolean {\n  return attempts + jitterWindow <= ceilingForTenant;\n}";
  const id = await propose("src/budget.ts", src, "capRetryBudget keeps retries under the ceiling of the tenant.");
  put("src/budget.ts", "// capRetryBudget was removed: callers now pass count > 3 themselves\nexport const unrelated = 1;");
  assert.ok(!(await search("capRetryBudget", 3)).some((x) => x.id === id));
});

test("a note without a stored condition is not called invalidated after a comment is added", async (t) => {
  const { put, propose, stripStoredPredicates, search } = checkout(t);
  const src = "export function admitParcelBatch(units: number): boolean {\n  return units <= 40;\n}";
  const id = await propose("src/parcel.ts", src, "admitParcelBatch rejects when units > 40, so split at 20 first.");
  stripStoredPredicates();
  put("src/parcel.ts", src.replace("<= 40;", "<= 40; // depot limit"));
  const hit = (await search("admitParcelBatch", 3)).find((x) => x.id === id);
  assert.equal(hit?.anchorStatus, "drifted");
  assert.equal(hit?.evidence, undefined);
});

test("one moved file is followed for every note that cites it", async (t) => {
  const { cwd, put, propose, search } = checkout(t);
  const names = ["Alpha", "Bravo", "Cedar", "Delta", "Ember", "Frost", "Grove", "Haven", "Inlet", "Jetty", "Knoll", "Lodge"];
  const decl = (n: string) => `export function settle${n}(units: number): boolean { return units <= 40; }`;
  const body = names.map(decl).join("\n");
  const ids: string[] = [];
  for (const n of names) {
    ids.push(await propose("src/settle.ts", decl(n), `settle${n} caps a settlement for the ${n} depot.`));
  }
  put("src/settle.ts", body);
  mkdirSync(join(cwd, "src/moved"), { recursive: true });
  renameSync(join(cwd, "src/settle.ts"), join(cwd, "src/moved/settle.ts"));
  const hits = await search("caps a settlement for the depot", 20);
  assert.deepEqual(hits.map((x) => x.id).sort(), [...ids].sort());
  assert.ok(hits.every((x) => x.evidence?.path === "src/moved/settle.ts"));
});

test("a symbol in a question does not hide notes that match its other words", async (t) => {
  const { propose, search } = checkout(t);
  const id = await propose(
    "src/payout.ts",
    "export function lockPayoutRow(id: number): boolean { return id > 0; }",
    "lockPayoutRow must lock amounts before payout to avoid paying twice.",
  );
  const hits = await search("why does settleInvoice lock amounts before payout", 3);
  assert.equal(hits[0]?.id, id);
});

test("a large file of blank lines does not stall a symbol search", async (t) => {
  const { put, propose, search } = checkout(t);
  const id = await propose("src/a.ts", "export function admitCargoLoad(n: number): boolean { return n <= 9; }", "admitCargoLoad caps a cargo load at nine units.");
  put("src/blank.ts", "\n".repeat(80_000) + "// scheduleCargoRun");
  const started = performance.now();
  await search("scheduleCargoRun", 3);
  assert.ok(performance.now() - started < 1_500);
  assert.equal((await search("admitCargoLoad", 3))[0]?.id, id);
});

test("a note from another checkout is found and does not stop the rename lookup here", async (t) => {
  const { cwd, put, propose, search } = checkout(t);
  const src = "export function capHarborQueue(units: number): boolean { return units <= 40; }";
  const local = await propose("src/harbor.ts", src, "capHarborQueue keeps the harbor queue at forty units.");
  const other = join(dirname(cwd), "other");
  mkdirSync(join(other, ".git"), { recursive: true });
  const elsewhere = recordRationale({
    cwd: other, agent: "human", source: "human", rationale_fidelity: "raw",
    text: "limitHarborQueue is called by the night dispatcher.",
  });
  put("src/harbor.ts", src.replace("capHarborQueue", "limitHarborQueue"));
  const hits = await search("limitHarborQueue", 3);
  assert.equal(hits.length, 2);
  assert.equal(hits.find((x) => x.anchorStatus === "drifted")?.id, local);
  assert.ok(hits.some((x) => x.id === elsewhere.id));

  const proposed = recordRationale({
    cwd: other, agent: "codex", source: "propose", rationale_fidelity: "raw", files: ["src/night.ts"],
    anchors: [computeFileAnchor(cwd, "src/harbor.ts")!].map((a) => ({ ...a, path: "src/night.ts" })),
    text: "limitHarborQueue must run before the night dispatcher.",
  });
  mkdirSync(join(other, "src"), { recursive: true });
  writeFileSync(join(other, "src/night.ts"), readFileSync(join(cwd, "src/harbor.ts")));
  const again = await search("limitHarborQueue", 5);
  assert.ok(again.some((x) => x.id === proposed.id));
  assert.ok(again.some((x) => x.id === local));
});

test("an agent proposal does not hide a note a person accepted, also at the end of a chain", async (t) => {
  const { cwd, propose, search } = checkout(t);
  const src = "export function capRefundBatch(units: number): boolean { return units <= 40; }";
  const mark = (source: "accept" | "retire", target: string) => recordRationale({
    cwd, agent: "human", source, rationale_fidelity: "none", text: `${source}.`, target,
  });
  const accepted = await propose("src/refund.ts", src, "capRefundBatch keeps every refund batch at forty units.");
  mark("accept", accepted);
  const later = await propose("src/refund.ts", src, "capRefundBatch exists because the ledger export times out.", accepted);
  const hits = await search("capRefundBatch", 5);
  assert.deepEqual(hits.map((x) => x.id).sort(), [accepted, later].sort());
  assert.equal(hits.find((x) => x.id === accepted)?.lifecycle?.retired ?? false, false);
});

test("a promoted replacement answers through its invariant, and only where that is present", async (t) => {
  const { cwd, propose, search } = checkout(t);
  const src = "export function capRefundBatch(units: number): boolean { return units <= 40; }";
  const old = await propose("src/refund.ts", src, "capRefundBatch keeps every refund batch at forty zebra units.");
  const next = await propose("src/refund.ts", src, "capRefundBatch exists because the ledger export times out.", old);
  recordRationale({ cwd, agent: "human", source: "promote", rationale_fidelity: "none", text: "promote.", target: next });
  assert.deepEqual((await search("capRefundBatch", 5)).map((x) => x.id), [old]);
  mkdirSync(join(cwd, ".rocky"));
  writeFileSync(join(cwd, ".rocky/invariants.md"), `Invariant: Ledger exports need small batches.\nGuarded by: src/refund.ts\nPromoted-from: ${next}\n`);
  const hits = await search("zebra", 5);
  assert.equal(hits.length, 1);
  assert.match(hits[0]!.snippet, /Ledger exports/u);
});

test("only a visible note from this checkout replaces the word matches of a question", async (t) => {
  const { cwd, propose, search } = checkout(t);
  const valid = await propose(
    "src/limits.ts", "export function uploadBudget(n: number): boolean { return n <= 3; }",
    "uploadBudget sets the retry limit for every upload.",
  );
  const other = join(dirname(cwd), "other");
  mkdirSync(join(other, "src"), { recursive: true });
  mkdirSync(join(other, ".git"));
  writeFileSync(join(other, "src/night.ts"), "export const night = 1;\n");
  recordRationale({
    cwd: other, agent: "codex", source: "propose", rationale_fidelity: "raw", files: ["src/night.ts"],
    anchors: [computeFileAnchor(other, "src/night.ts")!], text: "canRetryUpload belongs to the night job.",
  });
  assert.ok((await search("canRetryUpload retry limit", 5)).some((x) => x.id === valid));

  const retired = await propose(
    "src/retry.ts", "export function canRetryUpload(n: number): boolean { return n <= 3; }",
    "canRetryUpload allows three attempts for each file.",
  );
  const active = await search("canRetryUpload retry limit", 5);
  assert.equal(active.some((x) => x.id === valid), false);
  assert.equal(active.filter((x) => x.id === retired).length, 1);
  recordRationale({ cwd, agent: "human", source: "retire", rationale_fidelity: "none", text: "retire.", target: retired });
  const after = await search("canRetryUpload retry limit", 5);
  assert.ok(after.some((x) => x.id === valid));
  assert.equal(after.some((x) => x.id === retired), false);
});

test("a single plain word still finds a note by its file path", async (t) => {
  const { propose, search } = checkout(t);
  const byText = await propose("src/a.ts", "export function alphaGate(n: number): boolean { return n <= 3; }", "alphaGate limits the upload queue to three.");
  const byPath = await propose("src/upload.ts", "export function betaGate(n: number): boolean { return n <= 5; }", "betaGate rejects more than five parts at once.");
  const ids = (await search("upload", 5)).map((x) => x.id);
  assert.deepEqual([...ids].sort(), [byText, byPath].sort());
});

for (const [name, path, text] of [
  ["a TypeScript declaration followed by spaces", "src/a.ts", "// scheduleCargoRun\nconst x:" + " ".repeat(4_000)],
  ["a TypeScript declaration followed by an indented line", "src/a.ts", "// scheduleCargoRun\nconst x:\n" + " ".repeat(4_000)],
  ["blank TypeScript lines", "src/a.ts", "function scheduleCargoRun() { load(); }\n" + "\n".repeat(30_000)],
  ["unclosed TypeScript comments", "src/a.ts", "function scheduleCargoRun() { load(); }\n" + "/*".repeat(30_000)],
  ["blank Rust lines", "src/a.rs", "fn scheduleCargoRun() { load(); }\n" + "\n".repeat(30_000)],
  ["Rust doc comments", "src/a.rs", "fn scheduleCargoRun() { load(); }\n" + ("/// " + "words ".repeat(12) + "\n").repeat(4_000)],
  ["repeated Rust pub(", "src/a.rs", "fn scheduleCargoRun() { load(); }\n" + "pub(".repeat(15_000)],
  ["a Python import followed by spaces", "src/a.py", "# scheduleCargoRun\nfrom" + " ".repeat(4_000)],
  ["blank Python lines", "src/a.py", "def scheduleCargoRun():\n    load()\n" + "\n".repeat(30_000)],
] as const) {
  test(`${name} do not stall a symbol search`, async (t) => {
    const { put, propose, search } = checkout(t);
    await propose("src/note.ts", "export function admitCargoLoad(n: number): boolean { return n <= 9; }", "admitCargoLoad caps a cargo load at nine units.");
    put(path, text);
    const started = performance.now();
    await search("scheduleCargoRun", 3);
    const took = performance.now() - started;
    assert.ok(took < 400, `${Math.round(took)} ms`);
  });
}

test("a hidden note about a symbol does not stop the search for visible ones", async (t) => {
  const { cwd, put, propose, search } = checkout(t);
  const active = await propose(
    "src/components/UserProfile.tsx", "export function avatarSizeLimit(kb: number): boolean { return kb <= 512; }",
    "avatarSizeLimit keeps uploads small enough for the header.",
  );
  const similar = await propose(
    "src/avatar.ts", "export function UserProfileCard(kb: number): boolean { return kb <= 64; }",
    "UserProfileCard shows the picture beside the account name.",
  );
  const src = "export function UserProfile(id: number): boolean { return id > 0; }";
  const hidden = await propose("src/profile.ts", src, "UserProfile loads the account before the first paint.");
  recordRationale({ cwd, agent: "human", source: "retire", rationale_fidelity: "none", text: "retire.", target: hidden });
  const afterRetire = (await search("UserProfile", 5)).map((x) => x.id);
  assert.ok(afterRetire.includes(active), "retired");
  assert.equal(afterRetire.includes(hidden), false);
  const all = (await search("UserProfile", 5, true)).map((x) => x.id);
  assert.ok(all.includes(active) && all.includes(hidden), "includeAll adds hidden notes, it drops none");

  await propose("src/profile.ts", src, "UserProfile must exist before the settings page mounts.");
  put("src/profile.ts", "export const removed = 1;");
  assert.ok((await search("UserProfile", 5)).some((x) => x.id === active), "stale");

  // Without a path match, a similar name still counts, although the hidden note matched exactly.
  recordRationale({ cwd, agent: "human", source: "retire", rationale_fidelity: "none", text: "retire.", target: active });
  assert.deepEqual((await search("UserProfile", 5)).map((x) => x.id), [similar]);
});

test("many notes on one long file do not slow a search", async (t) => {
  const { put, propose, search } = checkout(t);
  const line = (n: number): string => `export function dockHandler${n}(units: number): boolean { return units <= ${n}; }`;
  const body = Array.from({ length: 1_900 }, (_, i) => line(i)).join("\n");
  for (let i = 0; i < 14; i += 1) {
    await propose("src/long.ts", `export function goneNumber${i}(units: number): boolean { return units <= ${i + 5_000}; }`, `goneNumber${i} caps the units that the loading dock takes before the night shift counts every pallet twice again.`);
  }
  put("src/long.ts", body);
  for (const query of ["dockHandler1500", "loading dock units"]) {
    const started = performance.now();
    await search(query, 5);
    const took = performance.now() - started;
    t.diagnostic(`${query}: ${Math.round(took)} ms`);
    assert.ok(took < 400, `${query}: ${Math.round(took)} ms`);
  }
  // A rename far from the recorded line is still followed.
  put("src/long.ts", body.replace(line(1_700), "export function keptNumber(units: number): boolean { return units <= 5003; }"));
  const kept = await search("keptNumber", 5);
  assert.ok(kept.some((x) => x.snippet.includes("goneNumber3 ")), JSON.stringify(kept));
});

test("a note about a similar name does not replace the answer to a question", async (t) => {
  const { propose, search } = checkout(t);
  await propose(
    "src/avatar.ts", "export function UserProfileCard(kb: number): boolean { return kb <= 64; }",
    "UserProfileCard shows the picture beside the name.",
  );
  const answer = await propose(
    "src/session.ts", "export function openSession(id: number): boolean { return id > 0; }",
    "openSession must load the account early so that the first paint is complete.",
  );
  assert.ok((await search("why does UserProfile load the account early", 5)).some((x) => x.id === answer));
});

for (const [name, anchorOnly] of [["graph", false], ["direct call", true]] as const) {
  test(`a note on a ${name} neighbour does not replace the answer to a question`, async (t) => {
    const { cwd, put, propose, search } = checkout(t);
    put("src/profile.ts", 'import { readRow } from "./row.js";\nexport function UserProfile(id: number) {\n  return readRow(id);\n}');
    const row = "export function readRow(id: number): boolean { return id > 0; }";
    put("src/row.ts", row);
    const neighbour = anchorOnly
      ? recordRationale({
        cwd, agent: "codex", source: "propose", rationale_fidelity: "raw", files: ["src/row.ts"],
        anchors: [computeFileAnchor(cwd, "src/row.ts")!], text: "Rows are read with a positive key.",
      }).id
      : await propose("src/row.ts", row, "readRow takes a positive key and nothing else.");
    const answer = await propose(
      "src/session.ts", "export function openSession(id: number): boolean { return id > 0; }",
      "openSession must load the account early so that the first paint is complete.",
    );
    const unrelated = await propose(
      "src/other.ts", "export function sweepTemp(id: number): boolean { return id > 0; }",
      "sweepTemp removes old files early in the morning.",
    );
    const ids = (await search("why does UserProfile load the account early", 5)).map((x) => x.id);
    assert.ok(ids.includes(answer), "the answer stays");
    assert.ok(ids.includes(neighbour), "the neighbour is still found");
    assert.equal(ids.includes(unrelated), false, "one shared word is not enough");
  });
}

test("a note on an unchanged symbol is not taken for a rename to its twin", async (t) => {
  const { put, propose, search } = checkout(t);
  const trim = "export function trimLabel(s: string): string { return s.trim(); }";
  const twin = await propose("src/label.ts", trim, "trimLabel drops the spaces around a label.");
  put("src/label.ts", `${trim}\n${trim.replace("trimLabel", "expandLabel")}`);
  const answer = await propose(
    "src/session.ts", "export function openSession(id: number): boolean { return id > 0; }",
    "openSession must load the account early so that the first paint is complete.",
  );
  assert.ok((await search("why does expandLabel load the account early", 5)).some((x) => x.id === answer));
  assert.equal((await search("expandLabel", 5)).some((x) => x.id === twin && x.score === 1), false);
});

test("a question that names two symbols finds the notes on both", async (t) => {
  const { propose, search } = checkout(t);
  const first = await propose("src/session.ts", "export function openSession(id: number): boolean { return id > 0; }", "openSession loads the account before anything else is drawn.");
  const second = await propose("src/row.ts", "export function readRow(id: number): boolean { return id > 0; }", "readRow takes a positive key and nothing else.");
  const ids = (await search("why does openSession call readRow before the paint", 5)).map((x) => x.id);
  assert.deepEqual([...ids].sort(), [first, second].sort());
});

for (const [name, query, text] of [
  ["Russian", "почему UserProfile загружает аккаунт рано", "openSession загружает аккаунт рано, чтобы первый экран был полным."],
  ["Japanese", "UserProfile は なぜ アカウント を 早く 読み込む", "openSession は アカウント を 早く 読み込む ので 画面 が 揃う。"],
] as const) {
  test(`a question in ${name} keeps its word matches`, async (t) => {
    const { propose, search } = checkout(t);
    const answer = await propose("src/session.ts", "export function openSession(id: number): boolean { return id > 0; }", text);
    assert.ok((await search(query, 5)).some((x) => x.id === answer));
  });
}

test("a note that only shares a file name with the symbol does not replace the answer to a question", async (t) => {
  const { propose, search } = checkout(t);
  await propose(
    "src/components/UserProfile.tsx", "export function avatarSizeLimit(kb: number): boolean { return kb <= 512; }",
    "avatarSizeLimit keeps uploads small enough for the header.",
  );
  const answer = await propose(
    "src/session.ts", "export function openSession(id: number): boolean { return id > 0; }",
    "openSession must load the account early so that the first paint is complete.",
  );
  assert.ok((await search("why does UserProfile load the account early", 5)).some((x) => x.id === answer));
});
