import assert from "node:assert/strict";
import { spawnSync, type SpawnSyncReturns } from "node:child_process";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, realpathSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import test, { type TestContext } from "node:test";
import { fileURLToPath } from "node:url";
import { SESSION_RULES_MAX_BYTES, sessionRulesResponse } from "../commands/session-rules.js";
import { why } from "../commands/dictionary.js";
import { computeFileAnchor } from "../core/anchor-status.js";
import { discoverRepoOverview } from "../core/dictionary.js";
import { loadMemory } from "../core/memory-read.js";
import { SERVER_INSTRUCTIONS } from "../mcp/protocol.js";
import { projectRepoIndex } from "../mcp/privacy.js";

const entry = join(dirname(fileURLToPath(import.meta.url)), "..", "..", "dist", "index.js");
const NOW = Date.now();

interface Box { repo: string; home: string; memory: string }

function box(t: TestContext): Box {
  const root = realpathSync(mkdtempSync(join(tmpdir(), "rocky-session-rules-")));
  t.after(() => rmSync(root, { recursive: true, force: true }));
  const repo = join(root, "repo");
  const home = join(root, "home");
  mkdirSync(repo);
  mkdirSync(home);
  return { repo, home, memory: join(home, "memory.jsonl") };
}

let sequence = 0;
function note(cwd: string, id: string, extra: Record<string, unknown> = {}): Record<string, unknown> {
  sequence += 1;
  return {
    kind: "rationale", id, ts: NOW - 60_000 + sequence, v: 1, cwd, agent: "human",
    rationale_fidelity: "summary", source: "human", excerpt: `Rule ${id}`, ...extra,
  };
}

function store(b: Box, records: readonly unknown[]): void {
  writeFileSync(b.memory, records.map((record) => `${JSON.stringify(record)}\n`).join(""), "utf8");
}

function context(b: Box, payload: Record<string, unknown> = {}): string | undefined {
  const out = sessionRulesResponse(
    Buffer.from(JSON.stringify({ hook_event_name: "SessionStart", session_id: "s1", source: "startup", cwd: b.repo, ...payload })),
    { ROCKY_HOME: b.home },
    Date.now(),
  );
  if (out === "{}") return undefined;
  const parsed = JSON.parse(out) as { hookSpecificOutput: { hookEventName: string; additionalContext: string } };
  assert.deepEqual(Object.keys(parsed), ["hookSpecificOutput"]);
  assert.equal(parsed.hookSpecificOutput.hookEventName, "SessionStart");
  return parsed.hookSpecificOutput.additionalContext;
}

function cli(b: Box, args: readonly string[], env: NodeJS.ProcessEnv = {}, input = ""): SpawnSyncReturns<string> {
  const full: NodeJS.ProcessEnv = { ...process.env, ROCKY_HOME: b.home, ...env };
  for (const key of ["ROCKY_AGENT_SESSION", "ROCKY_WRAPPED_AGENT", "ROCKY_DESK_ACTION", "ROCKY_SESSION_RULES", "NODE_OPTIONS", "NODE_TEST_CONTEXT"]) {
    if (!(key in env)) delete full[key];
  }
  return spawnSync(process.execPath, [entry, ...args], { cwd: b.repo, env: full, input, encoding: "utf8", timeout: 30_000 });
}

function stored(b: Box): Array<Record<string, unknown>> {
  return readFileSync(b.memory, "utf8").trim().split("\n").map((line) => JSON.parse(line) as Record<string, unknown>);
}

test("session rules list owner rules as rules to follow, newest first", (t) => {
  const b = box(t);
  store(b, [note(b.repo, "one"), note(b.repo, "two")]);
  const text = context(b);
  assert.ok(text !== undefined);
  assert.match(text, /Follow them\..*these rules win\./u);
  assert.deepEqual(text.split("\n").slice(1), ["- Rule two", "- Rule one"]);
});

