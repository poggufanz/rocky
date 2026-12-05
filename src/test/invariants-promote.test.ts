import test from "node:test";
import assert from "node:assert/strict";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, realpathSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { invariantsCommand } from "../commands/invariants.js";
import { rationalesForFileWithStanding } from "../core/dictionary.js";
import { formatInvariantBlock, invariantBlockHash, parseInvariants, upsertInvariantMarkdown } from "../core/invariants.js";
import { recordRationale } from "../core/memory.js";
import { loadMemoryChecked, type CodeCitation, type RationaleRecord } from "../core/memory-read.js";
import { resolveRockyPaths } from "../core/state-paths.js";
import type { PromptPort } from "../setup/prompt.js";
import { validateOutputLine } from "../ui/phrases.js";

const HASH = "0".repeat(32);
const FILE = "src/payment/retry.ts";

function tempDir(prefix: string): string {
  return realpathSync.native(mkdtempSync(join(tmpdir(), prefix)));
}

function makeRepo(): string {
  const dir = tempDir("rocky-promote-");
  mkdirSync(join(dir, ".git"));
  mkdirSync(join(dir, "src", "payment"), { recursive: true });
  writeFileSync(join(dir, FILE), "export const retryOnce = 1;\n");
  return dir;
}

async function withHome<T>(run: (home: string) => Promise<T>): Promise<T> {
  const previous = process.env.ROCKY_HOME;
  const home = tempDir("rocky-promote-home-");
  process.env.ROCKY_HOME = home;
  try {
    return await run(home);
  } finally {
    if (previous === undefined) delete process.env.ROCKY_HOME;
    else process.env.ROCKY_HOME = previous;
  }
}

function seed(repo: string, overrides: { witness?: string[]; files?: string[] | null; text?: string } = {}): RationaleRecord {
  const citation: CodeCitation = { path: FILE, snippetHash: HASH, witnessTokens: overrides.witness ?? ["retryOnce"] };
  return recordRationale({
    cwd: repo,
    agent: "human",
    rationale_fidelity: "raw",
    source: "human",
    text: overrides.text ?? "Payment retries at most once",
    ...(overrides.files === null ? {} : { files: overrides.files ?? [FILE] }),
    citations: [citation],
  });
}

function memoryBytes(): string {
  const path = resolveRockyPaths().memory;
  return existsSync(path) ? readFileSync(path, "utf8") : "";
}

async function run(argv: string[], cwd: string, prompt: () => PromptPort | undefined = () => undefined): Promise<{ code: number; stderr: string }> {
  const original = process.stderr.write;
  let stderr = "";
  process.stderr.write = ((chunk: string | Uint8Array) => {
    stderr += String(chunk);
    return true;
  }) as typeof process.stderr.write;
  try {
    return { code: await invariantsCommand(argv, cwd, { prompt }), stderr };
  } finally {
    process.stderr.write = original;
  }
}

function port(answer: boolean): PromptPort {
  return { ask: async () => undefined, confirm: async () => answer };
}

test("promote without --yes and without a terminal refuses and writes nothing", async () => {
  await withHome(async () => {
    const repo = makeRepo();
    const rec = seed(repo);
    const before = memoryBytes();
    const { code, stderr } = await run(["--promote", rec.id], repo);
    assert.equal(code, 1);
    assert.match(stderr, /rocky: Promotion needs confirmation; pass --yes to write \.rocky\/invariants\.md\./);
    assert.equal(existsSync(join(repo, ".rocky", "invariants.md")), false);
    assert.equal(memoryBytes(), before);
  });
});

test("promote --yes writes the block and appends a promote tombstone", async () => {
  await withHome(async () => {
    const repo = makeRepo();
    const rec = seed(repo);
    const { code, stderr } = await run(["--promote", rec.id, "--yes"], repo);
    assert.equal(code, 0, stderr);
    for (const line of stderr.split("\n")) assert.deepEqual(validateOutputLine(line), [], line);
    const text = readFileSync(join(repo, ".rocky", "invariants.md"), "utf8");
    const { notes, errors } = parseInvariants(text);
    assert.deepEqual(errors, []);
    assert.equal(notes.length, 1);
    const note = notes[0];
    assert.match(note.id ?? "", /^inv-[0-9a-f]{12}$/u);
    assert.equal(note.invariant, "Payment retries at most once");
    assert.deepEqual(note.guardedBy, [FILE]);
    assert.deepEqual(note.witness, ["retryOnce"]);
    assert.equal(note.promotedFrom, rec.id);
    assert.match(note.since ?? "", /^\d{4}-\d{2}-\d{2}$/u);
    assert.match(stderr, /Id: inv-[0-9a-f]{12}/u);

    const records = loadMemoryChecked().records;
    const tomb = records.find((r): r is RationaleRecord => r.kind === "rationale" && r.source === "promote");
    assert.ok(tomb);
    assert.equal(tomb.agent, "human");
    assert.equal(tomb.target, rec.id);
    assert.equal(tomb.invariantHash, invariantBlockHash(formatInvariantBlock({ ...note, id: note.id ?? "" })));
    assert.match(tomb.invariantHash ?? "", /^[0-9a-f]{32}$/u);
  });
});

