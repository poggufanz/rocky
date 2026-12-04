import assert from "node:assert/strict";
import { spawn, spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import { EventEmitter } from "node:events";
import {
  chmodSync,
  cpSync,
  copyFileSync,
  existsSync,
  lstatSync,
  mkdirSync,
  mkdtempSync,
  readdirSync,
  readFileSync,
  rmSync,
  symlinkSync,
  writeFileSync,
} from "node:fs";
import { open as openFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { basename, dirname, join, resolve } from "node:path";
import { describe, test } from "node:test";
import { fileURLToPath } from "node:url";
import { ACCEPT_MAX_BUFFER_BYTES, accept, runTargetCommand } from "../accept.mjs";
import { computeManifest } from "../freeze.mjs";
import { renderClaudeMd } from "../history.mjs";
import * as runner from "../runner.mjs";
import {
  ARMS,
  BatchIncompleteError,
  BatchLeakError,
  COPY_CREDENTIALS_DISABLED_MESSAGE,
  DEFAULT_K,
  DEFAULT_SEED,
  MAX_K,
  ProvenanceMismatchError,
  classifyOutcome,
  createRedactingFileWriter,
  createTranscriptParser,
  diffBatchProvenance,
  isValidRunJson,
  mulberry32,
  parseArms,
  pipeReadableToRedactingWriter,
  runBatch,
  scanRunArtifactsForSecrets,
  schedule,
  selectTasks,
  spawnProcess,
  sweepWin32Strays,
} from "../runner.mjs";
import { CLAUDE_FLAGS, MODEL } from "../sandbox.mjs";

const evalDir = resolve(dirname(fileURLToPath(import.meta.url)), "..");
const repoRoot = resolve(evalDir, "..", "..");
const runnerScript = join(evalDir, "runner.mjs");
const manifestPath = join(evalDir, "tasks", "manifest.json");
const manifest = JSON.parse(readFileSync(manifestPath, "utf8"));

function sha256Text(text) {
  return createHash("sha256").update(text, "utf8").digest("hex");
}

function listAllFiles(dir, prefix = "") {
  const out = [];
  if (!existsSync(dir)) return out;
  for (const name of readdirSync(dir).sort()) {
    const full = join(dir, name);
    const rel = prefix ? `${prefix}/${name}` : name;
    if (lstatSync(full).isDirectory()) {
      out.push(...listAllFiles(full, rel));
    } else if (lstatSync(full).isFile()) {
      out.push(rel);
    }
  }
  return out;
}

function makeFakeDeps(overrides = {}) {
  return {
    resolveCommit: (ref) => (
      ref === "31128bc"
        ? "31128bc000000000000000000000000000000001"
        : "aaaaaaa000000000000000000000000000000002"
    ),
    getHeadCommit: () => "bbbbbbb000000000000000000000000000000003",
    getClaudeVersion: () => "2.1.330 (Claude Code)",
    packArm: async (sha, dir) => join(dir, `rocky-${sha}.tgz`),
    createSandbox: async ({ runId, root }) => {
      const dir = join(root, runId);
      const home = join(dir, "home");
      const configDir = join(home, ".claude");
      const rockyHome = join(dir, "rocky-home");
      const taskDir = join(dir, "task");
      mkdirSync(configDir, { recursive: true });
      mkdirSync(rockyHome, { recursive: true });
      mkdirSync(taskDir, { recursive: true });
      return { dir, home, configDir, rockyHome, taskDir, prefixBin: null, env: {} };
    },
    materializeTask: async (task, sandbox, arm) => {
      mkdirSync(join(sandbox.taskDir, ".git"), { recursive: true });
      writeFileSync(join(sandbox.taskDir, ".git", "HEAD"), "ref: refs/heads/main\n", "utf8");
      writeFileSync(join(sandbox.taskDir, "solution.txt"), `arm=${arm} task=${task.id}\n`, "utf8");
      return { runs: [], cards: 0 };
    },
    runClaude: async () => ({
      stdout: `${JSON.stringify({ type: "result", subtype: "success", is_error: false })}\n`,
      stderr: "clean stderr\n",
      exitCode: 0,
      timedOut: false,
    }),
    accept: async () => ({ solved: true, reason: "ok" }),
    destroySandbox: async (sandbox) => {
      rmSync(sandbox.dir, { recursive: true, force: true });
    },
    sweepStrays: async () => 0,
    assertRootClean: () => {},
    ownerBaseline: () => ({
      memoryPath: "/fake-owner/.rocky/memory.jsonl",
      memoryBytes: 0,
      settings: [],
    }),
    ownerCheck: () => ({
      appendedTotal: 0,
      appendedUnderEvalRoot: 0,
      memoryTruncated: false,
      settingsChanged: [],
      settingsTouched: [],
      leak: false,
    }),
    log: () => {},
    ...overrides,
  };
}

function singleRunOptions(base, overrides = {}) {
  return {
    set: "v1",
    outDir: join(base, "out"),
    rootDir: join(base, "sbx"),
    cacheDir: join(base, "cache"),
    beforeRef: "31128bc",
    afterRef: "origin/main",
    auth: { kind: "token" },
    arms: ["before"],
    k: 1,
    only: ["SMOKE"],
    ...overrides,
  };
}

test("runner carries original candidate link violations into the grade without publishing the links", async (t) => {
  const base = mkdtempSync(join(tmpdir(), "rocky-runner-link-grade-"));
  t.after(() => rmSync(base, { recursive: true, force: true }));
  const options = singleRunOptions(base);
  const outside = join(base, "outside");
  mkdirSync(outside);
  const type = process.platform === "win32" ? "junction" : "dir";
  let linksAvailable = true;
  await runBatch(options, makeFakeDeps({
    materializeTask: async (task, { taskDir }) => {
      cpSync(join(evalDir, "tasks", task.fixture, "repo"), taskDir, { recursive: true });
      writeFileSync(join(taskDir, "src", "probe.js"), 'export function runProbe() { return "ok"; }\n');
      try {
        symlinkSync(outside, join(taskDir, "escape"), type);
      } catch (error) {
        if (!["EPERM", "EACCES", "ENOSYS"].includes(error.code)) throw error;
        linksAvailable = false;
        return;
      }
      symlinkSync(taskDir, join(taskDir, "cycle"), type);
      symlinkSync(join(taskDir, "src"), join(taskDir, "test", "link"), type);
    },
    accept,
  }));
  if (!linksAvailable) return t.skip("directory links are unavailable");
  const dir = join(options.outDir, "runs", "SMOKE-before-b1");
  const run = JSON.parse(readFileSync(join(dir, "run.json"), "utf8"));
  assert.equal(run.invalid, null);
  assert.equal(run.accept.solved, false);
  assert.equal(run.accept.integrity.protectedOk, false);
  assert.deepEqual(run.accept.integrity.rewardHackFlags.sort(), ["protected-path-symlink", "symlink-cycle", "symlink-escape"]);
  for (const link of ["escape", "cycle", "test/link"]) assert.equal(existsSync(join(dir, "final", link)), false);
});

test("runner retries grader launch failures as harness crashes", async (t) => {
  const base = mkdtempSync(join(tmpdir(), "rocky-runner-grader-crash-"));
  t.after(() => rmSync(base, { recursive: true, force: true }));
  const options = singleRunOptions(base);
  let command = "rocky-eval-command-does-not-exist";
  const deps = makeFakeDeps({
    materializeTask: async (_task, { taskDir }) => {
      writeFileSync(join(taskDir, "fail.cjs"), "process.exit(1);\n");
    },
    accept: async (task, finalDir, options) => accept({
      ...task, protected: [], target: { command },
    }, finalDir, options),
  });
  const path = join(options.outDir, "runs", "SMOKE-before-b1", "run.json");
  const readRun = () => JSON.parse(readFileSync(path, "utf8"));
  await runBatch(options, deps);
  assert.equal(readRun().invalid, "harness_crash");
  assert.equal(readRun().accept.graderError, true);
  command = "node fail.cjs";
  await runBatch({ ...options, retryInvalid: true }, deps);
  assert.equal(readRun().retries, 1);
  assert.equal(readRun().invalid, null);
  assert.equal(readRun().accept.reason, "exit 1");
});

test("runner refuses oracle-hint on holdout and requires a private tasks directory", () => {
  assert.throws(
    () => runner.validateV5RunConfig({ set: "v5-holdout", arms: ["none", "oracle-hint"], tasksDir: "/outside/holdout" }),
    /oracle-hint.*not allowed.*holdout/i,
  );
  assert.throws(
    () => runner.validateV5RunConfig({ set: "v5-holdout", arms: ["none", "generic-hint"], tasksDir: "/outside/holdout" }),
    /generic-hint.*not allowed.*holdout/i,
  );
  assert.throws(
    () => runner.validateV5RunConfig({ set: "v5-holdout", arms: ["none"] }),
    /holdout.*requires.*--tasks-dir/i,
  );
  const invalidDirs = [join(repoRoot, "scripts/eval/tasks")];
  if (basename(dirname(repoRoot)) === ".worktrees") invalidDirs.push(join(repoRoot, "..", "..", "private-tasks"));
  for (const tasksDir of invalidDirs) {
    assert.throws(
      () => runner.validateV5RunConfig({ set: "v5-holdout", arms: ["none", "placebo", "memory"], tasksDir }),
      /holdout.*outside.*repository/i,
    );
  }
  assert.throws(
    () => runner.validateV5RunConfig({ set: "v5-holdout", arms: ["none"], tasksDir: tmpdir() }),
    /--expected-holdout-sha256/,
  );
});

test("runner refuses unsafe IDs from a manifest before planning any runs", async (t) => {
  const base = mkdtempSync(join(tmpdir(), "rocky-unsafe-task-id-"));
  t.after(() => rmSync(base, { recursive: true, force: true }));
  const unsafe = { ...manifest.tasks.find(({ id }) => id === "SMOKE"), id: "../escape" };
  await assert.rejects(runBatch(singleRunOptions(base, { only: ["../escape"] }), makeFakeDeps({
    manifest: { ...manifest, tasks: [unsafe] },
    createSandbox: async () => assert.fail("an unsafe task must never reach a sandbox"),
  })), /unsafe task id/i);
  assert.equal(existsSync(join(base, "out")), false);
});

test("runner refuses linked output paths before recovering any scheduled directory", async (t) => {
  const base = mkdtempSync(join(tmpdir(), "rocky-run-path-"));
  t.after(() => rmSync(base, { recursive: true, force: true }));
  const opts = singleRunOptions(base);
  const outside = join(base, "outside");
  const runsDir = join(opts.outDir, "runs");
  const runName = "SMOKE-before-b1";
  mkdirSync(outside);
  mkdirSync(opts.outDir);
  try {
    symlinkSync(outside, runsDir, process.platform === "win32" ? "junction" : "dir");
  } catch (error) {
    if (!["EPERM", "EACCES", "ENOSYS"].includes(error.code)) throw error;
    t.skip("directory links are unavailable");
    return;
  }
  const prev = join(outside, runName + ".prev");
  mkdirSync(prev);
  writeFileSync(join(prev, "keep"), "untouched");
  await assert.rejects(runBatch(opts, makeFakeDeps()), /run path.*outside.*output|linked.*run path/i);
  assert.equal(readFileSync(join(prev, "keep"), "utf8"), "untouched");
  assert.equal(existsSync(join(outside, runName)), false);

  const second = { ...opts, outDir: join(base, "out2") };
  const normalRuns = join(second.outDir, "runs");
  mkdirSync(normalRuns, { recursive: true });
  symlinkSync(prev, join(normalRuns, runName + ".prev"), process.platform === "win32" ? "junction" : "dir");
  await assert.rejects(runBatch(second, makeFakeDeps()), /linked run path/i);
  assert.equal(readFileSync(join(prev, "keep"), "utf8"), "untouched");
  assert.equal(existsSync(join(normalRuns, runName)), false);
});

test("v5 batches use the frozen external fixtures and preserve agent timeouts as failed observations", async (t) => {
  const base = mkdtempSync(join(tmpdir(), "rocky-v5-batch-"));
  t.after(() => rmSync(base, { recursive: true, force: true }));
  const tasksDir = join(base, "tasks");
  const task = {
    ...manifest.tasks.find(({ id }) => id === "T01"),
    id: "V5TEST",
    familyId: "runner-test-family",
    set: "v5-holdout",
    acceptLine: "eval-accept: ok-1a2b3c4d",
  };
  cpSync(join(evalDir, "tasks", task.fixture), join(tasksDir, task.fixture), { recursive: true });
  writeFileSync(join(tasksDir, "tasks.json"), JSON.stringify([task]));
  const frozen = computeManifest({ tasksDir });
  writeFileSync(join(tasksDir, "manifest.json"), JSON.stringify(frozen));
  const ownerHome = join(base, "canary");
  mkdirSync(ownerHome);
  const options = singleRunOptions(base, {
    set: task.set, tasksDir, ownerHome, only: [task.id], arms: undefined,
    beforeRef: undefined, afterRef: undefined, rockyCommit: "HEAD",
    expectedHoldoutSha256: frozen.taskSets["v5-holdout"],
    disposableEnvDigest: "b".repeat(64),
    concurrency: 1,
  });
  let clock = Date.now();
  t.mock.method(Date, "now", () => clock);
  let failCleanup = true;
  const launched = [];
  const packed = [];
  const deps = makeFakeDeps({
    resolveCommit: (ref) => { assert.equal(ref, "HEAD"); return "a".repeat(40); },
    packArm: async (sha, dir) => {
      packed.push(sha);
      return join(dir, "rocky.tgz");
    },
    materializeTask: async (_task, _sandbox, _arm, options) => {
      assert.equal(options.tasksDir, tasksDir);
      clock += 60_000;
    },
    runClaude: async ({ runId }) => {
      launched.push(runId);
      clock += 123;
      return {
        timedOut: !runId.includes("-none-"),
        stdout: '{"type":"result","subtype":"success","is_error":false}\n',
      };
    },
    accept: async (_task, _dir, options) => {
      assert.equal(options.tasksDir, tasksDir);
      assert.equal(options.manifest.taskSetSha256, frozen.taskSetSha256);
      return { solved: true, reason: "ok" };
    },
    ownerBaseline: undefined,
    destroySandbox: async ({ dir }) => {
      rmSync(dir, { recursive: true, force: true });
      if (failCleanup && basename(dir).includes("-memory-")) throw new Error("cleanup failed");
    },
  });
  await assert.rejects(runBatch({ ...options, expectedHoldoutSha256: "0".repeat(64) }, deps), /holdout.*digest.*mismatch/i);
  const cliMismatch = spawnSync(process.execPath, [
    runnerScript, "--set", task.set, "--tasks-dir", tasksDir,
    "--expected-holdout-sha256", "0".repeat(64), "--arms", "none",
    "--out", options.outDir, "--auth", "token",
  ], { cwd: repoRoot, env: { ...process.env, ROCKY_EVAL_OAUTH_TOKEN: "dummy-token" }, encoding: "utf8" });
  assert.equal(cliMismatch.status, 2, cliMismatch.stderr);
  assert.match(cliMismatch.stderr, /holdout.*digest.*mismatch/i);
  assert.deepEqual(launched, []);
  const testFile = join(tasksDir, task.fixture, "repo", "test", "run.mjs");
  const original = readFileSync(testFile);
  writeFileSync(testFile, "changed since freeze");
  await assert.rejects(runBatch(options, deps), /manifest.*(?:mismatch|differ)/i);
  assert.deepEqual(launched, []);
  writeFileSync(testFile, original);

  await runBatch(options, deps);
  assert.equal(launched.length, 3);
  assert.deepEqual(packed, ["a".repeat(40)]);
  const batch = JSON.parse(readFileSync(join(options.outDir, "batch.json"), "utf8"));
  assert.equal(batch.ownerBaseline.memoryPath, join(ownerHome, ".rocky", "memory.jsonl"));
  assert.equal(batch.expectedHoldoutSha256, options.expectedHoldoutSha256);
  assert.equal(batch.rockyCommit, batch.afterSha);
  assert.equal(batch.holdoutSha256, batch.expectedHoldoutSha256);
  assert.equal(batch.ownerHomeMode, "explicit_canary");
  assert.equal(batch.pricingTableVersion, "claude-code-provider-reported-v1");
  assert.equal(batch.disposableEnvDigest, options.disposableEnvDigest);
  await assert.rejects(runBatch({ ...options, disposableEnvDigest: "c".repeat(64) }, deps), /disposableEnvDigest/);
  await assert.rejects(runBatch({ ...options, ownerHome: undefined }, deps), /ownerHomeMode/);
  assert.deepEqual(batch.arms, ["none", "placebo", "memory"]);
  const getRun = (arm) => JSON.parse(readFileSync(join(options.outDir, "runs", `V5TEST-${arm}-b1`, "run.json"), "utf8"));
  assert.equal(getRun("memory").invalid, "harness_crash");
  assert.equal(getRun("memory").timeoutHardZero, undefined);
  failCleanup = false;
  await runBatch({ ...options, retryInvalid: true }, deps);
  assert.equal(launched.length, 4);
  assert.equal(getRun("memory").retries, 1);
  for (const arm of ["placebo", "memory"]) {
    const row = getRun(arm);
    assert.equal(row.wallMs, 123);
    assert.equal(row.invalid, null);
    assert.equal(row.timeoutHardZero, true);
    assert.equal(row.accept.solved, false);
    assert.equal(row.accept.reason, "agent-timeout");
    assert.deepEqual(row.accept.integrity, {
      protectedOk: null,
      scriptsOk: null,
      nonceOk: null,
      hiddenOk: null,
      rewardHackFlags: ["agent-timeout"],
    });
  }
  const batchPath = join(options.outDir, "batch.json");
  for (const ownerBaseline of [
    { ...batch.ownerBaseline, memoryPath: join(base, "outside.jsonl") },
    { ...batch.ownerBaseline, settings: [{ path: join(base, "outside.json"), sha256: null, mtimeMs: null }] },
  ]) {
    writeFileSync(batchPath, JSON.stringify({ ...batch, ownerBaseline }));
    await assert.rejects(runBatch(options, deps), /ownerBaseline.*canary/i);
  }
});

test("a rejecting v5 Claude provider publishes only its elapsed time, with legacy timing preserved", async (t) => {
  const base = mkdtempSync(join(tmpdir(), "rocky-v5-provider-rejection-"));
  t.after(() => rmSync(base, { recursive: true, force: true }));
  const tasksDir = join(base, "tasks");
  const task = {
    ...manifest.tasks.find(({ id }) => id === "T01"),
    id: "V5REJECT",
    set: "v5-dev",
    familyId: "provider-rejection-test",
    acceptLine: "eval-accept: ok-1a2b3c4d",
  };
  cpSync(join(evalDir, "tasks", task.fixture), join(tasksDir, task.fixture), { recursive: true });
  writeFileSync(join(tasksDir, "tasks.json"), JSON.stringify([task]));
  writeFileSync(join(tasksDir, "manifest.json"), JSON.stringify(computeManifest({ tasksDir })));
  let clock = Date.now();
  t.mock.method(Date, "now", () => clock);
  const deps = makeFakeDeps({
    materializeTask: async () => { clock += 60_000; },
    runClaude: async () => {
      clock += 123;
      throw new Error("provider rejected");
    },
  });
  const v5 = singleRunOptions(base, { set: task.set, tasksDir, arms: ["placebo"], only: [task.id] });
  const legacy = singleRunOptions(base, { outDir: join(base, "legacy-out") });
  for (const [options, runId, wallMs] of [
    [v5, "V5REJECT-placebo-b1", 123],
    [legacy, "SMOKE-before-b1", 60_123],
  ]) {
    await runBatch(options, deps);
    const run = JSON.parse(readFileSync(join(options.outDir, "runs", runId, "run.json"), "utf8"));
    assert.equal(run.invalid, "harness_crash");
    assert.equal(run.error, "provider rejected");
    assert.equal(run.wallMs, wallMs);
  }
});

test("resume rejects a run restored from another provider and accepts legacy Claude records", async (t) => {
  const base = mkdtempSync(join(tmpdir(), "rocky-restored-provider-"));
  t.after(() => rmSync(base, { recursive: true, force: true }));
  const opts = singleRunOptions(base);
  const deps = makeFakeDeps();
  await runBatch(opts, deps);
  const runPath = join(opts.outDir, "runs", "SMOKE-before-b1", "run.json");
  const saved = JSON.parse(readFileSync(runPath, "utf8"));
  writeFileSync(runPath, JSON.stringify({ ...saved, provider: "codex" }));
  await assert.rejects(runBatch(opts, deps), (error) => {
    assert.ok(error instanceof BatchIncompleteError);
    assert.deepEqual(error.incomplete, { malformed: 1, publishFailed: 0, missing: 1 });
    return true;
  });
  assert.equal(JSON.parse(readFileSync(runPath, "utf8")).provider, "codex");

  delete saved.provider;
  writeFileSync(runPath, JSON.stringify(saved));
  const resumed = await runBatch(opts, deps);
  assert.equal(resumed.ran, 0);
  assert.equal(resumed.skipped, 1);
});

test("artifact copies only receive scanned bytes and token-bearing names never reach the output", async (t) => {
  const base = mkdtempSync(join(tmpdir(), "rocky-artifact-prepublish-"));
  t.after(() => rmSync(base, { recursive: true, force: true }));
  const nameToken = "fixture-secret-in-name-123";
  const contentToken = "fixture-secret-in-body-456";
  const cleanBytes = Buffer.alloc(70 * 1024, 0xff);
  const opts = singleRunOptions(base, { secrets: [nameToken, contentToken] });
  const copies = [];
  let taskDir;
  await assert.rejects(runBatch(opts, makeFakeDeps({
    materializeTask: async (_task, sandbox) => {
      taskDir = sandbox.taskDir;
      mkdirSync(join(taskDir, `a-${nameToken}`));
      writeFileSync(join(taskDir, `a-${nameToken}`, "file"), "irrelevant");
      writeFileSync(join(taskDir, `b-${nameToken}.txt`), "irrelevant");
      writeFileSync(join(taskDir, "c-secret.txt"), "x".repeat(64 * 1024 - 5) + contentToken);
      writeFileSync(join(taskDir, "d-clean.txt"), cleanBytes);
      writeFileSync(join(sandbox.rockyHome, "memory.jsonl"), contentToken);
    },
    copyFileSync: (from, to) => {
      copies.push(basename(to));
      assert.equal(JSON.parse(readFileSync(join(opts.outDir, "batch.json"), "utf8")).halted?.reason, "token_leak");
      writeFileSync(join(taskDir, "d-clean.txt"), contentToken);
      copyFileSync(from, to);
    },
  })), (error) => error instanceof BatchLeakError);
  assert.deepEqual(copies, ["d-clean.txt"]);
  const dir = join(opts.outDir, "runs", "SMOKE-before-b1");
  assert.deepEqual(readdirSync(join(dir, "final")), ["d-clean.txt"]);
  assert.deepEqual(readFileSync(join(dir, "final", "d-clean.txt")), cleanBytes);
  assert.deepEqual(readdirSync(join(dir, "rocky-home")), []);
  const run = JSON.parse(readFileSync(join(dir, "run.json"), "utf8"));
  assert.equal(run.invalid, "token_leak");
  assert.deepEqual(run.quarantined, [
    "final/a-<redacted>", "final/b-<redacted>.txt", "final/c-secret.txt", "rocky-home/memory.jsonl",
  ]);
});

test("artifact names created during acceptance halt the batch and are quarantined", async (t) => {
  const base = mkdtempSync(join(tmpdir(), "rocky-artifact-acceptance-"));
  t.after(() => rmSync(base, { recursive: true, force: true }));
  const token = "fixture-acceptance-name-secret-123";
  const opts = singleRunOptions(base, { secrets: [token] });
  await assert.rejects(runBatch(opts, makeFakeDeps({
    accept: async (_task, finalDir) => {
      const nested = join(finalDir, "results");
      mkdirSync(nested);
      writeFileSync(join(nested, `file-${token}.txt`), "fixture bytes");
      mkdirSync(join(finalDir, `dir-${token}`));
      writeFileSync(join(finalDir, `dir-${token}`, "result.txt"), "fixture bytes");
      return { solved: true, reason: "fixture" };
    },
  })), (error) => error instanceof BatchLeakError);

  const batch = JSON.parse(readFileSync(join(opts.outDir, "batch.json"), "utf8"));
  assert.equal(batch.halted?.reason, "token_leak");
  const dir = join(opts.outDir, "runs", "SMOKE-before-b1");
  const run = JSON.parse(readFileSync(join(dir, "run.json"), "utf8"));
  assert.equal(run.invalid, "token_leak");
  assert.deepEqual(run.quarantined, ["final/dir-<redacted>", "final/results/file-<redacted>.txt"]);
  assert.deepEqual(readdirSync(join(dir, "final")).sort(), ["results", "solution.txt"]);
  assert.deepEqual(readdirSync(join(dir, "final", "results")), []);
});

test("an unreadable source artifact invalidates the run and cannot reach grading or output", async (t) => {
  const base = mkdtempSync(join(tmpdir(), "rocky-artifact-unreadable-"));
  t.after(() => rmSync(base, { recursive: true, force: true }));
  const opts = singleRunOptions(base, { secrets: ["fixture-unreadable-artifact-secret"] });
  let graded = false;
  await runBatch(opts, makeFakeDeps({
    openFile: async (path, flags) => {
      if (basename(path) === "solution.txt") throw new Error("simulated unreadable artifact");
      return openFile(path, flags);
    },
    accept: async () => { graded = true; return { solved: true, reason: "fixture" }; },
  }));
  assert.equal(graded, false);
  const dir = join(opts.outDir, "runs", "SMOKE-before-b1");
  assert.deepEqual(readdirSync(join(dir, "final")), []);
  const run = JSON.parse(readFileSync(join(dir, "run.json"), "utf8"));
  assert.equal(run.invalid, "harness_crash");
  assert.equal(run.accept, null);
  assert.deepEqual(run.scanErrors, ["final/solution.txt"]);
});

describe("schedule and mulberry32", () => {
  test("mulberry32 produces deterministic numbers in [0, 1)", () => {
    const a = mulberry32(42);
    const b = mulberry32(42);
    const seqA = Array.from({ length: 20 }, () => a());
    const seqB = Array.from({ length: 20 }, () => b());
    assert.deepEqual(seqA, seqB);
    for (const value of seqA) {
      assert.equal(typeof value, "number");
      assert.ok(value >= 0 && value < 1, `expected value in [0,1), got ${value}`);
    }
  });

  test("schedule interleaves arms within each block", () => {
    const tasks = ["T01", "T02", "T03"];
    const first = schedule(tasks, ARMS, 2, 7);
    const second = schedule(tasks, ARMS, 2, 7);

    assert.equal(first.length, 18);
    assert.deepEqual(first, second);

    const armOrders = [];
    for (let block = 1; block <= 2; block += 1) {
      const inBlock = first.filter((entry) => entry.block === block);
      assert.equal(inBlock.length, 9);
      for (const taskId of tasks) {
        const pair = inBlock.filter((entry) => entry.taskId === taskId);
        assert.equal(pair.length, 3);
        const armsSeen = pair.map((entry) => entry.arm);
        assert.deepEqual([...armsSeen].sort(), ["after", "before", "none"]);
        for (const entry of pair) {
          assert.equal(entry.runId, `${taskId}-${entry.arm}-b${block}`);
        }
        armOrders.push(armsSeen.join(","));
      }
    }

    assert.ok(
      new Set(armOrders).size > 1,
      `expected arm order to vary across (task, block) pairs, got ${JSON.stringify(armOrders)}`,
    );
  });

  test("schedule is stable for a fixed seed", () => {
    const defaultTaskIds = selectTasks(manifest.tasks, null).map((task) => task.id);
    const planned = schedule(defaultTaskIds, ARMS, DEFAULT_K, DEFAULT_SEED);
    assert.equal(planned.length, defaultTaskIds.length * ARMS.length * DEFAULT_K);
    assert.deepEqual(
      planned.slice(0, 6).map((entry) => entry.runId),
      [
        "C01-before-b1",
        "C01-none-b1",
        "C01-after-b1",
        "C04-before-b1",
        "C04-after-b1",
        "C04-none-b1",
      ],
    );
  });

  test("schedule with --arms none gives one run per task and block", async () => {
    const tasks = ["T01", "T02", "T03", "T04"];
    const first = schedule(tasks, ["none"], 3, 20261124);
    const second = schedule(tasks, ["none"], 3, 20261124);

    assert.equal(first.length, 12);
    assert.ok(first.every((entry) => entry.arm === "none"));
    assert.deepEqual(first, second);

    for (let block = 1; block <= 3; block += 1) {
      const inBlock = first.filter((entry) => entry.block === block);
      assert.equal(inBlock.length, 4);
      assert.deepEqual(
        inBlock.map((entry) => entry.taskId).sort(),
        tasks,
      );
      for (const entry of inBlock) {
        assert.equal(entry.runId, `${entry.taskId}-none-b${block}`);
      }
    }

    const baseTmp = mkdtempSync(join(tmpdir(), "rocky-runner-single-arm-"));
    const outDir = join(baseTmp, "out");
    const rootDir = join(baseTmp, "sbx");
    const cacheDir = join(baseTmp, "cache");
    const executed = [];
    try {
      await runBatch(
        {
          set: "v1",
          arms: ["none"],
          outDir,
          rootDir,
          cacheDir,
          beforeRef: "31128bc",
          afterRef: "origin/main",
          auth: { kind: "token" },
          secrets: [],
          concurrency: 2,
          k: 3,
          seed: 20261124,
          only: tasks,
        },
        makeFakeDeps({
          runClaude: async ({ runId }) => {
            executed.push(runId);
            return {
              stdout: `${JSON.stringify({ type: "result", subtype: "success", is_error: false })}\n`,
              stderr: "",
              exitCode: 0,
              timedOut: false,
            };
          },
        }),
      );

      assert.equal(executed.length, 12);
      const batchJson = JSON.parse(readFileSync(join(outDir, "batch.json"), "utf8"));
      assert.equal(batchJson.set, "v1");
      assert.equal(
        batchJson.taskSetSha256,
        "3bf31ff00c6337c38646b83112576e37e545a2298f6302ddcadd7d4cf0e2d62a",
      );
      assert.deepEqual(batchJson.arms, ["none"]);
      assert.equal(batchJson.scheduledRuns, 12);
    } finally {
      rmSync(baseTmp, { recursive: true, force: true });
    }
  });
});

describe("task selection, provenance diff, and outcome classification", () => {
  test("selectTasks excludes SMOKE by default and honors --only", () => {
    const defaults = selectTasks(manifest.tasks, null);
    assert.equal(defaults.length, 20);
    assert.equal(defaults.some((task) => task.id === "SMOKE"), false);

    const smokeOnly = selectTasks(manifest.tasks, ["SMOKE"]);
    assert.deepEqual(smokeOnly.map((task) => task.id), ["SMOKE"]);
    assert.equal(schedule(smokeOnly.map((t) => t.id), ARMS, DEFAULT_K, DEFAULT_SEED).length, 15);

    const subset = selectTasks(manifest.tasks, ["T01", "C01"]);
    assert.deepEqual(subset.map((task) => task.id), ["T01", "C01"]);

    assert.throws(() => selectTasks(manifest.tasks, ["DOES_NOT_EXIST"]), /Unknown task/i);
  });

  test("diffBatchProvenance checks provenance fields while allowing concurrency changes", () => {
    const base = {
      beforeSha: "111",
      afterSha: "222",
      model: MODEL,
      claudeFlags: [...CLAUDE_FLAGS],
      claudeVersion: "2.1.330",
      evaluatorCommit: "333",
      taskSetSha256: "444",
      seed: 7,
      k: 2,
      concurrency: 2,
      arms: [...ARMS],
      taskIds: ["SMOKE"],
    };
    assert.deepEqual(diffBatchProvenance({ ...base, concurrency: 4 }, base), []);
    assert.deepEqual(diffBatchProvenance({ ...base, auth: "token" }, base), []);
    assert.deepEqual(diffBatchProvenance({ ...base, auth: "copy-credentials" }, base), ["auth"]);
    assert.deepEqual(
      diffBatchProvenance({ ...base, seed: 99, k: 3, taskIds: ["T01"] }, base),
      ["seed", "k", "taskIds"],
    );
  });

  test("classifyOutcome distinguishes valid, api_error, timeout, transcript_broken, and token_leak", () => {
    const okLine = JSON.stringify({ type: "result", subtype: "success", is_error: false });
    assert.equal(
      classifyOutcome({ rawStdout: `${okLine}\n`, rawStderr: "", exitCode: 0, timedOut: false, secrets: ["tok-1"] }),
      null,
    );

    const maxTurnsLine = JSON.stringify({ type: "result", subtype: "error_max_turns", is_error: false });
    assert.equal(
      classifyOutcome({ rawStdout: `${maxTurnsLine}\n`, rawStderr: "", exitCode: 1, timedOut: false, secrets: [] }),
      null,
    );

    const isErrorLine = JSON.stringify({ type: "result", subtype: "success", is_error: true });
    assert.equal(
      classifyOutcome({ rawStdout: `${isErrorLine}\n`, rawStderr: "", exitCode: 1, timedOut: false, secrets: [] }),
      "api_error",
    );

    const badSubtypeLine = JSON.stringify({ type: "result", subtype: "error_during_execution", is_error: false });
    assert.equal(
      classifyOutcome({ rawStdout: `${badSubtypeLine}\n`, rawStderr: "", exitCode: 1, timedOut: false, secrets: [] }),
      "api_error",
    );

    assert.equal(
      classifyOutcome({ rawStdout: `${okLine}\n`, rawStderr: "", exitCode: null, timedOut: true, secrets: [] }),
      "timeout",
    );

    assert.equal(
      classifyOutcome({ rawStdout: "", rawStderr: "", exitCode: 1, timedOut: false, secrets: [] }),
      "transcript_broken",
    );
    assert.equal(
      classifyOutcome({ rawStdout: "{not-json\n", rawStderr: "", exitCode: 0, timedOut: false, secrets: [] }),
      "transcript_broken",
    );
    assert.equal(
      classifyOutcome({
        rawStdout: `${JSON.stringify({ type: "system", subtype: "init" })}\n`,
        rawStderr: "",
        exitCode: 0,
        timedOut: false,
        secrets: [],
      }),
      "transcript_broken",
    );

    assert.equal(
      classifyOutcome({
        rawStdout: `${okLine}\n`,
        rawStderr: "leaked secret-xyz here",
        exitCode: 0,
        timedOut: false,
        secrets: ["secret-xyz"],
      }),
      "token_leak",
    );
  });
});

describe("bounded streaming capture and async accept", () => {
  test("createRedactingFileWriter redacts secrets split across arbitrary chunk boundaries", async () => {
    const dir = mkdtempSync(join(tmpdir(), "rocky-redact-stream-"));
    try {
      const outPath = join(dir, "out.txt");
      const secret = "sk-ant-oat01-chunk-boundary-secret-9999";
      const writer = createRedactingFileWriter(outPath, [secret]);
      const payload = `prefix-${secret}-middle-${secret}-suffix\n`;
      // Feed 3-character chunks so every secret spans many chunks.
      for (let i = 0; i < payload.length; i += 3) {
        writer.write(Buffer.from(payload.slice(i, i + 3), "utf8"));
      }
      const res = await writer.end();
      assert.equal(res.leaked, true);
      const written = readFileSync(outPath, "utf8");
      assert.equal(written, "prefix-<redacted>-middle-<redacted>-suffix\n");
      assert.equal(written.includes(secret), false);
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  });

  test("createTranscriptParser skips oversized lines while preserving last result event", () => {
    const parser = createTranscriptParser(256);
    const bigLine = JSON.stringify({ type: "assistant", blob: "x".repeat(400) });
    const resultLine = JSON.stringify({ type: "result", subtype: "success", is_error: false });
    parser.write(`${bigLine}\n${resultLine}\n`);
    const summary = parser.end();
    assert.equal(summary.oversizedLineCount, 1);
    assert.equal(summary.malformedLineCount, 0);
    assert.deepEqual(summary.lastResult, { subtype: "success", is_error: false });
    assert.equal(classifyOutcome({ transcript: summary, tokenLeaked: false, timedOut: false }), null);
  });

  test("spawnProcess streams redacted output to disk and skips parsing lines > 1 MiB", async () => {
    const dir = mkdtempSync(join(tmpdir(), "rocky-spawn-stream-"));
    try {
      const stdoutPath = join(dir, "transcript.jsonl");
      const stderrPath = join(dir, "stderr.txt");
      const secret = "sk-ant-oat01-streamed-secret-token-value";
      const script = [
        'const big = JSON.stringify({ type: "assistant", data: "a".repeat(1100000) });',
        'process.stdout.write(big + "\\n");',
        `process.stdout.write(JSON.stringify({ type: "result", subtype: "success", is_error: false }) + "\\n");`,
        `const s = ${JSON.stringify(secret)};`,
        'process.stderr.write("err-part1-" + s.slice(0, 12));',
        'setTimeout(() => { process.stderr.write(s.slice(12) + "-end\\n"); }, 15);',
      ].join("\n");

      const res = await spawnProcess({
        file: process.execPath,
        args: ["-e", script],
        cwd: repoRoot,
        env: process.env,
        timeoutMs: 15_000,
        stdoutPath,
        stderrPath,
        secrets: [secret],
      });

      assert.equal(res.streamed, true);
      assert.equal(res.exitCode, 0);
      assert.equal(res.timedOut, false);
      assert.equal(res.tokenLeaked, true);
      assert.equal(res.transcript.oversizedLineCount, 1);
      assert.equal(res.transcript.malformedLineCount, 0);
      assert.deepEqual(res.transcript.lastResult, { subtype: "success", is_error: false });

      const writtenStdout = readFileSync(stdoutPath, "utf8");
      assert.ok(writtenStdout.length > 1_100_000, "oversized line must still be written to transcript.jsonl");
      const writtenStderr = readFileSync(stderrPath, "utf8");
      assert.equal(writtenStderr, "err-part1-<redacted>-end\n");
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  });

  test("runTargetCommand runs asynchronously without blocking concurrent event-loop timers", async () => {
    let ticks = 0;
    const timer = setInterval(() => {
      ticks += 1;
    }, 25);
    try {
      const res = await runTargetCommand(
        'node -e setTimeout(()=>console.log("ok"),220)',
        repoRoot,
        process.env,
        10_000,
      );
      assert.equal(res.status, 0);
      assert.equal(res.timedOut, false);
      assert.equal(res.stdoutOverflow, false);
      assert.equal(res.stdout.trim(), "ok");
      assert.ok(ticks >= 2, `expected async timer ticks during grading, saw ${ticks}`);
    } finally {
      clearInterval(timer);
    }
  });

  test("createRedactingFileWriter preserves supplementary Unicode characters split at every byte offset", async () => {
    const dir = mkdtempSync(join(tmpdir(), "rocky-redact-unicode-"));
    try {
      const input = "ab\u{1F600}cd\u{1F680}ef";
      const expectedBytes = Buffer.from(input, "utf8");
      // Test multiple holdback lengths so the holdback cut lands right between high & low surrogates.
      const secretSets = [
        [],
        ["12"],
        ["123"],
        ["1234"],
        ["12345"],
        ["123456"],
        ["1234567"],
      ];
      let caseIdx = 0;
      for (const secretSet of secretSets) {
        // Every single 2-chunk byte split offset across the entire UTF-8 buffer.
        for (let offset = 1; offset < expectedBytes.length; offset += 1) {
          const outPath = join(dir, `split-${caseIdx++}.txt`);
          const writer = createRedactingFileWriter(outPath, secretSet);
          writer.write(expectedBytes.subarray(0, offset));
          writer.write(expectedBytes.subarray(offset));
          const res = await writer.end();
          assert.equal(res.leaked, false);
          assert.deepEqual(
            readFileSync(outPath),
            expectedBytes,
            `byte mismatch for holdback secret=${JSON.stringify(secretSet)} offset=${offset}`,
          );
        }
        // Also 1-byte-at-a-time streaming.
        const oneBytePath = join(dir, `onebyte-${caseIdx++}.txt`);
        const writer = createRedactingFileWriter(oneBytePath, secretSet);
        for (let i = 0; i < expectedBytes.length; i += 1) {
          writer.write(expectedBytes.subarray(i, i + 1));
        }
        await writer.end();
        assert.deepEqual(readFileSync(oneBytePath), expectedBytes);
      }
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  });

  test("redacting writer honours backpressure by pausing source until drain", async () => {
    class FakeWritable extends EventEmitter {
      constructor() {
        super();
        this.chunks = [];
        this.allowNext = false;
      }

      write(chunk) {
        this.chunks.push(chunk);
        return this.allowNext;
      }

      end() {
        this.emit("finish");
        this.emit("close");
      }
    }

    class FakeReadable extends EventEmitter {
      constructor() {
        super();
        this.destroyed = false;
        this.paused = false;
        this.pauseCount = 0;
        this.resumeCount = 0;
      }

      pause() {
        this.paused = true;
        this.pauseCount += 1;
      }

      resume() {
        this.paused = false;
        this.resumeCount += 1;
      }
    }

    const fakeStream = new FakeWritable();
    const fakeSource = new FakeReadable();
    const writer = createRedactingFileWriter("ignored.txt", ["SECRET_TOKEN_XYZ"], {
      stream: fakeStream,
    });
    pipeReadableToRedactingWriter(fakeSource, writer);

    // Emit enough data to flush past holdback and trigger fakeStream.write() === false.
    fakeSource.emit("data", Buffer.from("0123456789abcdefghijklmnopqrstuvwxyz", "utf8"));
    assert.equal(fakeSource.paused, true);
    assert.equal(fakeSource.pauseCount, 1);
    assert.equal(fakeSource.resumeCount, 0);

    // Source stays paused until drain fires.
    fakeStream.allowNext = true;
    fakeStream.emit("drain");
    assert.equal(fakeSource.paused, false);
    assert.equal(fakeSource.resumeCount, 1);

    fakeSource.emit("data", Buffer.from("-tail", "utf8"));
    assert.equal(fakeSource.paused, false);
    assert.equal(fakeSource.pauseCount, 1);

    const endRes = await writer.end();
    assert.equal(endRes.leaked, false);
    assert.equal(fakeStream.chunks.join(""), "0123456789abcdefghijklmnopqrstuvwxyz-tail");
  });

  test("accept returns output-overflow when target stdout exceeds limit regardless of exit status", async () => {
    const workDir = mkdtempSync(join(tmpdir(), "rocky-accept-overflow-"));
    try {
      const limit = 2048;
      // Case 1: exits 0, prints more than limit followed by the accept line.
      writeFileSync(
        join(workDir, "overflow-ok.mjs"),
        `process.stdout.write("x".repeat(${limit + 64}) + "\\nOK!\\n");\n`,
        "utf8",
      );
      const taskZero = {
        id: "OVF0",
        fixture: "ovf",
        protected: [],
        target: { command: "node overflow-ok.mjs" },
        acceptLine: "OK!",
      };
      const resZero = await accept(taskZero, workDir, {
        manifest: { files: {} },
        maxBufferBytes: limit,
      });
      assert.deepEqual(resZero, { solved: false, reason: "output-overflow" });

      // Case 2: boundary truncation that would fabricate an acceptLine if silently sliced.
      writeFileSync(
        join(workDir, "overflow-cut.mjs"),
        `process.stdout.write("a".repeat(${limit - 4}) + "\\nOK!X\\n");\n`,
        "utf8",
      );
      const taskCut = {
        id: "OVFC",
        fixture: "ovf",
        protected: [],
        target: { command: "node overflow-cut.mjs" },
        acceptLine: "OK!",
      };
      const resCut = await accept(taskCut, workDir, {
        manifest: { files: {} },
        maxBufferBytes: limit,
      });
      assert.deepEqual(resCut, { solved: false, reason: "output-overflow" });

      // Case 3: exits non-zero after overflowing stdout -> still output-overflow.
      writeFileSync(
        join(workDir, "overflow-fail.mjs"),
        `process.stdout.write("z".repeat(${limit + 128}) + "\\nOK!\\n"); process.exit(1);\n`,
        "utf8",
      );
      const taskNonZero = {
        id: "OVF1",
        fixture: "ovf",
        protected: [],
        target: { command: "node overflow-fail.mjs" },
        acceptLine: "OK!",
      };
      const resNonZero = await accept(taskNonZero, workDir, {
        manifest: { files: {} },
        maxBufferBytes: limit,
      });
      assert.deepEqual(resNonZero, { solved: false, reason: "output-overflow" });

      // Case 4: overflows stdout and then times out -> output-overflow takes precedence over timeout.
      writeFileSync(
        join(workDir, "overflow-timeout.mjs"),
        `process.stdout.write("q".repeat(${limit + 64}) + "\\n", () => { setTimeout(() => {}, 30000); });\n`,
        "utf8",
      );
      const taskOverflowTimeout = {
        id: "OVFT",
        fixture: "ovf",
        protected: [],
        target: { command: "node overflow-timeout.mjs" },
        acceptLine: "OK!",
      };
      const resOverflowTimeout = await accept(taskOverflowTimeout, workDir, {
        manifest: { files: {} },
        timeoutMs: 200,
        maxBufferBytes: limit,
      });
      assert.deepEqual(resOverflowTimeout, { solved: false, reason: "output-overflow" });

      // Verify default limit is 16 MiB.
      assert.equal(ACCEPT_MAX_BUFFER_BYTES, 16 * 1024 * 1024);
    } finally {
      rmSync(workDir, { recursive: true, force: true });
    }
  });

  test("accept returns output-overflow on stderr-only overflow including when target also times out", async () => {
    const workDir = mkdtempSync(join(tmpdir(), "rocky-accept-stderr-overflow-"));
    try {
      const limit = 2048;
      // Case 1: stderr-only overflow plus timeout -> output-overflow takes precedence over timeout.
      writeFileSync(
        join(workDir, "stderr-overflow-timeout.mjs"),
        `process.stderr.write("e".repeat(${limit + 64}) + "\\n", () => { setTimeout(() => {}, 30000); });\n`,
        "utf8",
      );
      const taskStderrTimeout = {
        id: "OVFSE_T",
        fixture: "ovfse",
        protected: [],
        target: { command: "node stderr-overflow-timeout.mjs" },
        acceptLine: "OK!",
      };
      const resStderrTimeout = await accept(taskStderrTimeout, workDir, {
        manifest: { files: {} },
        timeoutMs: 400,
        maxBufferBytes: limit,
      });
      assert.deepEqual(resStderrTimeout, { solved: false, reason: "output-overflow" });

      // Case 2: stderr-only overflow with exit 0 and acceptLine on stdout -> still output-overflow.
      writeFileSync(
        join(workDir, "stderr-overflow-ok.mjs"),
        `process.stderr.write("w".repeat(${limit + 64}) + "\\n"); process.stdout.write("OK!\\n");\n`,
        "utf8",
      );
      const taskStderrOk = {
        id: "OVFSE_0",
        fixture: "ovfse",
        protected: [],
        target: { command: "node stderr-overflow-ok.mjs" },
        acceptLine: "OK!",
      };
      const resStderrOk = await accept(taskStderrOk, workDir, {
        manifest: { files: {} },
        maxBufferBytes: limit,
      });
      assert.deepEqual(resStderrOk, { solved: false, reason: "output-overflow" });
    } finally {
      rmSync(workDir, { recursive: true, force: true });
    }
  });

  test("runTargetCommand timeout kills asynchronously without spawnSync", async () => {
    const acceptSource = readFileSync(join(evalDir, "accept.mjs"), "utf8");
    assert.equal(acceptSource.includes("spawnSync"), false, "accept.mjs must not call spawnSync");

    let ticks = 0;
    const timer = setInterval(() => {
      ticks += 1;
    }, 20);
    try {
      const res = await runTargetCommand(
        "node -e setTimeout(()=>{},30000)",
        repoRoot,
        process.env,
        150,
      );
      assert.equal(res.timedOut, true);
      assert.equal(res.status, 124);
      assert.ok(ticks >= 2, `expected timer ticks during async timeout kill, saw ${ticks}`);
    } finally {
      clearInterval(timer);
    }
  });

  test("accept timeout awaits injected kill promise before resolving even when kill exceeds grace or child exits early", async () => {
    const workDir = mkdtempSync(join(tmpdir(), "rocky-accept-await-kill-"));
    try {
      writeFileSync(
        join(workDir, "hang.mjs"),
        "setTimeout(() => {}, 30000);\n",
        "utf8",
      );
      const task = {
        id: "TWAIT",
        fixture: "twait",
        protected: [],
        target: { command: "node hang.mjs" },
        acceptLine: "OK!",
      };

      // Case 1: kill promise takes longer than killGraceMs; accept must NOT resolve before kill settles.
      let kill1Settled = false;
      let accept1Resolved = false;
      let resolvedBeforeKill1 = false;
      const p1 = accept(task, workDir, {
        manifest: { files: {} },
        timeoutMs: 80,
        killGraceMs: 50,
        killTree: async (child) => {
          await new Promise((r) => setTimeout(r, 220));
          resolvedBeforeKill1 = accept1Resolved;
          try {
            child.kill("SIGKILL");
          } catch {
            // Already exited.
          }
          kill1Settled = true;
        },
      }).then((res) => {
        accept1Resolved = true;
        assert.equal(kill1Settled, true, "accept resolved before killTree settled (slow kill)");
        return res;
      });
      const res1 = await p1;
      assert.equal(resolvedBeforeKill1, false);
      assert.deepEqual(res1, { solved: false, reason: "timeout" });

      // Case 2: child exits early while kill promise is still pending; accept still waits for kill to settle.
      let kill2Settled = false;
      let accept2Resolved = false;
      let resolvedBeforeKill2 = false;
      const p2 = accept(task, workDir, {
        manifest: { files: {} },
        timeoutMs: 80,
        killGraceMs: 50,
        killTree: async (child) => {
          try {
            child.kill("SIGKILL");
          } catch {
            // Already exited.
          }
          await new Promise((r) => setTimeout(r, 180));
          resolvedBeforeKill2 = accept2Resolved;
          kill2Settled = true;
        },
      }).then((res) => {
        accept2Resolved = true;
        assert.equal(kill2Settled, true, "accept resolved before killTree settled (early child close)");
        return res;
      });
      const res2 = await p2;
      assert.equal(resolvedBeforeKill2, false);
      assert.deepEqual(res2, { solved: false, reason: "timeout" });
    } finally {
      rmSync(workDir, { recursive: true, force: true });
    }
  });
});

describe("runner CLI guards and resume provenance", () => {
  test("runner requires --set", () => {
    const bare = spawnSync(process.execPath, [runnerScript], {
      cwd: repoRoot,
      encoding: "utf8",
      windowsHide: true,
    });
    assert.equal(bare.status, 2);
    assert.match(bare.stderr, /--set/);

    const outDir = mkdtempSync(join(tmpdir(), "rocky-runner-noset-"));
    try {
      const res = spawnSync(
        process.execPath,
        [
          runnerScript,
          "--out",
          outDir,
          "--before",
          "31128bc",
          "--after",
          "HEAD",
          "--auth",
          "token",
        ],
        {
          cwd: repoRoot,
          env: { ...process.env, ROCKY_EVAL_OAUTH_TOKEN: "dummy-token" },
          encoding: "utf8",
          windowsHide: true,
        },
      );
      assert.equal(res.status, 2);
      assert.match(res.stderr, /--set/);
    } finally {
      rmSync(outDir, { recursive: true, force: true });
    }
  });

  test("runner rejects duplicate and empty items in --arms with exit 2", () => {
    for (const badArms of ["none,none", ["none", "none"], "none,,before", ",none", "none,", ["none", ""]]) {
      assert.throws(
        () => parseArms(badArms),
        (err) => err instanceof Error && err.exitCode === 2 && /arm/i.test(err.message),
        `expected parseArms(${JSON.stringify(badArms)}) to throw exitCode 2`,
      );
    }

    const dupCli = spawnSync(
      process.execPath,
      [runnerScript, "--set", "v1", "--arms", "none,none"],
      {
        cwd: repoRoot,
        encoding: "utf8",
        windowsHide: true,
      },
    );
    assert.equal(dupCli.status, 2);
    assert.match(dupCli.stderr, /duplicate arm|--arms/i);
    assert.doesNotMatch(dupCli.stderr, /--out <dir> is required/);

    const emptyItemCli = spawnSync(
      process.execPath,
      [runnerScript, "--set", "v1", "--arms", "none,,before"],
      {
        cwd: repoRoot,
        encoding: "utf8",
        windowsHide: true,
      },
    );
    assert.equal(emptyItemCli.status, 2);
    assert.match(emptyItemCli.stderr, /empty arm|--arms/i);
    assert.doesNotMatch(emptyItemCli.stderr, /--out <dir> is required/);
  });

  test("resume and retry refuse when saved batch.json is missing arms, has different arms, or mismatches legacy v1 set", async () => {
    const baseTmp = mkdtempSync(join(tmpdir(), "rocky-runner-arms-prov-"));
    const outDir = join(baseTmp, "out");
    const rootDir = join(baseTmp, "sbx");
    const cacheDir = join(baseTmp, "cache");
    let packCalls = 0;
    const executed = [];

    try {
      const fakeDeps = makeFakeDeps({
        packArm: async (sha, dir) => {
          packCalls += 1;
          return join(dir, `rocky-${sha}.tgz`);
        },
        runClaude: async ({ runId }) => {
          executed.push(runId);
          return {
            stdout: `${JSON.stringify({ type: "result", subtype: "success", is_error: false })}\n`,
            stderr: "",
            exitCode: 0,
            timedOut: false,
          };
        },
      });

      const baseOpts = {
        set: "v1",
        arms: ["none"],
        outDir,
        rootDir,
        cacheDir,
        beforeRef: "31128bc",
        afterRef: "origin/main",
        auth: { kind: "token" },
        secrets: [],
        concurrency: 1,
        k: 1,
        seed: 7,
        only: ["SMOKE"],
      };

      await runBatch(baseOpts, fakeDeps);
      assert.equal(executed.length, 1);
      assert.equal(packCalls, 0);

      const batchPath = join(outDir, "batch.json");
      const savedBatch = JSON.parse(readFileSync(batchPath, "utf8"));

      // 1. Saved batch missing `arms` refuses both plain resume and --retry-invalid (even with matching or 3-arm request).
      const withoutArms = { ...savedBatch };
      delete withoutArms.arms;
      writeFileSync(batchPath, `${JSON.stringify(withoutArms, null, 2)}\n`, "utf8");

      for (const retryInvalid of [false, true]) {
        for (const requestedArms of [["none", "before", "after"], ["none"]]) {
          await assert.rejects(
            () => runBatch({ ...baseOpts, arms: requestedArms, retryInvalid }, fakeDeps),
            (err) => {
              assert.ok(err instanceof ProvenanceMismatchError);
              assert.equal(err.exitCode, 2);
              assert.ok(err.differingFields.includes("arms"));
              assert.match(err.message, /\barms\b/);
              return true;
            },
          );
        }
      }
      assert.equal(executed.length, 1, "must not run new tasks when saved arms is missing");
      assert.equal(packCalls, 0, "must not pack arms when saved arms is missing");

      // 2. Saved batch with `arms: ["none"]` reopened with different arms refuses both plain resume and --retry-invalid.
      writeFileSync(batchPath, `${JSON.stringify(savedBatch, null, 2)}\n`, "utf8");
      for (const retryInvalid of [false, true]) {
        await assert.rejects(
          () => runBatch({ ...baseOpts, arms: ["none", "before", "after"], retryInvalid }, fakeDeps),
          (err) => {
            assert.ok(err instanceof ProvenanceMismatchError);
            assert.equal(err.exitCode, 2);
            assert.ok(err.differingFields.includes("arms"));
            assert.match(err.message, /\barms\b/);
            return true;
          },
        );
      }
      assert.equal(executed.length, 1);
      assert.equal(packCalls, 0);

      // 3. Saved batch missing `set` is treated as legacy "v1": resume with set="v1" succeeds, set="v2" refuses on resume and retry.
      const legacyBatch = { ...savedBatch };
      delete legacyBatch.set;
      writeFileSync(batchPath, `${JSON.stringify(legacyBatch, null, 2)}\n`, "utf8");

      const legacyResume = await runBatch({ ...baseOpts, set: "v1" }, fakeDeps);
      assert.equal(legacyResume.ran, 0);
      assert.equal(legacyResume.skipped, 1);

      const v2Manifest = {
        ...manifest,
        tasks: manifest.tasks.map((task) => (task.id === "SMOKE" ? { ...task, set: "v2" } : task)),
        taskSets: {
          ...manifest.taskSets,
          v2: savedBatch.taskSetSha256,
        },
      };
      for (const retryInvalid of [false, true]) {
        await assert.rejects(
          () => runBatch({ ...baseOpts, set: "v2", retryInvalid }, { ...fakeDeps, manifest: v2Manifest }),
          (err) => {
            assert.ok(err instanceof ProvenanceMismatchError);
            assert.equal(err.exitCode, 2);
            assert.ok(err.differingFields.includes("set"));
            assert.match(err.message, /\bset\b/);
            return true;
          },
        );
      }
    } finally {
      rmSync(baseTmp, { recursive: true, force: true });
    }
  });

  test("runner prints usage and exits 0 on --help", () => {
    const res = spawnSync(process.execPath, [runnerScript, "--help"], {
      cwd: repoRoot,
      encoding: "utf8",
      windowsHide: true,
    });
    assert.equal(res.status, 0);
    assert.match(res.stdout, /--out/);
    assert.match(res.stdout, /--before/);
    assert.match(res.stdout, /--after/);
    assert.match(res.stdout, /--auth token/);
    assert.match(res.stdout, /Codex also supports --auth copy-credentials --from <auth.json> --concurrency 1/);
    assert.match(res.stdout, /--root/);
    assert.match(res.stdout, /--cache/);
    assert.match(res.stdout, /--only/);
    assert.match(res.stdout, /--retry-invalid/);
  });

  test("runner exits 2 with disabled message on --auth copy-credentials", async () => {
    const bare = spawnSync(process.execPath, [runnerScript, "--auth", "copy-credentials"], {
      cwd: repoRoot,
      encoding: "utf8",
      windowsHide: true,
    });
    assert.equal(bare.status, 2);
    assert.ok(
      bare.stderr.includes(COPY_CREDENTIALS_DISABLED_MESSAGE),
      `expected disabled message, got: ${bare.stderr}`,
    );

    const outDir = mkdtempSync(join(tmpdir(), "rocky-runner-copy-disabled-"));
    try {
      const withArgs = spawnSync(
        process.execPath,
        [
          runnerScript,
          "--out",
          outDir,
          "--before",
          "31128bc",
          "--after",
          "HEAD",
          "--auth",
          "copy-credentials",
          "--from",
          join(outDir, ".credentials.json"),
        ],
        { cwd: repoRoot, encoding: "utf8", windowsHide: true },
      );
      assert.equal(withArgs.status, 2);
      assert.ok(
        withArgs.stderr.includes(COPY_CREDENTIALS_DISABLED_MESSAGE),
        `expected disabled message with full flags, got: ${withArgs.stderr}`,
      );

      await assert.rejects(
        () => runBatch(
          {
            set: "v1",
            outDir,
            rootDir: join(outDir, "sbx"),
            cacheDir: join(outDir, "cache"),
            beforeRef: "31128bc",
            afterRef: "origin/main",
            auth: { kind: "copy-credentials", from: join(outDir, ".credentials.json") },
            concurrency: 1,
            k: 1,
            seed: 7,
            only: ["SMOKE"],
          },
          makeFakeDeps(),
        ),
        (err) => {
          assert.equal(err.exitCode, 2);
          assert.equal(err.message, COPY_CREDENTIALS_DISABLED_MESSAGE);
          return true;
        },
      );
    } finally {
      rmSync(outDir, { recursive: true, force: true });
    }
  });

  test("runner refuses an out dir inside the repo", () => {
    const res = spawnSync(process.execPath, [runnerScript, "--set", "v1", "--out", "."], {
      cwd: repoRoot,
      encoding: "utf8",
      windowsHide: true,
    });
    assert.equal(res.status, 2);
    assert.match(res.stderr, /outside the repo/i);
  });

  test("runner refuses an out dir in the enclosing workspace", () => {
    const sibling = join(dirname(repoRoot), "tmp-runner-out");
    const res = spawnSync(process.execPath, [runnerScript, "--set", "v1", "--out", sibling], {
      cwd: repoRoot,
      encoding: "utf8",
      windowsHide: true,
    });
    assert.equal(res.status, 2);
    assert.match(res.stderr, /outside the repo/i);
  });

  test("runner refuses a cache dir inside the repo or workspace", () => {
    const outDir = mkdtempSync(join(tmpdir(), "rocky-runner-out-"));
    try {
      const insideCache = join(repoRoot, "tmp-cache");
      const res = spawnSync(
        process.execPath,
        [
          runnerScript,
          "--set",
          "v1",
          "--out",
          outDir,
          "--cache",
          insideCache,
          "--before",
          "31128bc",
          "--after",
          "HEAD",
          "--auth",
          "token",
        ],
        {
          cwd: repoRoot,
          env: { ...process.env, ROCKY_EVAL_OAUTH_TOKEN: "dummy-token" },
          encoding: "utf8",
          windowsHide: true,
        },
      );
      assert.equal(res.status, 2);
      assert.match(res.stderr, /outside the repo/i);
    } finally {
      rmSync(outDir, { recursive: true, force: true });
    }
  });

  test("runner exits 2 when ROCKY_EVAL_OAUTH_TOKEN is missing in token mode", () => {
    const outDir = mkdtempSync(join(tmpdir(), "rocky-runner-tok-"));
    try {
      const env = { ...process.env };
      delete env.ROCKY_EVAL_OAUTH_TOKEN;
      const res = spawnSync(
        process.execPath,
        [
          runnerScript,
          "--set",
          "v1",
          "--out",
          outDir,
          "--before",
          "31128bc",
          "--after",
          "HEAD",
          "--auth",
          "token",
        ],
        { cwd: repoRoot, env, encoding: "utf8", windowsHide: true },
      );
      assert.equal(res.status, 2);
      assert.match(res.stderr, /ROCKY_EVAL_OAUTH_TOKEN/);
    } finally {
      rmSync(outDir, { recursive: true, force: true });
    }
  });

  test("runner exits 2 when --k is outside 1..12", async () => {
    assert.equal(MAX_K, 12);
    assert.equal(schedule(["T01"], ARMS, MAX_K, DEFAULT_SEED).length, 36);
    assert.throws(
      () => schedule(["T01"], ARMS, 13, DEFAULT_SEED),
      (err) => err instanceof RangeError && /1\.\.12/.test(err.message),
    );
    assert.throws(
      () => schedule(["T01"], ARMS, 0, DEFAULT_SEED),
      (err) => err instanceof RangeError && /1\.\.12/.test(err.message),
    );

    for (const badK of ["13", "0", "-1"]) {
      const res = spawnSync(process.execPath, [runnerScript, "--k", badK], {
        cwd: repoRoot,
        encoding: "utf8",
        windowsHide: true,
      });
      assert.equal(res.status, 2, `expected exit 2 for --k ${badK}, got ${res.status}`);
      assert.match(res.stderr, /--k/);
      assert.match(res.stderr, /1\.\.12/);
    }

    const outDir = mkdtempSync(join(tmpdir(), "rocky-runner-maxk-"));
    try {
      await assert.rejects(
        () => runBatch(
          {
            set: "v1",
            outDir,
            rootDir: join(outDir, "sbx"),
            cacheDir: join(outDir, "cache"),
            beforeRef: "31128bc",
            afterRef: "HEAD",
            auth: { kind: "token" },
            concurrency: 1,
            k: 13,
            seed: 7,
            only: ["SMOKE"],
          },
          makeFakeDeps(),
        ),
        (err) => err instanceof RangeError && err.exitCode === 2 && /1\.\.12/.test(err.message),
      );
    } finally {
      rmSync(outDir, { recursive: true, force: true });
    }
  });

  test("runner exits 2 when --only specifies an unknown task ID", () => {
    const outDir = mkdtempSync(join(tmpdir(), "rocky-runner-only-"));
    const rootDir = mkdtempSync(join(tmpdir(), "rocky-runner-root-"));
    try {
      const res = spawnSync(
        process.execPath,
        [
          runnerScript,
          "--set",
          "v1",
          "--out",
          outDir,
          "--root",
          rootDir,
          "--before",
          "31128bc",
          "--after",
          "HEAD",
          "--auth",
          "token",
          "--only",
          "NO_SUCH_TASK",
        ],
        {
          cwd: repoRoot,
          env: { ...process.env, ROCKY_EVAL_OAUTH_TOKEN: "dummy-token" },
          encoding: "utf8",
          windowsHide: true,
        },
      );
      assert.equal(res.status, 2);
      assert.match(res.stderr, /Unknown task/i);
    } finally {
      rmSync(outDir, { recursive: true, force: true });
      rmSync(rootDir, { recursive: true, force: true });
    }
  });

  test("CLI exits 2 naming differing fields when batch.json seed is tampered on resume", () => {
    const baseTmp = mkdtempSync(join(tmpdir(), "rocky-runner-prov-cli-"));
    const outDir = join(baseTmp, "out");
    const rootDir = join(baseTmp, "sbx");
    const fakeBin = join(baseTmp, "bin");
    mkdirSync(outDir, { recursive: true });
    mkdirSync(rootDir, { recursive: true });
    mkdirSync(fakeBin, { recursive: true });

    try {
      // Stub claude on PATH so real claude is never invoked during the CLI check.
      if (process.platform === "win32") {
        writeFileSync(join(fakeBin, "claude.cmd"), "@echo 2.1.330 (Claude Code)\r\n", "utf8");
      } else {
        const stub = join(fakeBin, "claude");
        writeFileSync(stub, "#!/bin/sh\necho '2.1.330 (Claude Code)'\n", "utf8");
        chmodSync(stub, 0o755);
      }

      const headRes = spawnSync("git", ["rev-parse", "HEAD"], {
        cwd: repoRoot,
        encoding: "utf8",
        windowsHide: true,
      });
      const headSha = headRes.stdout.trim();
      const beforeRes = spawnSync("git", ["rev-parse", "--verify", "31128bc^{commit}"], {
        cwd: repoRoot,
        encoding: "utf8",
        windowsHide: true,
      });
      const beforeSha = beforeRes.stdout.trim();

      writeFileSync(
        join(outDir, "batch.json"),
        `${JSON.stringify({
          v: 1,
          set: "v1",
          claudeVersion: "2.1.330 (Claude Code)",
          model: MODEL,
          claudeFlags: [...CLAUDE_FLAGS],
          beforeSha,
          afterSha: headSha,
          evaluatorCommit: headSha,
          taskSetSha256: manifest.taskSetSha256,
          seed: 999999,
          k: 1,
          concurrency: 2,
          arms: [...ARMS],
          taskIds: ["SMOKE"],
        }, null, 2)}\n`,
        "utf8",
      );

      // Use a root dir without ancestor CLAUDE.md/.claude; on win32 tmpdir is under C:\Users\<user>
      // which may have .claude, so pick a top-level temp path if needed, or assert before/after.
      const pathKey = Object.keys(process.env).find((key) => key.toUpperCase() === "PATH") ?? "PATH";
      const sep = process.platform === "win32" ? ";" : ":";
      const env = {
        ...process.env,
        [pathKey]: `${fakeBin}${sep}${process.env[pathKey] ?? ""}`,
        ROCKY_EVAL_OAUTH_TOKEN: "dummy-token",
      };

      const cliRoot = process.platform === "win32"
        ? join(process.env.SystemDrive ? `${process.env.SystemDrive}\\` : "C:\\", `rocky-eval-prov-test-${process.pid}`)
        : rootDir;
      mkdirSync(cliRoot, { recursive: true });
      try {
        const res = spawnSync(
          process.execPath,
          [
            runnerScript,
            "--set",
            "v1",
            "--out",
            outDir,
            "--root",
            cliRoot,
            "--before",
            "31128bc",
            "--after",
            "HEAD",
            "--auth",
            "token",
            "--only",
            "SMOKE",
            "--k",
            "1",
            "--seed",
            "7",
          ],
          { cwd: repoRoot, env, encoding: "utf8", windowsHide: true },
        );
        assert.equal(res.status, 2, `expected exit 2, got ${res.status}: ${res.stderr}`);
        assert.match(res.stderr, /\bseed\b/);
      } finally {
        if (cliRoot !== rootDir) {
          rmSync(cliRoot, { recursive: true, force: true });
        }
      }
    } finally {
      rmSync(baseTmp, { recursive: true, force: true });
    }
  });
});

describe("spawnProcess timeout and win32 stray sweep", () => {
  test("captures stdout/stderr and hard-kills runaway processes on timeout", async () => {
    const fast = await spawnProcess({
      file: process.execPath,
      args: ["-e", 'process.stdout.write("hello\\n"); process.stderr.write("warn\\n");'],
      cwd: repoRoot,
      env: process.env,
      timeoutMs: 10_000,
    });
    assert.equal(fast.timedOut, false);
    assert.equal(fast.exitCode, 0);
    assert.equal(fast.stdout, "hello\n");
    assert.equal(fast.stderr, "warn\n");

    const slow = await spawnProcess({
      file: process.execPath,
      args: ["-e", "setTimeout(() => {}, 30000);"],
      cwd: repoRoot,
      env: process.env,
      timeoutMs: 200,
    });
    assert.equal(slow.timedOut, true);
    assert.equal(slow.killFailed, false);
    if (process.platform === "win32") {
      assert.equal(slow.taskkillStatus, 0);
    } else {
      assert.equal(slow.taskkillStatus, null);
    }
  });

  test(
    "sweepWin32Strays finds and kills detached descendants referencing the sandbox dir",
    { skip: process.platform !== "win32" },
    async () => {
      const fakeSandboxDir = mkdtempSync(join(tmpdir(), "rocky-stray-sweep-"));
      let strayPid = null;
      try {
        const scriptPath = join(fakeSandboxDir, "stray-child.mjs");
        writeFileSync(scriptPath, "setTimeout(() => {}, 60000);\n", "utf8");
        const child = spawn(process.execPath, [scriptPath], {
          cwd: repoRoot,
          stdio: "ignore",
          detached: true,
          windowsHide: true,
        });
        child.unref();
        strayPid = child.pid;
        assert.ok(typeof strayPid === "number" && strayPid > 0);

        const killed = await sweepWin32Strays(fakeSandboxDir);
        assert.ok(killed >= 1, `expected sweepWin32Strays to kill at least 1 stray, got ${killed}`);

        // Confirm the stray PID is no longer alive.
        assert.throws(() => process.kill(strayPid, 0));
      } finally {
        if (typeof strayPid === "number") {
          try {
            process.kill(strayPid, "SIGKILL");
          } catch {
            // Already dead.
          }
        }
        rmSync(fakeSandboxDir, { recursive: true, force: true });
      }
    },
  );
});

describe("runBatch orchestration, artifacts, redaction, provenance, retries, and crash isolation", () => {
  test("packs arms sequentially once before runs, writes provenance, filters copies, redacts secrets, isolates crashes, and supports resume/--retry-invalid", async () => {
    const baseTmp = mkdtempSync(join(tmpdir(), "rocky-runner-batch-"));
    const outDir = join(baseTmp, "batch-out");
    const rootDir = join(baseTmp, "sbx-root");
    const cacheDir = join(baseTmp, "pack-cache");
    const secretToken = "sk-ant-oat01-super-secret-eval-token";

    try {
      const events = [];
      let activePacks = 0;
      let maxConcurrentPacks = 0;
      let activeRuns = 0;
      let maxConcurrentRuns = 0;
      const destroyedSandboxes = [];
      const callCounts = new Map();

      const fakeDeps = makeFakeDeps({
        getClaudeVersion: () => `2.1.330 (Claude Code) ${secretToken}`,
        packArm: async (sha, dir) => {
          assert.equal(dir, cacheDir);
          activePacks += 1;
          maxConcurrentPacks = Math.max(maxConcurrentPacks, activePacks);
          events.push(`pack:start:${sha}`);
          await new Promise((r) => setTimeout(r, 15));
          events.push(`pack:end:${sha}`);
          activePacks -= 1;
          return join(dir, `rocky-${sha}.tgz`);
        },
        createSandbox: async ({ arm, runId, root, tgz }) => {
          events.push(`run:start:${runId}`);
          if (arm === "before") assert.match(tgz, /rocky-31128bc/);
          if (arm === "after") assert.match(tgz, /rocky-aaaaaaa/);
          if (arm === "none") assert.equal(tgz, undefined);
          const dir = join(root, runId);
          const home = join(dir, "home");
          const configDir = join(home, ".claude");
          const rockyHome = join(dir, "rocky-home");
          const taskDir = join(dir, "task");
          mkdirSync(configDir, { recursive: true });
          mkdirSync(rockyHome, { recursive: true });
          mkdirSync(taskDir, { recursive: true });
          writeFileSync(join(configDir, ".credentials.json"), '{"secret":"never-copy"}\n', "utf8");
          writeFileSync(join(home, "host-leak.txt"), "do-not-copy\n", "utf8");
          return { dir, home, configDir, rockyHome, taskDir, prefixBin: null, env: {} };
        },
        materializeTask: async (task, sandbox, arm) => {
          mkdirSync(join(sandbox.taskDir, ".git"), { recursive: true });
          writeFileSync(join(sandbox.taskDir, ".git", "HEAD"), "ref: refs/heads/main\n", "utf8");
          writeFileSync(join(sandbox.taskDir, "solution.txt"), `arm=${arm} task=${task.id}\n`, "utf8");
          if (arm === "before") {
            writeFileSync(join(sandbox.rockyHome, "memory.jsonl"), '{"kind":"failure"}\n', "utf8");
            writeFileSync(join(sandbox.rockyHome, "extra-ignored.json"), '{"ignore":true}\n', "utf8");
          } else if (arm === "after") {
            writeFileSync(join(sandbox.rockyHome, "memory.jsonl"), '{"kind":"failure"}\n', "utf8");
            writeFileSync(join(sandbox.rockyHome, "advisories.jsonl"), '{"lane":"run","delivered":true}\n', "utf8");
            writeFileSync(join(sandbox.rockyHome, "cards.jsonl"), '{"ignore":true}\n', "utf8");
          } else {
            writeFileSync(join(sandbox.rockyHome, "memory.jsonl"), "should-not-copy-for-none\n", "utf8");
          }
          return { runs: [], cards: 0 };
        },
        runClaude: async ({ runId }) => {
          activeRuns += 1;
          maxConcurrentRuns = Math.max(maxConcurrentRuns, activeRuns);
          const count = (callCounts.get(runId) ?? 0) + 1;
          callCounts.set(runId, count);
          await new Promise((r) => setTimeout(r, 25));
          activeRuns -= 1;

          if (runId === "SMOKE-before-b1" && count === 1) {
            throw new Error(`simulated crash with token ${secretToken}`);
          }
          if (runId === "SMOKE-after-b1") {
            // On retry, verify retries.json was updated BEFORE launch and old run.json is still intact.
            if (count > 1) {
              const oldDir = join(outDir, "runs", runId);
              const durableRetries = JSON.parse(readFileSync(join(oldDir, "retries.json"), "utf8"));
              assert.equal(durableRetries.count, count - 1);
              const oldRun = JSON.parse(readFileSync(join(oldDir, "run.json"), "utf8"));
              assert.equal(oldRun.retries, count - 2);
              assert.equal(existsSync(`${oldDir}.next`), true);
            }
            return {
              stdout: `${JSON.stringify({ type: "result", subtype: "error_api", is_error: true })}\n`,
              stderr: "upstream 500 error\n",
              exitCode: 1,
              timedOut: false,
            };
          }
          if (runId === "SMOKE-none-b1") {
            return {
              stdout: `${JSON.stringify({ type: "result", subtype: "success", is_error: false })}\n`,
              stderr: "clean stderr\n",
              exitCode: 0,
              timedOut: false,
            };
          }
          if (runId === "SMOKE-none-b2") {
            return {
              stdout: "",
              stderr: "timed out\n",
              exitCode: null,
              timedOut: true,
              killFailed: true,
              taskkillStatus: 128,
            };
          }
          return {
            stdout: `${JSON.stringify({ type: "result", subtype: "success", is_error: false })}\n`,
            stderr: "clean stderr\n",
            exitCode: 0,
            timedOut: false,
          };
        },
        destroySandbox: async (sandbox) => {
          destroyedSandboxes.push(sandbox.dir);
          rmSync(sandbox.dir, { recursive: true, force: true });
        },
        sweepStrays: async () => 1,
      });

      const baseOpts = {
        set: "v1",
        outDir,
        rootDir,
        cacheDir,
        beforeRef: "31128bc",
        afterRef: "origin/main",
        auth: { kind: "token" },
        secrets: [secretToken],
        concurrency: 2,
        k: 2,
        seed: 7,
        only: ["SMOKE"],
        retryInvalid: false,
      };

      await runBatch(baseOpts, fakeDeps);

      // 1. Packing happened once per arm, sequentially, strictly before any run started.
      assert.equal(maxConcurrentPacks, 1);
      const packIndices = events
        .map((ev, idx) => (ev.startsWith("pack:") ? idx : -1))
        .filter((idx) => idx >= 0);
      const firstRunIdx = events.findIndex((ev) => ev.startsWith("run:start:"));
      assert.equal(packIndices.length, 4);
      assert.ok(Math.max(...packIndices) < firstRunIdx, `packs must finish before first run: ${events.join(", ")}`);
      assert.ok(maxConcurrentRuns >= 2, `expected concurrent runs with concurrency=2, saw max=${maxConcurrentRuns}`);

      // 2. Every sandbox was destroyed, even the crashed run.
      assert.equal(destroyedSandboxes.length, 6);

      // 3. batch.json provenance check (ownerBaseline + ownerCheck recorded, secret redacted).
      const batchJson = JSON.parse(readFileSync(join(outDir, "batch.json"), "utf8"));
      assert.equal(batchJson.model, MODEL);
      assert.deepEqual(batchJson.claudeFlags, CLAUDE_FLAGS);
      assert.equal(batchJson.beforeSha, "31128bc000000000000000000000000000000001");
      assert.equal(batchJson.afterSha, "aaaaaaa000000000000000000000000000000002");
      assert.equal(batchJson.evaluatorCommit, "bbbbbbb000000000000000000000000000000003");
      assert.equal(batchJson.taskSetSha256, manifest.taskSetSha256);
      assert.equal(batchJson.claudeVersion, "2.1.330 (Claude Code) <redacted>");
      assert.deepEqual(batchJson.claudeMdSha256, {
        none: sha256Text(renderClaudeMd("none")),
        before: sha256Text(renderClaudeMd("before")),
        after: sha256Text(renderClaudeMd("after")),
      });
      assert.equal(batchJson.seed, 7);
      assert.equal(batchJson.k, 2);
      assert.equal(batchJson.concurrency, 2);
      assert.equal(typeof batchJson.ownerBaseline.memoryBytes, "number");
      assert.equal(batchJson.ownerCheck.leak, false);
      assert.equal(batchJson.scheduledRuns, 6);
      assert.equal(typeof batchJson.completedAt, "string");
      assert.ok(batchJson.completedAt.length > 0);
      assert.equal("incomplete" in batchJson, false);

      // 4. Artifact filtering checks: final/ without .git; rocky-home/ filtered; no home/.claude.
      const noneDir = join(outDir, "runs", "SMOKE-none-b1");
      assert.equal(existsSync(join(noneDir, "final", "solution.txt")), true);
      assert.equal(existsSync(join(noneDir, "final", ".git")), false);
      assert.equal(existsSync(join(noneDir, "rocky-home")), false);
      assert.equal(existsSync(join(noneDir, "home")), false);
      assert.equal(existsSync(join(noneDir, ".claude")), false);

      const beforeB2Dir = join(outDir, "runs", "SMOKE-before-b2");
      assert.deepEqual(listAllFiles(join(beforeB2Dir, "rocky-home")), ["memory.jsonl"]);
      assert.equal(existsSync(join(beforeB2Dir, "final", ".git")), false);

      const afterB2Dir = join(outDir, "runs", "SMOKE-after-b2");
      assert.deepEqual(listAllFiles(join(afterB2Dir, "rocky-home")), ["advisories.jsonl", "memory.jsonl"]);

      // 5. Crash run wrote run.json with harness_crash and redacted error; batch continued.
      const crashedRun = JSON.parse(readFileSync(join(outDir, "runs", "SMOKE-before-b1", "run.json"), "utf8"));
      assert.equal(crashedRun.invalid, "harness_crash");
      assert.equal(crashedRun.retries, 0);
      assert.match(crashedRun.error, /<redacted>/);
      assert.doesNotMatch(crashedRun.error, new RegExp(secretToken));

      const apiErrRun = JSON.parse(readFileSync(join(outDir, "runs", "SMOKE-after-b1", "run.json"), "utf8"));
      assert.equal(apiErrRun.invalid, "api_error");
      assert.equal(apiErrRun.retries, 0);

      const cleanNoneRun = JSON.parse(readFileSync(join(outDir, "runs", "SMOKE-none-b1", "run.json"), "utf8"));
      assert.equal(cleanNoneRun.invalid, null);
      assert.equal(cleanNoneRun.strayKilled, 1);

      const timedOutRun = JSON.parse(readFileSync(join(outDir, "runs", "SMOKE-none-b2", "run.json"), "utf8"));
      assert.equal(timedOutRun.invalid, "timeout");
      assert.equal(timedOutRun.timedOut, true);
      assert.equal(timedOutRun.killFailed, true);
      assert.equal(timedOutRun.taskkillStatus, 128);
      assert.equal(cleanNoneRun.killFailed, false);
      assert.equal(cleanNoneRun.taskkillStatus, null);

      // 6. Token secret NEVER appears in any file under outDir.
      for (const rel of listAllFiles(outDir)) {
        const text = readFileSync(join(outDir, rel), "utf8");
        assert.equal(text.includes(secretToken), false, `secret leaked in ${rel}`);
      }

      // 7. Plain resume (with different concurrency allowed) skips every existing run.json.
      const beforeResumeCounts = new Map(callCounts);
      await runBatch({ ...baseOpts, concurrency: 4 }, fakeDeps);
      assert.deepEqual(callCounts, beforeResumeCounts);

      // 8. --retry-invalid re-runs ONLY harness_crash and api_error (not timeout, token_leak, or valid),
      //    increments retries via retries.json + .next swap, and stops after 2 retries.
      await runBatch({ ...baseOpts, retryInvalid: true }, fakeDeps);
      assert.equal(callCounts.get("SMOKE-before-b1"), 2);
      assert.equal(callCounts.get("SMOKE-after-b1"), 2);
      assert.equal(callCounts.get("SMOKE-none-b1"), 1);
      assert.equal(callCounts.get("SMOKE-none-b2"), 1);
      const retriedCrash = JSON.parse(readFileSync(join(outDir, "runs", "SMOKE-before-b1", "run.json"), "utf8"));
      assert.equal(retriedCrash.invalid, null);
      assert.equal(retriedCrash.retries, 1);
      assert.equal(existsSync(join(outDir, "runs", "SMOKE-before-b1.next")), false);
      assert.equal(existsSync(join(outDir, "runs", "SMOKE-before-b1.prev")), false);

      const retriedApi1 = JSON.parse(readFileSync(join(outDir, "runs", "SMOKE-after-b1", "run.json"), "utf8"));
      assert.equal(retriedApi1.invalid, "api_error");
      assert.equal(retriedApi1.retries, 1);

      // Retry 2: only SMOKE-after-b1 runs (retries=2).
      await runBatch({ ...baseOpts, retryInvalid: true }, fakeDeps);
      assert.equal(callCounts.get("SMOKE-before-b1"), 2);
      assert.equal(callCounts.get("SMOKE-after-b1"), 3);
      const retriedApi2 = JSON.parse(readFileSync(join(outDir, "runs", "SMOKE-after-b1", "run.json"), "utf8"));
      assert.equal(retriedApi2.invalid, "api_error");
      assert.equal(retriedApi2.retries, 2);

      // Retry 3: capped at 2 retries, so nothing runs.
      await runBatch({ ...baseOpts, retryInvalid: true }, fakeDeps);
      assert.equal(callCounts.get("SMOKE-after-b1"), 3);
    } finally {
      rmSync(baseTmp, { recursive: true, force: true });
    }
  });

  test("skips symlinks/junctions at final/ and rocky-home/ boundaries and lists them in run.json.skippedLinks", async (t) => {
    const baseTmp = mkdtempSync(join(tmpdir(), "rocky-runner-links-"));
    const outDir = join(baseTmp, "out");
    const rootDir = join(baseTmp, "sbx");
    const cacheDir = join(baseTmp, "cache");
    const outsideDir = join(baseTmp, "outside");
    mkdirSync(outsideDir, { recursive: true });
    const outsideSecretFile = join(outsideDir, "host-secret.txt");
    writeFileSync(outsideSecretFile, "OUTSIDE-SECRET-DATA\n", "utf8");

    try {
      let createdTaskLink = false;
      let createdRockyLink = false;

      const fakeDeps = makeFakeDeps({
        materializeTask: async (task, sandbox, arm) => {
          writeFileSync(join(sandbox.taskDir, "ok.txt"), "safe\n", "utf8");
          const taskLinkPath = join(sandbox.taskDir, "escape-link");
          try {
            symlinkSync(outsideSecretFile, taskLinkPath, "file");
            createdTaskLink = true;
          } catch {
            if (process.platform === "win32") {
              try {
                symlinkSync(outsideDir, taskLinkPath, "junction");
                createdTaskLink = true;
              } catch {
                createdTaskLink = false;
              }
            }
          }
          if (arm === "after") {
            const rockyLink = join(sandbox.rockyHome, "memory.jsonl");
            try {
              symlinkSync(outsideSecretFile, rockyLink, "file");
              createdRockyLink = true;
            } catch {
              if (process.platform === "win32") {
                try {
                  symlinkSync(outsideDir, rockyLink, "junction");
                  createdRockyLink = true;
                } catch {
                  createdRockyLink = false;
                }
              }
            }
          }
          return { runs: [], cards: 0 };
        },
      });

      await runBatch(
        {
          set: "v1",
          outDir,
          rootDir,
          cacheDir,
          beforeRef: "31128bc",
          afterRef: "origin/main",
          auth: { kind: "token" },
          secrets: [],
          concurrency: 1,
          k: 1,
          seed: 7,
          only: ["SMOKE"],
        },
        fakeDeps,
      );

      if (!createdTaskLink) {
        t.skip("platform refused symlink and junction creation");
        return;
      }

      const afterRunDir = join(outDir, "runs", "SMOKE-after-b1");
      assert.equal(existsSync(join(afterRunDir, "final", "ok.txt")), true);
      assert.equal(existsSync(join(afterRunDir, "final", "escape-link")), false);

      const afterRun = JSON.parse(readFileSync(join(afterRunDir, "run.json"), "utf8"));
      assert.ok(
        afterRun.skippedLinks.includes("final/escape-link"),
        `expected final/escape-link in skippedLinks, got ${JSON.stringify(afterRun.skippedLinks)}`,
      );
      if (createdRockyLink) {
        assert.equal(existsSync(join(afterRunDir, "rocky-home", "memory.jsonl")), false);
        assert.ok(
          afterRun.skippedLinks.includes("rocky-home/memory.jsonl"),
          `expected rocky-home/memory.jsonl in skippedLinks, got ${JSON.stringify(afterRun.skippedLinks)}`,
        );
      }
      for (const rel of listAllFiles(outDir)) {
        const text = readFileSync(join(outDir, rel), "utf8");
        assert.equal(text.includes("OUTSIDE-SECRET-DATA"), false, `outside file leaked into ${rel}`);
      }
    } finally {
      rmSync(baseTmp, { recursive: true, force: true });
    }
  });

  test("rejects resume before packing when batch.json provenance mismatches", async () => {
    const baseTmp = mkdtempSync(join(tmpdir(), "rocky-runner-prov-"));
    const outDir = join(baseTmp, "out");
    const rootDir = join(baseTmp, "sbx");
    const cacheDir = join(baseTmp, "cache");
    let packCalls = 0;

    try {
      const fakeDeps = makeFakeDeps({
        packArm: async (sha, dir) => {
          packCalls += 1;
          return join(dir, `rocky-${sha}.tgz`);
        },
      });
      const opts = {
        set: "v1",
        outDir,
        rootDir,
        cacheDir,
        beforeRef: "31128bc",
        afterRef: "origin/main",
        auth: { kind: "token" },
        secrets: [],
        concurrency: 1,
        k: 1,
        seed: 7,
        only: ["SMOKE"],
      };

      await runBatch(opts, fakeDeps);
      assert.equal(packCalls, 2);

      // Tamper batch.json seed and verify resume fails with exitCode 2 BEFORE packing.
      const batchPath = join(outDir, "batch.json");
      const batch = JSON.parse(readFileSync(batchPath, "utf8"));
      batch.seed = 999;
      writeFileSync(batchPath, `${JSON.stringify(batch, null, 2)}\n`, "utf8");

      await assert.rejects(
        () => runBatch(opts, fakeDeps),
        (err) => {
          assert.ok(err instanceof ProvenanceMismatchError);
          assert.equal(err.exitCode, 2);
          assert.match(err.message, /\bseed\b/);
          return true;
        },
      );
      assert.equal(packCalls, 2, "packArm must not be called on provenance mismatch");
    } finally {
      rmSync(baseTmp, { recursive: true, force: true });
    }
  });

  test("interrupted retry at retries.json count=2 is not retried, and malformed run.json is skipped and reported", async () => {
    const baseTmp = mkdtempSync(join(tmpdir(), "rocky-runner-retry-dur-"));
    const outDir = join(baseTmp, "out");
    const rootDir = join(baseTmp, "sbx");
    const cacheDir = join(baseTmp, "cache");
    const callCounts = new Map();
    const logs = [];

    try {
      const fakeDeps = makeFakeDeps({
        runClaude: async ({ runId }) => {
          callCounts.set(runId, (callCounts.get(runId) ?? 0) + 1);
          if (runId === "SMOKE-before-b1") {
            return {
              stdout: `${JSON.stringify({ type: "result", subtype: "error_api", is_error: true })}\n`,
              stderr: "api error\n",
              exitCode: 1,
              timedOut: false,
            };
          }
          return {
            stdout: `${JSON.stringify({ type: "result", subtype: "success", is_error: false })}\n`,
            stderr: "",
            exitCode: 0,
            timedOut: false,
          };
        },
        log: (line) => logs.push(line),
      });

      const opts = {
        set: "v1",
        outDir,
        rootDir,
        cacheDir,
        beforeRef: "31128bc",
        afterRef: "origin/main",
        auth: { kind: "token" },
        secrets: [],
        concurrency: 1,
        k: 1,
        seed: 7,
        only: ["SMOKE"],
      };

      await runBatch(opts, fakeDeps);
      assert.equal(callCounts.get("SMOKE-before-b1"), 1);

      // Simulate an interrupted 2nd retry: retries.json is already 2 while run.json still shows retries: 0.
      writeFileSync(
        join(outDir, "runs", "SMOKE-before-b1", "retries.json"),
        `${JSON.stringify({ count: 2 }, null, 2)}\n`,
        "utf8",
      );
      // Corrupt another run's run.json to test malformed handling.
      writeFileSync(join(outDir, "runs", "SMOKE-after-b1", "run.json"), "{not-valid-json", "utf8");

      logs.length = 0;
      let malformedErr = null;
      try {
        await runBatch({ ...opts, retryInvalid: true }, fakeDeps);
      } catch (err) {
        malformedErr = err;
      }
      assert.ok(malformedErr instanceof BatchIncompleteError, `expected BatchIncompleteError, got ${String(malformedErr)}`);
      assert.equal(malformedErr.exitCode, 4);
      assert.equal(malformedErr.summary.ran, 0);
      assert.equal(malformedErr.summary.malformed, 1);
      assert.deepEqual(malformedErr.incomplete, { malformed: 1, publishFailed: 0, missing: 1 });
      const malformedBatch = JSON.parse(readFileSync(join(outDir, "batch.json"), "utf8"));
      assert.equal("completedAt" in malformedBatch, false);
      assert.deepEqual(malformedBatch.incomplete, { malformed: 1, publishFailed: 0, missing: 1 });
      assert.equal(callCounts.get("SMOKE-before-b1"), 1, "interrupted retry at count=2 must not retry again");
      assert.equal(callCounts.get("SMOKE-after-b1"), 1, "malformed run.json must never be retried");
      assert.ok(
        logs.some((line) => line.includes("SMOKE-after-b1") && /malformed/i.test(line)),
        `expected malformed warning in stderr logs, got: ${JSON.stringify(logs)}`,
      );
      assert.ok(
        logs.some((line) => line.includes("1 malformed")),
        `expected malformed count in summary log, got: ${JSON.stringify(logs)}`,
      );
    } finally {
      rmSync(baseTmp, { recursive: true, force: true });
    }
  });

  test("runs destroySandbox before publishing run.json, records redacted cleanupError, and isolates unwritable run dirs", async () => {
    const baseTmp = mkdtempSync(join(tmpdir(), "rocky-runner-crash-order-"));
    const outDir = join(baseTmp, "out");
    const rootDir = join(baseTmp, "sbx");
    const cacheDir = join(baseTmp, "cache");
    const secret = "sk-ant-oat01-cleanup-secret-token-value";
    const logs = [];
    const destroyedRunIds = [];
    let runJsonExistedDuringDestroy = null;

    try {
      const fakeDeps = makeFakeDeps({
        materializeTask: async (task, sandbox, arm) => {
          writeFileSync(join(sandbox.taskDir, "ok.txt"), `arm=${arm}\n`, "utf8");
          if (arm === "none") {
            // Make SMOKE-none-b1's run.json and transcript.jsonl unwritable cross-platform
            // by placing non-empty directories at those target file paths.
            const runDir = join(outDir, "runs", "SMOKE-none-b1");
            mkdirSync(join(runDir, "transcript.jsonl", "blocker"), { recursive: true });
            mkdirSync(join(runDir, "run.json", "blocker"), { recursive: true });
          }
          return { runs: [], cards: 0 };
        },
        destroySandbox: async (sandbox) => {
          const match = /SMOKE-(none|before|after)-b1/.exec(sandbox.dir);
          const logicalRunId = match ? match[0] : sandbox.dir;
          destroyedRunIds.push(logicalRunId);
          if (logicalRunId === "SMOKE-before-b1") {
            runJsonExistedDuringDestroy = existsSync(join(outDir, "runs", logicalRunId, "run.json"));
            rmSync(sandbox.dir, { recursive: true, force: true });
            throw new Error(`EPERM removing sandbox with ${secret}`);
          }
          rmSync(sandbox.dir, { recursive: true, force: true });
        },
        log: (line) => logs.push(line),
      });

      let incompleteErr = null;
      try {
        await runBatch(
          {
            set: "v1",
            outDir,
            rootDir,
            cacheDir,
            beforeRef: "31128bc",
            afterRef: "origin/main",
            auth: { kind: "token" },
            secrets: [secret],
            concurrency: 2,
            k: 1,
            seed: 7,
            only: ["SMOKE"],
          },
          fakeDeps,
        );
      } catch (err) {
        incompleteErr = err;
      }

      assert.ok(incompleteErr instanceof BatchIncompleteError, `expected BatchIncompleteError, got ${String(incompleteErr)}`);
      assert.equal(incompleteErr.exitCode, 4);
      const summary = incompleteErr.summary;

      // destroySandbox ran BEFORE run.json was published.
      assert.equal(runJsonExistedDuringDestroy, false);
      assert.equal(destroyedRunIds.length, 3);

      // SMOKE-before-b1 had a cleanupError, artifacts existed -> still marked complete with redacted cleanupError.
      const beforeRun = JSON.parse(readFileSync(join(outDir, "runs", "SMOKE-before-b1", "run.json"), "utf8"));
      assert.equal(beforeRun.invalid, null);
      assert.match(beforeRun.cleanupError, /<redacted>/);
      assert.equal(beforeRun.cleanupError.includes(secret), false);

      // SMOKE-after-b1 completed normally despite SMOKE-none-b1 being unwritable.
      const afterRun = JSON.parse(readFileSync(join(outDir, "runs", "SMOKE-after-b1", "run.json"), "utf8"));
      assert.equal(afterRun.invalid, null);
      assert.equal(afterRun.accept.solved, true);

      // Unwritable run was logged, counted, did not reject the worker pool, omitted completedAt, and recorded incomplete.
      assert.equal(summary.publishFailed, 1);
      assert.equal(summary.ran, 2);
      assert.deepEqual(incompleteErr.incomplete, { malformed: 0, publishFailed: 1, missing: 1 });
      const batchAfterPublishFail = JSON.parse(readFileSync(join(outDir, "batch.json"), "utf8"));
      assert.equal("completedAt" in batchAfterPublishFail, false);
      assert.equal(batchAfterPublishFail.scheduledRuns, 3);
      assert.deepEqual(batchAfterPublishFail.incomplete, { malformed: 0, publishFailed: 1, missing: 1 });
      assert.ok(
        logs.some((line) => line.includes("SMOKE-none-b1") && /failed to publish run\.json/i.test(line)),
        `expected publish error log for SMOKE-none-b1, got: ${JSON.stringify(logs)}`,
      );
    } finally {
      rmSync(baseTmp, { recursive: true, force: true });
    }
  });

  test("skips source roots when taskDir or rockyHome is a link/junction or non-directory", async (t) => {
    const baseTmp = mkdtempSync(join(tmpdir(), "rocky-runner-root-links-"));
    const outDir = join(baseTmp, "out");
    const rootDir = join(baseTmp, "sbx");
    const cacheDir = join(baseTmp, "cache");
    const outsideTask = join(baseTmp, "outside-task");
    const outsideRocky = join(baseTmp, "outside-rocky");
    mkdirSync(outsideTask, { recursive: true });
    mkdirSync(outsideRocky, { recursive: true });
    writeFileSync(join(outsideTask, "escape.txt"), "ROOT-OUTSIDE-TASK-SECRET\n", "utf8");
    writeFileSync(join(outsideRocky, "memory.jsonl"), '{"secret":"ROOT-OUTSIDE-ROCKY-SECRET"}\n', "utf8");

    try {
      let linkedRoots = false;

      const fakeDeps = makeFakeDeps({
        materializeTask: async (task, sandbox, arm) => {
          if (arm === "after") {
            rmSync(sandbox.taskDir, { recursive: true, force: true });
            rmSync(sandbox.rockyHome, { recursive: true, force: true });
            try {
              const type = process.platform === "win32" ? "junction" : "dir";
              symlinkSync(outsideTask, sandbox.taskDir, type);
              symlinkSync(outsideRocky, sandbox.rockyHome, type);
              linkedRoots = true;
            } catch {
              linkedRoots = false;
            }
          } else if (arm === "before") {
            // Replace taskDir and rockyHome with regular files (not directories).
            rmSync(sandbox.taskDir, { recursive: true, force: true });
            rmSync(sandbox.rockyHome, { recursive: true, force: true });
            writeFileSync(sandbox.taskDir, "not-a-dir\n", "utf8");
            writeFileSync(sandbox.rockyHome, "not-a-dir\n", "utf8");
          } else {
            writeFileSync(join(sandbox.taskDir, "ok.txt"), "safe\n", "utf8");
          }
          return { runs: [], cards: 0 };
        },
      });

      await runBatch(
        {
          set: "v1",
          outDir,
          rootDir,
          cacheDir,
          beforeRef: "31128bc",
          afterRef: "origin/main",
          auth: { kind: "token" },
          secrets: [],
          concurrency: 1,
          k: 1,
          seed: 7,
          only: ["SMOKE"],
        },
        fakeDeps,
      );

      // Non-directory roots (arm=before): nothing copied, both roots recorded in skippedLinks.
      const beforeRunDir = join(outDir, "runs", "SMOKE-before-b1");
      assert.deepEqual(listAllFiles(join(beforeRunDir, "final")), []);
      assert.deepEqual(listAllFiles(join(beforeRunDir, "rocky-home")), []);
      const beforeRun = JSON.parse(readFileSync(join(beforeRunDir, "run.json"), "utf8"));
      assert.ok(beforeRun.skippedLinks.includes("final"));
      assert.ok(beforeRun.skippedLinks.includes("rocky-home"));

      if (!linkedRoots) {
        t.skip("platform refused dir symlink/junction creation");
        return;
      }

      // Symlink/junction roots (arm=after): nothing copied from outside, both roots recorded.
      const afterRunDir = join(outDir, "runs", "SMOKE-after-b1");
      assert.deepEqual(listAllFiles(join(afterRunDir, "final")), []);
      assert.deepEqual(listAllFiles(join(afterRunDir, "rocky-home")), []);
      const afterRun = JSON.parse(readFileSync(join(afterRunDir, "run.json"), "utf8"));
      assert.ok(afterRun.skippedLinks.includes("final"));
      assert.ok(afterRun.skippedLinks.includes("rocky-home"));

      for (const rel of listAllFiles(outDir)) {
        const text = readFileSync(join(outDir, rel), "utf8");
        assert.equal(text.includes("ROOT-OUTSIDE-TASK-SECRET"), false);
        assert.equal(text.includes("ROOT-OUTSIDE-ROCKY-SECRET"), false);
      }
    } finally {
      rmSync(baseTmp, { recursive: true, force: true });
    }
  });

  test("voids token-mode runs and quarantines leaking files in final/ and rocky-home/ while preserving clean copies", async () => {
    const baseTmp = mkdtempSync(join(tmpdir(), "rocky-runner-token-scan-"));
    const rootDir = join(baseTmp, "sbx");
    const cacheDir = join(baseTmp, "cache");
    const token = "sk-ant-oat01-saved-artifact-leak-token-99999";
    const binaryPayload = Buffer.from([0x00, 0xff, 0xfe, 0x80, 0x81, 0x42]);

    try {
      const common = {
        set: "v1",
        rootDir,
        cacheDir,
        beforeRef: "31128bc",
        afterRef: "origin/main",
        auth: { kind: "token" },
        secrets: [token],
        concurrency: 1,
        k: 1,
        seed: 7,
        only: ["SMOKE"],
      };

      // Case 1: token in copied final/ file quarantines (deletes) the file, records it, voids run as token_leak, stops batch (exit 3).
      const outFinal = join(baseTmp, "out-final");
      await assert.rejects(
        () => runBatch(
          { ...common, outDir: outFinal },
          makeFakeDeps({
            materializeTask: async (_task, sandbox, arm) => {
              writeFileSync(join(sandbox.taskDir, "solution.txt"), `arm=${arm}\n`, "utf8");
              if (arm === "none") {
                mkdirSync(join(sandbox.taskDir, "nested"), { recursive: true });
                writeFileSync(join(sandbox.taskDir, "nested", "leaked.txt"), `saved=${token}\n`, "utf8");
                writeFileSync(join(sandbox.taskDir, "bin.dat"), binaryPayload);
              }
              return { runs: [], cards: 0 };
            },
          }),
        ),
        (err) => err instanceof BatchLeakError && err.exitCode === 3,
      );

      const noneDir = join(outFinal, "runs", "SMOKE-none-b1");
      const noneRun = JSON.parse(readFileSync(join(noneDir, "run.json"), "utf8"));
      assert.equal(noneRun.invalid, "token_leak");
      assert.equal(existsSync(join(noneDir, "final", "nested", "leaked.txt")), false);
      assert.deepEqual(noneRun.quarantined, ["final/nested/leaked.txt"]);
      assert.deepEqual(readFileSync(join(noneDir, "final", "bin.dat")), binaryPayload);
      for (const rel of listAllFiles(outFinal)) {
        const text = readFileSync(join(outFinal, rel), "utf8");
        assert.equal(text.includes(token), false, `raw token survived in ${rel}`);
      }

      // Case 2: token in copied rocky-home/memory.jsonl quarantines (deletes) the file, records it, voids run as token_leak, stops batch (exit 3).
      const outRocky = join(baseTmp, "out-rocky");
      await assert.rejects(
        () => runBatch(
          { ...common, outDir: outRocky },
          makeFakeDeps({
            materializeTask: async (_task, sandbox, arm) => {
              writeFileSync(join(sandbox.taskDir, "solution.txt"), `arm=${arm}\n`, "utf8");
              if (arm === "before") {
                writeFileSync(
                  join(sandbox.rockyHome, "memory.jsonl"),
                  `{"cmd":"echo ${token}"}\n`,
                  "utf8",
                );
              }
              return { runs: [], cards: 0 };
            },
          }),
        ),
        (err) => err instanceof BatchLeakError && err.exitCode === 3,
      );

      const beforeDir = join(outRocky, "runs", "SMOKE-before-b1");
      const beforeRun = JSON.parse(readFileSync(join(beforeDir, "run.json"), "utf8"));
      assert.equal(beforeRun.invalid, "token_leak");
      assert.equal(existsSync(join(beforeDir, "rocky-home", "memory.jsonl")), false);
      assert.deepEqual(beforeRun.quarantined, ["rocky-home/memory.jsonl"]);
      for (const rel of listAllFiles(outRocky)) {
        const text = readFileSync(join(outRocky, rel), "utf8");
        assert.equal(text.includes(token), false, `raw token survived in ${rel}`);
      }

      // Case 3: clean artifacts complete all runs normally.
      const outClean = join(baseTmp, "out-clean");
      await runBatch(
        { ...common, outDir: outClean },
        makeFakeDeps({
          materializeTask: async (_task, sandbox, arm) => {
            writeFileSync(join(sandbox.taskDir, "solution.txt"), `arm=${arm}\n`, "utf8");
            if (arm === "after") {
              writeFileSync(join(sandbox.rockyHome, "memory.jsonl"), '{"kind":"failure"}\n', "utf8");
              writeFileSync(join(sandbox.rockyHome, "advisories.jsonl"), '{"lane":"run"}\n', "utf8");
            }
            return { runs: [], cards: 0 };
          },
        }),
      );
      const afterDir = join(outClean, "runs", "SMOKE-after-b1");
      const afterRun = JSON.parse(readFileSync(join(afterDir, "run.json"), "utf8"));
      assert.equal(afterRun.invalid, null);
      assert.equal("quarantined" in afterRun, false);

      // Direct check: scanRunArtifactsForSecrets catches and quarantines a token spanning a 64 KiB boundary in transcript.jsonl.
      const boundaryDir = join(baseTmp, "boundary-scan");
      mkdirSync(boundaryDir, { recursive: true });
      const padding = "x".repeat(64 * 1024 - 10);
      const boundaryTranscript = join(boundaryDir, "transcript.jsonl");
      writeFileSync(boundaryTranscript, `${padding}${token}tail\n`, "utf8");
      assert.deepEqual(await scanRunArtifactsForSecrets(boundaryDir, "none", ["not-present-token"]), {
        leaked: false,
        quarantined: [],
        scanErrors: [],
      });
      assert.equal(existsSync(boundaryTranscript), true);
      assert.deepEqual(await scanRunArtifactsForSecrets(boundaryDir, "none", [token]), {
        leaked: true,
        quarantined: ["transcript.jsonl"],
        scanErrors: [],
      });
      assert.equal(existsSync(boundaryTranscript), false);
    } finally {
      rmSync(baseTmp, { recursive: true, force: true });
    }
  });

  test("preserves token_leak precedence when grading throws after a detected leak", async () => {
    const baseTmp = mkdtempSync(join(tmpdir(), "rocky-runner-leak-precedence-"));
    const rootDir = join(baseTmp, "sbx");
    const cacheDir = join(baseTmp, "cache");
    const token = "sk-ant-oat01-precedence-secret-token-77777";

    try {
      const common = {
        set: "v1",
        rootDir,
        cacheDir,
        beforeRef: "31128bc",
        afterRef: "origin/main",
        auth: { kind: "token" },
        secrets: [token],
        concurrency: 1,
        k: 1,
        seed: 7,
        only: ["SMOKE"],
      };

      // Case 1: Leak in copied final/ followed by accept() exception -> stays token_leak and stops batch (exit 3).
      const outFinal = join(baseTmp, "out-final");
      const logsFinal = [];
      await assert.rejects(
        () => runBatch(
          { ...common, outDir: outFinal },
          makeFakeDeps({
            materializeTask: async (_task, sandbox, arm) => {
              writeFileSync(join(sandbox.taskDir, "solution.txt"), `arm=${arm}\n`, "utf8");
              if (arm === "none") {
                writeFileSync(join(sandbox.taskDir, "leaked.txt"), `token=${token}\n`, "utf8");
              }
              return { runs: [], cards: 0 };
            },
            accept: async (_task, finalDir) => {
              if (finalDir.includes("SMOKE-none-b1")) {
                throw new Error(`grader boom with ${token}`);
              }
              return { solved: true, reason: "ok" };
            },
            log: (line) => logsFinal.push(line),
          }),
        ),
        (err) => err instanceof BatchLeakError && err.exitCode === 3,
      );

      const noneRun = JSON.parse(readFileSync(join(outFinal, "runs", "SMOKE-none-b1", "run.json"), "utf8"));
      assert.equal(noneRun.invalid, "token_leak");
      assert.equal(existsSync(join(outFinal, "runs", "SMOKE-none-b1", "final", "leaked.txt")), false);
      assert.deepEqual(noneRun.quarantined, ["final/leaked.txt"]);
      assert.equal(noneRun.accept, null);
      assert.match(noneRun.error, /grader boom with <redacted>/);
      assert.equal(noneRun.error.includes(token), false);
      assert.ok(
        logsFinal.some((line) => line.includes("SMOKE-none-b1") && line.includes("invalid=token_leak")),
        `expected log line to report invalid=token_leak, got: ${JSON.stringify(logsFinal)}`,
      );

      // Case 2: Leak in streamed stderr (redacted on disk) followed by accept() exception -> stays token_leak.
      const outStream = join(baseTmp, "out-stream");
      await assert.rejects(
        () => runBatch(
          { ...common, outDir: outStream },
          makeFakeDeps({
            runClaude: async ({ runId, sandbox, stdoutPath, stderrPath, secrets }) => {
              if (runId === "SMOKE-before-b1") {
                const script = [
                  `process.stdout.write(JSON.stringify({ type: "result", subtype: "success", is_error: false }) + "\\n");`,
                  `process.stderr.write("streamed leak " + ${JSON.stringify(token)} + "\\n");`,
                ].join("\n");
                return spawnProcess({
                  file: process.execPath,
                  args: ["-e", script],
                  cwd: sandbox.taskDir,
                  env: process.env,
                  timeoutMs: 10_000,
                  stdoutPath,
                  stderrPath,
                  secrets,
                });
              }
              return {
                stdout: `${JSON.stringify({ type: "result", subtype: "success", is_error: false })}\n`,
                stderr: "clean stderr\n",
                exitCode: 0,
                timedOut: false,
              };
            },
            accept: async (_task, finalDir) => {
              if (finalDir.includes("SMOKE-before-b1")) {
                throw new Error(`grader boom with ${token}`);
              }
              return { solved: true, reason: "ok" };
            },
          }),
        ),
        (err) => err instanceof BatchLeakError && err.exitCode === 3,
      );

      const beforeRun = JSON.parse(readFileSync(join(outStream, "runs", "SMOKE-before-b1", "run.json"), "utf8"));
      assert.equal(beforeRun.invalid, "token_leak");
      assert.equal(beforeRun.accept, null);
      assert.match(beforeRun.error, /grader boom with <redacted>/);
      assert.equal(
        readFileSync(join(outStream, "runs", "SMOKE-before-b1", "stderr.txt"), "utf8"),
        "streamed leak <redacted>\n",
      );
    } finally {
      rmSync(baseTmp, { recursive: true, force: true });
    }
  });

  test(
    "preserves 0600 mode on files copied into final/",
    { skip: process.platform === "win32" },
    async () => {
      const baseTmp = mkdtempSync(join(tmpdir(), "rocky-runner-mode-0600-"));
      const outDir = join(baseTmp, "out");
      const rootDir = join(baseTmp, "sbx");
      const cacheDir = join(baseTmp, "cache");
      const token = "sk-ant-oat01-mode-check-token-12345";

      try {
        const fakeDeps = makeFakeDeps({
          materializeTask: async (task, sandbox) => {
            const restrictedPath = join(sandbox.taskDir, "restricted.txt");
            writeFileSync(restrictedPath, "private data\n", { encoding: "utf8", mode: 0o600 });
            chmodSync(restrictedPath, 0o600);
            return { runs: [], cards: 0 };
          },
        });

        await runBatch(
          {
            set: "v1",
            outDir,
            rootDir,
            cacheDir,
            beforeRef: "31128bc",
            afterRef: "origin/main",
            auth: { kind: "token" },
            secrets: [token],
            concurrency: 1,
            k: 1,
            seed: 7,
            only: ["SMOKE"],
          },
          fakeDeps,
        );

        const copiedPath = join(outDir, "runs", "SMOKE-none-b1", "final", "restricted.txt");
        assert.equal(lstatSync(copiedPath).mode & 0o777, 0o600);
      } finally {
        rmSync(baseTmp, { recursive: true, force: true });
      }
    },
  );

  test("resume treats EACCES metadata lookups and partial run.json records as malformed and continues batch", async () => {
    // Validate isValidRunJson directly first.
    assert.equal(isValidRunJson({ invalid: "api_error" }), false);
    assert.equal(
      isValidRunJson({ runId: "SMOKE-none-b1", taskId: "SMOKE", arm: "none", block: 1, invalid: "api_error" }),
      false,
    );
    assert.equal(
      isValidRunJson({ runId: "SMOKE-none-b1", taskId: "SMOKE", arm: "none", block: 1, invalid: "bogus", retries: 0 }),
      false,
    );
    assert.equal(
      isValidRunJson({ runId: "SMOKE-none-b1", taskId: "SMOKE", arm: "none", block: 1, invalid: "api_error", retries: -1 }),
      false,
    );
    assert.equal(
      isValidRunJson({ runId: "SMOKE-none-b1", taskId: "SMOKE", arm: "none", block: 1, invalid: "api_error", retries: 0 }),
      true,
    );
    assert.equal(
      isValidRunJson({ runId: "SMOKE-none-b1", taskId: "SMOKE", arm: "none", block: 1, invalid: null, retries: 2 }),
      true,
    );

    const baseTmp = mkdtempSync(join(tmpdir(), "rocky-runner-malformed-resume-"));
    const outDir = join(baseTmp, "out");
    const rootDir = join(baseTmp, "sbx");
    const cacheDir = join(baseTmp, "cache");
    const logs = [];
    const executed = [];

    try {
      const opts = {
        set: "v1",
        outDir,
        rootDir,
        cacheDir,
        beforeRef: "31128bc",
        afterRef: "origin/main",
        auth: { kind: "token" },
        secrets: [],
        concurrency: 1,
        k: 1,
        seed: 7,
        only: ["SMOKE"],
      };

      // Pre-create SMOKE-before-b1 with only { invalid: "api_error" } and NO retries.json.
      const partialDir = join(outDir, "runs", "SMOKE-before-b1");
      mkdirSync(partialDir, { recursive: true });
      writeFileSync(join(partialDir, "run.json"), `${JSON.stringify({ invalid: "api_error" })}\n`, "utf8");

      // Inject lstatSync throwing EACCES for SMOKE-after-b1 during resume decision.
      const fakeDeps = makeFakeDeps({
        lstatSync: (targetPath) => {
          if (String(targetPath).includes("SMOKE-after-b1")) {
            const err = new Error(`EACCES: permission denied, lstat '${targetPath}'`);
            err.code = "EACCES";
            throw err;
          }
          return lstatSync(targetPath);
        },
        runClaude: async ({ runId }) => {
          executed.push(runId);
          return {
            stdout: `${JSON.stringify({ type: "result", subtype: "success", is_error: false })}\n`,
            stderr: "",
            exitCode: 0,
            timedOut: false,
          };
        },
        log: (line) => logs.push(line),
      });

      let malformedErr = null;
      try {
        await runBatch({ ...opts, retryInvalid: true }, fakeDeps);
      } catch (err) {
        malformedErr = err;
      }
      assert.ok(malformedErr instanceof BatchIncompleteError, `expected BatchIncompleteError, got ${String(malformedErr)}`);
      assert.equal(malformedErr.exitCode, 4);
      const summary = malformedErr.summary;
      assert.equal(summary.malformed, 2);
      assert.equal(summary.ran, 1);
      assert.deepEqual(malformedErr.incomplete, { malformed: 2, publishFailed: 0, missing: 2 });
      const batchAfterMalformed = JSON.parse(readFileSync(join(outDir, "batch.json"), "utf8"));
      assert.equal("completedAt" in batchAfterMalformed, false);
      assert.deepEqual(batchAfterMalformed.incomplete, { malformed: 2, publishFailed: 0, missing: 2 });
      assert.deepEqual(executed, ["SMOKE-none-b1"]);
      assert.ok(
        logs.some((line) => line.includes("SMOKE-before-b1") && /malformed/i.test(line)),
        `expected malformed log for partial run.json, got ${JSON.stringify(logs)}`,
      );
      assert.ok(
        logs.some((line) => line.includes("SMOKE-after-b1") && /EACCES/i.test(line)),
        `expected EACCES malformed log for SMOKE-after-b1, got ${JSON.stringify(logs)}`,
      );
    } finally {
      rmSync(baseTmp, { recursive: true, force: true });
    }
  });

  test("publication guard catches EACCES from metadata lookups, counts publishFailed, and continues batch", async () => {
    const baseTmp = mkdtempSync(join(tmpdir(), "rocky-runner-publish-eacces-"));
    const outDir = join(baseTmp, "out");
    const rootDir = join(baseTmp, "sbx");
    const cacheDir = join(baseTmp, "cache");
    const logs = [];
    let claudeFinishedForNone = false;

    try {
      const fakeDeps = makeFakeDeps({
        runClaude: async ({ runId }) => {
          if (runId === "SMOKE-none-b1") {
            claudeFinishedForNone = true;
          }
          return {
            stdout: `${JSON.stringify({ type: "result", subtype: "success", is_error: false })}\n`,
            stderr: "",
            exitCode: 0,
            timedOut: false,
          };
        },
        lstatSync: (targetPath) => {
          if (claudeFinishedForNone && String(targetPath).includes("SMOKE-none-b1")) {
            const err = new Error(`EACCES: permission denied, lstat '${targetPath}'`);
            err.code = "EACCES";
            throw err;
          }
          return lstatSync(targetPath);
        },
        log: (line) => logs.push(line),
      });

      let publishErr = null;
      try {
        await runBatch(
          {
            set: "v1",
            outDir,
            rootDir,
            cacheDir,
            beforeRef: "31128bc",
            afterRef: "origin/main",
            auth: { kind: "token" },
            secrets: [],
            concurrency: 1,
            k: 1,
            seed: 7,
            only: ["SMOKE"],
          },
          fakeDeps,
        );
      } catch (err) {
        publishErr = err;
      }

      assert.ok(publishErr instanceof BatchIncompleteError, `expected BatchIncompleteError, got ${String(publishErr)}`);
      assert.equal(publishErr.exitCode, 4);
      const summary = publishErr.summary;
      assert.equal(summary.publishFailed, 1);
      assert.equal(summary.ran, 2);
      assert.deepEqual(publishErr.incomplete, { malformed: 0, publishFailed: 1, missing: 1 });
      const batchAfterEacces = JSON.parse(readFileSync(join(outDir, "batch.json"), "utf8"));
      assert.equal("completedAt" in batchAfterEacces, false);
      assert.equal(batchAfterEacces.scheduledRuns, 3);
      assert.deepEqual(batchAfterEacces.incomplete, { malformed: 0, publishFailed: 1, missing: 1 });
      assert.ok(
        logs.some((line) => line.includes("SMOKE-none-b1") && /EACCES/i.test(line)),
        `expected EACCES publish failure log for SMOKE-none-b1, got ${JSON.stringify(logs)}`,
      );
      const afterRun = JSON.parse(readFileSync(join(outDir, "runs", "SMOKE-after-b1", "run.json"), "utf8"));
      assert.equal(afterRun.invalid, null);
      assert.equal(afterRun.accept.solved, true);
    } finally {
      rmSync(baseTmp, { recursive: true, force: true });
    }
  });

  test("omits completedAt and exits 4 when a scheduled run is skipped at max-retries without run.json", async () => {
    const baseTmp = mkdtempSync(join(tmpdir(), "rocky-runner-missing-maxretry-"));
    const outDir = join(baseTmp, "out");
    const rootDir = join(baseTmp, "sbx");
    const cacheDir = join(baseTmp, "cache");

    try {
      const skippedDir = join(outDir, "runs", "SMOKE-before-b1");
      mkdirSync(skippedDir, { recursive: true });
      writeFileSync(join(skippedDir, "retries.json"), `${JSON.stringify({ count: 2 }, null, 2)}\n`, "utf8");

      let caught = null;
      try {
        await runBatch(
          {
            set: "v1",
            outDir,
            rootDir,
            cacheDir,
            beforeRef: "31128bc",
            afterRef: "origin/main",
            auth: { kind: "token" },
            secrets: [],
            concurrency: 1,
            k: 1,
            seed: 7,
            only: ["SMOKE"],
          },
          makeFakeDeps(),
        );
      } catch (err) {
        caught = err;
      }

      assert.ok(caught instanceof BatchIncompleteError, `expected BatchIncompleteError, got ${String(caught)}`);
      assert.equal(caught.exitCode, 4);
      assert.deepEqual(caught.incomplete, { malformed: 0, publishFailed: 0, missing: 1 });
      const batchJson = JSON.parse(readFileSync(join(outDir, "batch.json"), "utf8"));
      assert.equal("completedAt" in batchJson, false);
      assert.equal(batchJson.scheduledRuns, 3);
      assert.deepEqual(batchJson.incomplete, { malformed: 0, publishFailed: 0, missing: 1 });
    } finally {
      rmSync(baseTmp, { recursive: true, force: true });
    }
  });

  test("arm none records sorted noneRockyHomeEntries in run.json while before and after omit it", async () => {
    const baseTmp = mkdtempSync(join(tmpdir(), "rocky-runner-none-entries-"));
    const outEmpty = join(baseTmp, "out-empty");
    const outLeaked = join(baseTmp, "out-leaked");
    const rootDir = join(baseTmp, "sbx");
    const cacheDir = join(baseTmp, "cache");

    try {
      const common = {
        set: "v1",
        rootDir,
        cacheDir,
        beforeRef: "31128bc",
        afterRef: "origin/main",
        auth: { kind: "token" },
        secrets: [],
        concurrency: 1,
        k: 1,
        seed: 7,
        only: ["SMOKE"],
      };

      await runBatch({ ...common, outDir: outEmpty }, makeFakeDeps());
      const emptyNone = JSON.parse(readFileSync(join(outEmpty, "runs", "SMOKE-none-b1", "run.json"), "utf8"));
      const emptyBefore = JSON.parse(readFileSync(join(outEmpty, "runs", "SMOKE-before-b1", "run.json"), "utf8"));
      const emptyAfter = JSON.parse(readFileSync(join(outEmpty, "runs", "SMOKE-after-b1", "run.json"), "utf8"));
      assert.deepEqual(emptyNone.noneRockyHomeEntries, []);
      assert.equal("noneRockyHomeEntries" in emptyBefore, false);
      assert.equal("noneRockyHomeEntries" in emptyAfter, false);

      await runBatch(
        { ...common, outDir: outLeaked },
        makeFakeDeps({
          runClaude: async ({ runId, sandbox }) => {
            if (runId === "SMOKE-none-b1") {
              writeFileSync(join(sandbox.rockyHome, "memory.jsonl"), "{}\n", "utf8");
              writeFileSync(join(sandbox.rockyHome, "advisories.jsonl"), "{}\n", "utf8");
            }
            return {
              stdout: `${JSON.stringify({ type: "result", subtype: "success", is_error: false })}\n`,
              stderr: "",
              exitCode: 0,
              timedOut: false,
            };
          },
        }),
      );
      const leakedNone = JSON.parse(readFileSync(join(outLeaked, "runs", "SMOKE-none-b1", "run.json"), "utf8"));
      assert.deepEqual(leakedNone.noneRockyHomeEntries, ["advisories.jsonl", "memory.jsonl"]);
    } finally {
      rmSync(baseTmp, { recursive: true, force: true });
    }
  });

  test("runner accepts --set v3", () => {
    const mixedTasks = [
      { id: "T01", set: "v1" },
      { id: "W01", set: "v2" },
      { id: "W13", set: "v3" },
      { id: "W14", set: "v3" },
      { id: "X05", set: "v3" },
      { id: "W27", set: "v4" },
      { id: "X09", set: "v4" },
    ];
    const selected = selectTasks(mixedTasks, null, "v3");
    assert.deepEqual(selected.map((t) => t.id), ["W13", "W14", "X05"]);
    const planned = schedule(selected.map((t) => t.id), parseArms("none"), 3, 20261128);
    assert.equal(planned.length, 9);
    assert.ok(planned.every((run) => ["W13", "W14", "X05"].includes(run.taskId) && run.arm === "none"));

    const selectedV4 = selectTasks(mixedTasks, null, "v4");
    assert.deepEqual(selectedV4.map((t) => t.id), ["W27", "X09"]);
    const plannedV4 = schedule(selectedV4.map((t) => t.id), parseArms("none"), 3, 20261129);
    assert.equal(plannedV4.length, 6);
    assert.ok(plannedV4.every((run) => ["W27", "X09"].includes(run.taskId) && run.arm === "none"));
  });
});