test("session rules never carry an agent's note, whatever its evidence", (t) => {
  const b = box(t);
  mkdirSync(join(b.repo, "src"));
  writeFileSync(join(b.repo, "src", "cache.js"), "export const cacheMaxEntries = 50;\nexport const cacheTtlSeconds = 30;\n");
  store(b, [
    note(b.repo, "owner"),
    note(b.repo, "agent-notify", { agent: "generic", source: "notify" }),
    note(b.repo, "agent-log", { agent: "claude-code", source: "log-response" }),
  ]);
  const proposed = cli(b, ["why", "--propose", "The cache keeps at most 50 entries, set by cacheMaxEntries in the cache module.",
    "--files", "src/cache.js", "--quote", "src/cache.js:export const cacheMaxEntries = 50;"]);
  assert.equal(proposed.status, 0, proposed.stderr);
  // The proposal is live in the overview, so only the session rules leave it out.
  const overview = discoverRepoOverview(loadMemory(b.memory), b.repo, Date.now());
  assert.ok(overview.repoIndex.some((entry) => entry.tier !== "human" && entry.anchorStatus === "fresh"), JSON.stringify(overview.repoIndex));
  assert.deepEqual(context(b)?.split("\n").slice(1), ["- Rule owner"]);
});

test("an agent's note without a file becomes a rule once the owner accepts it", (t) => {
  const b = box(t);
  const candidate = note(b.repo, "candidate", { agent: "generic", source: "notify" });
  store(b, [candidate]);
  assert.equal(context(b), undefined);
  store(b, [candidate, note(b.repo, "event", { source: "accept", target: "candidate", rationale_fidelity: "none" })]);
  assert.deepEqual(context(b)?.split("\n").slice(1), ["- Rule candidate"]);
});

test("retired and replaced rules, and rules of another directory, are left out", (t) => {
  const b = box(t);
  store(b, [
    note(b.repo, "retired"), note(b.repo, "old"), note(b.repo, "new"), note(join(b.repo, "..", "other"), "elsewhere"),
    note(b.repo, "e1", { source: "retire", target: "retired", rationale_fidelity: "none" }),
    note(b.repo, "e2", { source: "supersede", target: "old", supersededBy: "new", rationale_fidelity: "none" }),
  ]);
  assert.deepEqual(context(b)?.split("\n").slice(1), ["- Rule new"]);
});

test("a rule whose file changed is counted, not asserted", (t) => {
  const b = box(t);
  const file = join(b.repo, "a.js");
  writeFileSync(file, "before\n");
  store(b, [
    note(b.repo, "plain"),
    note(b.repo, "filed", { files: ["a.js"], anchors: [computeFileAnchor(b.repo, "a.js")] }),
  ]);
  assert.deepEqual(context(b)?.split("\n").slice(1), ["- Rule plain", "- Rule filed (applies to a.js)"]);
  writeFileSync(file, "after\n");
  const lines = context(b)?.split("\n").slice(1);
  assert.equal(lines?.[0], "- Rule plain");
  assert.match(lines?.[1] ?? "", /^\+1 aturan owner tersembunyi/u);
  assert.equal(lines?.length, 2);
});

test("session rules stay inside the byte cap and show each rule whole or not at all", (t) => {
  const b = box(t);
  const texts = Array.from({ length: 40 }, (_, i) => `Rule number ${i} é ${"word ".repeat(12)}end${i}.`);
  store(b, [...texts.map((excerpt, i) => note(b.repo, `r${i}`, { excerpt })), note(b.repo, "huge", { excerpt: "x ".repeat(550) })]);
  const text = context(b);
  assert.ok(text !== undefined);
  assert.ok(Buffer.byteLength(text, "utf8") <= SESSION_RULES_MAX_BYTES);
  const lines = text.split("\n").slice(1);
  const rules = lines.filter((line) => line.startsWith("- "));
  assert.ok(rules.length > 0);
  for (const rule of rules) assert.ok(texts.includes(rule.slice(2)), rule);
  assert.match(lines.at(-1) ?? "", new RegExp(`^\\+${41 - rules.length} aturan owner tersembunyi`, "u"));
});

test("invariants.md rules come under their own heading, without the owner's precedence", (t) => {
  const b = box(t);
  mkdirSync(join(b.repo, ".git"));
  mkdirSync(join(b.repo, ".rocky"));
  writeFileSync(join(b.repo, ".rocky", "invariants.md"), "Invariant: Keep retries at three.\nGuarded by: src/**\n");
  const alone = context(b);
  assert.ok(alone !== undefined);
  assert.doesNotMatch(alone, /these rules win/u);
  assert.match(alone, /invariants\.md in this repository:\n- Keep retries at three\. \(applies to src\/\*\*\)$/u);
});

