import assert from "node:assert/strict";
import { mkdirSync, mkdtempSync, realpathSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { describe, it } from "node:test";
import { disabledRecallWithAi } from "../ai/port.js";
import { computeFileAnchor, extractPredicateSignature } from "../core/anchor-status.js";
import { why } from "../commands/dictionary.js";
import { rationalesForFileWithStanding } from "../core/dictionary.js";
import type { RationaleRecord } from "../core/memory-read.js";
import { createMemoryQueries } from "../core/memory-query.js";
import { resolveRockyPaths } from "../core/state-paths.js";
import { createToolRegistry } from "../mcp/tools.js";

interface Entry {
  id?: string; text?: string; summary?: string; tier: string; attribution: string; files: string[];
  lifecycle?: { supersededBy?: string };
}
interface Body {
  repoIndex?: Entry[];
  rationales?: Entry[];
  relatedRationales?: Entry[];
  items?: Entry[];
  hiddenStale?: number;
  ownerRulesHidden?: string;
  truncated: boolean;
  counts?: { activeRules: number; evaluatedCandidates?: number; totalCandidates?: number };
}

interface Repo {
  dir: string;
  /** An agent note citing `REVIEWER_MODEL` in `file`, fresh on disk. Later calls are newer. */
  agentNote(id: string, extra?: Partial<RationaleRecord>): RationaleRecord;
  /** A reason a person recorded without naming a file. */
  ownerNote(id: string, extra?: Partial<RationaleRecord>): RationaleRecord;
  lifecycle(source: "retire" | "accept" | "supersede" | "promote", target: string): RationaleRecord;
  call(name: string, args: Record<string, unknown>, records: readonly RationaleRecord[]): Promise<Body>;
}

async function withRepo(use: (repo: Repo) => Promise<void>): Promise<void> {
  const dir = realpathSync.native(mkdtempSync(join(tmpdir(), "rocky-replaced-")));
  const home = mkdtempSync(join(tmpdir(), "rocky-replaced-home-"));
  const previousCwd = process.cwd();
  const previousHome = process.env.ROCKY_HOME;
  try {
    mkdirSync(join(dir, "scripts"));
    mkdirSync(join(dir, "src"));
    writeFileSync(join(dir, "scripts/review.mjs"), "export const REVIEWER_MODEL = 1;\n", "utf8");
    writeFileSync(join(dir, "scripts/other.mjs"), "export const OTHER_SCRIPT = 1;\n", "utf8");
    writeFileSync(join(dir, "src/slug.js"), "export const SLUG = 1;\n", "utf8");
    process.env.ROCKY_HOME = home;
    process.chdir(dir);
    let ts = Date.now() - 1_000_000;
    const next = (): number => (ts += 1_000);
    const base = { kind: "rationale", v: 1, cwd: dir } as const;
    await use({
      dir,
      agentNote: (id, extra = {}) => ({
        ...base, id, ts: next(), agent: "generic", rationale_fidelity: "raw", source: "propose",
        excerpt: `REVIEWER_MODEL note ${id}`, files: ["scripts/review.mjs"],
        anchors: [computeFileAnchor(dir, "scripts/review.mjs")!],
        citations: [{ path: "scripts/review.mjs", snippetHash: "0".repeat(32), witnessTokens: ["REVIEWER_MODEL"] }],
        ...extra,
      }),
      ownerNote: (id, extra = {}) => ({
        ...base, id, ts: next(), agent: "human", rationale_fidelity: "summary", source: "human",
        excerpt: `Owner rule ${id}`, ...extra,
      }),
      lifecycle: (source, target) => ({
        ...base, id: `ev-${source}-${target}`, ts: next(), agent: "human", rationale_fidelity: "none",
        source, excerpt: `${source}.`, target,
      }),
      call: async (name, args, records) => {
        writeFileSync(resolveRockyPaths({ ROCKY_HOME: home }).memory, records.map((r) => `${JSON.stringify(r)}\n`).join(""), "utf8");
        const registry = createToolRegistry({
          writeToolsEnabled: false, exposure: "sanitized", memory: createMemoryQueries(), recallWithAi: disabledRecallWithAi,
          cards: () => ({ cards: [], matched: new Map(), coverage: { complete: true, skipped: 0 } }),
        });
        const result = await registry.call(name, args, new AbortController().signal);
        assert.equal(result.isError, undefined, JSON.stringify(result.structuredContent));
        return result.structuredContent as unknown as Body;
      },
    });
  } finally {
    process.chdir(previousCwd);
    if (previousHome === undefined) delete process.env.ROCKY_HOME;
    else process.env.ROCKY_HOME = previousHome;
    rmSync(dir, { recursive: true, force: true });
    rmSync(home, { recursive: true, force: true });
  }
}

const whyLines = (argv: string[], records: readonly RationaleRecord[]): string[] => {
  const lines: string[] = [];
  why(argv, {
    load: () => [...records], say: (line) => lines.push(line), out: (line) => lines.push(line),
    cards: () => ({ cards: [], matched: new Map(), coverage: { complete: true, skipped: 0 } }),
  });
  return lines;
};
const SUPERSEDED = "Superseded note (replaced by a newer rule)";
const ids = (entries: readonly Entry[] | undefined): string[] => (entries ?? []).map((entry) => entry.id ?? "").sort();
const texts = (entries: readonly Entry[] | undefined): string[] => (entries ?? []).map((entry) => entry.text ?? "").sort();

describe("replaced agent notes", () => {
  it("overview shows only the replacement, also through a chain", async () => {
    await withRepo(async ({ agentNote, call }) => {
      const first = agentNote("first");
      const second = agentNote("second", { proposedSupersedes: "first" });
      const third = agentNote("third", { proposedSupersedes: "second" });
      const pair = await call("search_knowledge", {}, [first, second]);
      assert.deepEqual(ids(pair.repoIndex), ["second"]);
      assert.equal(pair.counts?.activeRules, 1);
      assert.equal(pair.hiddenStale, undefined);
      assert.deepEqual(ids((await call("search_knowledge", {}, [first, second, third])).repoIndex), ["third"]);
    });
  });

  it("why_file shows only the replacement, and marks the old note under includeAll", async () => {
    await withRepo(async ({ agentNote, call }) => {
      const records = [agentNote("old"), agentNote("new", { proposedSupersedes: "old" })];
      const shown = await call("why_file", { path: "scripts/review.mjs" }, records);
      assert.deepEqual(texts(shown.rationales), ["REVIEWER_MODEL note new"]);
      assert.equal(shown.hiddenStale, undefined);
      const all = await call("why_file", { path: "scripts/review.mjs", includeAll: true }, records);
      assert.deepEqual(texts(all.rationales), ["REVIEWER_MODEL note new", "REVIEWER_MODEL note old"]);
      const old = all.rationales?.find((entry) => entry.text?.endsWith("old"));
      assert.equal(old?.attribution, SUPERSEDED);
    });
  });

  it("marks the old note in the repo index, search and `why --all`, and points at the newest replacement", async () => {
    await withRepo(async ({ dir, agentNote, lifecycle, call }) => {
      const records = [
        agentNote("old"), agentNote("newer", { proposedSupersedes: "old" }), agentNote("newest", { proposedSupersedes: "old" }),
        agentNote("dropped"), lifecycle("retire", "dropped"), agentNote("over-dropped", { proposedSupersedes: "dropped" }),
      ];
      const label = (body: Body, id: string): string | undefined => body.repoIndex?.find((entry) => entry.id === id)?.attribution;
      const elsewhere = await call("why_file", { path: "src/slug.js", includeAll: true }, records);
      assert.equal(label(elsewhere, "old"), SUPERSEDED);
      assert.equal(label(elsewhere, "newest"), "Code-anchored repo convention (cited code present on disk; unreviewed)");
      assert.equal(label(elsewhere, "dropped"), "Retired note (no longer active)");
      const found = await call("search_knowledge", { query: "REVIEWER_MODEL", includeAll: true }, records);
      assert.equal(found.items?.find((entry) => entry.id === "old")?.lifecycle?.supersededBy, "newest");

      const { entries } = rationalesForFileWithStanding(records, "scripts/review.mjs", dir, Date.now(), 10, { includeAll: true });
      assert.equal(entries.find((entry) => entry.record.id === "old")?.standing.lifecycle.supersededBy, "newest");

      const lines = whyLines(["--all", "scripts/review.mjs"], records);
      const after = (id: string): string | undefined => lines[lines.findIndex((line) => line.endsWith(`note ${id}`)) + 2];
      assert.equal(after("old"), "  (superseded by a newer reason)");
      assert.notEqual(after("newest"), "  (superseded by a newer reason)");
    });
  });

  it("why_file on another file leaves the old note out of related notes and the repo index", async () => {
    await withRepo(async ({ agentNote, call }) => {
      const records = [agentNote("old"), agentNote("new", { proposedSupersedes: "old" })];
      const sibling = await call("why_file", { path: "scripts/other.mjs" }, records);
      assert.deepEqual(texts(sibling.relatedRationales), ["REVIEWER_MODEL note new"]);
      const elsewhere = await call("why_file", { path: "src/slug.js" }, records);
      assert.deepEqual(ids(elsewhere.repoIndex), ["new"]);
    });
  });

  it("keeps the old note when its replacement is retired, stale, without files, or from another directory", async () => {
    await withRepo(async ({ agentNote, lifecycle, call }) => {
      const old = agentNote("old");
      const replacement = agentNote("new", { proposedSupersedes: "old" });
      const cases: Array<[string, RationaleRecord[]]> = [
        ["retired", [old, replacement, lifecycle("retire", "new")]],
        ["stale", [old, {
          ...replacement, anchors: undefined,
          citations: [{ path: "scripts/review.mjs", snippetHash: "0".repeat(32), witnessTokens: ["REMOVED_SYMBOL"] }],
        }]],
        // Stored without files, it would show nowhere, so the old note must stay.
        ["no files", [old, { ...replacement, files: undefined }]],
        ["other directory", [old, { ...replacement, cwd: join(tmpdir(), "rocky-elsewhere") }]],
      ];
      for (const [label, records] of cases) {
        assert.deepEqual(ids((await call("search_knowledge", {}, records)).repoIndex), ["old"], label);
        const file = await call("why_file", { path: "scripts/review.mjs" }, records);
        assert.deepEqual(texts(file.rationales), ["REVIEWER_MODEL note old"], label);
      }
    });
  });

  it("an agent proposal never hides a note a person wrote or accepted", async () => {
    await withRepo(async ({ agentNote, ownerNote, lifecycle, call }) => {
      const written = ownerNote("written", { files: ["scripts/review.mjs"], excerpt: "REVIEWER_MODEL note written" });
      const accepted = agentNote("accepted");
      const records = [
        written, accepted, lifecycle("accept", "accepted"),
        agentNote("over-written", { proposedSupersedes: "written" }),
        agentNote("over-accepted", { proposedSupersedes: "accepted" }),
      ];
      const all = ["accepted", "over-accepted", "over-written", "written"];
      assert.deepEqual(ids((await call("search_knowledge", {}, records)).repoIndex), all);
      const file = await call("why_file", { path: "scripts/review.mjs" }, records);
      assert.deepEqual(texts(file.rationales), all.map((id) => `REVIEWER_MODEL note ${id}`));
      const found = await call("search_knowledge", { query: "REVIEWER_MODEL" }, records);
      assert.deepEqual(ids(found.items), all);
    });
  });

  it("hides the old note when its replacement was promoted into the repository", async () => {
    await withRepo(async ({ dir, agentNote, lifecycle, call }) => {
      const records = [agentNote("old"), agentNote("new", { proposedSupersedes: "old" }), lifecycle("promote", "new")];
      mkdirSync(join(dir, ".git"));
      mkdirSync(join(dir, ".rocky"));
      writeFileSync(
        join(dir, ".rocky/invariants.md"),
        "Invariant: Use the promoted model.\nGuarded by: scripts/**\nPromoted-from: new\n", "utf8",
      );
      const overview = await call("search_knowledge", {}, records);
      assert.deepEqual(overview.repoIndex?.map((entry) => entry.tier), ["repo-invariant"]);
      const file = await call("why_file", { path: "scripts/review.mjs" }, records);
      assert.deepEqual(file.rationales?.map((entry) => entry.tier), ["repo-invariant"]);
      // The promoted rule already speaks for this file, so a proposal against it is only a related note.
      const against = agentNote("against", { proposedSupersedes: "new", files: ["src/slug.js"] });
      const direct = await call("why_file", { path: "scripts/review.mjs" }, [...records.slice(0, 2), against]);
      assert.deepEqual(direct.rationales?.map((entry) => entry.tier), ["repo-invariant"]);
    });
  });

  it("keeps the old note where the promoted replacement cannot be seen", async () => {
    await withRepo(async ({ dir, agentNote, lifecycle, call }) => {
      const records = [
        agentNote("old", { files: ["scripts/review.mjs", "scripts/other.mjs"] }),
        agentNote("new", { proposedSupersedes: "old" }), lifecycle("promote", "new"),
      ];
      const shown = async (path: string): Promise<string[]> => texts((await call("why_file", { path }, records)).rationales);
      // A branch without the invariant file: nothing else speaks for the rule.
      assert.deepEqual(ids((await call("search_knowledge", {}, records)).repoIndex), ["old"]);
      assert.deepEqual(await shown("scripts/review.mjs"), ["REVIEWER_MODEL note old"]);

      mkdirSync(join(dir, ".git"));
      mkdirSync(join(dir, ".rocky"));
      writeFileSync(
        join(dir, ".rocky/invariants.md"),
        "Invariant: Use the promoted model.\nGuarded by: scripts/review.mjs\nPromoted-from: new\n", "utf8",
      );
      assert.equal((await shown("scripts/review.mjs")).some((text) => text.endsWith("old")), false);
      // The invariant does not guard this file, so the old note still speaks for it.
      assert.deepEqual(await shown("scripts/other.mjs"), ["REVIEWER_MODEL note old"]);
      assert.equal(whyLines(["scripts/other.mjs"], records).some((line) => line.includes("No record names")), false);
      assert.deepEqual((await call("search_knowledge", {}, records)).repoIndex?.map((entry) => entry.tier), ["repo-invariant"]);
    });
  });

  it("shows both notes when the condition the replacement cites has changed", async () => {
    await withRepo(async ({ dir, agentNote, call }) => {
      writeFileSync(join(dir, "scripts/review.mjs"), "export const REVIEWER_MODEL = size <= 10;\n", "utf8");
      const old = agentNote("old");
      const changed = agentNote("new", {
        proposedSupersedes: "old", anchors: undefined,
        citations: [{
          path: "scripts/review.mjs", lineStart: 1, lineEnd: 1, snippetHash: "0".repeat(32), witnessTokens: ["REVIEWER_MODEL"],
          predicate: extractPredicateSignature("export const REVIEWER_MODEL = size > 10;")!,
        }],
      });
      const records = [old, changed];
      assert.deepEqual(ids((await call("search_knowledge", { query: "REVIEWER_MODEL" }, records)).items), ["new", "old"]);
      assert.deepEqual(ids((await call("search_knowledge", {}, records)).repoIndex), ["new", "old"]);
      assert.equal((await call("why_file", { path: "scripts/review.mjs" }, records)).rationales?.length, 2);
    });
  });

  it("a replacement recorded in the same millisecond counts, and two that name each other keep one", async () => {
    await withRepo(async ({ agentNote, call }) => {
      const old = agentNote("a");
      const same = agentNote("b", { proposedSupersedes: "a", ts: old.ts });
      for (const records of [[old, same], [{ ...old, proposedSupersedes: "b" }, same]]) {
        assert.deepEqual(ids((await call("search_knowledge", {}, records)).repoIndex), ["b"]);
        assert.deepEqual(texts((await call("why_file", { path: "scripts/review.mjs" }, records)).rationales), ["REVIEWER_MODEL note b"]);
      }
    });
  });

  it("does not put a proposal on a file where the accepted note it names still shows", async () => {
    await withRepo(async ({ agentNote, lifecycle, call }) => {
      const records = [
        agentNote("accepted", { files: ["scripts/other.mjs"] }), lifecycle("accept", "accepted"),
        agentNote("against", { proposedSupersedes: "accepted" }),
      ];
      const file = await call("why_file", { path: "scripts/other.mjs" }, records);
      assert.deepEqual(texts(file.rationales), ["REVIEWER_MODEL note accepted"]);
    });
  });

  it("a replacement without files does not cancel an older one that has them", async () => {
    await withRepo(async ({ agentNote, call }) => {
      const records = [
        agentNote("old"), agentNote("new", { proposedSupersedes: "old" }),
        agentNote("no-files", { proposedSupersedes: "old", files: undefined }),
      ];
      assert.deepEqual(ids((await call("search_knowledge", {}, records)).repoIndex), ["new"]);
      assert.deepEqual(texts((await call("why_file", { path: "scripts/review.mjs" }, records)).rationales), ["REVIEWER_MODEL note new"]);
    });
  });

  it("why_file shows the replacement, once, on a file that only the old note named", async () => {
    await withRepo(async ({ agentNote, call }) => {
      const records = [
        agentNote("old", { files: ["scripts/review.mjs", "scripts/other.mjs", "src/slug.js"] }),
        agentNote("new", { proposedSupersedes: "old" }),
      ];
      const other = await call("why_file", { path: "scripts/other.mjs" }, records);
      assert.deepEqual(texts(other.rationales), ["REVIEWER_MODEL note new"]);
      assert.deepEqual([other.relatedRationales, other.repoIndex], [undefined, undefined]);
      // A person reading `rocky why` must see that the rule was recorded for another file.
      assert.deepEqual(whyLines(["scripts/other.mjs"], records).slice(0, 3).map((line) => line.replace(/\(.*ago, /u, "(")), [
        "Agent proposed, not reviewed: REVIEWER_MODEL note new", "  (generic)", "  (recorded for scripts/review.mjs)",
      ]);
      assert.equal(whyLines(["scripts/review.mjs"], records).some((line) => line.includes("recorded for")), false);
      // Through a chain, only its end shows.
      const chained = [...records, agentNote("newest", { proposedSupersedes: "new" })];
      const slug = await call("why_file", { path: "src/slug.js" }, chained);
      assert.deepEqual(texts(slug.rationales), ["REVIEWER_MODEL note newest"]);
      assert.equal(slug.repoIndex, undefined);
      const all = await call("why_file", { path: "src/slug.js", includeAll: true }, chained);
      assert.deepEqual(texts(all.rationales), ["REVIEWER_MODEL note new", "REVIEWER_MODEL note newest", "REVIEWER_MODEL note old"]);
    });
  });

  it("search leads from an old note to its replacement, and stops at one a person accepted", async () => {
    await withRepo(async ({ agentNote, lifecycle, call }) => {
      const gone = { anchors: undefined, citations: [{ path: "scripts/review.mjs", snippetHash: "0".repeat(32), witnessTokens: ["REMOVED_SYMBOL"] }] };
      const accepted = [
        agentNote("accepted", { ...gone, excerpt: "Zebra wording" }), lifecycle("accept", "accepted"),
        agentNote("after-stale", { proposedSupersedes: "accepted" }),
      ];
      assert.deepEqual(ids((await call("search_knowledge", { query: "zebra" }, accepted)).items), ["after-stale"]);
      const chain = [
        agentNote("first", { excerpt: "Zebra wording" }), agentNote("middle", { proposedSupersedes: "first" }),
        lifecycle("accept", "middle"), agentNote("last", { proposedSupersedes: "middle" }),
      ];
      assert.deepEqual(ids((await call("search_knowledge", { query: "zebra" }, chain)).items), ["middle"]);
    });
  });

  it("does not report a stale note as hidden when an active note replaced it", async () => {
    await withRepo(async ({ agentNote, lifecycle, call }) => {
      const gone = { anchors: undefined, citations: [{ path: "scripts/review.mjs", snippetHash: "0".repeat(32), witnessTokens: ["REMOVED_SYMBOL"] }] };
      const records = [
        agentNote("old", gone), agentNote("new", { proposedSupersedes: "old" }), agentNote("alone", gone),
        agentNote("accepted", gone), lifecycle("accept", "accepted"), agentNote("newer", { proposedSupersedes: "accepted" }),
      ];
      assert.equal((await call("search_knowledge", {}, records)).hiddenStale, 1);
      for (const path of ["scripts/review.mjs", "scripts/other.mjs"]) {
        assert.equal((await call("why_file", { path }, records)).hiddenStale, 1, path);
      }
    });
  });

  it("notes that name each other keep the newer one", async () => {
    await withRepo(async ({ agentNote, call }) => {
      const loop = [agentNote("a", { proposedSupersedes: "b" }), agentNote("b", { proposedSupersedes: "a" })];
      assert.deepEqual(ids((await call("search_knowledge", {}, loop)).repoIndex), ["b"]);
      assert.deepEqual(texts((await call("why_file", { path: "scripts/review.mjs" }, loop)).rationales), ["REVIEWER_MODEL note b"]);
    });
  });
});

describe("owner notes without a file", () => {
  it("appear in the overview until a person retires or supersedes them", async () => {
    await withRepo(async ({ ownerNote, lifecycle, call }) => {
      const label = ownerNote("label");
      const model = ownerNote("model");
      const newer = ownerNote("newer-model");
      const shown = await call("search_knowledge", {}, [label, model, newer]);
      assert.deepEqual(ids(shown.repoIndex), ["label", "model", "newer-model"]);
      assert.deepEqual(shown.repoIndex?.[0], {
        id: "newer-model", tier: "human", anchorStatus: "unanchored",
        attribution: "Recorded by a person", files: [], summary: "Owner rule newer-model",
      });
      assert.equal(shown.counts?.activeRules, 3);
      const after = await call("search_knowledge", {}, [
        label, model, newer, lifecycle("retire", "label"),
        { ...lifecycle("supersede", "model"), supersededBy: "newer-model" },
      ]);
      assert.deepEqual(ids(after.repoIndex), ["newer-model"]);
    });
  });

  it("stay out when an agent recorded them, or when they belong to another directory", async () => {
    await withRepo(async ({ ownerNote, call }) => {
      const body = await call("search_knowledge", {}, [
        ownerNote("notify", { source: "notify", agent: "generic" }),
        ownerNote("propose", { source: "propose", agent: "generic" }),
        ownerNote("elsewhere", { cwd: join(tmpdir(), "rocky-elsewhere") }),
      ]);
      assert.deepEqual(body.repoIndex, []);
    });
  });

  it("fill a block of up to eight at the top, and rules with a file take the slots left", async () => {
    await withRepo(async ({ agentNote, ownerNote, call }) => {
      const rules = Array.from({ length: 12 }, (_, i) => agentNote(`rule-${i}`));
      const order = (body: Body): string[] => (body.repoIndex ?? []).map((entry) => entry.id ?? "");
      const owner = (count: number): RationaleRecord[] => Array.from({ length: count }, (_, i) => ownerNote(`owner-${i}`));

      const few = await call("search_knowledge", {}, [...owner(3), ...rules]);
      assert.deepEqual(order(few).slice(0, 3), ["owner-2", "owner-1", "owner-0"]);
      assert.equal(order(few).slice(3).every((id) => id.startsWith("rule-")), true);
      assert.equal(order(few).length, 10);
      assert.equal(few.ownerRulesHidden, undefined);

      const exact = await call("search_knowledge", {}, [...owner(8), ...rules]);
      assert.equal(order(exact).filter((id) => id.startsWith("owner-")).length, 8);
      assert.equal(exact.ownerRulesHidden, undefined);

      const many = await call("search_knowledge", {}, [...rules, ...owner(13)]);
      assert.deepEqual(order(many).slice(0, 8), [12, 11, 10, 9, 8, 7, 6, 5].map((n) => `owner-${n}`));
      assert.equal(order(many).slice(8).filter((id) => id.startsWith("rule-")).length, 2);
      assert.equal(many.ownerRulesHidden, "+5 aturan owner tersembunyi");
      assert.equal(many.truncated, true);

      // Slots that no rule with a file needs go to the remaining owner notes.
      const alone = await call("search_knowledge", {}, owner(13));
      assert.equal(order(alone).length, 10);
      assert.equal(alone.ownerRulesHidden, "+3 aturan owner tersembunyi");
    });
  });

  it("come before a committed repo invariant", async () => {
    await withRepo(async ({ dir, ownerNote, call }) => {
      mkdirSync(join(dir, ".git"));
      mkdirSync(join(dir, ".rocky"));
      writeFileSync(join(dir, ".rocky/invariants.md"), "Invariant: Use the promoted model.\nGuarded by: scripts/**\n", "utf8");
      const body = await call("search_knowledge", {}, [ownerNote("label")]);
      assert.deepEqual(body.repoIndex?.map((entry) => entry.tier), ["human", "repo-invariant"]);
    });
  });

  it("keep the whole block when every note is long, and count the ones the size cap drops", async () => {
    await withRepo(async ({ agentNote, ownerNote, call }) => {
      const long = (text: string): Partial<RationaleRecord> => ({ excerpt: text.repeat(500).slice(0, 440) });
      const rules = Array.from({ length: 12 }, (_, i) => agentNote(`rule-${i}`, long(`rule ${i} `)));
      const plain = await call("search_knowledge", {}, [...rules, ...Array.from({ length: 9 }, (_, i) => ownerNote(`owner-${i}`, long(`owner ${i} `)))]);
      const shown = (body: Body): number => ids(body.repoIndex).filter((id) => id.startsWith("owner-")).length;
      assert.equal(shown(plain), 8);
      assert.equal(plain.ownerRulesHidden, "+1 aturan owner tersembunyi");

      // Three bytes per character: the reply cap drops some of the block, and the count says so.
      const wide = await call("search_knowledge", {}, [...rules, ...Array.from({ length: 8 }, (_, i) => ownerNote(`owner-${i}`, long("\u6f22\u5b57")))]);
      assert.ok(shown(wide) > 0 && shown(wide) < 8);
      assert.equal(ids(wide.repoIndex).length, shown(wide));
      assert.equal(wide.ownerRulesHidden, `+${8 - shown(wide)} aturan owner tersembunyi`);
      assert.ok(Buffer.byteLength(JSON.stringify(wide), "utf8") <= 6_144);
    });
  });

  it("do not push out the rules with a file when they are long", async () => {
    await withRepo(async ({ dir, agentNote, ownerNote, call }) => {
      mkdirSync(join(dir, ".git"));
      mkdirSync(join(dir, ".rocky"));
      writeFileSync(join(dir, ".rocky/invariants.md"), "Invariant: Use the promoted model.\nGuarded by: scripts/**\n", "utf8");
      const long = (text: string): Partial<RationaleRecord> => ({ excerpt: text.repeat(500).slice(0, 440) });
      const rules = Array.from({ length: 12 }, (_, i) => agentNote(`rule-${i}`, long(`rule ${i} `)));
      for (const count of [5, 6, 7]) {
        const owner = Array.from({ length: count }, (_, i) => ownerNote(`owner-${i}`, long(`owner ${i} `)));
        const body = await call("search_knowledge", {}, [...rules, ...owner]);
        const tiers = (body.repoIndex ?? []).map((entry) => entry.tier);
        assert.equal(tiers.filter((tier) => tier === "human").length, count);
        assert.equal(tiers.filter((tier) => tier === "repo-invariant").length, 1, `${count} owner rules`);
        assert.ok(tiers.filter((tier) => tier === "candidate").length >= 1, `${count} owner rules`);
        assert.ok(Buffer.byteLength(JSON.stringify(body), "utf8") <= 6_144);
      }
    });
  });

  it("are not counted as hidden once a person retires them", async () => {
    await withRepo(async ({ ownerNote, lifecycle, call }) => {
      const owner = Array.from({ length: 11 }, (_, i) => ownerNote(`owner-${i}`));
      const body = await call("search_knowledge", {}, [...owner, lifecycle("retire", "owner-0")]);
      assert.equal(body.repoIndex?.length, 10);
      assert.equal(body.ownerRulesHidden, undefined);
    });
  });

  it("do not use up the checks that rules with a file need", async () => {
    await withRepo(async ({ agentNote, ownerNote, call }) => {
      const oldest = ownerNote("owner-oldest");
      const rules = Array.from({ length: 10 }, (_, i) => agentNote(`rule-${i}`));
      const owner = Array.from({ length: 64 }, (_, i) => ownerNote(`owner-${i}`));
      const body = await call("search_knowledge", {}, [oldest, ...rules, ...owner]);
      assert.equal(ids(body.repoIndex).filter((id) => id.startsWith("rule-")).length, 2);
      assert.equal(body.ownerRulesHidden, "+57 aturan owner tersembunyi");
      assert.equal(body.counts?.activeRules, 75);
      assert.equal(body.counts?.evaluatedCandidates, undefined);

      // 65 rules with a file: one is over the limit, but the older owner note still counts.
      const tooMany = Array.from({ length: 65 }, (_, i) => agentNote(`many-${i}`));
      const cut = await call("search_knowledge", {}, [oldest, ...tooMany]);
      assert.equal(ids(cut.repoIndex).includes("owner-oldest"), true);
      assert.deepEqual(
        [cut.counts?.activeRules, cut.counts?.evaluatedCandidates, cut.counts?.totalCandidates], [65, 65, 66],
      );
    });
  });
});
