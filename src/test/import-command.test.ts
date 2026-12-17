import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import test, { type TestContext } from "node:test";
import { fileURLToPath } from "node:url";
import { exportCommand } from "../commands/dictionary.js";
import { importCommand, type ImportSummary } from "../commands/import.js";
import { loadMemoryChecked, type MemoryRecord } from "../core/memory-read.js";
import { resolveRockyPaths } from "../core/state-paths.js";
import { validateOutputLine } from "../ui/phrases.js";

const packageRoot = join(dirname(fileURLToPath(import.meta.url)), "..", "..");
const cliEntry = join(packageRoot, "dist", "index.js");

function tempDir(t: TestContext, prefix = "rocky-import-test-"): string {
  const dir = mkdtempSync(join(tmpdir(), prefix));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  return dir;
}

function sinks() {
  const sayLines: string[] = [];
  const outLines: string[] = [];
  const stdoutLines: string[] = [];
  return {
    sayLines,
    outLines,
    stdoutLines,
    deps: {
      say: (line: string) => sayLines.push(line),
      out: (line: string) => outLines.push(line),
      stdout: (line: string) => stdoutLines.push(line),
    },
  };
}

async function* chunksOf(text: string, chunkSize = 32): AsyncIterable<Buffer> {
  const buf = Buffer.from(text, "utf8");
  for (let offset = 0; offset < buf.byteLength; offset += chunkSize) {
    yield buf.subarray(offset, Math.min(buf.byteLength, offset + chunkSize));
  }
}

function sampleRecords(now = Date.UTC(2026, 5, 1, 12, 0, 0)): MemoryRecord[] {
  return [
    {
      kind: "failure",
      id: "fail-1",
      ts: now - 5000,
      cwd: "/work/app",
      cmd: "npm test",
      exitCode: 1,
      fingerprint: "a1b2c3d4e5f60708",
      fingerprintV: 2,
      signature: ["AssertionError: expected 200"],
      excerpt: "AssertionError: expected 200 got 500",
      origin: "run",
    },
    {
      kind: "fix",
      id: "fix-1",
      ts: now - 4000,
      cwd: "/work/app",
      cmd: "npm test",
      failureIds: ["fail-1"],
      links: [{ id: "fail-1", basis: "identity", confidence: "confirmed" }],
    },
    {
      kind: "note",
      id: "note-1",
      ts: now - 3000,
      cwd: "/work/app",
      cmd: "git diff",
      file: "src/server.ts",
      line: 42,
      subject: "retry backoff",
      answer: "caps retry delay at 5s",
    },
    {
      kind: "triple",
      id: "triple-1",
      ts: now - 2000,
      cwd: "/work/app",
      schemaV: 1,
      agent: "claude-code",
      origin: "agent-hook",
      platform: "linux",
      intent: { text: "keep cache bounded" },
      rationale: { text: "avoid unbounded memory growth", tags: ["cache"], source: "notify" },
      mechanism: {
        files: [{ path: "src/cache.ts", plusMinus: [10, 2], props: ["MAX_CACHE"], provenance: "tool-observed" }],
        truncatedFiles: 0,
        baseline: "captured",
        coverageStatus: "complete",
      },
    },
    {
      kind: "rationale",
      v: 1,
      id: "rat-1",
      ts: now - 1000,
      cwd: "/work/app",
      agent: "human",
      rationale_fidelity: "summary",
      source: "human",
      excerpt: "Do not drop trailing newline on append.",
      files: ["src/core/memory.ts"],
    },
  ];
}

