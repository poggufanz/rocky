import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, realpathSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { test, type TestContext } from "node:test";
import { fileURLToPath } from "node:url";

import { CliUsageError } from "../commands/cli-args.js";
import { why } from "../commands/dictionary.js";
import { PROPOSE_RULE_STDIN_CAP_BYTES, proposeRuleHook } from "../commands/propose-rule.js";
import { proposeRuleEnabled } from "../core/mcp-write-input.js";
import { loadMemory, type RationaleRecord } from "../core/memory-read.js";
import { validateOutputLine } from "../ui/phrases.js";

const NOW = 1_800_000_000_000;
const entry = join(dirname(fileURLToPath(import.meta.url)), "..", "..", "dist", "index.js");
const CACHE_SRC = [
  "import { Buffer } from \"node:buffer\";",
  "",
  "export const OVER_LIMIT_MARKER = '.spindle/over-limit-reminder';",
  "export function shouldRemind(size: number, cacheMaxEntries: number): boolean {",
  "  return size > 2 * cacheMaxEntries;",
  "}",
  "",
].join("\n");
const CLAIM = "The reminder fires past 2 * cacheMaxEntries so small caches stay quiet and skip the marker.";
const QUOTE = "return size > 2 * cacheMaxEntries;";
const COLON_QUOTE = "export function shouldRemind(size: number, cacheMaxEntries: number): boolean {";
const SLOP = "This code is important and it should be handled with real care.";

function fixture(t: TestContext) {
  const root = realpathSync(mkdtempSync(join(tmpdir(), "rocky-propose-rule-")));
  const home = join(root, "home");
  const repo = join(root, "repo");
  mkdirSync(home, { recursive: true });
  mkdirSync(join(repo, "src"), { recursive: true });
  writeFileSync(join(repo, "src", "cache.ts"), CACHE_SRC, "utf8");
  const memory = join(home, "memory.jsonl");
  const saved = { cwd: process.cwd(), home: process.env.ROCKY_HOME, session: process.env.ROCKY_AGENT_SESSION };
  t.after(() => {
    process.chdir(saved.cwd);
    if (saved.home === undefined) delete process.env.ROCKY_HOME; else process.env.ROCKY_HOME = saved.home;
    if (saved.session === undefined) delete process.env.ROCKY_AGENT_SESSION; else process.env.ROCKY_AGENT_SESSION = saved.session;
    rmSync(root, { recursive: true, force: true });
  });
  const rationales = () => (existsSync(memory) ? loadMemory(memory) : [])
    .filter((record): record is RationaleRecord => record.kind === "rationale");
  const hook = (input: unknown, env: NodeJS.ProcessEnv = { ROCKY_HOME: home, ROCKY_PROPOSE_RULE: "on" }) =>
    JSON.parse(proposeRuleHook(
      Buffer.isBuffer(input) ? input : Buffer.from(JSON.stringify(input)),
      { now: NOW, cwd: repo, env },
    )) as Record<string, unknown>;
  const cli = (argv: string[]) => {
    process.chdir(repo);
    process.env.ROCKY_HOME = home;
    delete process.env.ROCKY_AGENT_SESSION;
    const spoken: string[] = [];
    const code = why(argv, { say: (line) => spoken.push(line), out: (line) => spoken.push(line) });
    return { code, spoken };
  };
  return { home, repo, memory, rationales, hook, cli };
}

const payload = { claim: CLAIM, files: ["src/cache.ts"], quotes: [{ path: "src/cache.ts", text: QUOTE }] };

test("proposeRuleEnabled is off by default and honors env, file, and the MCP write kill switch", (t) => {
  const { home } = fixture(t);
  assert.equal(proposeRuleEnabled({}, home), false);
  assert.equal(proposeRuleEnabled({ ROCKY_PROPOSE_RULE: "1" }, home), false);
  assert.equal(proposeRuleEnabled({ ROCKY_PROPOSE_RULE: "on" }, home), true);
  assert.equal(proposeRuleEnabled({ ROCKY_PROPOSE_RULE: "on", ROCKY_MCP_WRITE: "off" }, home), false);
  writeFileSync(join(home, "propose-rule-on"), "");
  assert.equal(proposeRuleEnabled({}, home), true);
  writeFileSync(join(home, "mcp-write-off"), "");
  assert.equal(proposeRuleEnabled({}, home), false);
});

