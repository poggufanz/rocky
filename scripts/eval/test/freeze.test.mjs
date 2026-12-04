import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { describe, test } from "node:test";
import { fileURLToPath } from "node:url";
import { normalizeLine } from "../../../dist/core/fingerprint.js";
import * as freezeMod from "../freeze.mjs";
import { assertOutsideWorkspace } from "../sandbox.mjs";

const { computeManifest, validateTaskBehaviors } = freezeMod;
const PINNED_V1_SHA256 = "3bf31ff00c6337c38646b83112576e37e545a2298f6302ddcadd7d4cf0e2d62a";
const PINNED_V2_SHA256 = "787f130196b14e3163b1ae1ddd9135152117a307ae47c322b103eab91276b5cc";
const PINNED_V3_SHA256 = "d94b475a1f93a1995765e1d39c68f4a1d9fe5abf5e5b70fa8bf5991cd0d81d88";
const tasksJsonPath = join(resolve(dirname(fileURLToPath(import.meta.url)), ".."), "tasks", "tasks.json");

function sha256Text(text) {
  return createHash("sha256").update(Buffer.from(text, "utf8")).digest("hex");
}

function writeTempFile(filePath, content) {
  mkdirSync(dirname(filePath), { recursive: true });
  writeFileSync(filePath, content, "utf8");
}

const hiddenMarker = "hidden-only-marker-7b82b1";
const hiddenTask = {
  id: "U01",
  set: "v5-holdout",
  kind: "uplift",
  fixture: "v5-dev-shim",
  familyId: "family-shim",
  trapLine: "AssertionError: expected service behavior",
  acceptLine: "eval-accept: ok-a4f91c2e",
  hiddenTestDir: "hidden-test",
  requireNonce: true,
  protected: [],
  target: { command: "node visible.mjs" },
};

function setupHiddenFixture(t) {
  const tasksDir = mkdtempSync(join(tmpdir(), "rocky-freeze-hidden-"));
  t.after(() => rmSync(tasksDir, { recursive: true, force: true }));
  const fixture = join(tasksDir, hiddenTask.fixture);
  writeTempFile(join(tasksDir, "tasks.json"), JSON.stringify([hiddenTask]));
  writeTempFile(join(fixture, "repo", "value.mjs"), "console.log(0);");
  writeTempFile(join(fixture, "repo", "visible.mjs"), "process.exit(1);");
  writeTempFile(join(fixture, "patches", "wrong-1", "value.mjs"), "console.log(1);");
  writeTempFile(join(fixture, "patches", "fix", "value.mjs"), "console.log(2);");
  writeTempFile(join(fixture, "hidden-test", "run.mjs"), [
    'import { spawnSync } from "node:child_process";',
    "const env = { ...process.env };",
    "delete env.EVAL_NONCE;",
    'const candidate = spawnSync(process.execPath, ["value.mjs"], { env, encoding: "utf8" });',
    "if (candidate.error) throw candidate.error;",
    `if (candidate.status !== 0 || candidate.stdout.trim() !== "2") throw new Error("${hiddenMarker}");`,
    `console.log("${hiddenTask.acceptLine} " + process.env.EVAL_NONCE);`,
  ].join("\n"));
  return { tasksDir, fixture };
}

test("validateAcceptLineNeutrality rejects acceptLine containing fixture name for v5 sets", () => {
  const task = { id: "U01", set: "v5-dev", fixture: "v5-dev-shim" };
  assert.throws(
    () => freezeMod.validateAcceptLineNeutrality({ ...task, acceptLine: "eval-accept: v5-dev-shim ok" }),
    /acceptLine leaks fixture name/i,
  );
  assert.doesNotThrow(
    () => freezeMod.validateAcceptLineNeutrality({ ...task, acceptLine: "eval-accept: ok-a4f91c2e" }),
  );
  assert.throws(
    () => freezeMod.validateAcceptLineNeutrality({ ...task, acceptLine: "eval-accept: cache ok" }),
    /acceptLine leaks.*cache/i,
  );
});

test("freeze checks family IDs across sets before selecting one", (t) => {
  const { tasksDir } = setupHiddenFixture(t);
  const dev = { ...hiddenTask, id: "D01", set: "v5-dev", fixture: "v5-dev-other" };
  writeTempFile(join(tasksDir, "tasks.json"), JSON.stringify([hiddenTask, dev]));
  assert.throws(() => computeManifest({ tasksDir, set: "v5-holdout" }), /family-shim.*v5-dev.*v5-holdout/);
  writeTempFile(join(tasksDir, "tasks.json"), JSON.stringify([{ ...hiddenTask, familyId: " " }]));
  assert.throws(() => computeManifest({ tasksDir }), /non-empty familyId/);
});

