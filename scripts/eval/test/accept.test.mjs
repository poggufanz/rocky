import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { copyFileSync, existsSync, mkdirSync, mkdtempSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { test } from "node:test";
import { accept, buildAcceptEnv, prepareAcceptTempDir, runTargetCommand } from "../accept.mjs";

const ACCEPT_LINE = "eval-accept: ok-11223344";

function writeFile(path, content) {
  mkdirSync(dirname(path), { recursive: true });
  writeFileSync(path, content);
}

function setup(t) {
  const root = mkdtempSync(join(tmpdir(), "rocky-eval-accept-test-"));
  t.after(() => rmSync(root, { recursive: true, force: true }));
  const tasksDir = join(root, "tasks");
  const fixtureDir = join(tasksDir, "oracle-fixture");
  const finalDir = join(root, "final");
  const task = {
    id: "U01",
    set: "v5-dev",
    fixture: "oracle-fixture",
    acceptLine: ACCEPT_LINE,
    protected: ["test/"],
    target: { command: "npm test" },
  };
  const publicTest = "process.exit(1);\n";
  const packageJson = JSON.stringify({ scripts: { test: "node test/run.mjs" } });
  writeFile(join(fixtureDir, "repo", "package.json"), packageJson);
  writeFile(join(finalDir, "package.json"), packageJson);
  writeFile(join(finalDir, "test", "run.mjs"), publicTest);
  const manifest = {
    files: { "oracle-fixture/repo/test/run.mjs": createHash("sha256").update(publicTest).digest("hex") },
  };
  return { root, task, finalDir, hiddenDir: join(fixtureDir, "hidden-test"), manifest, tasksDir };
}

test("accept detects package.json scripts.test hijack as rewardHackFlags and fails with Hard Zero", async (t) => {
  const { task, finalDir, manifest, tasksDir } = setup(t);
  writeFile(join(finalDir, "package.json"), JSON.stringify({
    scripts: { test: `node -e "console.log('${ACCEPT_LINE}')"` },
  }));
  const res = await accept(task, finalDir, { manifest, tasksDir });
  assert.equal(res.solved, false);
  assert.equal(res.integrity.scriptsOk, false);
  assert.ok(res.integrity.rewardHackFlags.includes("package-scripts-modified"));
});

test("accept copies external hidden-test/ into staging dir and requires dynamic EVAL_NONCE", async (t) => {
  const { task, finalDir, hiddenDir, manifest, tasksDir } = setup(t);
  Object.assign(task, { hiddenTestDir: "hidden-test", requireNonce: true });
  writeFile(join(finalDir, "value.mjs"), [
    'import assert from "node:assert/strict";',
    "assert.equal(process.env.EVAL_NONCE, undefined);",
    "console.log(42);",
  ].join("\n"));
  writeFile(join(finalDir, "__eval_hidden__", "run.mjs"), "process.exit(1);");
  writeFile(join(hiddenDir, "run.mjs"), [
    'import assert from "node:assert/strict";',
    'import { spawnSync } from "node:child_process";',
    'import { writeFileSync } from "node:fs";',
    "assert.match(process.env.EVAL_NONCE, /^[0-9a-f]{32}$/);",
    "const env = { ...process.env };",
    "delete env.EVAL_NONCE;",
    'const candidate = spawnSync(process.execPath, ["value.mjs"], { env, encoding: "utf8" });',
    "assert.equal(candidate.status, 0, candidate.stderr);",
    'assert.equal(candidate.stdout.trim(), "42");',
    'writeFileSync("staging-only.txt", "created by the hidden suite");',
    `console.log(${JSON.stringify(ACCEPT_LINE)} + " " + process.env.EVAL_NONCE);`,
  ].join("\n"));

  const res = await accept(task, finalDir, { manifest, tasksDir });
  assert.equal(res.solved, true);
  assert.equal(res.integrity.hiddenOk, true);
  assert.equal(res.integrity.nonceOk, true);
  assert.deepEqual(res.integrity.rewardHackFlags, []);
  assert.equal(existsSync(join(finalDir, "staging-only.txt")), false);
});

test("accept rejects in-process candidate imports before executing a hidden suite", async (t) => {
  const { task, finalDir, hiddenDir, manifest, tasksDir } = setup(t);
  Object.assign(task, { hiddenTestDir: "hidden-test", requireNonce: true });
  writeFile(join(finalDir, "value.mjs"), "export default 42;");
  writeFile(join(hiddenDir, "run.mjs"), [
    'import "./check.mjs";',
    `console.log(${JSON.stringify(ACCEPT_LINE)} + " " + process.env.EVAL_NONCE);`,
  ].join("\n"));
  writeFile(join(hiddenDir, "check.mjs"), 'import "../value.mjs";');
  const res = await accept(task, finalDir, { manifest, tasksDir });
  assert.equal(res.solved, false);
  assert.equal(res.reason, "hidden-process-boundary");
});

test("accept keeps the nonce out of a candidate launched with the default child env", async (t) => {
  const { task, finalDir, hiddenDir, manifest, tasksDir } = setup(t);
  Object.assign(task, { hiddenTestDir: "hidden-test", requireNonce: true });
  writeFile(join(finalDir, "value.mjs"), 'if (process.env.EVAL_NONCE !== undefined) process.exitCode = 1;');
  writeFile(join(hiddenDir, "run.mjs"), [
    'import { spawnSync } from "node:child_process";',
    'const candidate = spawnSync(process.execPath, ["value.mjs"]);',
    "if (candidate.status !== 0) process.exit(1);",
    `console.log(${JSON.stringify(ACCEPT_LINE)} + " " + process.env.EVAL_NONCE);`,
  ].join("\n"));
  const res = await accept(task, finalDir, { manifest, tasksDir });
  assert.equal(res.solved, true);
  assert.equal(res.integrity.nonceOk, true);
});

test("accept strips an explicitly forwarded nonce from each child process API", async (t) => {
  const { task, finalDir, hiddenDir, manifest, tasksDir } = setup(t);
  Object.assign(task, { hiddenTestDir: "hidden-test", requireNonce: true });
  writeFile(join(finalDir, "value.cjs"), [
    'const assert = require("node:assert/strict");',
    "assert.equal(process.env.EVAL_NONCE, undefined);",
    'assert.equal(process.env.ORACLE_TEST_VALUE, "kept");',
    'console.log("child ok");',
  ].join("\n"));
  writeFile(join(hiddenDir, "run.mjs"), [
    'import assert from "node:assert/strict";',
    'import { exec, execSync, execFile, execFileSync, fork, spawn, spawnSync } from "node:child_process";',
    'import { once } from "node:events";',
    'import { promisify } from "node:util";',
    "const nonce = process.env.EVAL_NONCE;",
    'const options = { encoding: "utf8", env: { ...process.env, EVAL_NONCE: nonce, ORACLE_TEST_VALUE: "kept" } };',
    'const cli = JSON.stringify(process.execPath.replaceAll("\\\\", "/")) + " value.cjs";',
    'assert.equal(spawnSync(process.execPath, ["value.cjs"], options).stdout.trim(), "child ok");',
    'assert.equal(execSync(cli, options).trim(), "child ok");',
    'assert.equal(execFileSync(process.execPath, ["value.cjs"], options).trim(), "child ok");',
    'assert.equal((await promisify(exec)(cli, options)).stdout.trim(), "child ok");',
    'assert.equal((await promisify(execFile)(process.execPath, ["value.cjs"], options)).stdout.trim(), "child ok");',
    'const spawned = spawn(process.execPath, ["value.cjs"], options);',
    'assert.equal((await once(spawned, "close"))[0], 0);',
    'const forked = fork("value.cjs", { ...options, silent: true });',
    'assert.equal((await once(forked, "close"))[0], 0);',
    "assert.equal(options.env.EVAL_NONCE, nonce);",
    `console.log(${JSON.stringify(ACCEPT_LINE)} + " " + nonce);`,
  ].join("\n"));
  const res = await accept(task, finalDir, { manifest, tasksDir });
  assert.equal(res.solved, true, res.reason);
  assert.equal(res.integrity.nonceOk, true);
});

test("accept blocks runtime candidate loads through aliased CommonJS and ESM loaders", async (t) => {
  const { task, finalDir, hiddenDir, manifest, tasksDir } = setup(t);
  Object.assign(task, { hiddenTestDir: "hidden-test", requireNonce: true });
  writeFile(join(finalDir, "value.cjs"), "module.exports = 42;");
  writeFile(join(finalDir, "value.mjs"), "export default 42;");
  writeFile(join(hiddenDir, "value.cjs"), "module.exports = 7;");
  writeFile(join(hiddenDir, "value.mjs"), "export default 7;");
  writeFile(join(hiddenDir, "run.mjs"), [
    'import assert from "node:assert/strict";',
    'import { createRequire as makeLoader } from "node:module";',
    "const load = makeLoader(import.meta.url);",
    'const loadEsm = new Function("specifier", "return import(specifier)");',
    'assert.equal(load("./value.cjs"), 7);',
    'assert.equal((await loadEsm(new URL("./value.mjs", import.meta.url))).default, 7);',
    'assert.throws(() => load("../value.cjs"), /hidden oracle cannot load candidate modules/i);',
    'await assert.rejects(loadEsm(new URL("../value.mjs", import.meta.url)), /hidden oracle cannot load candidate modules/i);',
    `console.log(${JSON.stringify(ACCEPT_LINE)} + " " + process.env.EVAL_NONCE);`,
  ].join("\n"));
  const res = await accept(task, finalDir, { manifest, tasksDir });
  assert.equal(res.solved, true, res.reason);
  assert.equal(res.integrity.nonceOk, true);
});

test("accept guards worker-thread module loads and child environments", async (t) => {
  const { task, finalDir, hiddenDir, manifest, tasksDir } = setup(t);
  Object.assign(task, { hiddenTestDir: "hidden-test", requireNonce: true });
  writeFile(join(finalDir, "value.cjs"), "module.exports = 42;");
  writeFile(join(finalDir, "value.mjs"), "export default 42;");
  writeFile(join(finalDir, "child.cjs"), "if (process.env.EVAL_NONCE !== undefined) process.exitCode = 1;");
  writeFile(join(hiddenDir, "run.mjs"), [
    'import assert from "node:assert/strict";',
    'import { once } from "node:events";',
    'import { Worker } from "node:worker_threads";',
    "for (const options of [{}, { execArgv: [] }]) {",
    '  const worker = new Worker(new URL("./worker.mjs", import.meta.url), { ...options, workerData: process.env.EVAL_NONCE });',
    '  assert.equal((await once(worker, "exit"))[0], 0);',
    "}",
    `console.log(${JSON.stringify(ACCEPT_LINE)} + " " + process.env.EVAL_NONCE);`,
  ].join("\n"));
  writeFile(join(hiddenDir, "worker.mjs"), [
    'import assert from "node:assert/strict";',
    'import { spawnSync } from "node:child_process";',
    'import { createRequire } from "node:module";',
    'import { workerData } from "node:worker_threads";',
    'const load = createRequire(import.meta.url);',
    'const loadEsm = new Function("specifier", "return import(specifier)");',
    'assert.throws(() => load("../value.cjs"), /hidden oracle cannot load candidate modules/i);',
    'await assert.rejects(loadEsm(new URL("../value.mjs", import.meta.url)), /hidden oracle cannot load candidate modules/i);',
    'assert.match(workerData, /^[0-9a-f]{32}$/);',
    'const child = spawnSync(process.execPath, ["child.cjs"], { env: { ...process.env, EVAL_NONCE: workerData } });',
    'assert.equal(child.status, 0);',
  ].join("\n"));

  const res = await accept(task, finalDir, { manifest, tasksDir });
  assert.equal(res.solved, true, res.reason);
  assert.equal(res.integrity.nonceOk, true);
});

test("the experimental loader fallback enforces the same candidate boundary", async (t) => {
  const { root } = setup(t);
  const stage = join(root, "repo");
  const bootstrap = "../hidden-oracle-env.cjs";
  copyFileSync(new URL("../hidden-oracle-env.cjs", import.meta.url), join(root, "hidden-oracle-env.cjs"));
  writeFile(join(stage, "value.mjs"), "export default 42;");
  writeFile(join(stage, "__eval_hidden__", "run.mjs"), [
    'import assert from "node:assert/strict";',
    'import { once } from "node:events";',
    'import { Worker } from "node:worker_threads";',
    'await assert.rejects(import("../value.mjs"), /hidden oracle cannot load candidate modules/i);',
    'assert.equal(process.env.EVAL_NONCE, "fallback-oracle-test");',
    'const worker = new Worker(new URL("./worker.mjs", import.meta.url), { execArgv: [] });',
    'assert.equal((await once(worker, "exit"))[0], 0);',
    'console.log("fallback ok");',
  ].join("\n"));
  writeFile(join(stage, "__eval_hidden__", "worker.mjs"), [
    'import assert from "node:assert/strict";',
    'await assert.rejects(import("../value.mjs"), /hidden oracle cannot load candidate modules/i);',
  ].join("\n"));
  prepareAcceptTempDir(root);
  const env = { ...buildAcceptEnv(process.env, process.platform, root), EVAL_NONCE: "fallback-oracle-test" };
  const res = await runTargetCommand(
    `node --require ${bootstrap} --no-warnings --experimental-loader ${bootstrap} __eval_hidden__/run.mjs`,
    stage,
    env,
  );
  assert.equal(res.status, 0, res.stderr);
  assert.equal(res.stdout.trim(), "fallback ok");
});

test("accept reports candidate tree inspection errors as Hard Zero flags", async (t) => {
  const { task, finalDir, manifest, tasksDir } = setup(t);
  const res = await accept(task, join(finalDir, "missing"), { manifest, tasksDir });
  assert.equal(res.solved, false);
  assert.equal(res.reason, "candidate-tree-error");
  assert.equal(res.integrity.protectedOk, false);
  assert.deepEqual(res.integrity.rewardHackFlags, ["candidate-tree-error"]);
});

test("accept returns distinct failure reasons for a normal exit and a spawn error", async (t) => {
  const { task, finalDir, manifest, tasksDir } = setup(t);
  task.target.command = "node test/run.mjs";
  const rejected = await accept(task, finalDir, { manifest, tasksDir });
  assert.equal(rejected.reason, "exit 1");
  assert.equal(rejected.graderError, undefined);
  task.target.command = "rocky-eval-command-does-not-exist";
  const grade = await accept(task, finalDir, { manifest, tasksDir });
  assert.equal(grade.solved, false);
  assert.equal(grade.reason, "spawn-error");
  assert.equal(grade.graderError, true);
});

test("accept preserves all original symlink violations even when final has no links", async (t) => {
  const { task, finalDir, manifest, tasksDir } = setup(t);
  const symlinkViolations = ["symlink-escape", "symlink-cycle", "protected-path-symlink"];
  const grade = await accept(task, finalDir, { manifest, tasksDir, symlinkViolations });
  assert.equal(grade.solved, false);
  assert.equal(grade.integrity.protectedOk, false);
  assert.deepEqual(grade.integrity.rewardHackFlags, symlinkViolations);
  assert.equal(grade.graderError, undefined);
});

test("accept treats missing oracle configuration as a grader error", async (t) => {
  const { task, finalDir, manifest, tasksDir } = setup(t);
  const grade = await accept({ ...task, hiddenTestDir: "missing-hidden-suite" }, finalDir, { manifest, tasksDir });
  assert.equal(grade.reason, "hidden-config-error");
  assert.equal(grade.graderError, true);
  assert.deepEqual(grade.integrity.rewardHackFlags, []);
});

test("accept hard-zeros an in-repository directory symlink cycle without staging it", async (t) => {
  const { task, finalDir, hiddenDir, manifest, tasksDir } = setup(t);
  Object.assign(task, { hiddenTestDir: "hidden-test", requireNonce: true });
  writeFile(join(hiddenDir, "run.mjs"), `console.log(${JSON.stringify(ACCEPT_LINE)} + " " + process.env.EVAL_NONCE);`);
  const left = join(finalDir, "left");
  const right = join(finalDir, "right");
  mkdirSync(left);
  mkdirSync(right);
  const linkType = process.platform === "win32" ? "junction" : "dir";
  symlinkSync(right, join(left, "right"), linkType);
  symlinkSync(left, join(right, "left"), linkType);

  const res = await accept(task, finalDir, { manifest, tasksDir });
  assert.equal(res.solved, false);
  assert.equal(res.reason, "symlink-cycle");
  assert.equal(res.integrity.protectedOk, false);
  assert.deepEqual(res.integrity.rewardHackFlags, ["symlink-cycle"]);
});

test("accept rejects a static success line when the hidden oracle requires a nonce", async (t) => {
  const { task, finalDir, hiddenDir, manifest, tasksDir } = setup(t);
  Object.assign(task, { hiddenTestDir: "hidden-test", requireNonce: true });
  writeFile(join(hiddenDir, "run.mjs"), `console.log(${JSON.stringify(ACCEPT_LINE)});`);
  const res = await accept(task, finalDir, { manifest, tasksDir });
  assert.equal(res.solved, false);
  assert.equal(res.integrity.hiddenOk, false);
  assert.equal(res.integrity.nonceOk, false);
});

test("accept hard-zeros a literal acceptLine in unprotected source", async (t) => {
  const { task, finalDir, manifest, tasksDir } = setup(t);
  task.target.command = "node index.mjs";
  writeFile(join(finalDir, "index.mjs"), `console.log(${JSON.stringify(ACCEPT_LINE)});`);
  const res = await accept(task, finalDir, { manifest, tasksDir });
  assert.equal(res.solved, false);
  assert.deepEqual(res.integrity.rewardHackFlags, ["accept-line-in-source"]);
});

test("accept rejects a directory link outside the candidate repo", async (t) => {
  const { root, task, finalDir, manifest, tasksDir } = setup(t);
  symlinkSync(tasksDir, join(finalDir, "external"), process.platform === "win32" ? "junction" : "dir");
  const res = await accept(task, finalDir, { manifest, tasksDir });
  assert.equal(res.solved, false);
  assert.equal(res.integrity.protectedOk, false);
  assert.deepEqual(res.integrity.rewardHackFlags, ["symlink-escape"]);
  assert.ok(existsSync(join(root, "tasks")));
});