test("hook declines when disabled and writes nothing", (t) => {
  const { home, memory, hook } = fixture(t);
  assert.deepEqual(hook(payload, { ROCKY_HOME: home }), { recorded: false, reason: "disabled" });
  assert.deepEqual(hook(payload, { ROCKY_HOME: home, ROCKY_PROPOSE_RULE: "on", ROCKY_MCP_WRITE: "off" }), { recorded: false, reason: "disabled" });
  assert.equal(existsSync(memory), false);
});

test("hook records a pointer-only proposal when enabled", (t) => {
  const { repo, memory, rationales, hook } = fixture(t);
  const reply = hook(payload);
  assert.equal(reply.recorded, true);
  assert.equal(typeof reply.id, "string");
  assert.deepEqual(reply.files, ["src/cache.ts"]);
  assert.equal(reply.citations, 1);
  const [record] = rationales();
  assert.equal(record?.id, reply.id);
  assert.equal(record?.source, "propose");
  assert.equal(record?.agent, "generic");
  assert.equal(record?.rationale_fidelity, "raw");
  assert.equal(record?.cwd, repo);
  assert.equal(record?.excerpt, CLAIM);
  assert.equal(record?.citations?.[0]?.lineStart, 5);
  assert.equal(record?.citations?.[0]?.lineEnd, 5);
  assert.deepEqual(record?.claimSymbols, ["cacheMaxEntries"]);
  const raw = readFileSync(memory, "utf8");
  assert.equal(raw.includes("return size >"), false, "quoted code must never reach memory.jsonl");
});

test("hook reports gate rejections with their code, actionable detail, and the duplicate id", (t) => {
  const { hook } = fixture(t);
  const first = hook(payload);
  assert.equal(first.recorded, true);
  const dup = hook(payload);
  assert.equal(dup.recorded, false);
  assert.equal(dup.reason, "duplicate");
  assert.equal(dup.existingId, first.id);
  assert.equal(typeof dup.detail, "string");
  const slop = hook({ ...payload, claim: SLOP });
  assert.equal(slop.recorded, false);
  assert.equal(slop.reason, "low_specificity");
  assert.equal(typeof slop.detail, "string");
  const unknownSym = hook({
    ...payload,
    claim: "The reminder calls nonexistentHelper() past 2 * cacheMaxEntries so small caches stay quiet.",
  });
  assert.equal(unknownSym.recorded, false);
  assert.equal(unknownSym.reason, "unknown_claim_symbol");
  assert.equal(typeof unknownSym.detail, "string");
  assert.equal(String(unknownSym.detail).includes("src/cache.ts"), false, "detail stays path-free");
});

test("hook never throws on invalid JSON, a non-object, or oversized stdin", (t) => {
  const { hook } = fixture(t);
  const invalid = { recorded: false, reason: "invalid_payload" };
  assert.deepEqual(hook(Buffer.from("{not json")), invalid);
  assert.deepEqual(hook([payload]), invalid);
  assert.deepEqual(hook(null), invalid);
  assert.deepEqual(hook(Buffer.alloc(PROPOSE_RULE_STDIN_CAP_BYTES + 1, 0x20)), invalid);
});

test("why --propose records a proposal and splits --quote on the first colon", (t) => {
  const { rationales, cli } = fixture(t);
  const { code, spoken } = cli([
    "--propose", CLAIM, "--files", "src/cache.ts", "--quote", `src/cache.ts:${COLON_QUOTE}`,
  ]);
  assert.equal(code, 0, spoken.join("\n"));
  const [record] = rationales();
  assert.equal(record?.source, "propose");
  assert.equal(record?.agent, "human");
  assert.equal(record?.rationale_fidelity, "raw");
  assert.deepEqual(record?.files, ["src/cache.ts"]);
  assert.equal(record?.citations?.[0]?.path, "src/cache.ts");
  assert.equal(record?.citations?.[0]?.lineStart, 4);
  for (const line of spoken) assert.deepEqual(validateOutputLine(line), [], line);
});

test("why --propose keeps --supersedes as a proposed link only", (t) => {
  const { rationales, cli } = fixture(t);
  const { code } = cli([
    "--propose", CLAIM, "--files", "src/cache.ts", "--quote", `src/cache.ts:${QUOTE}`, "--supersedes", "rat-old-1",
  ]);
  assert.equal(code, 0);
  assert.equal(rationales()[0]?.proposedSupersedes, "rat-old-1");
});