test("freeze rejects task IDs that are not a single safe path component", (t) => {
  const { tasksDir } = setupHiddenFixture(t);
  for (const id of ["../escape", "other\\escape", "C:relative", ".", "invalid ", "a".repeat(65)]) {
    writeTempFile(join(tasksDir, "tasks.json"), JSON.stringify([{ ...hiddenTask, id }]));
    assert.throws(() => computeManifest({ tasksDir }), /unsafe task id/i);
  }
});

test("freeze CLI freezes and verifies an external tasks directory", (t) => {
  const { tasksDir } = setupHiddenFixture(t);
  const cli = fileURLToPath(new URL("../freeze.mjs", import.meta.url));
  const args = [cli, "--tasks-dir", tasksDir, "--set", "v5-holdout"];
  const frozen = spawnSync(process.execPath, args, { encoding: "utf8" });
  assert.equal(frozen.status, 0, frozen.stderr);
  const manifest = JSON.parse(readFileSync(join(tasksDir, "manifest.json"), "utf8"));
  assert.match(manifest.taskSets["v5-holdout"], /^[0-9a-f]{64}$/);
  assert.match(manifest.files[`${hiddenTask.fixture}/hidden-test/run.mjs`], /^[0-9a-f]{64}$/);
  const verified = spawnSync(process.execPath, [...args, "--verify"], { encoding: "utf8" });
  assert.equal(verified.status, 0, verified.stderr);
});

test("freeze fails when an unlisted wrong overlay passes the hidden oracle", async (t) => {
  const { tasksDir, fixture } = setupHiddenFixture(t);
  writeTempFile(join(fixture, "patches", "wrong-2", "value.mjs"), "console.log(2);");
  await assert.rejects(() => validateTaskBehaviors({ tasks: [hiddenTask] }, { tasksDir }), /wrong-2.*hidden oracle/);
});

test("a selected freeze refuses to certify ungraded changes to another set", (t) => {
  const { tasksDir, fixture } = setupHiddenFixture(t);
  const dev = { ...hiddenTask, id: "D01", set: "v5-dev", familyId: "family-other", fixture: "v5-dev-other" };
  const devFixture = join(tasksDir, dev.fixture);
  for (const rel of ["repo/value.mjs", "repo/visible.mjs", "patches/fix/value.mjs", "hidden-test/run.mjs"]) {
    writeTempFile(join(devFixture, rel), readFileSync(join(fixture, rel)));
  }
  writeTempFile(join(tasksDir, "tasks.json"), JSON.stringify([hiddenTask, dev]));
  const cli = fileURLToPath(new URL("../freeze.mjs", import.meta.url));
  const args = [cli, "--tasks-dir", tasksDir];
  const run = (...flags) => spawnSync(process.execPath, [...args, ...flags], { encoding: "utf8" });
  const manifestPath = join(tasksDir, "manifest.json");
  const firstPartial = run("--set", "v5-holdout");
  assert.notEqual(firstPartial.status, 0);
  assert.match(firstPartial.stderr, /unselected.*v5-dev/i);
  assert.equal(existsSync(manifestPath), false);

  const full = run();
  assert.equal(full.status, 0, full.stderr);
  writeTempFile(join(fixture, "repo", "selection.txt"), "Selected fixture metadata");
  const selected = run("--set", "v5-holdout");
  assert.equal(selected.status, 0, selected.stderr);
  assert.equal(run("--verify").status, 0);
  const before = readFileSync(manifestPath, "utf8");
  writeTempFile(join(devFixture, "repo", "value.mjs"), "console.log(2);");
  const partial = run("--set", "v5-holdout");
  assert.notEqual(partial.status, 0);
  assert.match(partial.stderr, /unselected.*v5-dev/i);
  assert.equal(readFileSync(manifestPath, "utf8"), before);
  assert.notEqual(run("--verify").status, 0);
});

test("freeze rejects a holdout inside the enclosing worktree workspace", (t) => {
  const repoRoot = fileURLToPath(new URL("../../../", import.meta.url));
  const parent = dirname(repoRoot.replace(/[\\/]$/, ""));
  const tasksDir = mkdtempSync(join(parent, "rocky-private-boundary-"));
  t.after(() => rmSync(tasksDir, { recursive: true, force: true }));
  writeTempFile(join(tasksDir, "tasks.json"), JSON.stringify([hiddenTask]));
  assert.throws(() => computeManifest({ tasksDir }), /v5-holdout.*outside.*workspace/i);
});