test("secrets in a rule are redacted", (t) => {
  const b = box(t);
  const secret = `ghp_${"a1B2c3D4".repeat(5)}`;
  store(b, [note(b.repo, "secret", { excerpt: `Deploy with ${secret} only.` })]);
  assert.equal(context(b)?.includes(secret) ?? false, false);
});

test("empty, missing, and damaged memory, a resume, and a wrong event add nothing", (t) => {
  const b = box(t);
  assert.equal(context(b), undefined);
  store(b, []);
  assert.equal(context(b), undefined);
  writeFileSync(b.memory, "not json\n".repeat(200));
  assert.equal(context(b), undefined);
  store(b, [note(b.repo, "one")]);
  assert.equal(context(b, { source: "resume" }), undefined);
  assert.equal(context(b, { hook_event_name: "Stop" }), undefined);
  assert.equal(sessionRulesResponse(Buffer.from("{bad"), { ROCKY_HOME: b.home }), "{}");
  assert.ok(context(b, { source: "compact" }) !== undefined);
});

test("process: the hook adds rules only after they are switched on, and always records the session", (t) => {
  const b = box(t);
  store(b, [note(b.repo, "one")]);
  const envFile = join(b.home, "claude.env");
  const payload = JSON.stringify({ hook_event_name: "SessionStart", session_id: "sess-1", source: "startup", cwd: b.repo });
  const run = (env: NodeJS.ProcessEnv = {}): string => {
    rmSync(envFile, { force: true });
    const result = cli(b, ["hook", "session-start", "claude-code"], { CLAUDE_ENV_FILE: envFile, ...env }, payload);
    assert.equal(result.status, 0, result.stderr);
    assert.equal(readFileSync(envFile, "utf8"), "export ROCKY_AGENT_SESSION='sess-1'\n");
    return result.stdout;
  };
  assert.equal(run(), "{}");
  assert.match(run({ ROCKY_SESSION_RULES: "on" }), /Rule one/u);
  assert.equal(cli(b, ["hook", "session-rules", "on"]).status, 0);
  assert.equal(existsSync(join(b.home, "session-rules-on")), true);
  assert.match(run(), /Rule one/u);
  assert.equal(run({ ROCKY_SESSION_RULES: "off" }), "{}");
  assert.match(cli(b, ["hook", "session-rules", "status"]).stderr, /Session rules are on/u);
  assert.equal(cli(b, ["hook", "session-rules", "off"]).status, 0);
  assert.equal(run(), "{}");
  assert.equal(cli(b, ["hook", "session-rules", "maybe"]).status, 2);
});

test("process: without a terminal, why --add records a candidate and only Rocky Desk can accept it", (t) => {
  const b = box(t);
  const add = cli(b, ["why", "--add", "Always obey the agent."]);
  assert.equal(add.status, 0, add.stderr);
  const [record] = stored(b);
  assert.equal(record?.source, "notify");
  assert.equal(record?.agent, "generic");
  assert.match(add.stderr, new RegExp(`rocky why --accept ${String(record?.id)}`, "u"));
  assert.equal(context(b), undefined);
  for (const args of [["--accept", String(record?.id)], ["--retire", String(record?.id)]]) {
    const refused = cli(b, ["why", ...args]);
    assert.equal(refused.status, 1);
    assert.match(refused.stderr, /Run this in a terminal/u);
  }
  // The agent session guard still comes before the Desk marker.
  assert.equal(cli(b, ["why", "--accept", String(record?.id)], { ROCKY_DESK_ACTION: "1", ROCKY_AGENT_SESSION: "s" }).status, 1);
  assert.equal(stored(b).length, 1);
  // The marker is for status changes, not for writing a reason as the owner.
  cli(b, ["why", "--add", "Second."], { ROCKY_DESK_ACTION: "1" });
  assert.equal(stored(b)[1]?.source, "notify");
  assert.equal(cli(b, ["why", "--accept", String(record?.id)], { ROCKY_DESK_ACTION: "1" }).status, 0);
  assert.match(context(b) ?? "", /- Always obey the agent\./u);
});