test("why --propose rejects generic slop with exit 1 and records nothing", (t) => {
  const { rationales, cli } = fixture(t);
  const { code, spoken } = cli(["--propose", SLOP, "--files", "src/cache.ts", "--quote", `src/cache.ts:${QUOTE}`]);
  assert.equal(code, 1);
  assert.equal(rationales().length, 0);
  assert.ok(spoken.length > 0);
  for (const line of spoken) assert.deepEqual(validateOutputLine(line), [], line);
});

test("why --propose hides the record id by default and shows it under ROCKY_VERBOSE=1", (t) => {
  const { rationales, cli } = fixture(t);
  const saved = process.env.ROCKY_VERBOSE;
  t.after(() => { if (saved === undefined) delete process.env.ROCKY_VERBOSE; else process.env.ROCKY_VERBOSE = saved; });
  delete process.env.ROCKY_VERBOSE;
  const quiet = cli(["--propose", CLAIM, "--files", "src/cache.ts", "--quote", `src/cache.ts:${QUOTE}`]);
  assert.equal(quiet.code, 0);
  const quietId = rationales()[0]!.id;
  assert.equal(quiet.spoken.some((line) => line.includes(quietId) || line.startsWith("Record id")), false, quiet.spoken.join("\n"));
  process.env.ROCKY_VERBOSE = "1";
  // A different claim, so the duplicate gate does not refuse the second proposal.
  const loud = cli(["--propose", "shouldRemind takes the current size and cacheMaxEntries as plain numbers from callers.", "--files", "src/cache.ts", "--quote", `src/cache.ts:${COLON_QUOTE}`]);
  assert.equal(loud.code, 0, loud.spoken.join("\n"));
  const loudId = rationales()[1]!.id;
  assert.ok(loud.spoken.includes(`Record id ${loudId}.`), loud.spoken.join("\n"));
});

test("why --add refuses another mode's flags before -- and keeps them as text after --", (t) => {
  const { rationales, cli } = fixture(t);
  for (const flag of ["--propose", "--quote", "--supersedes", "--retire", "--accept", "--supersede"]) {
    assert.throws(
      () => cli(["--add", "foo", flag, "bar"]),
      (error: unknown) => error instanceof CliUsageError && error.message === `--add cannot be combined with ${flag}`,
      flag,
    );
  }
  assert.equal(rationales().length, 0);
  assert.equal(cli(["--add", "foo", "--", "--propose", "bar"]).code, 0);
  assert.equal(rationales()[0]?.excerpt, "foo --propose bar");
});

test("rocky why --add ... --propose ... exits 2 from the CLI and records nothing", (t) => {
  const { home, repo, rationales } = fixture(t);
  const env: NodeJS.ProcessEnv = { ...process.env, ROCKY_HOME: home };
  delete env.ROCKY_AGENT_SESSION;
  const run = spawnSync(process.execPath, [
    entry, "why", "--add", "foo", "--propose", CLAIM, "--files", "src/cache.ts", "--quote", `src/cache.ts:${QUOTE}`,
  ], { cwd: repo, env, encoding: "utf8" });
  assert.equal(run.status, 2, run.stderr);
  assert.match(run.stderr, /--add cannot be combined with --propose/u);
  assert.equal(rationales().length, 0);
});

test("why --propose rejects bad flag combinations and shapes with exit 2", (t) => {
  const { rationales, cli } = fixture(t);
  const base = ["--propose", CLAIM, "--files", "src/cache.ts", "--quote", `src/cache.ts:${QUOTE}`];
  for (const extra of [["--add", "x"], ["--retire", "rat-1"], ["--accept", "rat-1"], ["--supersede", "a", "b"]]) {
    assert.equal(cli([...base, ...extra]).code, 2, extra.join(" "));
  }
  assert.equal(cli(["--propose", CLAIM, "--quote", `src/cache.ts:${QUOTE}`]).code, 2, "missing --files");
  assert.equal(cli(["--propose", CLAIM, "--files", "src/cache.ts"]).code, 2, "missing --quote");
  assert.equal(cli(["--propose", CLAIM, "--files", "src/cache.ts", "--quote", "no-colon-here"]).code, 2, "quote without path");
  assert.equal(cli(["--propose", "--files", "src/cache.ts", "--quote", `src/cache.ts:${QUOTE}`]).code, 2, "missing claim");
  assert.equal(rationales().length, 0);
});
