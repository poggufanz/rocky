import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, realpathSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { test, type TestContext } from "node:test";
import { fileURLToPath } from "node:url";

import { CliUsageError } from "../commands/cli-args.js";
import { why } from "../commands/dictionary.js";
import { formatSafeDeclineDetail, MAX_PROPOSE_DETAIL_CHARS, PROPOSE_RULE_STDIN_CAP_BYTES, proposeRuleHook } from "../commands/propose-rule.js";
import { listProposalTriageEntries } from "../core/dictionary.js";
import { proposeRuleDisabled, proposeRuleEnabled, proposeRuleEnvOverride } from "../core/mcp-write-input.js";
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
  const hook = (input: unknown, env: NodeJS.ProcessEnv = { ROCKY_HOME: home }) =>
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

test("proposeRuleEnabled is on by default and honors per-tool and MCP write kill switches", (t) => {
  const { home } = fixture(t);
  assert.equal(proposeRuleDisabled({}, home), false);
  assert.equal(proposeRuleEnabled({}, home), true);
  assert.equal(proposeRuleEnabled({ ROCKY_PROPOSE_RULE: "on" }, home), true);
  writeFileSync(join(home, "propose-rule-on"), "");
  assert.equal(proposeRuleEnabled({}, home), true);

  assert.equal(proposeRuleDisabled({ ROCKY_PROPOSE_RULE: "off" }, home), true);
  assert.equal(proposeRuleEnabled({ ROCKY_PROPOSE_RULE: "off" }, home), false);
  assert.equal(proposeRuleEnabled({ ROCKY_PROPOSE_RULE: "on", ROCKY_MCP_WRITE: "off" }, home), false);

  writeFileSync(join(home, "propose-rule-off"), "");
  assert.equal(proposeRuleDisabled({}, home), true);
  assert.equal(proposeRuleEnabled({}, home), false);
  assert.equal(proposeRuleEnabled({ ROCKY_PROPOSE_RULE: "on" }, home), false);
  rmSync(join(home, "propose-rule-off"));
  assert.equal(proposeRuleEnabled({}, home), true);

  writeFileSync(join(home, "mcp-write-off"), "");
  assert.equal(proposeRuleEnabled({}, home), false);
  assert.equal(proposeRuleEnabled({ ROCKY_PROPOSE_RULE: "on" }, home), false);
});

test("proposeRuleEnvOverride reports env locks and returns undefined for local control", () => {
  assert.equal(proposeRuleEnvOverride({}), undefined);
  assert.equal(proposeRuleEnvOverride({ ROCKY_MCP_WRITE: "on" }), undefined);
  assert.equal(proposeRuleEnvOverride({ ROCKY_PROPOSE_RULE: "other" }), undefined);
  assert.equal(proposeRuleEnvOverride({ ROCKY_PROPOSE_RULE: "on" }), true);
  assert.equal(proposeRuleEnvOverride({ ROCKY_PROPOSE_RULE: "off" }), false);
  assert.equal(proposeRuleEnvOverride({ ROCKY_MCP_WRITE: "off" }), false);
  assert.equal(proposeRuleEnvOverride({ ROCKY_MCP_WRITE: "off", ROCKY_PROPOSE_RULE: "on" }), false);
});

test("hook declines when disabled by kill switch and writes nothing", (t) => {
  const { home, memory, hook } = fixture(t);
  assert.deepEqual(hook(payload, { ROCKY_HOME: home, ROCKY_PROPOSE_RULE: "off" }), { recorded: false, reason: "disabled" });
  assert.deepEqual(hook(payload, { ROCKY_HOME: home, ROCKY_PROPOSE_RULE: "on", ROCKY_MCP_WRITE: "off" }), { recorded: false, reason: "disabled" });
  writeFileSync(join(home, "propose-rule-off"), "");
  assert.deepEqual(hook(payload, { ROCKY_HOME: home }), { recorded: false, reason: "disabled" });
  rmSync(join(home, "propose-rule-off"));
  writeFileSync(join(home, "mcp-write-off"), "");
  assert.deepEqual(hook(payload, { ROCKY_HOME: home }), { recorded: false, reason: "disabled" });
  assert.equal(existsSync(memory), false);
});

