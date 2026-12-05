import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, realpathSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";
import { run } from "../commands/run.js";
import { why } from "../commands/dictionary.js";
import {
  defaultRunShell,
  failureDiagnosticText,
  isBenignNoMatchExit,
  runProcess,
  type ExecResult,
} from "../core/exec.js";
import { fingerprint, firstSignalLine, signatureLines } from "../core/fingerprint.js";
import { recordFailure, resolveFixOnSuccess } from "../core/memory.js";
import { queryRecall } from "../core/memory-query.js";
import type { MemoryRecord } from "../core/memory-read.js";
import { quoteShellPath } from "../core/shell-quote.js";

const packageRoot = join(dirname(fileURLToPath(import.meta.url)), "..", "..");
const cli = join(packageRoot, "dist", "index.js");

function nodeCmd(script: string): string {
  return `${quoteShellPath(process.execPath, process.platform)} -e ${quoteShellPath(script, process.platform)}`;
}

function readRecords(home: string): MemoryRecord[] {
  const path = join(home, "memory.jsonl");
  if (!existsSync(path)) return [];
  return readFileSync(path, "utf8")
    .split("\n")
    .filter((line) => line.trim().length > 0)
    .map((line) => JSON.parse(line) as MemoryRecord);
}

test("failureDiagnosticText selects stdout when stderr is empty or lacks error signals", () => {
  assert.equal(
    failureDiagnosticText({
      stderr: "",
      stdout: "src/foo.ts(12,5): error TS2322: Type 'string' is not assignable to type 'number'.",
    }),
    "src/foo.ts(12,5): error TS2322: Type 'string' is not assignable to type 'number'.",
  );

  // npm notice without an error signal on stderr + real tsc error on stdout -> prefers stdout
  assert.equal(
    failureDiagnosticText({
      stderr: "npm notice New minor version available",
      stdout: "src/bar.ts(3,1): error TS2304: Cannot find name 'bar'.",
    }),
    "src/bar.ts(3,1): error TS2304: Cannot find name 'bar'.",
  );

  // Real error on stderr always stays authoritative over stdout
  assert.equal(
    failureDiagnosticText({
      stderr: "Error: ENOENT: no such file or directory",
      stdout: "AssertionError: other output",
    }),
    "Error: ENOENT: no such file or directory",
  );

  // Both empty -> empty string
  assert.equal(failureDiagnosticText({ stderr: "", stdout: "" }), "");
  assert.equal(failureDiagnosticText({ stderr: "" }), "");
});

test("runProcess captures bounded stdout tail when captureStdout is true and omits it when false", async () => {
  const captured = await runProcess(
    nodeCmd("for (let i = 1; i <= 25; i++) process.stdout.write(`out-${i}\\n`); process.exit(2);"),
    { captureStdout: true, tailLines: 5 },
  );
  assert.equal(captured.started, true);
  assert.equal(captured.code, 2);
  assert.equal(captured.stderr, "");
  assert.deepEqual(captured.stdoutTail, ["out-21", "out-22", "out-23", "out-24", "out-25"]);
  assert.equal(captured.stdout, "out-21\nout-22\nout-23\nout-24\nout-25");

  const uncaptured = await runProcess(
    nodeCmd("process.exit(0)"),
    { captureStdout: false },
  );
  assert.equal(uncaptured.started, true);
  assert.equal(uncaptured.stdout, undefined);
  assert.equal(uncaptured.stdoutTail, undefined);
});

test("rocky run distinguishes two different stdout-only failures under the same command and preserves stdout", (t) => {
  const root = realpathSync.native(mkdtempSync(join(tmpdir(), "rocky-stdout-fp-")));
  t.after(() => rmSync(root, { recursive: true, force: true }));
  const home = join(root, "rocky-home");
  const cwd = join(root, "work");
  mkdirSync(home, { recursive: true });
  mkdirSync(cwd, { recursive: true });

  const env: NodeJS.ProcessEnv = { ...process.env, ROCKY_HOME: home };
  delete env.NODE_OPTIONS;
  delete env.NODE_TEST_CONTEXT;

  // Same wrapped command text, reading an env var to emit two distinct tsc-style stdout errors.
  const cmd = nodeCmd("process.stdout.write(process.env.FAKE_ERR + '\\n'); process.exit(2);");

  const errA = "src/a.ts(10,3): error TS2322: Type 'string' is not assignable to type 'number'.";
  const errB = "src/b.ts(42,7): error TS2304: Cannot find name 'missingSymbol'.";

  const first = spawnSync(process.execPath, [cli, "run", cmd], {
    cwd,
    env: { ...env, FAKE_ERR: errA },
    encoding: "utf8",
  });
  assert.equal(first.status, 2);
  assert.equal(first.stdout, `${errA}\n`, "stdout must stream child output untouched without rocky lines");
  assert.match(first.stderr, /New error recorded \(exit code 2\)\./);

  const secondDifferent = spawnSync(process.execPath, [cli, "run", cmd], {
    cwd,
    env: { ...env, FAKE_ERR: errB },
    encoding: "utf8",
  });
  assert.equal(secondDifferent.status, 2);
  assert.equal(secondDifferent.stdout, `${errB}\n`);
  assert.match(secondDifferent.stderr, /New error recorded \(exit code 2\)\./, "distinct stdout errors must not false-match");
  assert.doesNotMatch(secondDifferent.stderr, /Same error as before/);

  const thirdRepeatA = spawnSync(process.execPath, [cli, "run", cmd], {
    cwd,
    env: { ...env, FAKE_ERR: errA },
    encoding: "utf8",
  });
  assert.equal(thirdRepeatA.status, 2);
  assert.match(thirdRepeatA.stderr, /Same error as before/);

  const failures = readRecords(home).filter((r) => r.kind === "failure");
  assert.equal(failures.length, 3);
  assert.ok(failures[0]!.signature.length > 0 && failures[0]!.excerpt.includes("TS2322"));
  assert.ok(failures[1]!.signature.length > 0 && failures[1]!.excerpt.includes("TS2304"));
  assert.notEqual(failures[0]!.fingerprint, failures[1]!.fingerprint);
  assert.equal(failures[0]!.fingerprint, failures[2]!.fingerprint);
});

