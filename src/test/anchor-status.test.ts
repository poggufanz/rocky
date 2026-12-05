import assert from "node:assert/strict";
import { mkdtempSync, rmSync, writeFileSync, unlinkSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { describe, it } from "node:test";
import {
  computeFileAnchor,
  evaluateRationaleStanding,
  foldRationaleLifecycle,
  hasExclusiveQuantifier,
  isTestFilePath,
  type CachedFileRead,
} from "../core/anchor-status.js";
import type { RationaleRecord } from "../core/memory-read.js";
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

describe("anchor-status engine (M1-A)", () => {
  it("detects exclusive quantifiers and test file paths deterministically", () => {
    assert.equal(hasExclusiveQuantifier("Hashes only main and exports."), true);
    assert.equal(hasExclusiveQuantifier("Must not include types field."), true);
    assert.equal(hasExclusiveQuantifier("Stores reminder at .spindle/over-limit-reminder."), false);
    assert.equal(isTestFilePath("src/test/cache.test.ts"), true);
    assert.equal(isTestFilePath("src/cache.spec.js"), true);
    assert.equal(isTestFilePath("src/cache.ts"), false);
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
      const t0 = performance.now();
      const cache = new Map<string, CachedFileRead>();
      for (const r of recs) evaluateRationaleStanding(r, new Map(), dir, cache);
      const elapsedMs = performance.now() - t0;
      assert.ok(elapsedMs <= 20, `expected <= 20ms, got ${elapsedMs.toFixed(2)}ms`);
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  });
});