test("hook records a pointer-only proposal when enabled", (t) => {
  const { repo, memory, rationales, hook } = fixture(t);
  const reply = hook(payload);
  assert.equal(reply.recorded, true);
  assert.equal(typeof reply.id, "string");
  assert.deepEqual(reply.files, ["src/cache.ts"]);
  assert.equal(reply.citations, 1);
  assert.equal(reply.tier, "candidate");
  assert.equal(reply.testAnchored, false);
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
  const { repo, hook } = fixture(t);
  const first = hook(payload);
  assert.equal(first.recorded, true);
  const dup = hook(payload);
  assert.equal(dup.recorded, false);
  assert.equal(dup.reason, "duplicate");
  assert.equal(dup.existingId, first.id);
  assert.equal(typeof dup.detail, "string");
  assert.match(String(dup.detail), /supersedes/u);
  assert.ok(String(dup.detail).length <= MAX_PROPOSE_DETAIL_CHARS);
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
  assert.match(String(unknownSym.detail), /nonexistentHelper\(\)/u);
  assert.equal(String(unknownSym.detail).includes("src/cache.ts"), false, "detail stays path-free");

  // Exact byte count for invalid_claim_bounds.
  const shortClaim = hook({ ...payload, claim: "Uses cacheMaxEntries." });
  assert.equal(shortClaim.reason, "invalid_claim_bounds");
  assert.match(String(shortClaim.detail), /got 21\)/u);
  assert.ok(String(shortClaim.detail).length <= MAX_PROPOSE_DETAIL_CHARS);

  // Exact byte count and quote index for invalid_quotes.
  const shortQuote = hook({ ...payload, quotes: [{ path: "src/cache.ts", text: "size > 2" }] });
  assert.equal(shortQuote.reason, "invalid_quotes");
  assert.match(String(shortQuote.detail), /quote #1/u);
  assert.match(String(shortQuote.detail), /got 8\)/u);

  // quoteIndex for low_specificity on quote vs claim.
  writeFileSync(join(repo, "src", "plain.ts"), "  return value + other;\n", "utf8");
  const lowQuote = hook({
    claim: "The plain.ts helper adds value and other together for cacheMaxEntries math.",
    files: ["src/plain.ts"],
    quotes: [{ path: "src/plain.ts", text: "return value + other;" }],
  });
  assert.equal(lowQuote.reason, "low_specificity");
  assert.match(String(lowQuote.detail), /quote #1/u);
  assert.equal(String(lowQuote.detail).includes("plain.ts"), false);
  assert.match(String(slop.detail), /claim must name/u);
  assert.match(String(slop.detail), /e\.g\. .*shouldRemind/u);
  assert.equal(String(slop.detail).includes("src/cache.ts"), false);

  // Calibrated G7: exclusive claim without a test quote records as candidate with exclusiveWarning: true.
  const exclusive = hook({
    ...payload,
    claim: "Callers invoke shouldRemind only when evaluating cacheMaxEntries eviction thresholds.",
  });
  assert.equal(exclusive.recorded, true);
  assert.equal(exclusive.tier, "candidate");
  assert.equal(exclusive.testAnchored, false);
  assert.equal(exclusive.exclusiveWarning, true);

  // formatSafeDeclineDetail still formats unanchored_exclusive safely if ever constructed directly.
  const exclusiveDetail = formatSafeDeclineDetail({
    ok: false,
    code: "unanchored_exclusive",
    reason: "an exclusive claim needs a quote from a test file",
    matchedQuantifier: "only",
  });
  assert.match(exclusiveDetail, /"only"/u);

  // Secret-shaped or path-shaped unknownSymbol must never be echoed into detail.
  const secretToken = "ghp_0123456789abcdefghijklmnopqrstuvwxyz";
  const secretDetail = formatSafeDeclineDetail({
    ok: false,
    code: "unknown_claim_symbol",
    reason: "claim names code symbol",
    unknownSymbol: `${secretToken}()`,
  });
  assert.equal(secretDetail.includes(secretToken), false);
  assert.equal(secretDetail.includes("ghp_"), false);
  const pathDetail = formatSafeDeclineDetail({
    ok: false,
    code: "unknown_claim_symbol",
    reason: "claim names code symbol",
    unknownSymbol: "/etc/passwd()",
  });
  assert.equal(pathDetail.includes("/etc/passwd"), false);

  // Indexed recovery hints for file/quote failures stay path-free and within MAX_PROPOSE_DETAIL_CHARS.
  const missingFile = hook({ ...payload, files: ["src/cache.ts", "src/missing-secret-name.ts"] });
  assert.equal(missingFile.reason, "invalid_files");
  assert.match(String(missingFile.detail), /file #2/u);
  assert.equal(String(missingFile.detail).includes("missing-secret-name.ts"), false);

  const quotePathMismatch = hook({
    ...payload,
    quotes: [
      { path: "src/cache.ts", text: QUOTE },
      { path: "src/unlisted.ts", text: QUOTE },
    ],
  });
  assert.equal(quotePathMismatch.reason, "invalid_quotes");
  assert.match(String(quotePathMismatch.detail), /quote #2 path must match/u);
  assert.equal(String(quotePathMismatch.detail).includes("unlisted.ts"), false);

  const secretQuote2 = hook({
    ...payload,
    quotes: [
      { path: "src/cache.ts", text: QUOTE },
      { path: "src/cache.ts", text: `const k = "AKIA${"ABCDEFGHIJKLMNOP"}";` },
    ],
  });
  assert.equal(secretQuote2.reason, "secret_in_quote");
  assert.match(String(secretQuote2.detail), /quote #2 contains a secret/u);
  assert.equal(String(secretQuote2.detail).includes("AKIA"), false);

  const tooLargeDetail = formatSafeDeclineDetail({
    ok: false,
    code: "file_too_large",
    reason: "src/huge.ts exceeds limit",
    fileIndex: 2,
  });
  assert.match(tooLargeDetail, /file #2 exceeds/u);
  assert.equal(tooLargeDetail.includes("huge.ts"), false);

  const unsafePathDetail = formatSafeDeclineDetail({
    ok: false,
    code: "unsafe_path",
    reason: "src/link.ts is a symlink",
    fileIndex: 1,
  });
  assert.match(unsafePathDetail, /file #1 must stay inside/u);
  assert.equal(unsafePathDetail.includes("link.ts"), false);
});

test("hook returns tier=test-anchored and testAnchored=true when a test file is cited", (t) => {
  const { repo, hook } = fixture(t);
  writeFileSync(join(repo, "src", "cache-test.ts"), "assert.equal(shouldRemind(21, 10), true);\n", "utf8");
  const reply = hook({
    claim: "The reminder fires only past 2 * cacheMaxEntries so small caches stay quiet.",
    files: ["src/cache.ts", "src/cache-test.ts"],
    quotes: [
      { path: "src/cache.ts", text: QUOTE },
      { path: "src/cache-test.ts", text: "assert.equal(shouldRemind(21, 10), true);" },
    ],
  });
  assert.equal(reply.recorded, true);
  assert.equal(reply.tier, "test-anchored");
  assert.equal(reply.testAnchored, true);
  assert.equal(reply.exclusiveWarning, undefined);
});

test("hook evaluates batch rules per item, recording valid items while reporting per-index declines, intra-batch dedup, and rate limits", (t) => {
  const { repo, rationales, hook } = fixture(t);
  writeFileSync(
    join(repo, "src", "other.ts"),
    "export function computeDigest(seedValue: number): number {\n  return seedValue * 31;\n}\n",
    "utf8",
  );
  const validItem0 = {
    claim: "shouldRemind keeps eviction checks quiet when cache size stays below threshold.",
    files: ["src/cache.ts"],
    quotes: [{ path: "src/cache.ts", text: QUOTE }],
  };
  const invalidItem1 = {
    claim: SLOP,
    files: ["src/cache.ts"],
    quotes: [{ path: "src/cache.ts", text: QUOTE }],
  };
  const validItem2 = {
    claim: "computeDigest multiplies seedValue by 31 for deterministic bucket hashing.",
    files: ["src/other.ts"],
    quotes: [{ path: "src/other.ts", text: "return seedValue * 31;" }],
  };
  const mixed = hook({ rules: [validItem0, invalidItem1, validItem2] });
  const results = mixed.results as Array<Record<string, unknown>>;
  assert.ok(Array.isArray(results) && results.length === 3);
  assert.equal(results[0]!.index, 0);
  assert.equal(results[0]!.recorded, true);
  assert.equal(results[0]!.tier, "candidate");
  assert.equal(results[1]!.index, 1);
  assert.equal(results[1]!.recorded, false);
  assert.equal(results[1]!.reason, "low_specificity");
  assert.match(String(results[1]!.detail), /e\.g\./u);
  assert.equal(results[2]!.index, 2);
  assert.equal(results[2]!.recorded, true);
  assert.equal(rationales().length, 2);

  // Intra-batch deduplication & quote_not_found rejection without aborting valid siblings.
  writeFileSync(
    join(repo, "src", "third.ts"),
    "export const MAX_RETRY_ATTEMPTS = 7;\nexport function retryLimit() { return MAX_RETRY_ATTEMPTS; }\n",
    "utf8",
  );
  const batchDup = hook({
    rules: [
      {
        claim: "retryLimit returns MAX_RETRY_ATTEMPTS so retry loops stay bounded.",
        files: ["src/third.ts"],
        quotes: [{ path: "src/third.ts", text: "export const MAX_RETRY_ATTEMPTS = 7;" }],
      },
      {
        claim: "retryLimit returns MAX_RETRY_ATTEMPTS so retry loops stay bounded.",
        files: ["src/third.ts"],
        quotes: [{ path: "src/third.ts", text: "export const MAX_RETRY_ATTEMPTS = 7;" }],
      },
      {
        claim: "retryLimit enforces MAX_RETRY_ATTEMPTS across retries in third.ts.",
        files: ["src/third.ts"],
        quotes: [{ path: "src/third.ts", text: "not verbatim in third.ts file at all" }],
      },
    ],
  });
  const dupResults = batchDup.results as Array<Record<string, unknown>>;
  assert.equal(dupResults.length, 3);
  assert.equal(dupResults[0]!.recorded, true);
  assert.equal(dupResults[1]!.index, 1);
  assert.equal(dupResults[1]!.recorded, false);
  assert.equal(dupResults[1]!.reason, "duplicate");
  assert.equal(dupResults[1]!.existingId, dupResults[0]!.id);
  assert.equal(dupResults[2]!.index, 2);
  assert.equal(dupResults[2]!.recorded, false);
  assert.equal(dupResults[2]!.reason, "quote_not_found");
  assert.equal(rationales().length, 3);

  // Intra-batch rate limit: fill up to 14 records, then submit a 2-item batch -> item 0 succeeds (15th), item 1 is rate_limited.
  for (let i = 0; i < 11; i += 1) {
    const mod = `src/cap_${i}.ts`;
    writeFileSync(join(repo, mod), `export const CAP_CONST_${i} = ${100 + i};\n`, "utf8");
    const r = hook({
      claim: `CAP_CONST_${i} defines the fixed ceiling for synthetic bucket ${i} validation.`,
      files: [mod],
      quotes: [{ path: mod, text: `export const CAP_CONST_${i} = ${100 + i};` }],
    });
    assert.equal(r.recorded, true, JSON.stringify(r));
  }
  assert.equal(rationales().length, 14);
  writeFileSync(join(repo, "src", "cap_14.ts"), "export const CAP_CONST_14 = 114;\n", "utf8");
  writeFileSync(join(repo, "src", "cap_15.ts"), "export const CAP_CONST_15 = 115;\n", "utf8");
  const cappedBatch = hook({
    rules: [
      {
        claim: "CAP_CONST_14 defines the 15th allowed proposal in the 24-hour window.",
        files: ["src/cap_14.ts"],
        quotes: [{ path: "src/cap_14.ts", text: "export const CAP_CONST_14 = 114;" }],
      },
      {
        claim: "CAP_CONST_15 exceeds the 15-proposal per-repo rate cap within the batch.",
        files: ["src/cap_15.ts"],
        quotes: [{ path: "src/cap_15.ts", text: "export const CAP_CONST_15 = 115;" }],
      },
    ],
  });
  const capResults = cappedBatch.results as Array<Record<string, unknown>>;
  assert.equal(capResults.length, 2);
  assert.equal(capResults[0]!.recorded, true);
  assert.equal(capResults[1]!.index, 1);
  assert.equal(capResults[1]!.recorded, false);
  assert.equal(capResults[1]!.reason, "rate_limited");
  assert.equal(rationales().length, 15);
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

test("why --propose and --proposals say when an exclusive claim has no test quote", (t) => {
  const { rationales, cli } = fixture(t);
  const claim = "shouldRemind must only compare the size with cacheMaxEntries and nothing else.";
  const { code, spoken } = cli(["--propose", claim, "--files", "src/cache.ts", "--quote", `src/cache.ts:${QUOTE}`]);
  assert.equal(code, 0, spoken.join("\n"));
  assert.equal(rationales().length, 1);
  assert.ok(spoken.some((line) => line.includes("exclusive restriction")), spoken.join("\n"));
  const listed = cli(["--proposals"]);
  assert.ok(listed.spoken.some((line) => line.includes("exclusive restriction")), listed.spoken.join("\n"));
  const stdout: string[] = [];
  why(["--proposals", "--json"], { say: () => {}, out: () => {}, stdout: (line) => stdout.push(line) });
  const json = JSON.parse(stdout[0]!) as { pending: Array<{ exclusiveWarning?: boolean }> };
  assert.equal(json.pending[0]?.exclusiveWarning, true);
  for (const line of [...spoken, ...listed.spoken]) assert.deepEqual(validateOutputLine(line), [], line);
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
  for (const flag of ["--propose", "--proposals", "--quote", "--supersedes", "--retire", "--accept", "--supersede"]) {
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
  for (const extra of [["--add", "x"], ["--proposals"], ["--retire", "rat-1"], ["--accept", "rat-1"], ["--supersede", "a", "b"]]) {
    assert.equal(cli([...base, ...extra]).code, 2, extra.join(" "));
  }
  assert.equal(cli(["--propose", CLAIM, "--quote", `src/cache.ts:${QUOTE}`]).code, 2, "missing --files");
  assert.equal(cli(["--propose", CLAIM, "--files", "src/cache.ts"]).code, 2, "missing --quote");
  assert.equal(cli(["--propose", CLAIM, "--files", "src/cache.ts", "--quote", "no-colon-here"]).code, 2, "quote without path");
  assert.equal(cli(["--propose", "--files", "src/cache.ts", "--quote", `src/cache.ts:${QUOTE}`]).code, 2, "missing claim");
  assert.equal(rationales().length, 0);
});

test("why --proposals prints empty state cleanly without writing memory.jsonl", (t) => {
  const { memory, cli } = fixture(t);
  const { code, spoken } = cli(["--proposals"]);
  assert.equal(code, 0);
  assert.deepEqual(spoken, ["No pending proposals or stale rules in this repository."]);
  assert.equal(existsSync(memory), false);
  for (const line of spoken) assert.deepEqual(validateOutputLine(line), [], line);
});

test("listProposalTriageEntries and why --proposals partition, order, filter, and stay read-only", (t) => {
  const { repo, memory, cli } = fixture(t);
  const tsBase = Date.now() - 60_000;
  writeFileSync(join(repo, "src", "cache.test.ts"), "assert.equal(shouldRemind(21, 10), true);\n", "utf8");
  const otherRepo = join(repo, "..", "other-repo");
  mkdirSync(join(otherRepo, "src"), { recursive: true });
  writeFileSync(join(otherRepo, "src", "other.ts"), "export const OTHER = 1;\n", "utf8");

  const records: RationaleRecord[] = [
    // Candidate fresh (older)
    {
      kind: "rationale", id: "r-cand-old", ts: tsBase - 5_000, v: 1, cwd: repo,
      agent: "claude-code", rationale_fidelity: "raw", source: "propose",
      excerpt: "shouldRemind keeps cache threshold aligned with cacheMaxEntries.",
      files: ["src/cache.ts"],
      citations: [{ path: "src/cache.ts", snippetHash: "0".repeat(32), witnessTokens: ["cacheMaxEntries"] }],
    },
    // Candidate fresh (newer)
    {
      kind: "rationale", id: "r-cand-new", ts: tsBase - 1_000, v: 1, cwd: repo,
      agent: "claude-code", rationale_fidelity: "raw", source: "propose",
      excerpt: "OVER_LIMIT_MARKER path stays under .spindle directory.",
      files: ["src/cache.ts"],
      citations: [{ path: "src/cache.ts", snippetHash: "0".repeat(32), witnessTokens: ["OVER_LIMIT_MARKER"] }],
    },
    // Test-anchored (should sort before candidates even though older than r-cand-new)
    {
      kind: "rationale", id: "r-test-1", ts: tsBase - 3_000, v: 1, cwd: repo,
      agent: "claude-code", rationale_fidelity: "raw", source: "propose",
      excerpt: "shouldRemind fires past 2 * cacheMaxEntries per test.",
      files: ["src/cache.ts", "src/cache.test.ts"],
      citations: [
        { path: "src/cache.ts", snippetHash: "0".repeat(32), witnessTokens: ["cacheMaxEntries"] },
        { path: "src/cache.test.ts", snippetHash: "0".repeat(32), witnessTokens: ["shouldRemind"] },
      ],
    },
    // Accepted proposal -> excluded from pending
    {
      kind: "rationale", id: "r-accepted", ts: tsBase - 2_000, v: 1, cwd: repo,
      agent: "claude-code", rationale_fidelity: "raw", source: "propose",
      excerpt: "Accepted proposal stays out of pending queue.",
      files: ["src/cache.ts"],
      citations: [{ path: "src/cache.ts", snippetHash: "0".repeat(32), witnessTokens: ["cacheMaxEntries"] }],
    },
    {
      kind: "rationale", id: "ev-accept", ts: tsBase - 1_500, v: 1, cwd: repo,
      agent: "human", rationale_fidelity: "none", source: "accept", excerpt: "Accepted.", target: "r-accepted",
    },
    // Retired proposal -> excluded
    {
      kind: "rationale", id: "r-retired", ts: tsBase - 2_500, v: 1, cwd: repo,
      agent: "claude-code", rationale_fidelity: "raw", source: "propose",
      excerpt: "Retired proposal stays out of queue.",
      files: ["src/cache.ts"],
      citations: [{ path: "src/cache.ts", snippetHash: "0".repeat(32), witnessTokens: ["cacheMaxEntries"] }],
    },
    {
      kind: "rationale", id: "ev-retire", ts: tsBase - 2_400, v: 1, cwd: repo,
      agent: "human", rationale_fidelity: "none", source: "retire", excerpt: "Retired.", target: "r-retired",
    },
    // Superseded proposal -> excluded
    {
      kind: "rationale", id: "r-superseded", ts: tsBase - 2_600, v: 1, cwd: repo,
      agent: "claude-code", rationale_fidelity: "raw", source: "propose",
      excerpt: "Superseded proposal stays out of queue.",
      files: ["src/cache.ts"],
      citations: [{ path: "src/cache.ts", snippetHash: "0".repeat(32), witnessTokens: ["GONE_TOKEN"] }],
    },
    {
      kind: "rationale", id: "ev-supersede", ts: tsBase - 2_300, v: 1, cwd: repo,
      agent: "human", rationale_fidelity: "none", source: "supersede", excerpt: "Superseded.", target: "r-superseded", supersededBy: "r-cand-new",
    },
    // Promoted proposal -> excluded
    {
      kind: "rationale", id: "r-promoted", ts: tsBase - 2_700, v: 1, cwd: repo,
      agent: "claude-code", rationale_fidelity: "raw", source: "propose",
      excerpt: "Promoted proposal stays out of queue.",
      files: ["src/cache.ts"],
      citations: [{ path: "src/cache.ts", snippetHash: "0".repeat(32), witnessTokens: ["cacheMaxEntries"] }],
    },
    {
      kind: "rationale", id: "ev-promote", ts: tsBase - 2_200, v: 1, cwd: repo,
      agent: "human", rationale_fidelity: "none", source: "promote", excerpt: "Promoted.", target: "r-promoted",
    },
    // Stale rules (newest first)
    {
      kind: "rationale", id: "r-stale-old", ts: tsBase - 9_000, v: 1, cwd: repo,
      agent: "claude-code", rationale_fidelity: "raw", source: "propose",
      excerpt: "Legacy old cache hook removed.",
      files: ["src/cache.ts"],
      citations: [{ path: "src/cache.ts", snippetHash: "0".repeat(32), witnessTokens: ["REMOVED_OLD_SYMBOL"] }],
    },
    {
      kind: "rationale", id: "r-stale-new", ts: tsBase - 4_000, v: 1, cwd: repo,
      agent: "claude-code", rationale_fidelity: "raw", source: "propose",
      excerpt: "Legacy new cache hook removed.",
      files: ["src/cache.ts"],
      citations: [{ path: "src/cache.ts", snippetHash: "0".repeat(32), witnessTokens: ["REMOVED_NEW_SYMBOL"] }],
    },
    // Other repository -> excluded
    {
      kind: "rationale", id: "r-other-repo", ts: tsBase - 500, v: 1, cwd: otherRepo,
      agent: "claude-code", rationale_fidelity: "raw", source: "propose",
      excerpt: "Other repo proposal must not appear.",
      files: ["src/other.ts"],
      citations: [{ path: "src/other.ts", snippetHash: "0".repeat(32), witnessTokens: ["OTHER"] }],
    },
  ];

  const triage = listProposalTriageEntries(records, repo, tsBase, 20);
  assert.deepEqual(triage.pending.map((e) => e.record.id), ["r-test-1", "r-cand-new", "r-cand-old"]);
  assert.deepEqual(triage.stale.map((e) => e.record.id), ["r-stale-new", "r-stale-old"]);

  const limited = listProposalTriageEntries(records, repo, tsBase, 1);
  assert.deepEqual(limited.pending.map((e) => e.record.id), ["r-test-1"]);
  assert.deepEqual(limited.stale.map((e) => e.record.id), ["r-stale-new"]);

  const rawMemory = `${records.map((r) => JSON.stringify(r)).join("\n")}\n`;
  writeFileSync(memory, rawMemory, "utf8");

  const { code, spoken } = cli(["--proposals"]);
  assert.equal(code, 0, spoken.join("\n"));
  assert.equal(readFileSync(memory, "utf8"), rawMemory, "why --proposals must be strictly read-only");
  assert.ok(spoken.includes("Pending proposals in this repository (3):"), spoken.join("\n"));
  assert.ok(spoken.includes("Stale rules hidden from default reads (2):"), spoken.join("\n"));
  assert.ok(spoken.some((l) => l.includes("r-test-1") && l.includes("[test-anchored |") && l.includes("src/cache.ts, src/cache.test.ts")), spoken.join("\n"));
  assert.ok(spoken.some((l) => l.includes("r-stale-new") && l.includes("[candidate | stale]")), spoken.join("\n"));
  assert.ok(spoken.includes("Actions: rocky why --accept <id> | rocky why --retire <id> | rocky invariants --promote <id>"), spoken.join("\n"));
  assert.equal(spoken.some((l) => l.includes("r-other-repo") || l.includes("r-accepted") || l.includes("r-retired") || l.includes("r-superseded") || l.includes("r-promoted")), false);
  for (const line of spoken) assert.deepEqual(validateOutputLine(line), [], line);

  const bounded = cli(["--proposals", "--limit", "1"]);
  assert.equal(bounded.code, 0);
  assert.ok(bounded.spoken.includes("Pending proposals in this repository (1):"));
  assert.ok(bounded.spoken.includes("Stale rules hidden from default reads (1):"));

  // Pending only: --stale explicitly prints the 0-count stale header, plain omits it.
  writeFileSync(memory, `${JSON.stringify(records[0])}\n`, "utf8");
  const pendingOnly = cli(["--proposals"]);
  assert.equal(pendingOnly.code, 0);
  assert.ok(pendingOnly.spoken.includes("Pending proposals in this repository (1):"));
  assert.equal(pendingOnly.spoken.some((l) => l.startsWith("Stale rules hidden")), false);

  const pendingWithStaleFlag = cli(["--proposals", "--stale"]);
  assert.equal(pendingWithStaleFlag.code, 0);
  assert.ok(pendingWithStaleFlag.spoken.includes("Pending proposals in this repository (1):"));
  assert.ok(pendingWithStaleFlag.spoken.includes("Stale rules hidden from default reads (0):"));

  // Usage errors exit 2.
  for (const bad of [["--proposals", "--limit", "0"], ["--proposals", "--limit", "51"], ["--proposals", "--limit", "abc"], ["--proposals", "--offset", "-1"], ["--proposals", "--offset", "501"], ["--proposals", "--offset", "abc"], ["--proposals", "--bogus"], ["--proposals", "extra"], ["--proposals", "--json", "--json"]]) {
    assert.equal(cli(bad).code, 2, bad.join(" "));
  }
});

test("why --proposals --json prints one bounded JSON line, stays read-only, and never leaks citations", (t) => {
  const { home, repo, memory } = fixture(t);
  writeFileSync(join(repo, "src", "cache.test.ts"), "assert.equal(shouldRemind(21, 10), true);\n", "utf8");
  const runJson = (argv: string[]) => {
    process.chdir(repo);
    process.env.ROCKY_HOME = home;
    delete process.env.ROCKY_AGENT_SESSION;
    const stdoutLines: string[] = [];
    const stderrLines: string[] = [];
    const code = why(argv, {
      say: (line) => stderrLines.push(line),
      out: (line) => stderrLines.push(line),
      stdout: (line) => stdoutLines.push(line),
    });
    return { code, stdoutLines, stderrLines };
  };

  // Empty state still emits one valid JSON line and writes nothing.
  const empty = runJson(["--proposals", "--json"]);
  assert.equal(empty.code, 0);
  assert.equal(empty.stderrLines.length, 0);
  assert.equal(empty.stdoutLines.length, 1);
  assert.deepEqual(JSON.parse(empty.stdoutLines[0]!), { v: 1, cwd: repo, pending: [], stale: [] });
  assert.equal(existsSync(memory), false);

  const tsBase = Date.now() - 30_000;
  const longExcerpt = `shouldRemind keeps cache threshold aligned with cacheMaxEntries ${"x".repeat(600)}`;
  const records: RationaleRecord[] = [
    {
      kind: "rationale", id: "r-test-json", ts: tsBase - 2_000, v: 1, cwd: repo,
      agent: "claude-code", rationale_fidelity: "raw", source: "propose",
      excerpt: longExcerpt,
      files: ["src/cache.ts", "src/cache.test.ts"],
      citations: [
        { path: "src/cache.ts", snippetHash: "a".repeat(32), witnessTokens: ["cacheMaxEntries"] },
        { path: "src/cache.test.ts", snippetHash: "b".repeat(32), witnessTokens: ["shouldRemind"] },
      ],
    },
    {
      kind: "rationale", id: "r-stale-json", ts: tsBase - 1_000, v: 1, cwd: repo,
      agent: "claude-code", rationale_fidelity: "raw", source: "propose",
      excerpt: "Legacy cache flag removed.",
      files: ["src/cache.ts"],
      citations: [{ path: "src/cache.ts", snippetHash: "c".repeat(32), witnessTokens: ["MISSING_TOKEN_XYZ"] }],
    },
  ];
  const rawMemory = `${records.map((r) => JSON.stringify(r)).join("\n")}\n`;
  writeFileSync(memory, rawMemory, "utf8");

  const full = runJson(["--proposals", "--stale", "--limit", "10", "--json"]);
  assert.equal(full.code, 0);
  assert.equal(full.stderrLines.length, 0);
  assert.equal(full.stdoutLines.length, 1);
  assert.equal(readFileSync(memory, "utf8"), rawMemory, "why --proposals --json must stay read-only");
  const parsed = JSON.parse(full.stdoutLines[0]!) as {
    v: number;
    cwd: string;
    pending: Array<{ id: string; tier: string; anchorStatus: string; files: string[]; excerpt: string; ts: number }>;
    stale: Array<{ id: string; tier: string; anchorStatus: string; files: string[]; excerpt: string; ts: number }>;
  };
  assert.equal(parsed.v, 1);
  assert.equal(parsed.cwd, repo);
  assert.equal(parsed.pending.length, 1);
  assert.equal(parsed.stale.length, 1);
  assert.deepEqual(Object.keys(parsed.pending[0]!).sort(), ["anchorStatus", "excerpt", "files", "id", "tier", "ts"]);
  assert.equal(parsed.pending[0]!.id, "r-test-json");
  assert.equal(parsed.pending[0]!.tier, "test-anchored");
  assert.equal(parsed.pending[0]!.anchorStatus, "drifted");
  assert.deepEqual(parsed.pending[0]!.files, ["src/cache.ts", "src/cache.test.ts"]);
  assert.ok(Buffer.byteLength(parsed.pending[0]!.excerpt, "utf8") <= 440, "excerpt must be bounded");
  assert.equal(parsed.pending[0]!.ts, tsBase - 2_000);
  assert.equal(full.stdoutLines[0]!.includes("snippetHash"), false, "citations must not leak");
  assert.equal(full.stdoutLines[0]!.includes("return size >"), false, "raw code must not leak");
  assert.equal(parsed.stale[0]!.id, "r-stale-json");
  assert.equal(parsed.stale[0]!.anchorStatus, "stale");

  // --offset paginates past earlier entries cleanly.
  const pageTwo = runJson(["--proposals", "--stale", "--limit", "1", "--offset", "1", "--json"]);
  assert.equal(pageTwo.code, 0);
  const parsedTwo = JSON.parse(pageTwo.stdoutLines[0]!) as { pending: unknown[]; stale: unknown[] };
  assert.deepEqual(parsedTwo.pending, []);
  assert.deepEqual(parsedTwo.stale, []);
});

test("CLI proposals json and human lifecycle commands work when agent session env vars are stripped", (t) => {
  const { home, repo, memory } = fixture(t);
  const git = (...args: string[]) => spawnSync("git", ["-C", repo, ...args], { encoding: "utf8" });
  assert.equal(git("init", "-q").status, 0);
  assert.equal(git("config", "user.email", "t@example.com").status, 0);
  assert.equal(git("config", "user.name", "t").status, 0);

  const tsBase = Date.now() - 10_000;
  const records: RationaleRecord[] = [
    {
      kind: "rationale", id: "r-accept-cli", ts: tsBase - 3_000, v: 1, cwd: repo,
      agent: "claude-code", rationale_fidelity: "raw", source: "propose",
      excerpt: "shouldRemind fires past 2 * cacheMaxEntries.",
      files: ["src/cache.ts"],
      citations: [{ path: "src/cache.ts", snippetHash: "0".repeat(32), witnessTokens: ["cacheMaxEntries"] }],
    },
    {
      kind: "rationale", id: "r-promote-cli", ts: tsBase - 2_000, v: 1, cwd: repo,
      agent: "claude-code", rationale_fidelity: "raw", source: "propose",
      excerpt: "OVER_LIMIT_MARKER stays under .spindle.",
      files: ["src/cache.ts"],
      citations: [{ path: "src/cache.ts", snippetHash: "0".repeat(32), witnessTokens: ["OVER_LIMIT_MARKER"] }],
    },
    {
      kind: "rationale", id: "r-retire-cli", ts: tsBase - 1_000, v: 1, cwd: repo,
      agent: "claude-code", rationale_fidelity: "raw", source: "propose",
      excerpt: "Old removed cache token.",
      files: ["src/cache.ts"],
      citations: [{ path: "src/cache.ts", snippetHash: "0".repeat(32), witnessTokens: ["REMOVED_TOKEN"] }],
    },
  ];
  writeFileSync(memory, `${records.map((r) => JSON.stringify(r)).join("\n")}\n`, "utf8");

  // What rockyd sets for an action a person confirmed in Rocky Desk.
  const humanEnv: NodeJS.ProcessEnv = { ...process.env, ROCKY_HOME: home, ROCKY_DESK_ACTION: "1" };
  delete humanEnv.ROCKY_AGENT_SESSION;
  delete humanEnv.ROCKY_WRAPPED_AGENT;

  const list = spawnSync(process.execPath, [entry, "why", "--proposals", "--stale", "--json"], {
    cwd: repo, env: humanEnv, encoding: "utf8",
  });
  assert.equal(list.status, 0, list.stderr);
  const listed = JSON.parse(list.stdout.trim()) as { v: number; pending: Array<{ id: string }>; stale: Array<{ id: string }> };
  assert.equal(listed.v, 1);
  assert.deepEqual(listed.pending.map((e) => e.id), ["r-promote-cli", "r-accept-cli"]);
  assert.deepEqual(listed.stale.map((e) => e.id), ["r-retire-cli"]);

  const accept = spawnSync(process.execPath, [entry, "why", "--accept", "r-accept-cli"], {
    cwd: repo, env: humanEnv, encoding: "utf8",
  });
  assert.equal(accept.status, 0, accept.stderr);

  const promote = spawnSync(process.execPath, [entry, "invariants", "--promote", "r-promote-cli", "--yes"], {
    cwd: repo, env: humanEnv, encoding: "utf8",
  });
  assert.equal(promote.status, 0, promote.stderr);
  assert.equal(existsSync(join(repo, ".rocky", "invariants.md")), true);

  const retire = spawnSync(process.execPath, [entry, "why", "--retire", "r-retire-cli"], {
    cwd: repo, env: humanEnv, encoding: "utf8",
  });
  assert.equal(retire.status, 0, retire.stderr);

  // Queue is now empty.
  const after = spawnSync(process.execPath, [entry, "why", "--proposals", "--stale", "--json"], {
    cwd: repo, env: humanEnv, encoding: "utf8",
  });
  assert.equal(after.status, 0, after.stderr);
  const afterParsed = JSON.parse(after.stdout.trim()) as { pending: unknown[]; stale: unknown[] };
  assert.deepEqual(afterParsed.pending, []);
  assert.deepEqual(afterParsed.stale, []);
});

test("hook formats actionable plain-comment low_specificity detail and prioritizes quote witnesses in claim hints", (t) => {
  const { repo, hook } = fixture(t);
  writeFileSync(
    join(repo, "src", "serializer.ts"),
    [
      "export function canonicalJson(v: unknown) { return JSON.stringify(v); }",
      "export function redactAttributes(v: unknown) { return v; }",
      "export function computeFrameDigest(v: string) { return v; }",
      "export function serializeAuditFrame(frameDigest: string) {",
      "  // keep this check simple and clear across calls",
      "  return frameDigest.slice(0, 12);",
      "}",
      "",
    ].join("\n"),
    "utf8",
  );

  const commentDecline = hook({
    claim: "serializeAuditFrame keeps frameDigest handling consistent across callers.",
    files: ["src/serializer.ts"],
    quotes: [{ path: "src/serializer.ts", text: "// keep this check simple and clear across calls" }],
  });
  assert.equal(commentDecline.recorded, false);
  assert.equal(commentDecline.reason, "low_specificity");
  assert.match(String(commentDecline.detail), /quote #1 is a plain comment; cite a code line/u);
  assert.equal(String(commentDecline.detail).includes("serializer.ts"), false);

  const claimDecline = hook({
    claim: SLOP,
    files: ["src/serializer.ts"],
    quotes: [{ path: "src/serializer.ts", text: "return frameDigest.slice(0, 12);" }],
  });
  assert.equal(claimDecline.recorded, false);
  assert.equal(claimDecline.reason, "low_specificity");
  assert.match(String(claimDecline.detail), /e\.g\. frameDigest,/u);
});