test("isBenignNoMatchExit filters silent exit-1 search commands without dropping real failures", () => {
  assert.equal(isBenignNoMatchExit('rg -n "TODO|fix" src', 1, "", ""), true);
  assert.equal(isBenignNoMatchExit("rg -n '[ \\t]+$' src/config.ts", 1, "", ""), true);
  assert.equal(isBenignNoMatchExit("grep -rn needle src/", 1, "", ""), true);
  assert.equal(isBenignNoMatchExit("git grep -n needle src/", 1, "", ""), true);
  assert.equal(isBenignNoMatchExit("git -C /tmp/repo --no-pager grep foo", 1, "", ""), true);

  // Real search errors (exit >= 2 or non-empty stderr/stdout) stay recorded
  assert.equal(isBenignNoMatchExit("rg '(' src", 2, "", ""), false);
  assert.equal(isBenignNoMatchExit("rg foo src", 1, "rg: error", ""), false);
  assert.equal(isBenignNoMatchExit("rg foo src", 1, "", "some output"), false);

  // Chained shell commands are never treated as benign no-match
  assert.equal(isBenignNoMatchExit("rg foo src && npm test", 1, "", ""), false);
  assert.equal(isBenignNoMatchExit("rg foo src | wc -l", 1, "", ""), false);

  // Ordinary failing commands with exit 1 stay recorded
  assert.equal(isBenignNoMatchExit("npm test", 1, "", ""), false);
  assert.equal(isBenignNoMatchExit("git status", 1, "", ""), false);
});

test("run skips memory recording on benign no-match search exit while preserving exit code 1", async (t) => {
  const home = mkdtempSync(join(tmpdir(), "rocky-benign-rg-"));
  t.after(() => rmSync(home, { recursive: true, force: true }));
  const original = process.env.ROCKY_HOME;
  process.env.ROCKY_HOME = home;
  t.after(() => {
    if (original === undefined) delete process.env.ROCKY_HOME;
    else process.env.ROCKY_HOME = original;
  });

  const silentExit1: ExecResult = { started: true, code: 1, stderr: "", tail: [], stdout: "", stdoutTail: [], durationMs: 3 };
  const code = await run('rg -n "TODO|@ts-ignore" src', async () => silentExit1);
  assert.equal(code, 1);
  assert.equal(existsSync(join(home, "memory.jsonl")), false);
});

test("resolveFixOnSuccess deduplicates repeated identical associations for the same failure and command", (t) => {
  const home = realpathSync.native(mkdtempSync(join(tmpdir(), "rocky-dedupe-assoc-")));
  t.after(() => rmSync(home, { recursive: true, force: true }));
  const cwd = process.cwd();
  const original = process.env.ROCKY_HOME;
  process.env.ROCKY_HOME = home;
  t.after(() => {
    if (original === undefined) delete process.env.ROCKY_HOME;
    else process.env.ROCKY_HOME = original;
  });

  const f1 = recordFailure("npm run build", 2, "src/a.ts(1,1): error TS2322: bad type");
  const now = f1.ts + 1_000;

  const first = resolveFixOnSuccess("npm test", cwd, { now });
  assert.equal(first.confirmedResolved, 0);
  assert.equal(first.possibleAssociated, 1);

  // Repeated identical successes must not spam duplicate AssociationRecords
  const second = resolveFixOnSuccess("npm test", cwd, { now: now + 1_000 });
  assert.equal(second.confirmedResolved, 0);
  assert.equal(second.possibleAssociated, 0);

  const third = resolveFixOnSuccess("npm test", cwd, { now: now + 2_000 });
  assert.equal(third.possibleAssociated, 0);

  const assocAfterThree = readRecords(home).filter((r) => r.kind === "association");
  assert.equal(assocAfterThree.length, 1);

  // A genuinely new failure still gets associated once (only with the new failure ID)
  const f2 = recordFailure("npm run build", 2, "src/b.ts(2,1): error TS2304: missing");
  const fourth = resolveFixOnSuccess("npm test", cwd, { now: Math.max(now + 3_000, f2.ts + 1_000) });
  assert.equal(fourth.possibleAssociated, 1);
  const assocFinal = readRecords(home).filter((r) => r.kind === "association");
  assert.equal(assocFinal.length, 2);
  assert.deepEqual(assocFinal[1]!.candidateFailureIds, [f2.id]);
});

