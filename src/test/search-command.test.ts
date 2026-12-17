import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { mkdirSync, mkdtempSync, realpathSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";
import { parseSearchArgs, searchCommand } from "../commands/search.js";
import type { MemoryCoverage, MemoryRecord } from "../core/memory-read.js";
import { validateOutputLine } from "../ui/phrases.js";

const packageRoot = join(dirname(fileURLToPath(import.meta.url)), "..", "..");
const cli = join(packageRoot, "dist", "index.js");

test("parseSearchArgs parses flags, -- terminator, and rejects invalid options", () => {
  assert.deepEqual(parseSearchArgs(["endraw", "verbatim"]), { query: "endraw verbatim", limit: 5 });
  assert.deepEqual(parseSearchArgs(["--kind", "rationale", "--limit", "3", "cache", "adapter"]), {
    query: "cache adapter",
    kind: "rationale",
    limit: 3,
  });
  assert.deepEqual(parseSearchArgs(["--", "--kind", "foo"]), { query: "--kind foo", limit: 5 });

  for (const bad of [
    ["--kind"],
    ["--kind", "unknown", "q"],
    ["--kind", "rationale", "--kind", "failure", "q"],
    ["--limit", "0", "q"],
    ["--limit", "21", "q"],
    ["--limit", "abc", "q"],
    ["--unknown", "q"],
    ["q", "--kind", "rationale"],
  ]) {
    assert.throws(() => parseSearchArgs(bad), bad.join(" "));
  }
});

test("searchCommand finds file-scoped rationales and failures in noisy multi-record memory", () => {
  const now = 1_796_440_000_000;
  const records: MemoryRecord[] = [];
  // Seed 25 unrelated distractor rationales and failures
  for (let i = 0; i < 15; i += 1) {
    records.push({
      kind: "rationale",
      id: `r-noise-${i}`,
      ts: now - (i + 10) * 60_000,
      v: 1,
      cwd: "/repo",
      agent: "human",
      rationale_fidelity: "summary",
      source: "human",
      excerpt: `Unrelated helper module ${i} formats CLI table columns and pagination widths cleanly.`,
      files: [`src/util/helper-${i}.ts`],
    });
  }
  for (let i = 0; i < 10; i += 1) {
    records.push({
      kind: "failure",
      id: `f-noise-${i}`,
      ts: now - (i + 20) * 60_000,
      cwd: "/repo",
      cmd: "npm test",
      exitCode: 1,
      fingerprint: `000000000000000${i}`,
      fingerprintV: 2,
      signature: [`error in widget ${i}`],
      excerpt: `Error: widget ${i} failed`,
    });
  }
  // Target rationale + target failure
  records.push({
    kind: "rationale",
    id: "r-target",
    ts: now - 5 * 60_000,
    v: 1,
    cwd: "/repo",
    agent: "human",
    rationale_fidelity: "summary",
    source: "human",
    excerpt: "FileLoader stores in-flight async parses as Promises directly in the configured cache adapter; sync reads ignore Promise entries.",
    files: ["src/fs/loader.ts"],
  });
  records.push({
    kind: "failure",
    id: "f-target",
    ts: now - 2 * 60_000,
    cwd: "/repo",
    cmd: "npm test",
    exitCode: 2,
    fingerprint: "abcdef0123456789",
    fingerprintV: 2,
    signature: ["src<path> error ts#: variable 'pending' is used before being assigned."],
    excerpt: "src/fs/loader.ts(144,76): error TS2454: Variable 'pending' is used before being assigned.",
  });

  const said: string[] = [];
  const heads: string[] = [];
  const outs: string[] = [];
  const code = searchCommand(["cache", "adapter"], {
    load: () => ({ records }),
    say: (line) => said.push(line),
    head: (line) => heads.push(line),
    out: (line) => outs.push(line),
    now,
  });

  assert.equal(code, 0);
  assert.equal(said.length, 1);
  assert.match(said[0]!, /^Found \d+ match/);
  assert.deepEqual(validateOutputLine(said[0]!), []);
  assert.ok(heads[0]!.startsWith("1. [rationale] "));
  assert.ok(heads[0]!.includes("cache adapter"));
  assert.ok(outs[0]!.includes("files: src/fs/loader.ts"));

  // Kind filter narrows cleanly to failure records
  const failHeads: string[] = [];
  const failCode = searchCommand(["--kind", "failure", "--limit", "2", "TS2454"], {
    load: () => ({ records }),
    say: () => undefined,
    head: (line) => failHeads.push(line),
    out: () => undefined,
    now,
  });
  assert.equal(failCode, 0);
  assert.equal(failHeads.length, 1);
  assert.ok(failHeads[0]!.startsWith("1. [failure] "));
  assert.ok(failHeads[0]!.includes("TS2454"));
});

test("searchCommand handles empty memory, misses, incomplete coverage, and hostile text safely", () => {
  const now = 1_796_440_000_000;
  const emptySaid: string[] = [];
  assert.equal(
    searchCommand(["anything"], {
      load: () => ({ records: [] }),
      say: (line) => emptySaid.push(line),
      out: () => undefined,
      now,
    }),
    0,
  );
  assert.deepEqual(emptySaid, ["Memory is empty. No records stored yet."]);
  assert.deepEqual(validateOutputLine(emptySaid[0]!), []);

  // Incomplete coverage miss must never claim proof of absence
  const incompleteCoverage: MemoryCoverage = {
    version: 1,
    scanned: 100,
    skipped: 2,
    truncated: 5,
    complete: false,
    bytesScanned: 1024,
    bytesTotal: 2048,
    reason: "record-cap",
  };
  const partialSaid: string[] = [];
  const partialOut: string[] = [];
  assert.equal(
    searchCommand(["missingword"], {
      load: () => ({ records: [], coverage: incompleteCoverage }),
      say: (line) => partialSaid.push(line),
      out: (line) => partialOut.push(line),
      now,
    }),
    1,
  );
  assert.ok(partialSaid[0]!.includes("coverage is incomplete"));
  assert.deepEqual(validateOutputLine(partialSaid[0]!), []);
  assert.ok(partialOut.length >= 1);

  // Hostile ANSI, bidi, and question marks are stripped cleanly
  const hostileHeads: string[] = [];
  assert.equal(
    searchCommand(["danger"], {
      load: () => ({
        records: [{
          kind: "rationale",
          id: "r-hostile",
          ts: now - 10_000,
          v: 1,
          cwd: "/repo",
          agent: "human",
          rationale_fidelity: "summary",
          source: "human",
          excerpt: "\u001b[31mdanger\u001b[0m \u202eoverride? yes?",
          files: ["src/safe.ts"],
        }],
      }),
      say: () => undefined,
      head: (line) => hostileHeads.push(line),
      out: () => undefined,
      now,
    }),
    0,
  );
  assert.equal(hostileHeads.length, 1);
  assert.doesNotMatch(hostileHeads[0]!, /\u001b|\u202e|\?/u);
});

test("rocky search CLI subprocess finds rationale without stdout pollution", (t) => {
  const root = realpathSync.native(mkdtempSync(join(tmpdir(), "rocky-search-cli-")));
  t.after(() => rmSync(root, { recursive: true, force: true }));
  const home = join(root, "rocky-home");
  const cwd = join(root, "work");
  mkdirSync(home, { recursive: true });
  mkdirSync(cwd, { recursive: true });

  const env: NodeJS.ProcessEnv = { ...process.env, ROCKY_HOME: home };
  delete env.NODE_OPTIONS;
  delete env.NODE_TEST_CONTEXT;

  const add = spawnSync(
    process.execPath,
    [cli, "why", "--add", "--files", "src/tokens/tokenize.ts", "Raw blocks keep inner text verbatim; endraw trim markers only trim outside."],
    { cwd, env, encoding: "utf8" },
  );
  assert.equal(add.status, 0, add.stderr);

  const search = spawnSync(process.execPath, [cli, "search", "endraw", "verbatim"], {
    cwd,
    env,
    encoding: "utf8",
  });
  assert.equal(search.status, 0, search.stderr);
  assert.equal(search.stdout, "", "rocky search must write only to stderr");
  assert.match(search.stderr, /rocky: Found 1 match in memory\./);
  assert.match(search.stderr, /\[rationale\]/);
  assert.match(search.stderr, /src\/tokens\/tokenize\.ts/);

  const searchJson = spawnSync(
    process.execPath,
    [cli, "search", "--cwd", cwd, "--since", "1h", "--limit", "1", "--json", "endraw", "verbatim"],
    { cwd, env, encoding: "utf8" },
  );
  assert.equal(searchJson.status, 0, searchJson.stderr);
  assert.equal(searchJson.stderr, "", "rocky search --json must not write human prose to stderr");
  assert.doesNotMatch(searchJson.stdout, /\u001b/u);
  const items = JSON.parse(searchJson.stdout) as Array<{ kind: string; snippet: string }>;
  assert.equal(items.length, 1);
  assert.equal(items[0]!.kind, "rationale");
  assert.match(items[0]!.snippet, /endraw/);
});

test("parseSearchArgs parses shared filter flags and rejects invalid values", () => {
  const now = Date.UTC(2026, 4, 15, 12, 0, 0);
  assert.deepEqual(
    parseSearchArgs(
      ["--cwd", "/repo", "--exit", "2", "--after", "2d", "--before", "1h", "--limit", "4", "--json", "cache"],
      now,
    ),
    {
      query: "cache",
      limit: 4,
      cwd: "/repo",
      exit: 2,
      after: now - 2 * 86_400_000,
      before: now - 3_600_000,
      json: true,
    },
  );

  for (const bad of [
    ["--limit", "-5", "q"],
    ["--exit", "abc", "q"],
    ["--since", "2026-02-30", "q"],
    ["--after", "not-a-date", "q"],
    ["--before", "0h", "q"],
    ["--after", "2026-05-10", "--before", "2026-05-01", "q"],
    ["--cwd", "", "q"],
    ["q", "--json"],
  ]) {
    assert.throws(() => parseSearchArgs(bad, now), bad.join(" "));
  }
});

test("searchCommand filters by --cwd, --exit, --after/--before and emits redacted ANSI-free --json", () => {
  const now = 1_796_440_000_000;
  const records: MemoryRecord[] = [
    {
      kind: "rationale",
      id: "r-no-exit",
      ts: now - 5 * 60_000,
      v: 1,
      cwd: "/repo-a",
      agent: "human",
      rationale_fidelity: "summary",
      source: "human",
      excerpt: "Cache adapter note without exitCode.",
      files: ["src/cache.ts"],
    },
    {
      kind: "failure",
      id: "f-match",
      ts: now - 20 * 60_000,
      cwd: "/repo-a",
      cmd: "npm test",
      exitCode: 2,
      fingerprint: "abcdef0123456789",
      fingerprintV: 2,
      signature: ["cache adapter failed"],
      excerpt: "\u001b[31mCache adapter failed with key AKIAIOSFODNN7EXAMPLE\u001b[0m",
    },
    {
      kind: "failure",
      id: "f-old",
      ts: now - 5 * 86_400_000,
      cwd: "/repo-a",
      cmd: "npm test",
      exitCode: 2,
      fingerprint: "abcdef0123456780",
      fingerprintV: 2,
      signature: ["cache adapter old failure"],
      excerpt: "Cache adapter old failure",
    },
    {
      kind: "failure",
      id: "f-other-dir",
      ts: now - 10 * 60_000,
      cwd: "/repo-b",
      cmd: "npm test",
      exitCode: 2,
      fingerprint: "abcdef0123456781",
      fingerprintV: 2,
      signature: ["cache adapter other dir"],
      excerpt: "Cache adapter other dir",
    },
  ];

  // --exit 2 excludes rationale (no exitCode), --cwd /repo-a excludes /repo-b, --since 1d excludes 5d-old record
  const stdoutLines: string[] = [];
  const stderrLines: string[] = [];
  const code = searchCommand(
    ["--cwd", "/repo-a/", "--exit", "2", "--since", "1d", "--before", "5m", "--json", "cache", "adapter"],
    {
      load: () => ({ records }),
      say: (line) => stderrLines.push(line),
      out: (line) => stderrLines.push(line),
      head: (line) => stderrLines.push(line),
      stdout: (line) => stdoutLines.push(line),
      now,
    },
  );

  assert.equal(code, 0);
  assert.deepEqual(stderrLines, []);
  assert.equal(stdoutLines.length, 1);
  assert.doesNotMatch(stdoutLines[0]!, /\u001b/u);
  assert.doesNotMatch(stdoutLines[0]!, /AKIAIOSFODNN7EXAMPLE/);

  const hits = JSON.parse(stdoutLines[0]!) as Array<{ id: string; kind: string; exitCode?: number; snippet: string }>;
  assert.equal(hits.length, 1);
  assert.equal(hits[0]!.id, "f-match");
  assert.equal(hits[0]!.kind, "failure");
  assert.equal(hits[0]!.exitCode, 2);
  assert.match(hits[0]!.snippet, /\[redacted /);

  // Empty filter match with --json emits [] and exits 1 (memory is non-empty)
  const missOut: string[] = [];
  const missCode = searchCommand(["--exit", "99", "--json", "cache"], {
    load: () => ({ records }),
    say: () => undefined,
    out: () => undefined,
    stdout: (line) => missOut.push(line),
    now,
  });
  assert.equal(missCode, 1);
  assert.deepEqual(JSON.parse(missOut[0]!), []);

  // Invalid date exits 2
  const errSaid: string[] = [];
  const badDateCode = searchCommand(["--before", "not-a-date", "cache"], {
    load: () => ({ records }),
    say: (line) => errSaid.push(line),
    out: () => undefined,
    now,
  });
  assert.equal(badDateCode, 2);
  assert.match(errSaid[0]!, /--before must be a valid ISO date\/time or relative duration/);
});
