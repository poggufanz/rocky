import assert from "node:assert/strict";
import { mkdtempSync, rmSync, writeFileSync, unlinkSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { describe, it } from "node:test";
import {
  compareRationaleStandings,
  computeFileAnchor,
  driftRank,
  evaluateRationaleStanding,
  extractPredicateSignature,
  findExclusiveQuantifier,
  foldRationaleLifecycle,
  hasExclusiveQuantifier,
  isTestFilePath,
  MAX_ANCHOR_HASH_BYTES,
  MAX_READ_ANCHOR_BYTES,
  tierRank,
  type CachedFileRead,
  type LifecycleState,
  type RationaleStanding,
} from "../core/anchor-status.js";
import type { MemoryRecord, RationaleRecord } from "../core/memory-read.js";
import { explainContentHash } from "../core/teach.js";

function makeRec(overrides: Partial<RationaleRecord> = {}): RationaleRecord {
  return {
    kind: "rationale",
    id: "r1",
    ts: 1700000000000,
    v: 1,
    cwd: "/tmp",
    agent: "generic",
    rationale_fidelity: "summary",
    source: "propose",
    excerpt: "Uses .spindle/over-limit-reminder above 2 * cacheMaxEntries.",
    files: ["src/cache.ts"],
    ...overrides,
  };
}

describe("predicate signatures", () => {
  it("keeps the first eight distinct constants and still reads later operators and divisors", () => {
    const tail = Array.from({ length: 2_000 }, (_, i) => i + 100).join(", ");
    const text = `value => [0, 0, 2, 2, 3.5, 0xA, 0xa, 6, 7, 8, ${tail}].includes(value)
      && value !== 0 && value != 2 && value === 3 && value == 4
      && value >= 5 && value < 9 && value % 17 == 0 && !disabled`;
    assert.deepEqual(extractPredicateSignature(text), {
      operators: ["!=", "==", ">=", "<", "%"],
      constants: ["0", "2", "3.5", "0xA", "0xa", "6", "7", "8"],
      negated: true, polarity: "negative", boundary: ">=", divisibility: "17", equality: "!=",
    });
  });

  it("distinguishes an operator-free list from an expression with only negation", () => {
    assert.equal(extractPredicateSignature("fn list() -> Vec { 1, 2, 3 } // must not change"), undefined);
    assert.deepEqual(extractPredicateSignature("n => not contains(id3, $4, 5, 5)"), {
      operators: [], constants: ["5"], negated: true, polarity: "negative",
    });
  });
});

describe("anchor-status engine (M1-A)", () => {
  it("detects exclusive quantifiers and test file paths deterministically", () => {
    assert.equal(hasExclusiveQuantifier("Hashes only main and exports."), true);
    assert.equal(findExclusiveQuantifier("Hashes only main and exports."), "only");
    assert.equal(hasExclusiveQuantifier("Must not include types field."), true);
    assert.equal(findExclusiveQuantifier("Must  not include types field."), "must not");
    assert.equal(hasExclusiveQuantifier("Stores reminder at .spindle/over-limit-reminder."), false);
    assert.equal(hasExclusiveQuantifier("The snapshot stays read-only and write-only handles remain append-only."), false);
    assert.equal(findExclusiveQuantifier("The snapshot stays read-only for callers."), undefined);
    assert.equal(isTestFilePath("src/test/cache.test.ts"), true);
    assert.equal(isTestFilePath("src/cache.spec.js"), true);
    assert.equal(isTestFilePath("pkg/router_test.go"), true);
    assert.equal(isTestFilePath("router_test.go"), true);
    assert.equal(isTestFilePath("lib/router_spec.rb"), true);
    assert.equal(isTestFilePath("pkg/test_router.py"), true);
    assert.equal(isTestFilePath("test_router.py"), true);
    assert.equal(isTestFilePath("e2e/login.ts"), true);
    assert.equal(isTestFilePath("apps/web/e2e/checkout.ts"), true);
    assert.equal(isTestFilePath("integration/db.py"), true);
    assert.equal(isTestFilePath("tests/integration/api.go"), true);
    assert.equal(isTestFilePath("src/cache-test.ts"), true);
    assert.equal(isTestFilePath("src/cache-spec.js"), true);
    assert.equal(isTestFilePath("src/main/java/RunnerTest.java"), true);
    assert.equal(isTestFilePath("src/CacheTests.cs"), true);
    assert.equal(isTestFilePath("src/RouterSpec.scala"), true);
    assert.equal(isTestFilePath("src/RouterSpecs.kt"), true);
    assert.equal(isTestFilePath("src/Auth2Test.java"), true);
    assert.equal(isTestFilePath("src/cache.ts"), false);
    assert.equal(isTestFilePath("src/latest.ts"), false);
    assert.equal(isTestFilePath("src/contest.ts"), false);
    assert.equal(isTestFilePath("src/attest.ts"), false);
    assert.equal(isTestFilePath("src/contest_helper.ts"), false);
    assert.equal(isTestFilePath("src/test_utils/helper.ts"), false);
  });

  it("derives fresh -> drifted (witness intact) -> stale/hidden (witness < 50% or ENOENT)", () => {
    const dir = mkdtempSync(join(tmpdir(), "rocky-m1a-"));
    try {
      const file = join(dir, "cache.ts");
      writeFileSync(file, "const MARKER = '.spindle/over-limit-reminder';\nconst limit = 2 * cacheMaxEntries;\n", "utf8");
      const anchor = computeFileAnchor(dir, "cache.ts")!;
      const hash = explainContentHash("const MARKER = '.spindle/over-limit-reminder';");
      const rec = makeRec({
        cwd: dir,
        files: ["cache.ts"],
        anchors: [anchor],
        citations: [{
          path: "cache.ts",
          lineStart: 1,
          lineEnd: 2,
          snippetHash: hash,
          witnessTokens: [".spindle/over-limit-reminder", "cacheMaxEntries"],
        }],
      });

      const cache1 = new Map<string, CachedFileRead>();
      const sFresh = evaluateRationaleStanding(rec, new Map(), dir, cache1);
      assert.equal(sFresh.status, "fresh");
      assert.equal(sFresh.hidden, false);
      assert.equal(sFresh.tier, "candidate");

      // Unrelated edit: digest changes, witnesses 2/2 still intact -> drifted (visible)
      writeFileSync(file, "// comment\nconst MARKER = '.spindle/over-limit-reminder';\nconst limit = 2 * cacheMaxEntries;\n", "utf8");
      const sDrifted = evaluateRationaleStanding(rec, new Map(), dir, new Map());
      assert.equal(sDrifted.status, "drifted");
      assert.equal(sDrifted.hidden, false);
      assert.equal(sDrifted.witnessMatched, 2);

      // Rewrite removing both witnesses -> stale (hidden)
      writeFileSync(file, "export const completelyDifferent = 42;\n", "utf8");
      const sStale = evaluateRationaleStanding(rec, new Map(), dir, new Map());
      assert.equal(sStale.status, "stale");
      assert.equal(sStale.hidden, true);
      assert.equal(sStale.witnessMatched, 0);

      // Deleted file -> stale (hidden)
      unlinkSync(file);
      const sMissing = evaluateRationaleStanding(rec, new Map(), dir, new Map());
      assert.equal(sMissing.status, "stale");
      assert.equal(sMissing.hidden, true);
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  });

  it("forces anchorCorrupt records to stale/hidden and elevates test-anchored proposals", () => {
    const dir = mkdtempSync(join(tmpdir(), "rocky-m1a-tier-"));
    try {
      writeFileSync(join(dir, "cache.test.ts"), "expect(marker).toBe('.spindle/over-limit-reminder');\n", "utf8");
      const corrupt = evaluateRationaleStanding(makeRec({ cwd: dir, anchorCorrupt: true }), new Map(), dir, new Map());
      assert.equal(corrupt.status, "stale");
      assert.equal(corrupt.hidden, true);

      const testRec = makeRec({
        cwd: dir,
        files: ["cache.test.ts"],
        citations: [{
          path: "cache.test.ts",
          snippetHash: "0".repeat(32),
          witnessTokens: [".spindle/over-limit-reminder"],
        }],
      });
      const standing = evaluateRationaleStanding(testRec, new Map(), dir, new Map());
      assert.equal(standing.tier, "test-anchored");
      assert.equal(standing.hidden, false);
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  });

  it("an intact test citation never masks a dead production citation (stale, not test-anchored)", () => {
    const dir = mkdtempSync(join(tmpdir(), "rocky-m1a-multi-"));
    try {
      // The test citation is fully intact (4/4), so the aggregate stays at exactly 50% (4/8).
      writeFileSync(
        join(dir, "cache.test.ts"),
        "expect(marker).toBe('.spindle/over-limit-reminder');\nexpect(cacheMaxEntries).toBe(8);\nexpect(evictOldest).toBeDefined();\nexpect(overLimit).toBe(true);\n",
        "utf8",
      );
      writeFileSync(join(dir, "cache.ts"), "export const completelyDifferent = 42;\n", "utf8");
      const rec = makeRec({
        cwd: dir,
        files: ["cache.test.ts", "cache.ts"],
        citations: [
          { path: "cache.test.ts", snippetHash: "0".repeat(32), witnessTokens: [".spindle/over-limit-reminder", "cacheMaxEntries", "evictOldest", "overLimit"] },
          { path: "cache.ts", snippetHash: "0".repeat(32), witnessTokens: ["cacheMaxEntries", "evictOldest", "reminderPath", "overLimit"] },
        ],
      });
      const standing = evaluateRationaleStanding(rec, new Map(), dir, new Map());
      assert.equal(standing.witnessMatched, 4);
      assert.equal(standing.witnessTotal, 8);
      assert.equal(standing.status, "stale");
      assert.equal(standing.hidden, true);
      assert.notEqual(standing.tier, "test-anchored");
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  });

  it("a citation with no witness tokens and a non-matching snippet hash is stale/hidden", () => {
    const dir = mkdtempSync(join(tmpdir(), "rocky-m1a-nowit-"));
    try {
      writeFileSync(join(dir, "cache.ts"), "const MARKER = '.spindle/over-limit-reminder';\n", "utf8");
      const rec = makeRec({
        cwd: dir,
        files: ["cache.ts"],
        citations: [{ path: "cache.ts", lineStart: 1, lineEnd: 1, snippetHash: "0".repeat(32), witnessTokens: [] }],
      });
      const standing = evaluateRationaleStanding(rec, new Map(), dir, new Map());
      assert.equal(standing.status, "stale");
      assert.equal(standing.hidden, true);
      assert.equal(standing.witnessTotal, 0);

      // Same citation with its real snippet hash still stands on the snippet alone.
      const matching = makeRec({
        cwd: dir,
        files: ["cache.ts"],
        citations: [{
          path: "cache.ts",
          lineStart: 1,
          lineEnd: 1,
          snippetHash: explainContentHash("const MARKER = '.spindle/over-limit-reminder';"),
          witnessTokens: [],
        }],
      });
      const fresh = evaluateRationaleStanding(matching, new Map(), dir, new Map());
      assert.equal(fresh.status, "fresh");
      assert.equal(fresh.hidden, false);
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  });

  it("folds human lifecycle events (retire, accept, supersede, promote) and ignores agent retire", () => {
    const records: RationaleRecord[] = [
      makeRec({ id: "cand-1", source: "propose" }),
      makeRec({ id: "ev-agent", source: "retire", agent: "claude-code", target: "cand-1" }),
      makeRec({ id: "ev-human", source: "accept", agent: "human", target: "cand-1" }),
    ];
    const map = foldRationaleLifecycle(records);
    assert.equal(map.get("cand-1")?.retired, false);
    assert.equal(map.get("cand-1")?.accepted, true);
  });

  it("evaluates 500 anchored rationales in <= 20ms using per-query file cache", () => {
    const dir = mkdtempSync(join(tmpdir(), "rocky-m1a-perf-"));
    try {
      for (let i = 0; i < 10; i += 1) {
        writeFileSync(join(dir, `f${i}.ts`), `export const token_${i} = ${i};\n`.repeat(40), "utf8");
      }
      const recs: RationaleRecord[] = Array.from({ length: 500 }, (_, i) => {
        const name = `f${i % 10}.ts`;
        return makeRec({
          id: `r-${i}`,
          cwd: dir,
          files: [name],
          anchors: [computeFileAnchor(dir, name)!],
          citations: [{ path: name, snippetHash: "0".repeat(32), witnessTokens: [`token_${i % 10}`] }],
        });
      });
      const runOnce = (cache: Map<string, CachedFileRead>): number => {
        const t0 = performance.now();
        for (const r of recs) evaluateRationaleStanding(r, new Map(), dir, cache);
        return performance.now() - t0;
      };
      // Warmup outside the measurement: JIT and the first cold open of freshly written files.
      runOnce(new Map());
      const caches = [new Map<string, CachedFileRead>(), new Map<string, CachedFileRead>(), new Map<string, CachedFileRead>()];
      const timings = caches.map(runOnce).sort((a, b) => a - b);
      for (const cache of caches) assert.equal(cache.size, 10, "one bounded read per distinct file per query");
      const medianMs = timings[1]!;
      assert.ok(medianMs <= 20, `expected median <= 20ms, got ${medianMs.toFixed(2)}ms (runs: ${timings.map((t) => t.toFixed(2)).join(", ")})`);
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  });
});

describe("anchor-status engine coverage (M1-A fix round)", () => {
  function withDir(prefix: string, body: (dir: string) => void): void {
    const dir = mkdtempSync(join(tmpdir(), prefix));
    try {
      body(dir);
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  }

  it("aligned read cap: an untouched 200 KiB file in (128 KiB, 1 MiB] caches digest and stays fresh/visible for early and late witnesses", () => {
    assert.equal(MAX_READ_ANCHOR_BYTES, MAX_ANCHOR_HASH_BYTES);
    withDir("rocky-m1a-200k-", (dir) => {
      const filler = "// filler line for the 200 KiB aligned read-time cap case\n".repeat(Math.ceil((200 * 1024) / 58));
      const content = `const early_witness = 1;\n${filler}const late_witness = 2;\n`;
      const sizeBytes = Buffer.byteLength(content, "utf8");
      assert.ok(sizeBytes > 128 * 1024 && sizeBytes <= MAX_ANCHOR_HASH_BYTES, `expected 128 KiB < size <= 1 MiB, got ${sizeBytes}`);
      writeFileSync(join(dir, "medium.ts"), content, "utf8");
      const anchor = computeFileAnchor(dir, "medium.ts");
      assert.ok(anchor !== undefined, "under the 1 MiB write cap, so an anchor exists");

      const cache = new Map<string, CachedFileRead>();
      const earlyRec = makeRec({
        cwd: dir,
        anchors: [anchor],
        citations: [{ path: "medium.ts", snippetHash: "0".repeat(32), witnessTokens: ["early_witness"] }],
      });
      const earlyStanding = evaluateRationaleStanding(earlyRec, new Map(), dir, cache);
      assert.equal(earlyStanding.status, "fresh");
      assert.equal(earlyStanding.hidden, false);
      assert.equal(earlyStanding.witnessMatched, 1);

      const entry = [...cache.values()][0]!;
      assert.equal(entry.exists, true);
      assert.equal(entry.digest, anchor.digest);

      const lateRec = makeRec({
        cwd: dir,
        anchors: [anchor],
        citations: [{ path: "medium.ts", snippetHash: "0".repeat(32), witnessTokens: ["late_witness"] }],
      });
      const lateStanding = evaluateRationaleStanding(lateRec, new Map(), dir, cache);
      assert.equal(lateStanding.status, "fresh");
      assert.equal(lateStanding.hidden, false);
      assert.equal(lateStanding.witnessMatched, 1);

      const anchorOnly = evaluateRationaleStanding(makeRec({ cwd: dir, anchors: [anchor] }), new Map(), dir, cache);
      assert.equal(anchorOnly.status, "fresh");
      assert.equal(anchorOnly.hidden, false);
    });
  });

  it("preflight ruling: a file that grows past MAX_READ_ANCHOR_BYTES (1 MiB) caps content, leaves digest undefined, drifts prefix witnesses, and hides witnesses past 1 MiB", () => {
    withDir("rocky-m1a-big-", (dir) => {
      // Anchor the file while it is under the 1 MiB write cap.
      writeFileSync(join(dir, "big.ts"), "const early_witness = 1;\n", "utf8");
      const anchor = computeFileAnchor(dir, "big.ts");
      assert.ok(anchor !== undefined, "under the 1 MiB write cap, so an anchor exists");

      // Grow the file past MAX_READ_ANCHOR_BYTES (1 MiB) with early_witness in the prefix and late_witness past 1 MiB.
      const filler = "// filler line for the oversized read-time cap case\n".repeat(Math.ceil((MAX_READ_ANCHOR_BYTES + 64 * 1024) / 52));
      const grown = `const early_witness = 1;\n${filler}const late_witness = 2;\n`;
      assert.ok(Buffer.byteLength(grown, "utf8") > MAX_READ_ANCHOR_BYTES);
      writeFileSync(join(dir, "big.ts"), grown, "utf8");

      const cache = new Map<string, CachedFileRead>();
      const prefixRec = makeRec({
        cwd: dir,
        anchors: [anchor],
        citations: [{ path: "big.ts", snippetHash: "0".repeat(32), witnessTokens: ["early_witness"] }],
      });
      const drifted = evaluateRationaleStanding(prefixRec, new Map(), dir, cache);
      assert.equal(drifted.status, "drifted");
      assert.equal(drifted.hidden, false);
      assert.equal(drifted.witnessMatched, 1);
      const entry = [...cache.values()][0]!;
      assert.equal(entry.exists, true);
      assert.equal(entry.digest, undefined);
      assert.ok(Buffer.byteLength(entry.content, "utf8") <= MAX_READ_ANCHOR_BYTES);

      const anchorOnly = evaluateRationaleStanding(makeRec({ cwd: dir, anchors: [anchor] }), new Map(), dir, new Map());
      assert.equal(anchorOnly.status, "drifted");

      const lateRec = makeRec({
        cwd: dir,
        anchors: [anchor],
        citations: [{ path: "big.ts", snippetHash: "0".repeat(32), witnessTokens: ["late_witness"] }],
      });
      const stale = evaluateRationaleStanding(lateRec, new Map(), dir, new Map());
      assert.equal(stale.status, "stale");
      assert.equal(stale.hidden, true);
      assert.equal(stale.witnessMatched, 0);
    });
  });

  it("matches the cited span hash within +/-25 lines and lets it outvote lost witnesses", () => {
    withDir("rocky-m1a-snip-", (dir) => {
      const span = ["export function guard(x: number) {", "  return x > 0;"];
      const hash = explainContentHash(span.join("\n"));
      const citation = { path: "g.ts", lineStart: 1, lineEnd: 2, snippetHash: hash, witnessTokens: ["gone_a", "gone_b"] };
      const rec = makeRec({ cwd: dir, citations: [citation] });

      writeFileSync(join(dir, "g.ts"), `${span.join("\n")}\n}\n`, "utf8");
      const atLine = evaluateRationaleStanding(rec, new Map(), dir, new Map());
      assert.equal(atLine.status, "fresh", "citation-only record with a matched span is fresh");
      assert.equal(atLine.witnessMatched, 0);
      assert.equal(atLine.hidden, false);

      writeFileSync(join(dir, "g.ts"), `${"// pad\n".repeat(20)}${span.join("\n")}\n}\n`, "utf8");
      assert.equal(evaluateRationaleStanding(rec, new Map(), dir, new Map()).status, "fresh");

      writeFileSync(join(dir, "g.ts"), `${"// pad\n".repeat(30)}${span.join("\n")}\n}\n`, "utf8");
      const outside = evaluateRationaleStanding(rec, new Map(), dir, new Map());
      assert.equal(outside.status, "stale", "span moved past the window and witnesses are gone");

      const witnessed = makeRec({ cwd: dir, citations: [{ ...citation, witnessTokens: ["guard"] }] });
      assert.equal(evaluateRationaleStanding(witnessed, new Map(), dir, new Map()).status, "drifted");
    });
  });

  it("folds human retire, supersede, and promote into hidden standings and ignores other kinds", () => {
    const alias: MemoryRecord = { kind: "alias", id: "a1", ts: 1, v: 1, alias: "x", concept: "y", action: "add" };
    const records: MemoryRecord[] = [
      alias,
      makeRec({ id: "ev-r", source: "retire", agent: "human", target: "c-retired" }),
      makeRec({ id: "ev-s", source: "supersede", agent: "human", target: "c-old", supersededBy: "c-new" }),
      makeRec({ id: "ev-p", source: "promote", agent: "human", target: "c-promoted" }),
      makeRec({ id: "ev-x", source: "retire", agent: "human" }),
      makeRec({ id: "plain", source: "propose", agent: "human", target: "c-ignored" }),
    ];
    const map = foldRationaleLifecycle(records);
    assert.deepEqual(map.get("c-retired"), { retired: true, accepted: false, promoted: false });
    assert.deepEqual(map.get("c-old"), { retired: true, accepted: false, promoted: false, supersededBy: "c-new" });
    assert.deepEqual(map.get("c-promoted"), { retired: false, accepted: false, promoted: true });
    assert.equal(map.has("c-ignored"), false);
    assert.equal(map.size, 3);

    for (const id of ["c-retired", "c-old", "c-promoted"]) {
      const standing = evaluateRationaleStanding(makeRec({ id, files: [] }), map, "/nonexistent", new Map());
      assert.equal(standing.status, "unanchored");
      assert.equal(standing.hidden, true, `${id} is hidden by lifecycle`);
    }
  });

  it("derives human tier, unanchored status, and exclusive warnings", () => {
    const none = new Map<string, LifecycleState>();
    const plain = evaluateRationaleStanding(makeRec({ excerpt: "Hashes only main." }), none, "/nonexistent", new Map());
    assert.equal(plain.status, "unanchored");
    assert.equal(plain.tier, "candidate");
    assert.equal(plain.hidden, false);
    assert.equal(plain.exclusiveWarning, true);

    assert.equal(evaluateRationaleStanding(makeRec({ source: "human" }), none, "/nonexistent", new Map()).tier, "human");
    const accepted = new Map<string, LifecycleState>([["r1", { retired: false, accepted: true, promoted: false }]]);
    const acc = evaluateRationaleStanding(makeRec(), accepted, "/nonexistent", new Map());
    assert.equal(acc.tier, "human");
    assert.equal(acc.exclusiveWarning, false);
  });

  it("ranks tiers and drift and orders standings by tier then drift", () => {
    assert.deepEqual([tierRank("human"), tierRank("test-anchored"), tierRank("candidate")], [1, 2, 3]);
    assert.deepEqual([driftRank("fresh"), driftRank("unanchored"), driftRank("drifted"), driftRank("stale")], [0, 1, 2, 3]);
    const base: Omit<RationaleStanding, "tier" | "status"> = {
      hidden: false,
      lifecycle: { retired: false, accepted: false, promoted: false },
      witnessMatched: 0,
      witnessTotal: 0,
      exclusiveWarning: false,
    };
    const standings: RationaleStanding[] = [
      { ...base, tier: "candidate", status: "fresh" },
      { ...base, tier: "human", status: "drifted" },
      { ...base, tier: "test-anchored", status: "stale" },
      { ...base, tier: "human", status: "fresh" },
      { ...base, tier: "candidate", status: "unanchored" },
    ];
    const order = [...standings].sort(compareRationaleStandings).map((s) => `${s.tier}/${s.status}`);
    assert.deepEqual(order, ["human/fresh", "human/drifted", "test-anchored/stale", "candidate/fresh", "candidate/unanchored"]);
  });

  it("marks a rationale stale and hidden when a bound claimSymbol vanishes even if citation witnesses survive", () => {
    withDir("rocky-m1a-claim-syms-", (dir) => {
      const v1 = [
        "export function formatDate(year: number) {",
        "  return formatNumeric(year, 4);",
        "}",
        "function formatNumeric(n: number, w: number) { return String(n).padStart(w, '0'); }",
        "// published output stays canonical",
        "function publish() { return true; }",
      ].join("\n");
      writeFileSync(join(dir, "date.ts"), v1, "utf8");
      const anchor = computeFileAnchor(dir, "date.ts")!;
      const citation = {
        path: "date.ts",
        lineStart: 1,
        lineEnd: 3,
        snippetHash: explainContentHash(v1.split("\n").slice(0, 3).join("\n")),
        witnessTokens: ["formatDate", "year", "formatNumeric"],
      };
      const rec = makeRec({
        cwd: dir,
        files: ["date.ts"],
        anchors: [anchor],
        citations: [citation],
        claimSymbols: ["formatDate", "formatNumeric", "publish"],
      });

      // Exact match at write time -> fresh and visible
      const fresh = evaluateRationaleStanding(rec, new Map(), dir, new Map());
      assert.equal(fresh.status, "fresh");
      assert.equal(fresh.hidden, false);

      // Refactor: formatNumeric -> formatSigned and remove publish() while keeping "published" in comment;
      // 2/3 citation witnesses ("formatDate", "year") still exist, yet claimSymbols catches the vanished helpers.
      const v2 = [
        "export function formatDate(year: number) {",
        "  return formatSigned(year, 4);",
        "}",
        "function formatSigned(n: number, w: number) { return String(n).padStart(w, '0'); }",
        "// published output stays canonical",
      ].join("\n");
      writeFileSync(join(dir, "date.ts"), v2, "utf8");

      const stale = evaluateRationaleStanding(rec, new Map(), dir, new Map());
      assert.equal(stale.status, "stale");
      assert.equal(stale.hidden, true);

      // Whole-word guard: "published" alone must NOT satisfy claimSymbol "publish".
      const publishOnly = makeRec({
        cwd: dir,
        files: ["date.ts"],
        anchors: [anchor],
        citations: [{ path: "date.ts", snippetHash: "0".repeat(32), witnessTokens: ["formatDate"] }],
        claimSymbols: ["publish"],
      });
      assert.equal(evaluateRationaleStanding(publishOnly, new Map(), dir, new Map()).status, "stale");

      // When every claimSymbol still exists (only formatting/comments changed), standing stays drifted/visible.
      const intact = makeRec({
        cwd: dir,
        files: ["date.ts"],
        anchors: [anchor],
        citations: [{ path: "date.ts", snippetHash: "0".repeat(32), witnessTokens: ["formatDate"] }],
        claimSymbols: ["formatDate", "formatSigned"],
      });
      const drifted = evaluateRationaleStanding(intact, new Map(), dir, new Map());
      assert.equal(drifted.status, "drifted");
      assert.equal(drifted.hidden, false);
    });
  });

  it("matches shifted citation lines both up and down with center-outward search", () => {
    withDir("rocky-m1a-center-", (dir) => {
      const span = ["export function pivot(v: number) {", "  return v + 1;"];
      const hash = explainContentHash(span.join("\n"));
      const rec = makeRec({
        cwd: dir,
        citations: [{ path: "p.ts", lineStart: 15, lineEnd: 16, snippetHash: hash, witnessTokens: ["gone_tok"] }],
      });
      // Shifted up by 10 lines (starts at line 5)
      writeFileSync(join(dir, "p.ts"), `${"// pad\n".repeat(4)}${span.join("\n")}\n}\n`, "utf8");
      assert.equal(evaluateRationaleStanding(rec, new Map(), dir, new Map()).status, "fresh");
      // Shifted down by 10 lines (starts at line 25)
      writeFileSync(join(dir, "p.ts"), `${"// pad\n".repeat(24)}${span.join("\n")}\n}\n`, "utf8");
      assert.equal(evaluateRationaleStanding(rec, new Map(), dir, new Map()).status, "fresh");
    });
  });

  it("degrades to drifted/candidate (not stale/hidden) when source contract is intact and only a secondary test file vanishes", () => {
    withDir("rocky-m1a-test-missing-", (dir) => {
      writeFileSync(join(dir, "output-paths.ts"), "export function isOutputPath(p: string) { return !p.includes('..'); }\n", "utf8");
      writeFileSync(join(dir, "output-paths.test.ts"), "assert.equal(isOutputPath('dist/a.js'), true);\n", "utf8");
      const srcAnchor = computeFileAnchor(dir, "output-paths.ts")!;
      const testAnchor = computeFileAnchor(dir, "output-paths.test.ts")!;
      const rec = makeRec({
        cwd: dir,
        files: ["output-paths.ts", "output-paths.test.ts"],
        anchors: [srcAnchor, testAnchor],
        citations: [
          { path: "output-paths.ts", lineStart: 1, lineEnd: 1, snippetHash: explainContentHash("export function isOutputPath(p: string) { return !p.includes('..'); }"), witnessTokens: ["isOutputPath"] },
          { path: "output-paths.test.ts", lineStart: 1, lineEnd: 1, snippetHash: explainContentHash("assert.equal(isOutputPath('dist/a.js'), true);"), witnessTokens: ["isOutputPath"] },
        ],
        claimSymbols: ["isOutputPath"],
      });

      const before = evaluateRationaleStanding(rec, new Map(), dir, new Map());
      assert.equal(before.status, "fresh");
      assert.equal(before.tier, "test-anchored");
      assert.equal(before.hidden, false);

      // Remove only the secondary test file: source contract stays intact -> drifted + candidate, still visible.
      unlinkSync(join(dir, "output-paths.test.ts"));
      const afterTestGone = evaluateRationaleStanding(rec, new Map(), dir, new Map());
      assert.equal(afterTestGone.status, "drifted");
      assert.equal(afterTestGone.tier, "candidate");
      assert.equal(afterTestGone.hidden, false);

      // Removing the source file too -> stale and hidden.
      unlinkSync(join(dir, "output-paths.ts"));
      const afterSrcGone = evaluateRationaleStanding(rec, new Map(), dir, new Map());
      assert.equal(afterSrcGone.status, "stale");
      assert.equal(afterSrcGone.hidden, true);
    });
  });
});