test("defaultRunShell preserves win32 cmd.exe and enables bash brace expansion on POSIX", async () => {
  assert.equal(defaultRunShell("win32"), true);
  if (process.platform !== "win32" && existsSync("/bin/bash")) {
    assert.equal(defaultRunShell(), "/bin/bash");
    const result = await runProcess("printf '%s,' {a,b}", { captureStdout: true });
    assert.equal(result.code, 0);
    assert.equal(result.stdout, "a,b,");
  }
});

test("signatureLines and firstSignalLine skip passing test lines and capture failing test names", () => {
  const passingPrefix = [
    "✔ CLI runner reports parse, render, filesystem and argument errors to stderr (147.7ms)",
    "✔ strict lookup identifies missing keys and lookup errors (1.2ms)",
    "✔ malformed filters still fail at parse time (0.8ms)",
    "✓ handles invalid config error cleanly (2ms)",
    "PASS src/error-handler.test.ts",
    "ok 1 - reports error codes",
    "--- PASS: TestInvalidInputError (0.00s)",
    "test parser::invalid_error ... ok",
  ].join("\n");

  const runA = [
    passingPrefix,
    "✖ endraw whitespace control (1.5ms)",
    "ℹ fail 1",
    "AssertionError [ERR_ASSERTION]: Expected values to be strictly equal:",
    "' xy' !== ' x y'",
  ].join("\n");
  const runB = [
    passingPrefix,
    "✖ cycle counter reset (2.1ms)",
    "ℹ fail 1",
    "AssertionError [ERR_ASSERTION]: Expected values to be strictly equal:",
    "'1234' !== '1234a'",
  ].join("\n");

  assert.equal(firstSignalLine(runA), "✖ endraw whitespace control (1.5ms)");
  assert.equal(firstSignalLine(runB), "✖ cycle counter reset (2.1ms)");
  assert.ok(signatureLines(runA).every((line) => !line.startsWith("✔") && !line.startsWith("✓") && !line.startsWith("pass ")));
  assert.ok(signatureLines(runA).some((line) => line.includes("endraw whitespace control")));
  assert.notEqual(
    fingerprint(runA, "npm test", 1),
    fingerprint(runB, "npm test", 1),
    "distinct failing tests with identical generic AssertionError headers must not collide",
  );

  // TAP failing test lines are also captured as error signals
  assert.equal(firstSignalLine("ok 1 - parses error flag\nnot ok 2 - preserves endraw spacing\n"), "not ok 2 - preserves endraw spacing");

  // Failing test names become searchable via rocky recall
  const now = Date.now();
  const failure: MemoryRecord = {
    kind: "failure",
    id: "f-endraw",
    ts: now - 1_000,
    cwd: process.cwd(),
    cmd: "npm test",
    exitCode: 1,
    fingerprint: fingerprint(runA, "npm test", 1),
    fingerprintV: 2,
    signature: signatureLines(runA),
    excerpt: "✖ endraw whitespace control (1.5ms)",
  };
  const hits = queryRecall([failure], { query: "endraw whitespace", now });
  assert.equal(hits.length, 1);
  assert.equal(hits[0]!.failure.id, "f-endraw");
});

test("why <file> preserves a multi-clause stated rationale past 128 bytes without mid-word truncation", () => {
  const now = Date.now();
  const longReason = "Raw blocks preserve their inner raw body text verbatim; whitespace trim markers on endraw only affect surrounding text outside the raw block, never trimming characters inside the raw body.";
  assert.ok(Buffer.byteLength(longReason, "utf8") > 128 && Buffer.byteLength(longReason, "utf8") < 400);
  const said: string[] = [];
  const code = why(["src/tokens/tokenize.ts"], {
    load: () => [{
      kind: "rationale",
      id: "r-long",
      ts: now - 1_000,
      v: 1,
      cwd: process.cwd(),
      agent: "human",
      rationale_fidelity: "summary",
      source: "human",
      excerpt: longReason,
      files: ["src/tokens/tokenize.ts"],
    }],
    now,
    say: (line) => said.push(line),
    out: () => undefined,
    cards: () => ({ cards: [], matched: new Map(), coverage: { complete: true, skipped: 0 } }),
  });
  assert.equal(code, 0);
  assert.equal(said.length, 1);
  assert.equal(said[0], `You said: ${longReason}`);
  assert.ok(Buffer.byteLength(said[0]!, "utf8") <= 512);
});