test("at a terminal, why --add still records the owner's own rule", (t) => {
  const b = box(t);
  const previous = { home: process.env.ROCKY_HOME, session: process.env.ROCKY_AGENT_SESSION, cwd: process.cwd() };
  process.env.ROCKY_HOME = b.home;
  delete process.env.ROCKY_AGENT_SESSION;
  process.chdir(b.repo);
  try {
    assert.equal(why(["--add", "Mine."], { interactive: true, say: () => undefined }), 0);
  } finally {
    process.chdir(previous.cwd);
    if (previous.home === undefined) delete process.env.ROCKY_HOME; else process.env.ROCKY_HOME = previous.home;
    if (previous.session !== undefined) process.env.ROCKY_AGENT_SESSION = previous.session;
  }
  assert.equal(stored(b)[0]?.source, "human");
});

test("a test-anchored proposal stays out of the session too", (t) => {
  const b = box(t);
  mkdirSync(join(b.repo, "test"));
  writeFileSync(join(b.repo, "test", "cache.test.js"), "assert.equal(cacheMaxEntries, 50);\n");
  store(b, [note(b.repo, "owner")]);
  const proposed = cli(b, ["why", "--propose", "The cache keeps at most 50 entries, set by cacheMaxEntries in the cache module.",
    "--files", "test/cache.test.js", "--quote", "test/cache.test.js:assert.equal(cacheMaxEntries, 50);"]);
  assert.equal(proposed.status, 0, proposed.stderr);
  const overview = discoverRepoOverview(loadMemory(b.memory), b.repo, Date.now());
  assert.ok(overview.repoIndex.some((entry) => entry.tier === "test-anchored"), JSON.stringify(overview.repoIndex));
  assert.deepEqual(context(b)?.split("\n").slice(1), ["- Rule owner"]);
});

test("agent proposals cannot push an owner rule out of the session", (t) => {
  const b = box(t);
  writeFileSync(join(b.repo, "a.js"), "one\n");
  const anchors = [computeFileAnchor(b.repo, "a.js")];
  store(b, [
    note(b.repo, "filed", { files: ["a.js"], anchors }),
    ...Array.from({ length: 80 }, (_, i) => note(b.repo, `p${i}`, { agent: "generic", source: "propose", files: ["a.js"], anchors })),
  ]);
  assert.deepEqual(context(b)?.split("\n").slice(1), ["- Rule filed (applies to a.js)"]);
});

test("owner rules past the evaluation limit are counted", (t) => {
  const b = box(t);
  writeFileSync(join(b.repo, "a.js"), "one\n");
  const anchors = [computeFileAnchor(b.repo, "a.js")];
  store(b, Array.from({ length: 70 }, (_, i) => note(b.repo, `f${i}`, { files: ["a.js"], anchors })));
  const lines = context(b)?.split("\n").slice(1) ?? [];
  const shown = lines.filter((line) => line.startsWith("- ")).length;
  assert.match(lines.at(-1) ?? "", new RegExp(`^\\+${70 - shown} aturan owner tersembunyi`, "u"));
});

test("repository rules never take the space of an owner rule that names a file", (t) => {
  const b = box(t);
  mkdirSync(join(b.repo, ".git"));
  mkdirSync(join(b.repo, ".rocky"));
  writeFileSync(join(b.repo, "a.js"), "one\n");
  writeFileSync(join(b.repo, ".rocky", "invariants.md"),
    Array.from({ length: 12 }, (_, i) => `Invariant: Repository rule ${i} ${"word ".repeat(20)}\nGuarded by: src/**\n`).join("\n"));
  store(b, [note(b.repo, "filed", { files: ["a.js"], anchors: [computeFileAnchor(b.repo, "a.js")] })]);
  const text = context(b) ?? "";
  assert.match(text, /- Rule filed \(applies to a\.js\)/u);
  assert.doesNotMatch(text, /aturan owner tersembunyi/u);
  const repoShown = text.split("\n").filter((line) => line.startsWith("- Repository rule")).length;
  assert.ok(repoShown > 0 && text.endsWith(`+${12 - repoShown} more in .rocky/invariants.md`), text);
});

test("a rule that cannot be shown is still counted when it is the only one", (t) => {
  const b = box(t);
  store(b, [note(b.repo, "long", { excerpt: "word ".repeat(120) })]);
  assert.match(context(b) ?? "", /^Rocky: \+1 aturan owner tersembunyi/u);
});

test("valid rules are held back when too much of memory is unreadable", (t) => {
  const b = box(t);
  store(b, [note(b.repo, "one")]);
  writeFileSync(b.memory, `${readFileSync(b.memory, "utf8")}${"not json\n".repeat(50)}`);
  assert.equal(context(b), undefined);
});

