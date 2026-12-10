import test from "node:test";
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";

const packageRoot = join(dirname(fileURLToPath(import.meta.url)), "..", "..");

interface GuardViolation {
  ruleId: string;
  ruleGroup: 1 | 2 | 3;
  file: string;
  line: number | null;
  summary: string;
  why: string;
  remediation: string;
}

interface GuardResult {
  ok: boolean;
  hasOverrideLabel: boolean;
  filesChecked: number;
  violations: GuardViolation[];
  overriddenViolations: GuardViolation[];
}

const prGuard = (await import(
  pathToFileURL(join(packageRoot, "scripts", "pr-guard.mjs")).href
)) as {
  OVERRIDE_LABEL: string;
  parseUnifiedDiff(diffText: string): Array<{
    path: string;
    oldPath: string | null;
    status: "A" | "M" | "D" | "R";
    addedLines: Array<{ lineNumber: number; content: string }>;
    removedLines: Array<{ lineNumber: number; content: string }>;
  }>;
  parsePrLabels(input: unknown): string[];
  evaluatePrGuard(options: {
    diff?: string;
    prTitle?: string;
    prLabels?: string | string[];
  }): GuardResult;
  formatGuardReport(result: GuardResult): string;
};

function makeAddedFileDiff(path: string, lines: string[]): string {
  const header = [
    `diff --git a/${path} b/${path}`,
    "new file mode 100644",
    "index 0000000..1111111",
    "--- /dev/null",
    `+++ b/${path}`,
  ];
  if (lines.length === 0) return header.join("\n") + "\n";
  return [
    ...header,
    `@@ -0,0 +1,${lines.length} @@`,
    ...lines.map((line) => `+${line}`),
  ].join("\n") + "\n";
}

function makeModifiedFileDiff(
  path: string,
  hunkHeader: string,
  hunkLines: string[],
): string {
  return [
    `diff --git a/${path} b/${path}`,
    "index 1111111..2222222 100644",
    `--- a/${path}`,
    `+++ b/${path}`,
    hunkHeader,
    ...hunkLines,
  ].join("\n") + "\n";
}

function makeDeletedFileDiff(path: string, lines: string[]): string {
  return [
    `diff --git a/${path} b/${path}`,
    "deleted file mode 100644",
    "index 1111111..0000000",
    `--- a/${path}`,
    "+++ /dev/null",
    `@@ -1,${lines.length} +0,0 @@`,
    ...lines.map((line) => `-${line}`),
  ].join("\n") + "\n";
}

test("Rule 1: blocks adding new files under src/gui/ but allows editing settings.ts and deleting files", () => {
  const addedGui = prGuard.evaluatePrGuard({
    diff: makeAddedFileDiff("src/gui/new-panel.ts", ["export const x = 1;"]),
  });
  assert.equal(addedGui.ok, false);
  assert.equal(addedGui.violations.length, 1);
  assert.equal(addedGui.violations[0].ruleId, "RULE-1-GUI-FREEZE");
  assert.equal(addedGui.violations[0].file, "src/gui/new-panel.ts");

  const emptyAddedGui = prGuard.evaluatePrGuard({
    diff: makeAddedFileDiff("src/gui/empty.ts", []),
  });
  assert.equal(emptyAddedGui.ok, false);
  assert.equal(emptyAddedGui.violations[0].ruleId, "RULE-1-GUI-FREEZE");

  const editedSettings = prGuard.evaluatePrGuard({
    diff: makeModifiedFileDiff("src/gui/settings.ts", "@@ -10,1 +10,1 @@", [
      "-export const port = 3000;",
      "+export const port = 3001;",
    ]),
  });
  assert.equal(editedSettings.ok, true, prGuard.formatGuardReport(editedSettings));

  const deletedGui = prGuard.evaluatePrGuard({
    diff: makeDeletedFileDiff("src/gui/server.ts", ["export function start() {}"]),
  });
  assert.equal(deletedGui.ok, true, prGuard.formatGuardReport(deletedGui));
});

test("Rule 1: blocks edits adding lines to src/commands/dash.ts but allows deletion-only cleanup and file deletion", () => {
  const addedToDash = prGuard.evaluatePrGuard({
    diff: makeModifiedFileDiff("src/commands/dash.ts", "@@ -15,0 +16,1 @@", [
      "+console.log('new feature');",
    ]),
  });
  assert.equal(addedToDash.ok, false);
  assert.equal(addedToDash.violations[0].ruleId, "RULE-1-DASH-FREEZE");
  assert.equal(addedToDash.violations[0].line, 16);

  const deletionOnlyDash = prGuard.evaluatePrGuard({
    diff: makeModifiedFileDiff("src/commands/dash.ts", "@@ -15,2 +15,0 @@", [
      "-const unused = true;",
      "-console.log(unused);",
    ]),
  });
  assert.equal(deletionOnlyDash.ok, true, prGuard.formatGuardReport(deletionOnlyDash));

  const deletedDash = prGuard.evaluatePrGuard({
    diff: makeDeletedFileDiff("src/commands/dash.ts", ["export function runDash() {}"]),
  });
  assert.equal(deletedDash.ok, true, prGuard.formatGuardReport(deletedDash));
});