test("export/import round-trip defaults to dry-run and applies idempotently with --apply", async (t) => {
  const dir = tempDir(t);
  const paths = resolveRockyPaths({ ROCKY_HOME: join(dir, "home") });
  const records = sampleRecords();

  // Export records to JSONL
  const exportedLines: string[] = [];
  assert.equal(exportCommand([], {
    load: () => records,
    stdout: (line) => exportedLines.push(line),
    say: () => {},
    out: () => {},
  }), 0);
  const backupPath = join(dir, "backup.jsonl");
  writeFileSync(backupPath, `${exportedLines.join("\n")}\n`, "utf8");

  // 1. Default dry-run previews counts and does not create memory.jsonl
  const dry = sinks();
  assert.equal(await importCommand([backupPath], { paths, ...dry.deps }), 0);
  assert.equal(existsSync(paths.memory), false, "dry-run must not write memory.jsonl");
  assert.equal(dry.sayLines.length, 1);
  assert.match(dry.sayLines[0]!, /Dry run: 5 would be added, 0 duplicates, 0 invalid\./);
  assert.match(dry.sayLines[0]!, /--apply/);
  assert.deepEqual(validateOutputLine(dry.sayLines[0]!), []);

  // 2. Apply writes all 5 records
  const firstApply = sinks();
  assert.equal(await importCommand([backupPath, "--apply"], { paths, ...firstApply.deps }), 0);
  assert.equal(existsSync(paths.memory), true);
  assert.equal(firstApply.sayLines[0], "Imported 5 records (0 duplicates, 0 invalid).");
  assert.deepEqual(validateOutputLine(firstApply.sayLines[0]!), []);

  const loaded = loadMemoryChecked(paths.memory);
  assert.equal(loaded.complete, true);
  assert.deepEqual(loaded.records.map((r) => r.id), records.map((r) => r.id));

  // 3. Repeated --apply skips all 5 as duplicates with zero new records written
  const secondApply = sinks();
  assert.equal(await importCommand([backupPath, "--apply"], { paths, ...secondApply.deps }), 0);
  assert.equal(secondApply.sayLines[0], "Imported 0 records (5 duplicates, 0 invalid).");
  assert.deepEqual(validateOutputLine(secondApply.sayLines[0]!), []);

  const reloaded = loadMemoryChecked(paths.memory);
  assert.equal(reloaded.complete, true);
  assert.equal(reloaded.records.length, 5);
});

test("import deduplicates repeated IDs within the same JSONL input", async (t) => {
  const dir = tempDir(t);
  const paths = resolveRockyPaths({ ROCKY_HOME: join(dir, "home") });
  const rec = sampleRecords()[0]!;
  const backupPath = join(dir, "dups.jsonl");
  writeFileSync(backupPath, `${JSON.stringify(rec)}\n${JSON.stringify(rec)}\n`, "utf8");

  const dry = sinks();
  assert.equal(await importCommand([backupPath, "--json"], { paths, ...dry.deps }), 0);
  const drySummary = JSON.parse(dry.stdoutLines[0]!) as ImportSummary;
  assert.deepEqual(drySummary, {
    mode: "dry-run",
    added: 1,
    duplicate: 1,
    invalid: 0,
    redacted: 0,
    rejections: [],
  });

  const apply = sinks();
  assert.equal(await importCommand([backupPath, "--apply", "--json"], { paths, ...apply.deps }), 0);
  const applySummary = JSON.parse(apply.stdoutLines[0]!) as ImportSummary;
  assert.deepEqual(applySummary, {
    mode: "apply",
    added: 1,
    duplicate: 1,
    invalid: 0,
    redacted: 0,
    rejections: [],
  });
  assert.equal(loadMemoryChecked(paths.memory).records.length, 1);
});