test("a deleted promoted block never resurrects the local reason as a ghost rule", async () => {
  await withHome(async () => {
    const repo = makeRepo();
    const rec = seed(repo);
    assert.equal((await run(["--promote", rec.id, "--yes"], repo)).code, 0);
    const now = Date.now();
    const shown = rationalesForFileWithStanding(loadMemoryChecked().records, FILE, repo, now, 10).entries;
    assert.deepEqual(shown.map((entry) => entry.standing.tier), ["repo-invariant"]);
    writeFileSync(join(repo, ".rocky", "invariants.md"), "");
    assert.deepEqual(rationalesForFileWithStanding(loadMemoryChecked().records, FILE, repo, now, 10).entries, []);
  });
});

test("promote asks for confirmation on a terminal and honors the answer", async () => {
  await withHome(async () => {
    const repo = makeRepo();
    const rec = seed(repo);
    const before = memoryBytes();
    assert.equal((await run(["--promote", rec.id], repo, () => port(false))).code, 1);
    assert.equal(existsSync(join(repo, ".rocky", "invariants.md")), false);
    assert.equal(memoryBytes(), before);
    assert.equal((await run(["--promote", rec.id], repo, () => port(true))).code, 0);
    assert.equal(parseInvariants(readFileSync(join(repo, ".rocky", "invariants.md"), "utf8")).notes.length, 1);
  });
});

test("promote refuses promoted, retired, stale, missing, fileless and lifecycle records", async () => {
  await withHome(async () => {
    const repo = makeRepo();
    const promoted = seed(repo, { text: "first reason" });
    assert.equal((await run(["--promote", promoted.id, "--yes"], repo)).code, 0);
    const again = await run(["--promote", promoted.id, "--yes"], repo);
    assert.equal(again.code, 1);
    assert.match(again.stderr, /already promoted/u);

    const retired = seed(repo, { text: "second reason" });
    recordRationale({ cwd: repo, agent: "human", rationale_fidelity: "none", source: "retire", text: "Retired by a person.", target: retired.id });
    assert.match((await run(["--promote", retired.id, "--yes"], repo)).stderr, /retired/u);

    const stale = seed(repo, { text: "third reason", witness: ["goneToken"] });
    const staleRun = await run(["--promote", stale.id, "--yes"], repo);
    assert.equal(staleRun.code, 1);
    assert.match(staleRun.stderr, /stale/u);

    const fileless = seed(repo, { text: "fourth reason", files: null });
    assert.equal((await run(["--promote", fileless.id, "--yes"], repo)).code, 1);

    const tomb = loadMemoryChecked().records.find((r) => r.kind === "rationale" && r.source === "promote");
    assert.ok(tomb);
    assert.equal((await run(["--promote", tomb.id, "--yes"], repo)).code, 1);

    const missing = await run(["--promote", "no-such-id", "--yes"], repo);
    assert.equal(missing.code, 1);
    assert.match(missing.stderr, /No recorded reason found with id no-such-id\./u);

    assert.equal((await run(["--promote", "bad id!", "--yes"], repo)).code, 2);
    const notes = parseInvariants(readFileSync(join(repo, ".rocky", "invariants.md"), "utf8")).notes;
    assert.deepEqual(notes.map((note) => note.promotedFrom), [promoted.id]);
  });
});

test("promote refuses outside a git repository", async () => {
  await withHome(async () => {
    const dir = tempDir("rocky-promote-norepo-");
    const rec = seed(dir);
    const before = memoryBytes();
    const { code, stderr } = await run(["--promote", rec.id, "--yes"], dir);
    assert.equal(code, 1);
    assert.match(stderr, /No git repository here/u);
    assert.equal(memoryBytes(), before);
  });
});

test("upsertInvariantMarkdown keeps legacy blocks, sorts by Id, and replaces in place", () => {
  const existing = [
    "# Team invariants",
    "",
    "Invariant: legacy rule",
    "Guarded by: src/legacy/**",
    "",
    "Id: inv-zzz",
    "Invariant: z rule",
    "Guarded by: src/z.ts",
    "",
    "Id: inv-aaa",
    "Invariant: a rule",
    "Guarded by: src/a.ts",
    "",
  ].join("\n");
  const note = { id: "inv-mmm", invariant: "m rule", guardedBy: ["src/m.ts"], since: "2026-12-05" };
  const first = upsertInvariantMarkdown(existing, note);
  assert.equal(upsertInvariantMarkdown(existing, note).text, first.text);
  assert.equal(first.hash, invariantBlockHash(first.block));
  assert.deepEqual(parseInvariants(first.text).notes.map((n) => n.id ?? n.invariant), ["legacy rule", "inv-aaa", "inv-mmm", "inv-zzz"]);
  assert.match(first.text, /^# Team invariants\n\nInvariant: legacy rule/u);

  const replaced = upsertInvariantMarkdown(first.text, { ...note, invariant: "m rule v2" });
  const ids = parseInvariants(replaced.text).notes.map((n) => `${n.id ?? "-"}:${n.invariant}`);
  assert.deepEqual(ids, ["-:legacy rule", "inv-aaa:a rule", "inv-mmm:m rule v2", "inv-zzz:z rule"]);
  assert.equal(upsertInvariantMarkdown("", note).text, `${formatInvariantBlock(note)}\n`);
});
