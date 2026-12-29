import { strict as assert } from "node:assert";
import { spawnSync } from "node:child_process";
import { mkdtempSync, realpathSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { test, type TestContext } from "node:test";
import type { ExplainRecord, RationaleRecord } from "../core/memory-read.js";

const packageRoot = join(dirname(fileURLToPath(import.meta.url)), "..", "..");
const entry = join(packageRoot, "dist", "index.js");

function isRationale(record: { kind: string }): record is RationaleRecord {
  return record.kind === "rationale";
}

function isExplain(record: { kind: string }): record is ExplainRecord {
  return record.kind === "explain";
}

/** Isolate ROCKY_HOME for one test, restoring the prior value (or absence) after. */
function freshHome(t: TestContext): string {
  const home = realpathSync(mkdtempSync(join(tmpdir(), "rocky-gen-")));
  const previousHome = process.env.ROCKY_HOME;
  t.after(() => {
    if (previousHome === undefined) delete process.env.ROCKY_HOME;
    else process.env.ROCKY_HOME = previousHome;
    rmSync(home, { recursive: true, force: true });
  });
  process.env.ROCKY_HOME = home;
  return home;
}

async function captureStdout(fn: () => Promise<number>): Promise<{ code: number; out: string }> {
  let out = "";
  const original = process.stdout.write;
  process.stdout.write = ((chunk: string | Uint8Array, ...rest: unknown[]) => {
    // Keep Node 18 node:test binary report frames on the real stdout channel.
    if (typeof chunk !== "string") {
      return (original as (...args: unknown[]) => boolean).call(process.stdout, chunk, ...rest);
    }
    out += chunk;
    const callback = rest.find((arg) => typeof arg === "function") as ((error?: Error) => void) | undefined;
    callback?.();
    return true;
  }) as typeof process.stdout.write;
  try {
    return { code: await fn(), out };
  } finally {
    process.stdout.write = original;
  }
}

test("generic agent-event with --rationale writes notify rationale, stdout {}", async (t) => {
  freshHome(t);
  const { agentEvent } = await import("../commands/agent-hook.js");
  const result = await captureStdout(() => agentEvent("generic", {
    rationale: "switched to exponential backoff",
    files: ["src/q.ts"],
  }));
  assert.equal(result.code, 0);
  assert.equal(result.out, "{}");
  const { loadMemory } = await import("../core/memory-read.js");
  const rec = loadMemory().find(isRationale);
  assert.ok(rec, "generic notify writes a rationale record");
  assert.equal(rec?.agent, "generic");
  assert.equal(rec?.source, "notify");
  assert.equal(rec?.rationale_fidelity, "summary");
  assert.equal(rec?.excerpt, "switched to exponential backoff");
});

test("generic agent-event without --rationale still exits 0 with {} and writes nothing", async (t) => {
  freshHome(t);
  const { agentEvent } = await import("../commands/agent-hook.js");
  const result = await captureStdout(() => agentEvent("generic", {}));
  assert.equal(result.code, 0);
  assert.equal(result.out, "{}");
  const { loadMemory } = await import("../core/memory-read.js");
  assert.equal(loadMemory().length, 0, "no --rationale means no rationale record, but still fail-open");
});

test("generic agent-event weak-links to the nearest same-cwd failure within the window", async (t) => {
  freshHome(t);
  const { recordWatchFailure } = await import("../core/memory.js");
  const failure = recordWatchFailure("npm test", 1, "Error: boom");
  const { agentEvent } = await import("../commands/agent-hook.js");
  const { loadMemory, memoryReadMetrics } = await import("../core/memory-read.js");
  const before = memoryReadMetrics();
  const result = await captureStdout(() => agentEvent("generic", {
    rationale: "retrying with backoff",
    git: () => undefined,
  }));
  const after = memoryReadMetrics();
  assert.equal(result.code, 0);
  assert.equal(result.out, "{}");
  assert.equal(after.parses - before.parses + after.cacheHits - before.cacheHits, 2,
    "one snapshot for deduplication and linking, then a fresh read in the write transaction");
  const rec = loadMemory().find(isRationale);
  assert.ok(rec);
  assert.equal(rec?.links?.failureId, failure.id);
});

test("claude-code agent-event with --rationale writes vendor-agent rationale in addition to existing behavior", async (t) => {
  const home = freshHome(t);
  const { agentEvent } = await import("../commands/agent-hook.js");
  const submitPayload = JSON.stringify({
    session_id: "s1",
    prompt_id: "p1",
    hook_event_name: "UserPromptSubmit",
    cwd: "/w",
    prompt: "naikin",
  });
  const result = await captureStdout(() => agentEvent("claude-code", {
    stdin: async () => submitPayload,
    rationale: "explaining the change",
  }));
  assert.equal(result.code, 0);
  assert.equal(result.out, "{}");
  // The additive rationale lane must not displace the vendor payload's own
  // effect: confirm the intent append that applyParsedEvent produces for
  // this UserPromptSubmit payload still landed in the same run.
  const { resolveRockyPaths } = await import("../core/state-paths.js");
  const { readBatch } = await import("../agent/spool.js");
  const paths = resolveRockyPaths({ ROCKY_HOME: home });
  assert.equal(readBatch("claude-code-s1-p1", paths).length, 1, "the vendor payload's own intent append still happened");
  const { loadMemory } = await import("../core/memory-read.js");
  const rec = loadMemory().find(isRationale);
  assert.ok(rec, "a --rationale flag on claude-code writes a notify rationale record too");
  assert.equal(rec?.agent, "claude-code");
  assert.equal(rec?.source, "notify");
});

test("claude-code agent-event with --rationale still writes it when the vendor payload is malformed", async (t) => {
  freshHome(t);
  const { agentEvent } = await import("../commands/agent-hook.js");
  const result = await captureStdout(() => agentEvent("claude-code", {
    stdin: async () => "not json",
    rationale: "the argv reason survives a broken payload",
  }));
  assert.equal(result.code, 0);
  assert.equal(result.out, "{}");
  const { loadMemory } = await import("../core/memory-read.js");
  const rec = loadMemory().find(isRationale);
  assert.ok(rec, "a malformed vendor payload must not suppress the argv-supplied rationale");
  assert.equal(rec?.agent, "claude-code");
  assert.equal(rec?.source, "notify");
});

test("claude-code agent-event with --explain-code and --explain-business writes an explain record joined to a spooled snippet", async (t) => {
  freshHome(t);
  const { spoolPendingSnippet } = await import("../agent/pending-explain.js");
  const spooled = "C:/p/src/a.ts";
  const plain = "C:/p/src/b.ts";
  spoolPendingSnippet(spooled, "const x = 1;");
  const { agentEvent } = await import("../commands/agent-hook.js");
  const result = await captureStdout(() => agentEvent("claude-code", {
    stdin: async () => "",
    explainCode: "why this shape is needed",
    explainBusiness: "what concern this serves",
    files: [spooled, plain],
  }));
  assert.equal(result.code, 0);
  assert.equal(result.out, "{}");
  const { loadMemory } = await import("../core/memory-read.js");
  const records = loadMemory().filter(isExplain);
  assert.equal(records.length, 2, "both listed files get an explain record when both flags are present");
  const withSnippet = records.find((record) => record.path === spooled);
  const withoutSnippet = records.find((record) => record.path === plain);
  assert.equal(withSnippet?.source, "agent:claude-code");
  assert.equal(withSnippet?.code, "why this shape is needed");
  assert.equal(withSnippet?.business, "what concern this serves");
  assert.equal(withSnippet?.snippet, "const x = 1;", "a spooled snippet for that exact path is joined");
  assert.equal(withoutSnippet?.snippet, undefined, "no spooled snippet means no snippet on the record");
});

test("claude-code agent-event with only --explain-code writes no explain record and still exits 0", async (t) => {
  freshHome(t);
  const { agentEvent } = await import("../commands/agent-hook.js");
  const result = await captureStdout(() => agentEvent("claude-code", {
    stdin: async () => "",
    explainCode: "why",
    files: ["C:/p/src/a.ts"],
  }));
  assert.equal(result.code, 0);
  assert.equal(result.out, "{}");
  const { loadMemory } = await import("../core/memory-read.js");
  assert.equal(loadMemory().find(isExplain), undefined, "a half-formed explain flag set writes no explain record");
});

test("claude-code agent-event without --rationale is unchanged: no rationale record written", async (t) => {
  freshHome(t);
  const { agentEvent } = await import("../commands/agent-hook.js");
  const submitPayload = JSON.stringify({
    session_id: "s1",
    prompt_id: "p1",
    hook_event_name: "UserPromptSubmit",
    cwd: "/w",
    prompt: "naikin",
  });
  const result = await captureStdout(() => agentEvent("claude-code", { stdin: async () => submitPayload }));
  assert.equal(result.code, 0);
  assert.equal(result.out, "{}");
  const { loadMemory } = await import("../core/memory-read.js");
  assert.equal(loadMemory().find(isRationale), undefined, "no --rationale means existing behavior is untouched");
});

test("unknown adapter with --rationale present is still rejected at the vendor gate", async (t) => {
  freshHome(t);
  const { agentEvent } = await import("../commands/agent-hook.js");
  const result = await captureStdout(() => agentEvent("cursor", { rationale: "should not be written" }));
  assert.equal(result.code, 0);
  assert.equal(result.out, "{}");
  const { loadMemory } = await import("../core/memory-read.js");
  assert.equal(loadMemory().length, 0, "an unknown adapter never reaches rationale persistence");
});

test("CLI: rocky hook agent-event generic --rationale ... --files ... writes a notify rationale, stdout {}", (t) => {
  const home = realpathSync(mkdtempSync(join(tmpdir(), "rocky-gen-cli-")));
  t.after(() => rmSync(home, { recursive: true, force: true }));
  // Strip NODE_* IPC/channel env before spawning a real grandchild here: this
  // test file is itself a node:test child process, and forwarding the whole
  // environment risks leaking the test runner's own IPC plumbing into the
  // spawned rocky binary rather than a clean CLI invocation.
  const cleanEnv = Object.fromEntries(
    Object.entries(process.env).filter(([key]) => !key.startsWith("NODE_")),
  );
  const result = spawnSync(process.execPath, [
    entry, "hook", "agent-event", "generic",
    "--rationale", "switched to exponential backoff",
    "--files", "src/q.ts,src/r.ts",
  ], {
    cwd: packageRoot,
    env: { ...cleanEnv, ROCKY_HOME: home },
    encoding: "utf8",
    timeout: 30_000,
    windowsHide: true,
  });

  assert.equal(result.error, undefined);
  assert.equal(result.status, 0, result.stderr);
  assert.equal(result.stdout, "{}");
  assert.equal(result.stderr, "");
});

test("generic notify captures the git base anchor without blocking", async (t) => {
  freshHome(t);
  const { agentEvent } = await import("../commands/agent-hook.js");
  const result = await captureStdout(() => agentEvent("generic", {
    rationale: "add approval page",
    files: ["src/a.ts"],
    git: (args: string[]) => (args[0] === "rev-parse" ? "abc123def456" : ""),
  }));
  assert.equal(result.code, 0);
  const { loadMemory } = await import("../core/memory-read.js");
  const rec = loadMemory().find(isRationale);
  assert.ok(rec, "rationale record written");
  assert.equal(rec?.git?.base, "abc123def456");
});

test("generic notify still writes when git is unavailable", async (t) => {
  freshHome(t);
  const { agentEvent } = await import("../commands/agent-hook.js");
  const result = await captureStdout(() => agentEvent("generic", {
    rationale: "add approval page",
    files: ["src/a.ts"],
    git: () => undefined,
  }));
  assert.equal(result.code, 0);
  const { loadMemory } = await import("../core/memory-read.js");
  const rec = loadMemory().find(isRationale);
  assert.ok(rec, "record still written without git");
});

test("generic notify captures and attaches git anchor (base, dirty, snapshot) to explain records", async (t) => {
  freshHome(t);
  const { agentEvent } = await import("../commands/agent-hook.js");
  const result = await captureStdout(() => agentEvent("generic", {
    explainCode: "refactored parsing loop",
    explainBusiness: "faster startup time",
    files: ["src/parser.ts"],
    git: (args: string[]) => {
      if (args[0] === "rev-parse") return "head456";
      if (args[0] === "status") return " M src/parser.ts";
      if (args[0] === "diff") return "@@ -1 +1 @@\n-slow\n+fast";
      return "";
    },
  }));
  assert.equal(result.code, 0);
  assert.equal(result.out, "{}");
  const { loadMemory } = await import("../core/memory-read.js");
  const rec = loadMemory().find(isExplain);
  assert.ok(rec, "explain record written");
  assert.equal(rec?.path, "src/parser.ts");
  assert.equal(rec?.code, "refactored parsing loop");
  assert.equal(rec?.business, "faster startup time");
  assert.deepEqual(rec?.git, {
    base: "head456",
    dirty: true,
    snapshot: "@@ -1 +1 @@\n-slow\n+fast",
  });
});