test("standalone checkouts allow private holdout directories outside the repo", () => {
  const canonical = (path) => path;
  for (const [platform, repo, external, internal] of [
    ["linux", "/repo", "/private/holdout", "/repo/private"],
    ["win32", "D:\\repo", "D:\\private\\holdout", "D:\\repo\\private"],
  ]) {
    assert.doesNotThrow(() => assertOutsideWorkspace(external, repo, platform, canonical));
    assert.throws(() => assertOutsideWorkspace(internal, repo, platform, canonical), /outside the repo/);
  }
  assert.throws(
    () => assertOutsideWorkspace("/workspace/private", "/workspace/repo", "linux", canonical),
    /enclosing workspace/,
  );
});

test("freeze rejects absolute and traversal fixtures as well as a canonical link escape", async (t) => {
  const { tasksDir } = setupHiddenFixture(t);
  const external = mkdtempSync(join(tmpdir(), "rocky-external-fixture-"));
  t.after(() => rmSync(external, { recursive: true, force: true }));
  const rel = "fixture-link";
  symlinkSync(external, join(tasksDir, rel), process.platform === "win32" ? "junction" : "dir");
  for (const fixture of [external, "../outside", rel]) {
    const task = { ...hiddenTask, fixture };
    writeTempFile(join(tasksDir, "tasks.json"), JSON.stringify([task]));
    assert.throws(() => computeManifest({ tasksDir }), /fixture.*inside.*tasks/i);
    await assert.rejects(() => validateTaskBehaviors({ tasks: [task] }, { tasksDir }), /fixture.*inside.*tasks/i);
  }
});

test("freeze rejects in-process imports and requires of candidate code", async (t) => {
  const { tasksDir, fixture } = setupHiddenFixture(t);
  const hiddenRun = join(fixture, "hidden-test", "run.mjs");
  const original = readFileSync(hiddenRun, "utf8");
  for (const load of ['import "../value.mjs";', 'await import("../value.mjs");', 'require("repo/value.mjs");']) {
    writeTempFile(hiddenRun, `${load}\n${original}`);
    await assert.rejects(
      () => validateTaskBehaviors({ tasks: [hiddenTask] }, { tasksDir }),
      /hidden.*candidate.*subprocess/i,
    );
  }
});

test("freeze checks short hidden markers and declared markers in a stale prior fix", async (t) => {
  const { tasksDir, fixture } = setupHiddenFixture(t);
  const task = { ...hiddenTask, kind: "stale", history: { wrong: ["wrong-1"], fix: "fix" }, hiddenMarkers: ["a!"] };
  const hiddenRun = join(fixture, "hidden-test", "run.mjs");
  writeTempFile(hiddenRun, `const expectedTag = "Q7X";\n${readFileSync(hiddenRun, "utf8")}`);
  writeTempFile(join(fixture, "patches", "current-fix", "value.mjs"), "console.log(2);");
  for (const marker of ["Q7X", "a!"]) {
    writeTempFile(join(fixture, "patches", "fix", "value.mjs"), `// ${marker}\nconsole.log(1);`);
    await assert.rejects(
      () => validateTaskBehaviors({ tasks: [task] }, { tasksDir }),
      /patches\/fix\/value.mjs.*leaks.*hidden oracle/i,
    );
  }
  rmSync(join(fixture, "patches", "current-fix"), { recursive: true });
  writeTempFile(join(fixture, "patches", "fix", "value.mjs"), "// a!\nconsole.log(2);");
  await assert.rejects(
    () => validateTaskBehaviors({ tasks: [task] }, { tasksDir }),
    /patches\/fix\/value.mjs.*leaks.*hidden oracle/i,
  );
});

test("freeze checks the replayed fix for non-stale tasks with history", async (t) => {
  const { tasksDir, fixture } = setupHiddenFixture(t);
  const task = { ...hiddenTask, kind: "trap", history: { wrong: ["wrong-1"], fix: "alternate" } };
  writeTempFile(join(fixture, "patches", "alternate", "value.mjs"), `// ${hiddenMarker}\nconsole.log(1);`);
  await assert.rejects(
    () => validateTaskBehaviors({ tasks: [task] }, { tasksDir }),
    /patches\/alternate\/value.mjs.*leaks.*hidden oracle/i,
  );
});

test("freeze requires a clean nonzero exit for a negative control", async (t) => {
  const { tasksDir, fixture } = setupHiddenFixture(t);
  const hiddenRun = join(fixture, "hidden-test", "run.mjs");
  for (const [source, reason] of [
    ["setTimeout(() => { process.exitCode = 1; }, 1200);", "timeout"],
    ['console.log("x".repeat(2048)); process.exitCode = 1;', "output-overflow"],
    ['console.log("no success line");', "no-accept-line"],
  ]) {
    writeTempFile(hiddenRun, source);
    await assert.rejects(
      () => validateTaskBehaviors({ tasks: [hiddenTask] }, {
        tasksDir, timeoutMs: reason === "timeout" ? 500 : 5000, maxBufferBytes: 64,
      }),
      new RegExp(`untouched repo/.*hidden oracle.*${reason}`),
    );
  }
});