test("import runs redactText on sensitive payload fields while preserving IDs and repo-relative paths", async (t) => {
  const dir = tempDir(t);
  const paths = resolveRockyPaths({ ROCKY_HOME: join(dir, "home") });
  const fakeGithubToken = "ghp_abcdefghijklmnopqrstuvwxyz1234567890";
  const fakeOpenAiKey = "sk-proj1234567890abcdefghijklmnop";
  const now = Date.UTC(2026, 5, 1, 12, 0, 0);
  const secretRecords: MemoryRecord[] = [
    {
      kind: "failure",
      id: "550e8400-e29b-41d4-a716-446655440000",
      ts: now,
      cwd: "/work/app",
      cmd: `curl -H "Authorization: Bearer ${fakeGithubToken}" https://api.example.com/v1`,
      exitCode: 22,
      fingerprint: "1122334455667788",
      fingerprintV: 2,
      signature: [`Error with API_KEY=${fakeOpenAiKey}`],
      excerpt: `Failed auth with ${fakeGithubToken} and password=supersecretvalue`,
      origin: "run",
    },
    {
      kind: "rationale",
      v: 1,
      id: "550e8400-e29b-41d4-a716-446655440001",
      ts: now + 1,
      cwd: "/work/app",
      agent: "human",
      rationale_fidelity: "summary",
      source: "human",
      excerpt: `Do not hardcode token=${fakeOpenAiKey} in config`,
      files: ["packages/core/router/router-execution-context.ts"],
    },
  ];
  const backupPath = join(dir, "secrets.jsonl");
  writeFileSync(backupPath, `${secretRecords.map((r) => JSON.stringify(r)).join("\n")}\n`, "utf8");

  const apply = sinks();
  assert.equal(await importCommand([backupPath, "--apply"], { paths, rockyHome: "/home/ada", ...apply.deps }), 0);
  assert.equal(apply.sayLines[0], "Imported 2 records (0 duplicates, 0 invalid).");
  assert.equal(apply.outLines[0], "Redacted sensitive content in 2 records.");

  const rawMemory = readFileSync(paths.memory, "utf8");
  assert.equal(rawMemory.includes(fakeGithubToken), false, "GitHub token must be redacted before writing");
  assert.equal(rawMemory.includes(fakeOpenAiKey), false, "OpenAI key must be redacted before writing");
  assert.equal(rawMemory.includes("supersecretvalue"), false, "password assignment must be redacted");
  assert.equal(rawMemory.includes("https://api.example.com"), false, "URL must be redacted by redactText");

  const loaded = loadMemoryChecked(paths.memory);
  assert.equal(loaded.complete, true);
  assert.equal(loaded.records.length, 2);
  // Structural UUIDs and repo-relative paths must survive intact.
  assert.equal(loaded.records[0]!.id, "550e8400-e29b-41d4-a716-446655440000");
  assert.equal(loaded.records[1]!.id, "550e8400-e29b-41d4-a716-446655440001");
  const loadedRat = loaded.records[1]!;
  assert.equal(loadedRat.kind, "rationale");
  assert.deepEqual(loadedRat.files, ["packages/core/router/router-execution-context.ts"]);
});

test("malformed JSONL lines and oversized lines fail cleanly with line-numbered rejection summaries", async (t) => {
  const dir = tempDir(t);
  const paths = resolveRockyPaths({ ROCKY_HOME: join(dir, "home") });
  const valid = sampleRecords()[0]!;
  const oversized = JSON.stringify({ ...valid, id: "too-big", excerpt: "x".repeat(4096) });
  const corruptRationale = JSON.stringify({
    kind: "rationale",
    v: 1,
    id: "bad-anchor",
    ts: valid.ts,
    cwd: "/work/app",
    agent: "human",
    rationale_fidelity: "summary",
    source: "human",
    excerpt: "some reason",
    anchors: [{ path: "../escape.ts", digest: "not-hex" }],
  });

  const lines = [
    JSON.stringify(valid),          // line 1: valid
    "{not valid json",              // line 2: invalid JSON
    "42",                           // line 3: not an object
    JSON.stringify({ kind: "alien", id: "x", ts: 1 }), // line 4: invalid schema
    corruptRationale,               // line 5: malformed rationale anchors
    oversized,                      // line 6: exceeds maxLineBytes
    "",                             // line 7: blank line (ignored)
  ];
  const backupPath = join(dir, "mixed.jsonl");
  writeFileSync(backupPath, `${lines.join("\n")}\n`, "utf8");

  const dry = sinks();
  assert.equal(await importCommand([backupPath], { paths, maxLineBytes: 1024, ...dry.deps }), 1);
  assert.equal(existsSync(paths.memory), false);
  assert.match(dry.sayLines[0]!, /Dry run: 1 would be added, 0 duplicates, 5 invalid\./);
  assert.deepEqual(dry.outLines, [
    "  line 2: invalid JSON",
    "  line 3: expected a JSON object",
    "  line 4: invalid Rocky record schema",
    "  line 5: malformed rationale anchors or citations",
    "  line 6: exceeds maximum line size (1024 bytes)",
  ]);

  // Apply imports the 1 valid record, rejects the 5 invalid lines, and still exits 1.
  const apply = sinks();
  assert.equal(await importCommand([backupPath, "--apply"], { paths, maxLineBytes: 1024, ...apply.deps }), 1);
  assert.equal(apply.sayLines[0], "Imported 1 record (0 duplicates, 5 invalid).");
  assert.equal(loadMemoryChecked(paths.memory).records.length, 1);
});