test("Rule 1: blocks any modification to frozen shadow baseline src/agent/logs/capture.ts", () => {
  const editedCapture = prGuard.evaluatePrGuard({
    diff: makeModifiedFileDiff("src/agent/logs/capture.ts", "@@ -5,1 +5,1 @@", [
      "-const a = 1;",
      "+const a = 2;",
    ]),
  });
  assert.equal(editedCapture.ok, false);
  assert.equal(editedCapture.violations[0].ruleId, "RULE-1-CAPTURE-FREEZE");

  const deletedCapture = prGuard.evaluatePrGuard({
    diff: makeDeletedFileDiff("src/agent/logs/capture.ts", ["export const x = 1;"]),
  });
  assert.equal(deletedCapture.ok, false);
  assert.equal(deletedCapture.violations[0].ruleId, "RULE-1-CAPTURE-FREEZE");
});

test("Rule 1: blocks adding SQLite dependencies to crates/rockyd/Cargo.toml", () => {
  for (const depLine of [
    'rusqlite = { version = "0.31", features = ["bundled"] }',
    'libsqlite3-sys = "0.28"',
    'sqlite = "0.36"',
  ]) {
    const result = prGuard.evaluatePrGuard({
      diff: makeModifiedFileDiff("crates/rockyd/Cargo.toml", "@@ -20,0 +21,1 @@", [
        `+${depLine}`,
      ]),
    });
    assert.equal(result.ok, false, `expected ${depLine} to fail`);
    assert.equal(result.violations[0].ruleId, "RULE-1-NO-SQLITE-ROCKYD");
    assert.equal(result.violations[0].line, 21);
  }

  const commentOnly = prGuard.evaluatePrGuard({
    diff: makeModifiedFileDiff("crates/rockyd/Cargo.toml", "@@ -20,0 +21,2 @@", [
      "+# intentionally avoids rusqlite / sqlite dependencies",
      '+serde = "1"',
    ]),
  });
  assert.equal(commentOnly.ok, true, prGuard.formatGuardReport(commentOnly));
});

test("Rule 2: blocks newly added test skips and Rust ignore/allow while respecting comments, Rust iter.skip, and inline pr-guard: allow", () => {
  const jsViolations = prGuard.evaluatePrGuard({
    diff: makeModifiedFileDiff("src/test/sample.test.ts", "@@ -10,0 +11,4 @@", [
      '+test.skip("broken", () => {});',
      '+it.skip("also broken", () => {}); /* trailing comment */',
      '+xit("disabled", () => {});',
      '+suite.skip("skipped", () => {});',
    ]),
  });
  assert.equal(jsViolations.ok, false);
  assert.equal(jsViolations.violations.length, 4);
  assert.ok(jsViolations.violations.every((v) => v.ruleId === "RULE-2-NO-TEST-WEAKENING"));

  const rustViolations = prGuard.evaluatePrGuard({
    diff: makeModifiedFileDiff("crates/rockyd/src/lib.rs", "@@ -30,0 +31,3 @@", [
      "+#[ignore]",
      '+#[ignore = "flaky"]',
      "+#[allow(dead_code)]",
    ]),
  });
  assert.equal(rustViolations.ok, false);
  assert.equal(rustViolations.violations.length, 3);
  assert.ok(rustViolations.violations.every((v) => v.ruleId === "RULE-2-NO-TEST-WEAKENING"));

  // Safe cases: comments, docstrings, Rust Iterator::skip(), inline pr-guard: allow, and removed lines.
  const safeDiff = [
    makeModifiedFileDiff("src/test/sample.test.ts", "@@ -10,1 +10,5 @@", [
      '-test.skip("old pre-existing skip", () => {});',
      "+// Do not use test.skip( or xit( in new tests.",
      "+/* it.skip() mentioned in block comment */",
      '+t.skip("platform-specific"); // pr-guard: allow: Windows lacks GNU script',
      '+const note = "ok"; // never call .skip( here',
    ]),
    makeModifiedFileDiff("crates/rockyd/src/lib.rs", "@@ -40,0 +41,4 @@", [
      "+/// Doc comment mentioning #[ignore] and #[allow(unused)]",
      "+let rest: Vec<_> = items.iter().skip(1).collect();",
      "+fn borrow<'a>(s: &'a str) -> &'a str { s } // #[allow(clippy::all)]",
      "+#[allow(clippy::too_many_arguments)] // pr-guard: allow: FFI signature",
    ]),
  ].join("");

  const safeResult = prGuard.evaluatePrGuard({ diff: safeDiff });
  assert.equal(safeResult.ok, true, prGuard.formatGuardReport(safeResult));
});

