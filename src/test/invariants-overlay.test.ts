import assert from "node:assert/strict";
import { mkdirSync, mkdtempSync, realpathSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { describe, it } from "node:test";
import {
  findGitRootInProcess,
  invariantRationale,
  loadRepoInvariants,
  MAX_INVARIANTS_BYTES,
  parseInvariants,
} from "../core/invariants.js";
import { evaluateInvariantWitnessDrift, tierRank, type CachedFileRead } from "../core/anchor-status.js";
import { rationalesForFileWithStanding } from "../core/dictionary.js";
import { createMemoryQueries, searchKnowledgeWithStanding } from "../core/memory-query.js";
import type { RationaleRecord } from "../core/memory-read.js";
import { resolveRockyPaths } from "../core/state-paths.js";
import { rationaleTierLabel, why } from "../commands/dictionary.js";
import { search } from "../commands/search.js";
import { createToolRegistry } from "../mcp/tools.js";
import { disabledRecallWithAi } from "../ai/port.js";
import { validateOutputLine } from "../ui/phrases.js";
import { MAX_FIELD_BYTES, projectKnowledgeHits } from "../mcp/privacy.js";

const INVARIANTS = [
  "# Repo invariants",
  "",
  "Id: inv-pay-1",
  "Invariant: payment settlement commits at most once",
  "Guarded by: src/pay/**",
  "Why: duplicate settlement incident",
  "Witness: commitOnce, settleLock, , ",
  "Promoted-from: r-promoted",
  "Since: 2026-11-30",
  "",
  "Invariant: memory file is append-only",
  "Guarded by: src/core/memory.ts",
  "",
].join("\n");

function makeRepo(prefix: string, invariants: string | null = INVARIANTS): string {
  const repo = realpathSync.native(mkdtempSync(join(tmpdir(), prefix)));
  mkdirSync(join(repo, ".git"));
  mkdirSync(join(repo, "src", "pay"), { recursive: true });
  if (invariants !== null) {
    mkdirSync(join(repo, ".rocky"));
    writeFileSync(join(repo, ".rocky", "invariants.md"), invariants, "utf8");
  }
  return repo;
}

function humanRecord(repo: string, id: string, excerpt: string, ts = Date.now() - 1_000): RationaleRecord {
  return {
    kind: "rationale", id, ts, v: 1, cwd: repo,
    agent: "human", rationale_fidelity: "raw", source: "human",
    excerpt, files: ["src/pay/a.ts"],
  };
}

describe("invariants schema (M5-A)", () => {
  it("parses Id, Witness, Promoted-from, Since in any order inside a block", () => {
    const { notes, errors } = parseInvariants(INVARIANTS);
    assert.deepEqual(errors, []);
    assert.deepEqual(notes[0], {
      id: "inv-pay-1",
      invariant: "payment settlement commits at most once",
      guardedBy: ["src/pay/**"],
      why: "duplicate settlement incident",
      witness: ["commitOnce", "settleLock"],
      promotedFrom: "r-promoted",
      since: "2026-11-30",
    });
    // Legacy block: exactly the old shape, no new keys.
    assert.deepEqual(notes[1], { invariant: "memory file is append-only", guardedBy: ["src/core/memory.ts"] });
  });

  it("keeps metadata after Invariant on the same block", () => {
    const { notes } = parseInvariants([
      "Invariant: a",
      "Witness: tokenA",
      "Guarded by: a.ts",
      "Id: inv-a",
    ].join("\n"));
    assert.deepEqual(notes, [{ id: "inv-a", invariant: "a", guardedBy: ["a.ts"], witness: ["tokenA"] }]);
  });

  it("ranks repo-invariant at slot 0, above human", () => {
    assert.equal(tierRank("repo-invariant"), 0);
    assert.ok(tierRank("repo-invariant") < tierRank("human"));
  });
});

describe("loadRepoInvariants (M5-A)", () => {
  it("walks up in-process to the .git root and loads .rocky/invariants.md", () => {
    const repo = makeRepo("rocky-m5a-load-");
    try {
      assert.equal(findGitRootInProcess(join(repo, "src", "pay")), resolve(repo));
      const loaded = loadRepoInvariants(join(repo, "src"));
      assert.ok(loaded);
      assert.equal(loaded.root, resolve(repo));
      assert.equal(loaded.path, join(resolve(repo), ".rocky", "invariants.md"));
      assert.equal(loaded.notes.length, 2);
    } finally {
      rmSync(repo, { recursive: true, force: true });
    }
  });

  it("accepts a .git file (worktree) as the root marker", () => {
    const repo = mkdtempSync(join(tmpdir(), "rocky-m5a-wt-"));
    try {
      writeFileSync(join(repo, ".git"), "gitdir: elsewhere\n", "utf8");
      assert.equal(findGitRootInProcess(repo), resolve(repo));
    } finally {
      rmSync(repo, { recursive: true, force: true });
    }
  });

  it("returns undefined when the file is missing, oversized, or there is no repo", () => {
    const missing = makeRepo("rocky-m5a-missing-", null);
    const big = makeRepo("rocky-m5a-big-", `Invariant: x\nGuarded by: a.ts\n${"#".repeat(MAX_INVARIANTS_BYTES)}\n`);
    try {
      assert.equal(loadRepoInvariants(missing), undefined);
      assert.equal(loadRepoInvariants(big), undefined);
      assert.equal(MAX_INVARIANTS_BYTES, 128 * 1024);
    } finally {
      rmSync(missing, { recursive: true, force: true });
      rmSync(big, { recursive: true, force: true });
    }
  });
});

describe("evaluateInvariantWitnessDrift (M5-A)", () => {
  it("is fresh at >= 50% witness tokens, drifted below, unanchored without witnesses", () => {
    const repo = makeRepo("rocky-m5a-drift-");
    try {
      writeFileSync(join(repo, "src", "pay", "a.ts"), "alpha beta\n", "utf8");
      const base = { invariant: "x", guardedBy: ["src/pay/**"] };
      const run = (witness?: string[], file = "src/pay/a.ts") =>
        evaluateInvariantWitnessDrift({ ...base, ...(witness ? { witness } : {}) }, file, repo, new Map<string, CachedFileRead>());
      assert.deepEqual(run(["alpha", "beta", "gamma", "delta"]), { status: "fresh", witnessMatched: 2, witnessTotal: 4 });
      assert.deepEqual(run(["alpha", "gamma", "delta"]), { status: "drifted", witnessMatched: 1, witnessTotal: 3 });
      assert.deepEqual(run(["alpha"], "src/pay/missing.ts"), { status: "drifted", witnessMatched: 0, witnessTotal: 1 });
      assert.deepEqual(run(undefined), { status: "unanchored", witnessMatched: 0, witnessTotal: 0 });
      assert.deepEqual(run([]), { status: "unanchored", witnessMatched: 0, witnessTotal: 0 });
    } finally {
      rmSync(repo, { recursive: true, force: true });
    }
  });
});

describe("T0 overlay in why and search (M5-A)", () => {
  it("ranks the repo invariant above a human reason and drops the promoted local copy", () => {
    const repo = makeRepo("rocky-m5a-why-");
    try {
      writeFileSync(join(repo, "src", "pay", "a.ts"), "commitOnce(); settleLock();\n", "utf8");
      const records = [
        humanRecord(repo, "r-human", "retry worker must check the settlement ledger"),
        humanRecord(repo, "r-promoted", "payment settlement commits at most once"),
      ];
      const target = join(repo, "src", "pay", "a.ts");
      const shown = rationalesForFileWithStanding(records, target, repo, Date.now(), 5);
      assert.deepEqual(shown.entries.map((e) => [e.standing.tier, e.record.id, e.standing.status, e.standing.hidden]), [
        ["repo-invariant", "inv-pay-1", "fresh", false],
        ["human", "r-human", "unanchored", false],
      ]);
      assert.equal(shown.entries[0].standing.invariantId, "inv-pay-1");
      assert.equal(shown.hiddenStale, 0);

      const all = rationalesForFileWithStanding(records, target, repo, Date.now(), 5, { includeAll: true });
      const promoted = all.entries.find((e) => e.record.id === "r-promoted");
      assert.equal(promoted?.standing.hidden, true);

      // A path no guard covers gets no overlay.
      const other = rationalesForFileWithStanding(records, join(repo, "README.md"), repo, Date.now(), 5);
      assert.equal(other.entries.some((e) => e.standing.tier === "repo-invariant"), false);
    } finally {
      rmSync(repo, { recursive: true, force: true });
    }
  });

  it("never hides a drifted repo invariant", () => {
    const repo = makeRepo("rocky-m5a-drifted-");
    try {
      writeFileSync(join(repo, "src", "pay", "a.ts"), "rewritten();\n", "utf8");
      const { entries } = rationalesForFileWithStanding([], join(repo, "src", "pay", "a.ts"), repo, Date.now(), 5);
      assert.equal(entries.length, 1);
      assert.equal(entries[0].standing.tier, "repo-invariant");
      assert.equal(entries[0].standing.status, "drifted");
      assert.equal(entries[0].standing.hidden, false);
      assert.equal(entries[0].standing.witnessTotal, 2);
      assert.equal(entries[0].standing.witnessMatched, 0);
    } finally {
      rmSync(repo, { recursive: true, force: true });
    }
  });

  it("searchKnowledgeWithStanding surfaces a matching repo invariant first", () => {
    const repo = makeRepo("rocky-m5a-search-");
    try {
      writeFileSync(join(repo, "src", "pay", "a.ts"), "commitOnce(); settleLock();\n", "utf8");
      const records = [
        humanRecord(repo, "r-human", "payment settlement retries are capped at three"),
        humanRecord(repo, "r-promoted", "payment settlement commits at most once"),
      ];
      const { hits } = searchKnowledgeWithStanding(records, { query: "payment settlement", cwd: repo });
      assert.equal(hits[0].tier, "repo-invariant");
      assert.equal(hits[0].id, "inv-pay-1");
      assert.equal(hits[0].invariantId, "inv-pay-1");
      assert.equal(hits.some((h) => h.id === "r-promoted"), false);
      assert.ok(hits.some((h) => h.id === "r-human"));

      const unrelated = searchKnowledgeWithStanding(records, { query: "zebra", cwd: repo });
      assert.equal(unrelated.hits.some((h) => h.tier === "repo-invariant"), false);
    } finally {
      rmSync(repo, { recursive: true, force: true });
    }
  });

  it("searchKnowledgeWithStanding matches invariants by guarded filename for literal and glob guards", () => {
    const guardedInvariants = [
      "# Repo invariants",
      "",
      "Id: inv-anchor-literal",
      "Invariant: standing evaluation stays read-only",
      "Guarded by: src/core/anchor-status.ts",
      "",
      "Id: inv-anchor-glob",
      "Invariant: witness checks stay deterministic",
      "Guarded by: **/anchor-status.ts",
      "",
    ].join("\n");
    const repo = makeRepo("rocky-m5a-guard-query-", guardedInvariants);
    try {
      const byName = searchKnowledgeWithStanding([], { query: "anchor-status", cwd: repo });
      const byNameIds = byName.hits.filter((h) => h.tier === "repo-invariant").map((h) => h.invariantId).sort();
      assert.deepEqual(byNameIds, ["inv-anchor-glob", "inv-anchor-literal"]);

      const byPath = searchKnowledgeWithStanding([], { query: "src/core/anchor-status.ts", cwd: repo });
      const byPathIds = byPath.hits.filter((h) => h.tier === "repo-invariant").map((h) => h.invariantId).sort();
      assert.deepEqual(byPathIds, ["inv-anchor-glob", "inv-anchor-literal"]);
    } finally {
      rmSync(repo, { recursive: true, force: true });
    }
  });

  it("renders the repo invariant label in why and search within output rules", () => {
    const repo = makeRepo("rocky-m5a-cli-");
    const previous = process.cwd();
    try {
      writeFileSync(join(repo, "src", "pay", "a.ts"), "rewritten();\n", "utf8");
      assert.equal(rationaleTierLabel("repo-invariant"), "Repo invariant (.rocky/invariants.md)");
      process.chdir(repo);
      const lines: string[] = [];
      const sink = { say: (l: string) => lines.push(l), out: (l: string) => lines.push(l) };
      why([join("src", "pay", "a.ts")], {
        ...sink, load: () => [], coverage: () => ({ complete: true, skipped: 0 } as never),
        cards: () => ({ cards: [], matched: new Map(), coverage: { complete: true, skipped: 0 } }) as never,
      });
      search(["payment", "settlement"], { ...sink, head: (l) => lines.push(l), load: () => ({ records: [] }) });
      const text = lines.join("\n");
      assert.match(text, /Repo invariant \(\.rocky\/invariants\.md\): payment settlement commits at most once/);
      assert.match(text, /changed since recorded; 0\/2 cited tokens present/);
      assert.doesNotMatch(text, /years ago/);
      for (const line of lines) assert.deepEqual(validateOutputLine(line), [], `violation on: ${line}`);
    } finally {
      process.chdir(previous);
      rmSync(repo, { recursive: true, force: true });
    }
  });
});

describe("T0 overlay over MCP (M5-A)", () => {
  it("why_file and search_knowledge project tier repo-invariant with neutral attribution", async () => {
    const repo = makeRepo("rocky-m5a-mcp-");
    const home = mkdtempSync(join(tmpdir(), "rocky-m5a-home-"));
    const previousHome = process.env.ROCKY_HOME;
    const previousCwd = process.cwd();
    process.env.ROCKY_HOME = home;
    try {
      writeFileSync(join(repo, "src", "pay", "a.ts"), "commitOnce(); settleLock();\n", "utf8");
      const records = [humanRecord(repo, "r-human", "payment settlement retries are capped at three")];
      writeFileSync(resolveRockyPaths({ ROCKY_HOME: home }).memory, records.map((r) => `${JSON.stringify(r)}\n`).join(""), "utf8");
      const registry = createToolRegistry({
        writeToolsEnabled: false, exposure: "sanitized", memory: createMemoryQueries(), recallWithAi: disabledRecallWithAi,
        cards: () => ({ cards: [], matched: new Map(), coverage: { complete: true, skipped: 0 } }),
      });
      const call = async (name: string, args: Record<string, unknown>) => {
        const result = await registry.call(name, args, new AbortController().signal);
        assert.equal(result.isError, undefined, JSON.stringify(result.structuredContent));
        return result.structuredContent as Record<string, unknown>;
      };
      process.chdir(repo);
      const shown = await call("why_file", { path: join(repo, "src", "pay", "a.ts") });
      const reasons = shown.rationales as Array<Record<string, unknown>>;
      assert.deepEqual(reasons.map((r) => [r.tier, r.anchorStatus, r.attribution]), [
        ["repo-invariant", "fresh", "Repo invariant (.rocky/invariants.md)"],
        ["human", "unanchored", "Recorded by a person"],
      ]);
      assert.equal(reasons[0].invariantId, "inv-pay-1", JSON.stringify(reasons[0]));
      assert.equal(JSON.stringify(shown).includes(repo), false, "sanitized why_file must not leak the repo root");

      const found = await call("search_knowledge", { query: "payment settlement", kind: "rationale" });
      const items = found.items as Array<Record<string, unknown>>;
      assert.equal(items[0].tier, "repo-invariant");
      assert.equal(items[0].attribution, "Repo invariant (.rocky/invariants.md)");
      assert.equal(items[0].invariantId, "inv-pay-1", JSON.stringify(items[0]));
      assert.equal(JSON.stringify(found).includes(repo), false, "sanitized search_knowledge must not leak the repo root");
    } finally {
      process.chdir(previousCwd);
      if (previousHome === undefined) delete process.env.ROCKY_HOME;
      else process.env.ROCKY_HOME = previousHome;
      rmSync(home, { recursive: true, force: true });
      rmSync(repo, { recursive: true, force: true });
    }
  });
});

describe("T0 overlay fix round 1 (M5-A)", () => {
  it("keeps the overlay when cwd and the queried path spell the repo through different aliases", () => {
    const repo = makeRepo("rocky-m5a-alias-");
    const aliasParent = realpathSync.native(mkdtempSync(join(tmpdir(), "rocky-m5a-alias-link-")));
    const alias = join(aliasParent, "repo");
    try {
      // A junction needs no privilege on Windows; elsewhere the type is ignored and a dir symlink is made.
      symlinkSync(repo, alias, "junction");
      writeFileSync(join(repo, "src", "pay", "a.ts"), "commitOnce(); settleLock();\n", "utf8");
      const viaAliasCwd = rationalesForFileWithStanding([], join(repo, "src", "pay", "a.ts"), alias, Date.now(), 5);
      assert.deepEqual(viaAliasCwd.entries.map((e) => [e.standing.tier, e.standing.status]), [["repo-invariant", "fresh"]]);
      const viaAliasPath = rationalesForFileWithStanding([], join(alias, "src", "pay", "a.ts"), repo, Date.now(), 5);
      assert.deepEqual(viaAliasPath.entries.map((e) => [e.standing.tier, e.standing.status]), [["repo-invariant", "fresh"]]);
      // A file that no longer exists still resolves through its nearest existing ancestor and reads as drifted.
      const gone = rationalesForFileWithStanding([], join(alias, "src", "pay", "gone.ts"), repo, Date.now(), 5);
      assert.deepEqual(gone.entries.map((e) => [e.standing.tier, e.standing.status, e.standing.hidden]), [["repo-invariant", "drifted", false]]);
      // Outside the repository stays outside, whatever the spelling.
      assert.equal(rationalesForFileWithStanding([], join(aliasParent, "x.ts"), alias, Date.now(), 5).entries.length, 0);
    } finally {
      rmSync(alias, { recursive: true, force: true });
      rmSync(aliasParent, { recursive: true, force: true });
      rmSync(repo, { recursive: true, force: true });
    }
  });

  it("clamps Since: to [0, now] so a future or pre-1970 date never drops the invariant", () => {
    const now = Date.parse("2026-12-05T00:00:00Z");
    const note = { invariant: "x", guardedBy: ["a.ts"] };
    const ts = (since: string) => invariantRationale({ ...note, since }, "/repo", undefined, new Map(), now).record.ts;
    assert.equal(ts("2099-01-01"), now);
    assert.equal(ts("1969-01-01"), 0);
    assert.equal(ts("not a date"), 0);
    assert.equal(ts("2026-11-30"), Date.parse("2026-11-30"));

    const repo = makeRepo("rocky-m5a-future-", INVARIANTS.replace("Since: 2026-11-30", "Since: 2099-01-01"));
    try {
      const { hits } = searchKnowledgeWithStanding([], { query: "payment settlement", cwd: repo });
      const projected = projectKnowledgeHits(hits, "sanitized");
      assert.equal(projected.items[0]?.tier, "repo-invariant", JSON.stringify(projected.items));
      assert.ok(projected.items[0].ts <= Date.now());
    } finally {
      rmSync(repo, { recursive: true, force: true });
    }
  });

  it("bounds a raw invariantId at the projection boundary and drops blank ones", () => {
    const base = { ts: 1, kind: "rationale" as const, snippet: "s", score: 1, tier: "repo-invariant" as const };
    const projected = projectKnowledgeHits([
      { ...base, id: "aaaa1111", invariantId: "x".repeat(MAX_FIELD_BYTES * 8) },
      { ...base, id: "bbbb2222", invariantId: "   " },
      { ...base, id: "cccc3333", invariantId: "" },
    ], "raw");
    assert.equal(projected.items.length, 3);
    const long = projected.items[0];
    assert.ok(long.invariantId !== undefined && Buffer.byteLength(long.invariantId, "utf8") <= MAX_FIELD_BYTES);
    assert.ok(long.truncatedFields.includes("invariantId"));
    assert.equal(projected.items[1].invariantId, undefined);
    assert.equal(projected.items[2].invariantId, undefined);
  });

  it("records the invariantId clip under sanitized exposure and drops a blank kept prefix", () => {
    const base = { ts: 1, kind: "rationale" as const, snippet: "s", score: 1, tier: "repo-invariant" as const };
    const projected = projectKnowledgeHits([
      // A long high-entropy-looking run that sanitizing may collapse: the clip must still be recorded.
      { ...base, id: "dddd4444", invariantId: "A1b2C3d4".repeat(MAX_FIELD_BYTES) },
      // Overflow hidden past a blank kept prefix: no empty id may be emitted.
      { ...base, id: "eeee5555", invariantId: `${" ".repeat(MAX_FIELD_BYTES * 2)}x` },
      { ...base, id: "ffff6666", invariantId: `${" ".repeat(MAX_FIELD_BYTES * 4)}x` },
    ], "sanitized");
    assert.equal(projected.items.length, 3);
    const long = projected.items[0];
    assert.ok(long.invariantId !== undefined && Buffer.byteLength(long.invariantId, "utf8") <= MAX_FIELD_BYTES);
    assert.ok(long.truncatedFields.includes("invariantId"), JSON.stringify(long.truncatedFields));
    assert.equal(projected.items[1].invariantId, undefined);
    assert.equal(projected.items[2].invariantId, undefined);
  });
});