test("import reads JSONL from stdin via '-' or piped stdin and handles UTF-8 BOM + CRLF", async (t) => {
  const dir = tempDir(t);
  const paths = resolveRockyPaths({ ROCKY_HOME: join(dir, "home") });
  const records = sampleRecords().slice(0, 2);
  const payload = `\ufeff${records.map((r) => JSON.stringify(r)).join("\r\n")}\r\n`;

  const pipedDry = sinks();
  assert.equal(await importCommand([], {
    paths,
    stdin: chunksOf(payload, 19),
    stdinIsTTY: false,
    ...pipedDry.deps,
  }), 0);
  assert.match(pipedDry.sayLines[0]!, /Dry run: 2 would be added, 0 duplicates, 0 invalid\./);
  assert.equal(existsSync(paths.memory), false);

  const dashApply = sinks();
  assert.equal(await importCommand(["-", "--apply"], {
    paths,
    stdin: chunksOf(payload, 23),
    stdinIsTTY: true,
    ...dashApply.deps,
  }), 0);
  assert.equal(dashApply.sayLines[0], "Imported 2 records (0 duplicates, 0 invalid).");
  assert.equal(loadMemoryChecked(paths.memory).records.length, 2);
});

test("import never creates or modifies .rocky/invariants.md even for promote rationale records", async (t) => {
  const dir = tempDir(t);
  const repoDir = join(dir, "repo");
  mkdirSync(repoDir, { recursive: true });
  const paths = resolveRockyPaths({ ROCKY_HOME: join(dir, "home") });
  const invariantsPath = join(repoDir, ".rocky", "invariants.md");

  const promoteRecord: MemoryRecord = {
    kind: "rationale",
    v: 1,
    id: "prom-1",
    ts: Date.UTC(2026, 5, 1, 12, 0, 0),
    cwd: repoDir,
    agent: "human",
    rationale_fidelity: "summary",
    source: "promote",
    excerpt: "Never auto-promote imported records.",
    target: "rat-1",
    invariantHash: "0123456789abcdef0123456789abcdef",
  };
  const backupPath = join(dir, "promote.jsonl");
  writeFileSync(backupPath, `${JSON.stringify(promoteRecord)}\n`, "utf8");

  const apply = sinks();
  assert.equal(await importCommand([backupPath, "--apply"], { paths, ...apply.deps }), 0);
  assert.equal(existsSync(invariantsPath), false, ".rocky/invariants.md must never be created by import");
  assert.equal(loadMemoryChecked(paths.memory).records.length, 1);
});

test("import refuses incomplete existing memory coverage without mutating memory", async (t) => {
  const dir = tempDir(t);
  const home = join(dir, "home");
  mkdirSync(home, { recursive: true });
  const paths = resolveRockyPaths({ ROCKY_HOME: home });
  // Write a corrupt line to memory.jsonl so existing coverage is incomplete.
  writeFileSync(paths.memory, "{corrupt existing ledger line\n", "utf8");

  const backupPath = join(dir, "valid.jsonl");
  writeFileSync(backupPath, `${JSON.stringify(sampleRecords()[0]!)}\n`, "utf8");

  const dry = sinks();
  assert.equal(await importCommand([backupPath], { paths, ...dry.deps }), 1);
  assert.match(dry.sayLines[0]!, /Memory coverage is incomplete/);

  const apply = sinks();
  assert.equal(await importCommand([backupPath, "--apply"], { paths, ...apply.deps }), 1);
  assert.match(apply.sayLines[0]!, /Memory coverage is incomplete/);
  assert.equal(readFileSync(paths.memory, "utf8"), "{corrupt existing ledger line\n");
});

