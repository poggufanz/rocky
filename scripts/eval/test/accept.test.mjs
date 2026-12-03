import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { existsSync, mkdirSync, mkdtempSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { test } from "node:test";
import { accept } from "../accept.mjs";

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

test("accept returns distinct failure reasons for a normal exit and a spawn error", async (t) => {
  const { task, finalDir, manifest, tasksDir } = setup(t);
  task.target.command = "node test/run.mjs";
  assert.equal((await accept(task, finalDir, { manifest, tasksDir })).reason, "exit 1");
  task.target.command = "rocky-eval-command-does-not-exist";
  const grade = await accept(task, finalDir, { manifest, tasksDir });
  assert.equal(grade.solved, false);
  assert.equal(grade.reason, "spawn-error");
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