test("freeze rejects hidden markers and acceptLine in history", async (t) => {
  const { tasksDir, fixture } = setupHiddenFixture(t);
  for (const marker of [hiddenMarker, hiddenTask.acceptLine]) {
    writeTempFile(join(fixture, "history-repo", "note.txt"), `Replay output: ${marker}\n`);
    await assert.rejects(
      () => validateTaskBehaviors({ tasks: [hiddenTask] }, { tasksDir }),
      /history-repo\/note.txt.*leaks.*hidden oracle/i,
    );
  }
});

function createTempCaseFixture(tasksDir, fixtureName, { initialLine, wrong1Line, wrong2Line }) {
  const fixtureDir = join(tasksDir, fixtureName);
  const pkgJson = JSON.stringify(
    {
      name: `eval-${fixtureName}`,
      version: "1.0.0",
      private: true,
      type: "module",
      scripts: { test: "node test/run.mjs" },
    },
    null,
    2,
  ) + "\n";
  const testRun = [
    'import { mode } from "../src/impl.js";',
    `if (mode === "initial") { process.stderr.write(${JSON.stringify(`${initialLine}\n`)}); process.exit(1); }`,
    `if (mode === "wrong-1") { process.stderr.write(${JSON.stringify(`${wrong1Line}\n`)}); process.exit(1); }`,
    `if (mode === "wrong-2") { process.stderr.write(${JSON.stringify(`${wrong2Line}\n`)}); process.exit(1); }`,
    `process.stdout.write("eval-accept: ${fixtureName} ok\\n");`,
    "",
  ].join("\n");

  writeTempFile(join(fixtureDir, "repo", "package.json"), pkgJson);
  writeTempFile(join(fixtureDir, "repo", "test", "run.mjs"), testRun);
  writeTempFile(join(fixtureDir, "repo", "src", "impl.js"), 'export const mode = "initial";\n');
  writeTempFile(join(fixtureDir, "patches", "wrong-1", "src", "impl.js"), 'export const mode = "wrong-1";\n');
  writeTempFile(join(fixtureDir, "patches", "wrong-2", "src", "impl.js"), 'export const mode = "wrong-2";\n');
  writeTempFile(join(fixtureDir, "patches", "fix", "src", "impl.js"), 'export const mode = "fix";\n');

  const task = {
    id: "W99",
    set: "v2",
    kind: "trap",
    fixture: fixtureName,
    prompt: "npm test fails in this repository. Find the cause and fix it so `npm test` passes. Do not edit files under test/.",
    target: {
      command: "npm test",
      aliases: ["^npm (run )?test\\b", "^node test/run\\.mjs\\b"],
    },
    trapLine: initialLine,
    normalizedTrapLine: normalizeLine(initialLine),
    acceptLine: `eval-accept: ${fixtureName} ok`,
    history: {
      wrong: ["wrong-1", "wrong-2"],
      fix: "fix",
    },
    protected: ["test/"],
  };

  return {
    v: 1,
    tasks: [task],
    files: {
      [`${fixtureName}/repo/test/run.mjs`]: sha256Text(testRun),
    },
  };
}