test("import rejects usage errors, missing files, directories, and symlinks cleanly", async (t) => {
  const dir = tempDir(t);
  const paths = resolveRockyPaths({ ROCKY_HOME: join(dir, "home") });

  // Usage errors -> exit 2
  const usageCases: string[][] = [
    [], // TTY stdin with no file
    ["--unknown"],
    ["a.jsonl", "b.jsonl"],
    ["a.jsonl", "--apply", "--apply"],
    ["a.jsonl", "--json", "--json"],
    ["-", "a.jsonl"],
  ];
  for (const argv of usageCases) {
    const out = sinks();
    assert.equal(await importCommand(argv, { paths, stdinIsTTY: true, ...out.deps }), 2, argv.join(" "));
  }

  // Missing file -> exit 1
  const missing = sinks();
  assert.equal(await importCommand([join(dir, "nope.jsonl")], { paths, ...missing.deps }), 1);
  assert.equal(missing.sayLines[0], "Import file not found.");

  // Directory -> exit 1
  const directory = sinks();
  assert.equal(await importCommand([dir], { paths, ...directory.deps }), 1);
  assert.equal(directory.sayLines[0], "Import source must be a regular file.");

  // Symlink -> exit 1 (skip only if OS denies symlink creation)
  const target = join(dir, "real.jsonl");
  const link = join(dir, "link.jsonl");
  writeFileSync(target, `${JSON.stringify(sampleRecords()[0]!)}\n`, "utf8");
  let symlinkCreated = false;
  try {
    symlinkSync(target, link);
    symlinkCreated = true;
  } catch {
    // Windows without Developer Mode may disallow symlink creation.
  }
  if (symlinkCreated) {
    const sym = sinks();
    assert.equal(await importCommand([link], { paths, ...sym.deps }), 1);
    assert.equal(sym.sayLines[0], "Import source must be a regular file.");
  }
});

test("CLI end-to-end: rocky export | rocky import --apply restores into a fresh ROCKY_HOME", (t) => {
  const dir = tempDir(t);
  const sourceHome = join(dir, "source-home");
  const targetHome = join(dir, "target-home");
  mkdirSync(sourceHome, { recursive: true });
  const records = sampleRecords();
  writeFileSync(
    join(sourceHome, "memory.jsonl"),
    `${records.map((r) => JSON.stringify(r)).join("\n")}\n`,
    "utf8",
  );

  const exported = spawnSync(process.execPath, [cliEntry, "export"], {
    cwd: dir,
    env: { ...process.env, ROCKY_HOME: sourceHome },
    encoding: "utf8",
  });
  assert.equal(exported.status, 0, exported.stderr);
  assert.equal(exported.stdout.trim().split("\n").length, records.length);

  // Dry-run via piped stdin
  const dryRun = spawnSync(process.execPath, [cliEntry, "import"], {
    cwd: dir,
    env: { ...process.env, ROCKY_HOME: targetHome },
    input: exported.stdout,
    encoding: "utf8",
  });
  assert.equal(dryRun.status, 0, dryRun.stderr);
  assert.match(dryRun.stderr, /Dry run: 5 would be added, 0 duplicates, 0 invalid\./);
  assert.equal(existsSync(join(targetHome, "memory.jsonl")), false);

  // Apply via piped stdin
  const applied = spawnSync(process.execPath, [cliEntry, "import", "--apply"], {
    cwd: dir,
    env: { ...process.env, ROCKY_HOME: targetHome },
    input: exported.stdout,
    encoding: "utf8",
  });
  assert.equal(applied.status, 0, applied.stderr);
  assert.match(applied.stderr, /Imported 5 records \(0 duplicates, 0 invalid\)\./);
  assert.equal(loadMemoryChecked(join(targetHome, "memory.jsonl")).records.length, 5);

  // Repeat apply is idempotent
  const repeat = spawnSync(process.execPath, [cliEntry, "import", "--apply"], {
    cwd: dir,
    env: { ...process.env, ROCKY_HOME: targetHome },
    input: exported.stdout,
    encoding: "utf8",
  });
  assert.equal(repeat.status, 0, repeat.stderr);
  assert.match(repeat.stderr, /Imported 0 records \(5 duplicates, 0 invalid\)\./);
  assert.equal(loadMemoryChecked(join(targetHome, "memory.jsonl")).records.length, 5);
});