test("Rule 2: protects structural/eval gate files unless allow-guard-override label is present", () => {
  for (const file of [
    "src/test/mcp-structural-gates.test.ts",
    "scripts/benchmark-warm-reads.mjs",
  ]) {
    const blocked = prGuard.evaluatePrGuard({
      diff: makeModifiedFileDiff(file, "@@ -1,1 +1,1 @@", ["-const a = 1;", "+const a = 2;"]),
    });
    assert.equal(blocked.ok, false, `${file} must be protected`);
    assert.equal(blocked.violations[0].ruleId, "RULE-2-PROTECTED-EVAL-FIXTURE");

    const allowed = prGuard.evaluatePrGuard({
      diff: makeModifiedFileDiff(file, "@@ -1,1 +1,1 @@", ["-const a = 1;", "+const a = 2;"]),
      prLabels: JSON.stringify([prGuard.OVERRIDE_LABEL]),
    });
    assert.equal(allowed.ok, true, `${file} should pass with override label`);
    assert.equal(allowed.overriddenViolations.length, 1);
    assert.match(prGuard.formatGuardReport(allowed), /\[AUDIT NOTICE\]/);
  }
});

test("Rule 3: enforces Conventional Commits and forbids internal tracking labels even when allow-guard-override is set", () => {
  for (const validTitle of [
    "ci(guard): add deterministic PR diff guard for freeze zones, test weakening, and commit conventions",
    "feat: support workspace config discovery",
    "fix(rockyd)!: reject malformed IPC frames",
    "perf(mcp-server): cache compiled redaction regexes",
  ]) {
    const res = prGuard.evaluatePrGuard({ prTitle: validTitle });
    assert.equal(res.ok, true, `expected valid title to pass: ${validTitle}`);
  }

  for (const invalidTitle of [
    "Add PR guard script",
    "WIP: testing guard",
    "feat(UPPER): bad scope casing",
    "fix:no space after colon",
    "",
  ]) {
    const res = prGuard.evaluatePrGuard({
      prTitle: invalidTitle,
      prLabels: [prGuard.OVERRIDE_LABEL],
    });
    assert.equal(res.ok, false, `expected invalid title to fail: ${invalidTitle}`);
    assert.ok(res.violations.some((v) => v.ruleId === "RULE-3-PR-TITLE-CONVENTIONAL"));
  }

  for (const internalTitle of [
    "feat(cli): P0 fix crash on startup",
    "ci(guard): M6 mechanical PR guard",
    "fix(mcp): Task 12 handle timeout",
    "refactor(core): Slice 3 split storage adapter",
  ]) {
    const res = prGuard.evaluatePrGuard({
      prTitle: internalTitle,
      prLabels: prGuard.OVERRIDE_LABEL,
    });
    assert.equal(res.ok, false, `expected internal label title to fail: ${internalTitle}`);
    assert.ok(res.violations.some((v) => v.ruleId === "RULE-3-PR-TITLE-NO-INTERNAL-LABELS"));
  }
});

test("CLI runs deterministically against --diff-file with actionable remediation output", (t) => {
  const dir = mkdtempSync(join(tmpdir(), "rocky-pr-guard-"));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  const diffPath = join(dir, "sample.diff");
  writeFileSync(
    diffPath,
    makeAddedFileDiff("src/gui/forbidden.ts", ["export const bad = true;"]),
    "utf8",
  );

  const failed = spawnSync(
    process.execPath,
    [
      join(packageRoot, "scripts", "pr-guard.mjs"),
      "--diff-file",
      diffPath,
      "--pr-title",
      "ci(guard): verify CLI enforcement",
    ],
    { encoding: "utf8" },
  );
  assert.equal(failed.status, 1);
  assert.match(failed.stderr, /\[RULE-1-GUI-FREEZE\] src\/gui\/forbidden\.ts:1/);
  assert.match(failed.stderr, /Why:/);
  assert.match(failed.stderr, /How to fix:/);

  const overridden = spawnSync(
    process.execPath,
    [
      join(packageRoot, "scripts", "pr-guard.mjs"),
      "--diff-file",
      diffPath,
      "--pr-title",
      "ci(guard): verify CLI override",
      "--pr-labels",
      `["ci","${prGuard.OVERRIDE_LABEL}"]`,
    ],
    { encoding: "utf8" },
  );
  assert.equal(overridden.status, 0, overridden.stderr);
  assert.match(overridden.stdout, /\[AUDIT NOTICE\]/);
  assert.match(overridden.stdout, /PR Guard PASSED/);
});

test("CI workflow defines pr-guard job on pull_request with SHA-pinned actions", () => {
  const workflow = readFileSync(join(packageRoot, ".github", "workflows", "ci.yml"), "utf8");
  assert.match(workflow, /^  pr-guard:\s*$/mu);
  assert.match(workflow, /if:\s*github\.event_name == 'pull_request'/u);
  assert.match(workflow, /node scripts\/pr-guard\.mjs/u);

  const usesLines = workflow
    .split(/\r?\n/u)
    .filter((line) => /^\s*-?\s*uses:\s+/u.test(line));
  assert.ok(usesLines.length > 0);
  for (const line of usesLines) {
    assert.match(
      line,
      /uses:\s+[A-Za-z0-9_.-]+\/[A-Za-z0-9_.-]+@[0-9a-f]{40}(?:\s+#.*)?$/u,
      `CI workflow action must be pinned to a 40-char SHA: ${line}`,
    );
  }
});