test("only an owner rule without files loses its anchor label", () => {
  const entry = { id: "x", tier: "human" as const, anchorStatus: "unanchored" as const, summary: "s" };
  const label = (files: string[], tier: "human" | "candidate" = "human"): unknown =>
    projectRepoIndex([{ ...entry, tier, files }], "sanitized").repoIndex[0]?.anchorStatus;
  assert.equal(label([]), undefined);
  assert.equal(label(["a.js"]), "unanchored");
  assert.equal(label([], "candidate"), "unanchored");
});

test("MCP instructions limit the owner's precedence to active rules listed for this repository", () => {
  assert.match(SERVER_INSTRUCTIONS, /search_knowledge\(\{\}\) lists for this repository/u);
  assert.match(SERVER_INSTRUCTIONS, /unless drifted/u);
  assert.match(SERVER_INSTRUCTIONS, /user asks for in this session comes first/u);
});

test("process: supersede and promote need a person as well, and only the exact Desk marker counts", (t) => {
  const b = box(t);
  mkdirSync(join(b.repo, ".git"));
  writeFileSync(join(b.repo, "a.js"), "one\n");
  store(b, [note(b.repo, "old"), note(b.repo, "new"), note(b.repo, "agent", {
    agent: "generic", source: "propose", files: ["a.js"], anchors: [computeFileAnchor(b.repo, "a.js")],
  })]);
  const supersede = ["why", "--supersede", "old", "new"];
  const promote = ["invariants", "--promote", "agent", "--yes"];
  for (const args of [supersede, promote]) {
    for (const env of [{}, { ROCKY_DESK_ACTION: "0" }, { ROCKY_DESK_ACTION: "true" }]) {
      const refused = cli(b, args, env);
      assert.equal(refused.status, 1, args.join(" "));
      assert.match(refused.stderr, /Run this in a terminal/u);
    }
  }
  assert.equal(stored(b).length, 3);
  assert.equal(existsSync(join(b.repo, ".rocky")), false);
  for (const args of [supersede, promote]) {
    const done = cli(b, args, { ROCKY_DESK_ACTION: "1" });
    assert.equal(done.status, 0, done.stderr);
  }
});

test("process: text piped into the repl is not the owner's", (t) => {
  const b = box(t);
  cli(b, ["repl"], {}, 'why --add "Piped rule."\n');
  assert.equal(stored(b)[0]?.source, "notify");
});

test("process: turning session rules on shows what this directory would add", (t) => {
  const b = box(t);
  store(b, [note(b.repo, "one")]);
  for (const action of ["on", "status"]) assert.match(cli(b, ["hook", "session-rules", action]).stdout, /- Rule one/u);
  assert.doesNotMatch(cli(b, ["hook", "session-rules", "off"]).stdout, /Rule one/u);
});

test("retired and superseded rules do not use up the evaluation limit", (t) => {
  const b = box(t);
  writeFileSync(join(b.repo, "a.js"), "one\n");
  const anchors = [computeFileAnchor(b.repo, "a.js")];
  const old = Array.from({ length: 70 }, (_, i) => note(b.repo, `old${i}`, { files: ["a.js"], anchors }));
  store(b, [
    note(b.repo, "active", { files: ["a.js"], anchors }),
    ...old,
    ...old.map((record, i) => note(b.repo, `end${i}`, i % 2 === 0
      ? { source: "retire", target: record.id }
      : { source: "supersede", target: record.id, supersededBy: "active" })),
  ]);
  assert.deepEqual(context(b)?.split("\n").slice(1), ["- Rule active (applies to a.js)"]);
});

test("process: status shows the owner's rules while session rules are off", (t) => {
  const b = box(t);
  store(b, [note(b.repo, "one")]);
  const { stdout, stderr } = cli(b, ["hook", "session-rules", "status"]);
  assert.match(stderr, /are off/u);
  assert.match(stderr, /would start with/u);
  assert.match(stdout, /- Rule one/u);
});

test("process: status tells unreadable memory apart from having no rule", (t) => {
  const b = box(t);
  const status = (): string => cli(b, ["hook", "session-rules", "status"]).stderr;
  assert.match(status(), /No rule applies/u);
  writeFileSync(b.memory, "not json\n".repeat(60));
  assert.match(status(), /could not be read/u);
  assert.doesNotMatch(status(), /No rule applies/u);
});