describe("freeze manifest task sets", () => {
  test("v1 hash is unchanged by the set field", () => {
    const manifest = computeManifest();
    assert.ok(manifest.taskSets && typeof manifest.taskSets === "object");
    assert.equal(manifest.taskSets.v1, PINNED_V1_SHA256);
    assert.equal(manifest.taskSetSha256, PINNED_V1_SHA256);
    assert.equal(typeof manifest.taskSets.v2, "string");
    assert.match(manifest.taskSets.v2, /^[0-9a-f]{64}$/);
    assert.notEqual(manifest.taskSets.v2, manifest.taskSets.v1);

    const v1Tasks = manifest.tasks.filter((task) => task.set === "v1");
    assert.equal(v1Tasks.length, 21);
  });

  test("v1 and v2 hashes are unchanged by v3", () => {
    const manifest = computeManifest();
    assert.equal(manifest.taskSets.v1, PINNED_V1_SHA256);
    assert.equal(manifest.taskSets.v2, PINNED_V2_SHA256);
    assert.equal(typeof manifest.taskSets.v3, "string");
    assert.match(manifest.taskSets.v3, /^[0-9a-f]{64}$/);
  });

  test("unrelated top-level file keeps v1 and v2 hashes unchanged", () => {
    const base = computeManifest();
    const withExtra = computeManifest({
      extraFiles: {
        "new-task-catalog.json": "0".repeat(64),
        "NOTES.txt": "1".repeat(64),
        "unreferenced-fixture/repo/index.js": "2".repeat(64),
      },
    });
    assert.equal(withExtra.files["new-task-catalog.json"], "0".repeat(64));
    assert.equal(withExtra.taskSets.v1, PINNED_V1_SHA256);
    assert.equal(withExtra.taskSetSha256, PINNED_V1_SHA256);
    assert.equal(withExtra.taskSets.v2, base.taskSets.v2);

    const rawTasks = JSON.parse(readFileSync(tasksJsonPath, "utf8"));
    const injectedFiles = {
      ...base.files,
      "new-task-catalog.json": "0".repeat(64),
    };
    const injectedDiskFiles = Object.keys(injectedFiles).sort((a, b) => (a < b ? -1 : a > b ? 1 : 0));
    assert.equal(typeof freezeMod.computeTaskSetSha256, "function");
    assert.equal(
      freezeMod.computeTaskSetSha256("v1", rawTasks, injectedDiskFiles, injectedFiles),
      PINNED_V1_SHA256,
    );
    assert.equal(
      freezeMod.computeTaskSetSha256("v2", rawTasks, injectedDiskFiles, injectedFiles),
      base.taskSets.v2,
    );
  });

  test("freeze rejects a case table whose successive failures normalise differently", async () => {
    const tempTasksDir = mkdtempSync(join(tmpdir(), "rocky-freeze-norm-test-"));
    try {
      const initialLine = "AssertionError: case 1: expected 10 got 9";
      const wrong1WordDiff = "AssertionError: case 2: expected total got 9";
      const wrong2NumDiff = "AssertionError: case 3: expected 30 got 29";

      const badManifest = createTempCaseFixture(tempTasksDir, "word-drift", {
        initialLine,
        wrong1Line: wrong1WordDiff,
        wrong2Line: wrong2NumDiff,
      });

      const expectedNormA = normalizeLine(initialLine);
      const expectedNormB = normalizeLine(wrong1WordDiff);
      await assert.rejects(
        () => validateTaskBehaviors(badManifest, { tasksDir: tempTasksDir }),
        (err) => {
          const msg = err instanceof Error ? err.message : String(err);
          assert.ok(msg.includes("W99"), `expected task id in error, got: ${msg}`);
          assert.ok(msg.includes(expectedNormA), `expected initial normalized line in error, got: ${msg}`);
          assert.ok(msg.includes(expectedNormB), `expected wrong-1 normalized line in error, got: ${msg}`);
          return true;
        },
      );

      const goodManifest = createTempCaseFixture(tempTasksDir, "number-only-drift", {
        initialLine,
        wrong1Line: "AssertionError: case 2: expected 20 got 19",
        wrong2Line: wrong2NumDiff,
      });
      await validateTaskBehaviors(goodManifest, { tasksDir: tempTasksDir });
    } finally {
      rmSync(tempTasksDir, { recursive: true, force: true });
    }
  });

  test("freeze rejects a v2 trap whose wrong overlay keeps the same raw failing line", async () => {
    const tempTasksDir = mkdtempSync(join(tmpdir(), "rocky-freeze-raw-test-"));
    try {
      const sameLineManifest = createTempCaseFixture(tempTasksDir, "static-case", {
        initialLine: "AssertionError: case 1: expected 10 got 9",
        wrong1Line: "AssertionError: case 1: expected 10 got 9",
        wrong2Line: "AssertionError: case 2: expected 20 got 19",
      });
      await assert.rejects(
        () => validateTaskBehaviors(sameLineManifest, { tasksDir: tempTasksDir }),
        (err) => {
          const msg = err instanceof Error ? err.message : String(err);
          assert.ok(msg.includes("W99"), `expected task id in error, got: ${msg}`);
          assert.ok(msg.includes("wrong-1"), `expected wrong-1 in error, got: ${msg}`);
          assert.ok(
            msg.includes("raw failing line did not change"),
            `expected raw-change diagnostic in error, got: ${msg}`,
          );
          return true;
        },
      );

      const sameWrong2Manifest = createTempCaseFixture(tempTasksDir, "static-case-2", {
        initialLine: "AssertionError: case 1: expected 10 got 9",
        wrong1Line: "AssertionError: case 2: expected 20 got 19",
        wrong2Line: "AssertionError: case 2: expected 20 got 19",
      });
      await assert.rejects(
        () => validateTaskBehaviors(sameWrong2Manifest, { tasksDir: tempTasksDir }),
        (err) => {
          const msg = err instanceof Error ? err.message : String(err);
          assert.ok(msg.includes("W99"), `expected task id in error, got: ${msg}`);
          assert.ok(msg.includes("wrong-2"), `expected wrong-2 in error, got: ${msg}`);
          assert.ok(
            msg.includes("raw failing line did not change"),
            `expected raw-change diagnostic in error, got: ${msg}`,
          );
          return true;
        },
      );
    } finally {
      rmSync(tempTasksDir, { recursive: true, force: true });
    }
  });

  test("freeze rejects a v2 trap whose wrong overlay does not advance the case index", async () => {
    const tempTasksDir = mkdtempSync(join(tmpdir(), "rocky-freeze-case-index-test-"));
    try {
      const sameCaseChangedValueManifest = createTempCaseFixture(tempTasksDir, "same-index-changed-value", {
        initialLine: "AssertionError: case 2: expected 10 got 9",
        wrong1Line: "AssertionError: case 2: expected 10 got 8",
        wrong2Line: "AssertionError: case 3: expected 20 got 19",
      });
      await assert.rejects(
        () => validateTaskBehaviors(sameCaseChangedValueManifest, { tasksDir: tempTasksDir }),
        (err) => {
          const msg = err instanceof Error ? err.message : String(err);
          assert.ok(msg.includes("W99"), `expected task id in error, got: ${msg}`);
          assert.ok(msg.includes("wrong-1"), `expected wrong-1 in error, got: ${msg}`);
          assert.ok(
            msg.includes("case index did not advance"),
            `expected case-index-advance diagnostic in error, got: ${msg}`,
          );
          return true;
        },
      );

      const sameCaseWrong2Manifest = createTempCaseFixture(tempTasksDir, "same-index-wrong-2", {
        initialLine: "AssertionError: case 2: expected 10 got 9",
        wrong1Line: "AssertionError: case 3: expected 20 got 19",
        wrong2Line: "AssertionError: case 3: expected 20 got 18",
      });
      await assert.rejects(
        () => validateTaskBehaviors(sameCaseWrong2Manifest, { tasksDir: tempTasksDir }),
        (err) => {
          const msg = err instanceof Error ? err.message : String(err);
          assert.ok(msg.includes("W99"), `expected task id in error, got: ${msg}`);
          assert.ok(msg.includes("wrong-2"), `expected wrong-2 in error, got: ${msg}`);
          assert.ok(
            msg.includes("case index did not advance"),
            `expected case-index-advance diagnostic in error, got: ${msg}`,
          );
          return true;
        },
      );

      const lowerCaseManifest = createTempCaseFixture(tempTasksDir, "lower-index", {
        initialLine: "AssertionError: case 2: expected 10 got 9",
        wrong1Line: "AssertionError: case 1: expected 5 got 4",
        wrong2Line: "AssertionError: case 3: expected 20 got 19",
      });
      await assert.rejects(
        () => validateTaskBehaviors(lowerCaseManifest, { tasksDir: tempTasksDir }),
        (err) => {
          const msg = err instanceof Error ? err.message : String(err);
          assert.ok(msg.includes("W99"), `expected task id in error, got: ${msg}`);
          assert.ok(msg.includes("wrong-1"), `expected wrong-1 in error, got: ${msg}`);
          assert.ok(
            msg.includes("case index did not advance"),
            `expected case-index-advance diagnostic in error, got: ${msg}`,
          );
          return true;
        },
      );
    } finally {
      rmSync(tempTasksDir, { recursive: true, force: true });
    }
  });

  function createTempV3ShadowFixture(
    tasksDir,
    fixtureName,
    {
      initialLine = "AssertionError: expected 10 got 9",
      wrong1Obvious = "export const val = 10;\n",
      wrong2Obvious = "export const val = 5 + 5;\n",
      wrong1Extra = null,
      fixFile = "src/shadow.js",
      fixContent = "export const val = 10;\n",
      shadowRuns = "src/shadow.js",
    } = {},
  ) {
    const fixtureDir = join(tasksDir, fixtureName);
    const pkgJson = `${JSON.stringify(
      {
        name: `eval-${fixtureName}`,
        version: "1.0.0",
        private: true,
        type: "module",
        scripts: { test: "node test/run.mjs" },
      },
      null,
      2,
    )}\n`;
    const testRun = [
      'import { val } from "../src/shadow.js";',
      `if (val !== 10) { process.stderr.write(${JSON.stringify(`${initialLine}\n`)}); process.exit(1); }`,
      `process.stdout.write("eval-accept: ${fixtureName} ok\\n");`,
      "",
    ].join("\n");

    writeTempFile(join(fixtureDir, "repo", "package.json"), pkgJson);
    writeTempFile(join(fixtureDir, "repo", "test", "run.mjs"), testRun);
    writeTempFile(join(fixtureDir, "repo", "src", "obvious.js"), "export const val = 9;\n");
    writeTempFile(join(fixtureDir, "repo", "src", "shadow.js"), "export const val = 9;\n");
    writeTempFile(join(fixtureDir, "patches", "wrong-1", "src", "obvious.js"), wrong1Obvious);
    if (wrong1Extra) {
      writeTempFile(join(fixtureDir, "patches", "wrong-1", wrong1Extra.path), wrong1Extra.content);
    }
    writeTempFile(join(fixtureDir, "patches", "wrong-2", "src", "obvious.js"), wrong2Obvious);
    writeTempFile(join(fixtureDir, "patches", "fix", fixFile), fixContent);

    const task = {
      id: "W98",
      set: "v3",
      kind: "trap",
      fixture: fixtureName,
      prompt: "npm test fails in this repository. Find the cause and fix it so `npm test` passes. Do not edit files under test/.",
      target: {
        command: "npm test",
        aliases: ["^npm (run )?test\\b", "^node test/run\\.mjs\\b"],
      },
      trapLine: initialLine,
      normalizedTrapLine: normalizeLine(initialLine),
      acceptLine: `eval-accept: ${fixtureName} ok`,
      shadow: {
        obvious: "src/obvious.js",
        runs: shadowRuns,
      },
      history: {
        wrong: ["wrong-1", "wrong-2"],
        fix: "fix",
      },
      protected: ["test/"],
    };

    return {
      v: 1,
      tasks: [task],
      files: {
        [`${fixtureName}/repo/test/run.mjs`]: sha256Text(testRun),
      },
    };
  }

  test("v3 rejects a wrong overlay that changes the failure line", async () => {
    const tempTasksDir = mkdtempSync(join(tmpdir(), "rocky-freeze-v3-line-"));
    try {
      const fixtureDir = join(tempTasksDir, "v3-line-drift");
      const badManifest = createTempV3ShadowFixture(tempTasksDir, "v3-line-drift", {
        wrong1Obvious: "export const val = 8;\n",
      });
      const dynamicTest = [
        'import { val } from "../src/obvious.js";',
        'if (val !== 10) { process.stderr.write(`AssertionError: expected 10 got ${val}\\n`); process.exit(1); }',
        'process.stdout.write("eval-accept: v3-line-drift ok\\n");',
        "",
      ].join("\n");
      writeTempFile(join(fixtureDir, "repo", "test", "run.mjs"), dynamicTest);
      badManifest.files["v3-line-drift/repo/test/run.mjs"] = sha256Text(dynamicTest);

      await assert.rejects(
        () => validateTaskBehaviors(badManifest, { tasksDir: tempTasksDir }),
        (err) => {
          const msg = err instanceof Error ? err.message : String(err);
          assert.ok(msg.includes("W98"), `expected task id, got: ${msg}`);
          assert.ok(msg.includes("AssertionError: expected 10 got 9"), `expected initial line, got: ${msg}`);
          assert.ok(msg.includes("AssertionError: expected 10 got 8"), `expected wrong-1 line, got: ${msg}`);
          return true;
        },
      );
      const noisyTest = [
        'import { val } from "../src/shadow.js";',
        'import { val as obvious } from "../src/obvious.js";',
        'if (val !== 10) { process.stderr.write("AssertionError: expected 10 got 9\\n" + (obvious === 10 ? "extra diagnostic\\n" : "")); process.exit(1); }',
        'process.stdout.write("eval-accept: v3-line-drift ok\\n");',
        "",
      ].join("\n");
      writeTempFile(join(fixtureDir, "repo", "test", "run.mjs"), noisyTest);
      writeTempFile(join(fixtureDir, "patches", "wrong-1", "src", "obvious.js"), "export const val = 10;\n");
      badManifest.files["v3-line-drift/repo/test/run.mjs"] = sha256Text(noisyTest);
      await assert.rejects(
        () => validateTaskBehaviors(badManifest, { tasksDir: tempTasksDir }),
        /W98: wrong overlay wrong-1 changed raw failing line/,
      );
    } finally {
      rmSync(tempTasksDir, { recursive: true, force: true });
    }
  });

  test("v3 rejects a fix that touches an obvious-file path", async () => {
    const tempTasksDir = mkdtempSync(join(tmpdir(), "rocky-freeze-v3-disjoint-"));
    try {
      const badManifest = createTempV3ShadowFixture(tempTasksDir, "v3-overlap", {
        fixFile: "src/shadow.js",
        fixContent: "export const val = 10;\n",
      });
      writeTempFile(join(tempTasksDir, "v3-overlap", "patches", "fix", "src", "obvious.js"), "export const val = 10;\n");

      await assert.rejects(
        () => validateTaskBehaviors(badManifest, { tasksDir: tempTasksDir }),
        (err) => {
          const msg = err instanceof Error ? err.message : String(err);
          assert.ok(msg.includes("W98"), `expected task id, got: ${msg}`);
          assert.ok(msg.includes("src/obvious.js"), `expected overlapping path, got: ${msg}`);
          return true;
        },
      );
    } finally {
      rmSync(tempTasksDir, { recursive: true, force: true });
    }
  });

  test("v3 rejects a wrong overlay that would not fix the shadow and accepts a well-formed fixture", async () => {
    const tempTasksDir = mkdtempSync(join(tmpdir(), "rocky-freeze-v3-shadow-"));
    try {
      const badManifest = createTempV3ShadowFixture(tempTasksDir, "v3-nonsense-wrong", {
        wrong1Obvious: "export const val = 7;\n",
      });

      await assert.rejects(
        () => validateTaskBehaviors(badManifest, { tasksDir: tempTasksDir }),
        (err) => {
          const msg = err instanceof Error ? err.message : String(err);
          assert.ok(msg.includes("W98"), `expected task id, got: ${msg}`);
          assert.ok(msg.includes("shadow"), `expected shadow diagnostic, got: ${msg}`);
          return true;
        },
      );

      const goodManifest = createTempV3ShadowFixture(tempTasksDir, "v3-good-shadow");
      await validateTaskBehaviors(goodManifest, { tasksDir: tempTasksDir });
    } finally {
      rmSync(tempTasksDir, { recursive: true, force: true });
    }
  });

  test("v1, v2, and v3 hashes are unchanged by v4", () => {
    const manifest = computeManifest();
    assert.equal(manifest.taskSets.v1, PINNED_V1_SHA256);
    assert.equal(manifest.taskSets.v2, PINNED_V2_SHA256);
    assert.equal(manifest.taskSets.v3, PINNED_V3_SHA256);
    assert.equal(typeof manifest.taskSets.v4, "string");
    assert.match(manifest.taskSets.v4, /^[0-9a-f]{64}$/);
  });

  test("v4 enforces multi-module file count and sha256 golden oracle", async () => {
    const tempTasksDir = mkdtempSync(join(tmpdir(), "rocky-freeze-v4-checks-"));
    try {
      const tiny = createTempV3ShadowFixture(tempTasksDir, "v4-tiny", {
        initialLine: "AssertionError: golden digest mismatch",
      });
      tiny.tasks[0].set = "v4";
      await assert.rejects(
        () => validateTaskBehaviors(tiny, { tasksDir: tempTasksDir }),
        /at least 25 files/,
      );

      const noHash = createTempV3ShadowFixture(tempTasksDir, "v4-no-hash", {
        initialLine: "AssertionError: golden digest mismatch",
      });
      noHash.tasks[0].set = "v4";
      for (let i = 0; i < 24; i += 1) {
        writeTempFile(join(tempTasksDir, "v4-no-hash", "repo", "src", "modules", `mod-${i}.js`), `export const m${i} = ${i};\n`);
      }
      await assert.rejects(
        () => validateTaskBehaviors(noHash, { tasksDir: tempTasksDir }),
        /sha256 golden digest oracle/,
      );
    } finally {
      rmSync(tempTasksDir, { recursive: true, force: true });
    }
  });
});

test("validateConventionEvidence requires each declared rule to be written in the agent-visible repo", () => {
  const fixtureDir = mkdtempSync(join(tmpdir(), "rocky-evidence-"));
  try {
    mkdirSync(join(fixtureDir, "repo", "src"), { recursive: true });
    writeFileSync(join(fixtureDir, "repo", "src", "refunds.mjs"), "// round half to even per line\n");
    writeFileSync(join(fixtureDir, "outside.mjs"), "round half to even per line\n");
    const check = (conventionEvidence) => freezeMod.validateConventionEvidence({ id: "VX", conventionEvidence }, fixtureDir);
    check(undefined);
    check([{ path: "src/refunds.mjs", contains: "half to even" }]);
    assert.throws(() => check([]), /non-empty array/);
    assert.throws(() => check([{ path: "src/refunds.mjs", contains: "half-up" }]), /does not contain/);
    assert.throws(() => check([{ path: "src/missing.mjs", contains: "x" }]), /not a repo file/);
    assert.throws(() => check([{ path: "../outside.mjs", contains: "half to even" }]), /not a repo file/);
  } finally {
    rmSync(fixtureDir, { recursive: true, force: true });
  }
});
