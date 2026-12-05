import test from "node:test";
import assert from "node:assert/strict";
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import {
  coveredWhyIdentities,
  hasCitedReasons,
  hasFreshAgentEvidence,
  missingWhyPaths,
  staleCitationNudgeLine,
  staleCitationNudges,
  whyNudgeLine,
} from "../check/why-coverage.js";
import type { MemoryRecord, RationaleRecord } from "../core/memory-read.js";
import { explainContentHash } from "../core/teach.js";
import { validateOutputLine } from "../ui/phrases.js";

const NOW = 1_800_000_000_000;
const CWD = "C:\\work\\repo";

function rationaleRecord(files: string[], ts = NOW - 60_000): MemoryRecord {
  return {
    kind: "rationale", id: `r-${ts}`, ts, v: 1, cwd: CWD,
    agent: "generic", rationale_fidelity: "summary", source: "notify",
    excerpt: "why text", files,
  } as MemoryRecord;
}

function tripleRecord(paths: string[], ts = NOW - 60_000): MemoryRecord {
  return {
    kind: "triple", id: `t-${ts}`, ts, schemaV: 1, cwd: CWD,
    agent: "claude-code", origin: "agent-hook",
    mechanism: { files: paths.map((path) => ({ path, plusMinus: [1, 0], props: [] })) },
  } as unknown as MemoryRecord;
}

test("rationale files and triple mechanism files both count as why coverage", () => {
  const records = [rationaleRecord(["src\\a.ts"]), tripleRecord(["src\\b.ts"])];
  const missing = missingWhyPaths(["src\\a.ts", "src\\b.ts", "src\\c.ts"], records, CWD, NOW);
  assert.deepEqual(missing, ["src\\c.ts"]);
});

test("stale evidence outside the window does not cover", () => {
  const nineHoursAgo = NOW - 9 * 60 * 60 * 1000;
  const records = [rationaleRecord(["src\\a.ts"], nineHoursAgo)];
  const missing = missingWhyPaths(["src\\a.ts"], records, CWD, NOW);
  assert.deepEqual(missing, ["src\\a.ts"]);
});

test("coverage from another cwd does not accidentally match", () => {
  const other = { ...rationaleRecord(["src\\a.ts"]), cwd: "C:\\elsewhere" } as MemoryRecord;
  const missing = missingWhyPaths(["src\\a.ts"], [other], CWD, NOW);
  assert.deepEqual(missing, ["src\\a.ts"]);
});

test("empty memory leaves every changed path missing, empty changes leave none", () => {
  assert.deepEqual(missingWhyPaths(["src\\a.ts"], [], CWD, NOW), ["src\\a.ts"]);
  assert.deepEqual(missingWhyPaths([], [rationaleRecord(["src\\a.ts"])], CWD, NOW), []);
  assert.equal(coveredWhyIdentities([], NOW).size, 0);
});

test("nudge line names at most three paths, elides the rest, silent when covered", () => {
  assert.equal(whyNudgeLine([]), undefined);
  const line = whyNudgeLine(["a.ts", "b.ts", "c.ts", "d.ts", "e.ts"]);
  assert.ok(line !== undefined);
  assert.ok(line.startsWith("Changed files without a recorded reason: a.ts,b.ts,c.ts,…. "), line);
  assert.ok(!line.includes("d.ts"));
  assert.ok(line.includes('rocky why --propose "<claim>" --files <file> --quote "<file>:<snippet>".'), line);
  assert.ok(!line.includes("agent-event"), "the nudge points at the evidence-backed lane");
  assert.ok(!line.includes("?"), "the nudge is a statement, not a question");
  assert.ok(line.length <= 220, `${line.length} chars`);
  assert.deepEqual(validateOutputLine(line), [], line);
});

test("nudge line recommends rocky why --propose for a single file", () => {
  const line = whyNudgeLine(["src/auth.ts"]);
  assert.equal(
    line,
    'Changed files without a recorded reason: src/auth.ts. Record an evidence-backed reason with rocky why --propose "<claim>" --files <file> --quote "<file>:<snippet>".',
  );
  assert.deepEqual(validateOutputLine(line ?? ""), [], line);
});

test("nudge line stays within 220 characters when paths are long", () => {
  const long = `src/${"deep/".repeat(40)}file.ts`;
  const line = whyNudgeLine([long, long, long]);
  assert.ok(line !== undefined);
  assert.ok(line.length <= 220, `${line.length} chars`);
  assert.ok(line.includes("…"), "a cut name list says it was cut");
  assert.ok(line.endsWith('--quote "<file>:<snippet>".'), line);
  assert.deepEqual(validateOutputLine(line), [], line);
});

const SPAN = ["export function guard(x: number) {", "  return x > 0;"];

function withRepo(body: (dir: string) => void): void {
  const dir = mkdtempSync(join(tmpdir(), "rocky-stale-nudge-"));
  try {
    mkdirSync(join(dir, "src"));
    body(dir);
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
}

function citedRecord(dir: string, overrides: Partial<RationaleRecord> = {}): RationaleRecord {
  return {
    kind: "rationale", id: "r-guard", ts: NOW - 60_000, v: 1, cwd: dir,
    agent: "generic", rationale_fidelity: "raw", source: "propose",
    excerpt: "guard rejects non-positive input",
    files: ["src/g.ts"],
    citations: [{
      path: "src/g.ts", lineStart: 1, lineEnd: 2,
      snippetHash: explainContentHash(SPAN.join("\n")),
      witnessTokens: ["guard", "return x > 0"],
    }],
    ...overrides,
  };
}

test("stale citation nudge names an active cited reason whose witnesses left the touched file", () => {
  withRepo((dir) => {
    writeFileSync(join(dir, "src", "g.ts"), "export const unrelated = 1;\n", "utf8");
    const record = citedRecord(dir);
    assert.deepEqual(staleCitationNudges(["src/g.ts"], [record], dir), [{ id: "r-guard", file: "src/g.ts" }]);
    assert.deepEqual(staleCitationNudges(["src/other.ts"], [record], dir), [], "untouched citations stay silent");
    assert.deepEqual(staleCitationNudges(["src/g.ts"], [record], join(dir, "elsewhere")), [], "another cwd stays silent");
  });
});

test("stale citation nudge also fires when the cited file was deleted", () => {
  withRepo((dir) => {
    assert.deepEqual(staleCitationNudges(["src/g.ts"], [citedRecord(dir)], dir), [{ id: "r-guard", file: "src/g.ts" }]);
  });
});

test("stale citation nudge stays silent for fresh, drifted, retired, and uncited reasons", () => {
  withRepo((dir) => {
    const record = citedRecord(dir);
    writeFileSync(join(dir, "src", "g.ts"), `${SPAN.join("\n")}\n}\n`, "utf8");
    assert.deepEqual(staleCitationNudges(["src/g.ts"], [record], dir), [], "fresh");

    writeFileSync(join(dir, "src", "g.ts"), "// guard moved\nconst y = (x) => { return x > 0; };\n", "utf8");
    assert.deepEqual(staleCitationNudges(["src/g.ts"], [record], dir), [], "drifted");

    writeFileSync(join(dir, "src", "g.ts"), "export const unrelated = 1;\n", "utf8");
    const retire = {
      kind: "rationale", id: "ev-retire", ts: NOW, v: 1, cwd: dir, agent: "human",
      rationale_fidelity: "raw", source: "retire", excerpt: "no longer true", target: "r-guard",
    } as RationaleRecord;
    assert.deepEqual(staleCitationNudges(["src/g.ts"], [record, retire], dir), [], "retired");

    const uncited = citedRecord(dir, { id: "r-plain", citations: undefined });
    assert.deepEqual(staleCitationNudges(["src/g.ts"], [uncited], dir), [], "files-only reasons have nothing to go stale");
    assert.equal(hasCitedReasons([uncited, retire], dir), false, "no cited reason means check skips the extra git read");
    assert.equal(hasCitedReasons([record], dir), true);
    assert.equal(hasCitedReasons([record], join(dir, "elsewhere")), false);
  });
});

test("stale citation nudge line: exact retire wording for one, summary for many, silent for none", () => {
  assert.equal(staleCitationNudgeLine([]), undefined);
  const one = staleCitationNudgeLine([{ id: "r-guard", file: "src/g.ts" }]);
  assert.equal(one, "This push changes code cited by recorded reason r-guard (src/g.ts). Retire or replace it: rocky why --retire r-guard.");
  assert.deepEqual(validateOutputLine(one ?? ""), [], one);
  const many = staleCitationNudgeLine([
    { id: "r-guard", file: "src/g.ts" },
    { id: "r-cache", file: "src/cache.ts" },
    { id: "r-auth", file: "src/auth.ts" },
  ]);
  assert.equal(
    many,
    "This push changes code cited by 3 recorded reasons (r-guard in src/g.ts, +2 more). Retire stale ones with rocky why --retire <id>.",
  );
  assert.deepEqual(validateOutputLine(many ?? ""), [], many);
});

test("hasFreshAgentEvidence gates the nudge: silent without fresh agent records", () => {
  assert.equal(hasFreshAgentEvidence([], NOW), false);
  const failure = { kind: "failure", id: "f", ts: NOW, cwd: CWD } as unknown as MemoryRecord;
  assert.equal(hasFreshAgentEvidence([failure], NOW), false, "plain failures are not agent activity");
  assert.equal(hasFreshAgentEvidence([rationaleRecord(["a.ts"])], NOW), true);
  assert.equal(hasFreshAgentEvidence([tripleRecord(["a.ts"])], NOW), true);
  const stale = rationaleRecord(["a.ts"], NOW - 9 * 60 * 60 * 1000);
  assert.equal(hasFreshAgentEvidence([stale], NOW), false, "stale agent records stay silent");
});
