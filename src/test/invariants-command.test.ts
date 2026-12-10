import test from "node:test";
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { mkdirSync, mkdtempSync, symlinkSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { invariantsCommand } from "../commands/invariants.js";
import { MAX_INVARIANTS_BYTES } from "../core/invariants.js";

function makeRepo(): string {
  const dir = mkdtempSync(join(tmpdir(), "rocky-inv-"));
  const git = (...args: string[]): void => {
    execFileSync("git", ["-C", dir, ...args], { stdio: "ignore" });
  };
  git("init");
  git("config", "user.email", "t@example.com");
  git("config", "user.name", "t");
  mkdirSync(join(dir, "src", "payment"), { recursive: true });
  writeFileSync(join(dir, "src", "payment", "retry.ts"), "export {};\n");
  git("add", ".");
  git("commit", "-m", "init");
  return dir;
}

async function captureOutput(run: () => Promise<number>): Promise<{ code: number; stdout: string; stderr: string }> {
  const originalLog = console.log;
  const originalStderr = process.stderr.write;
  const lines: string[] = [];
  let stderr = "";
  console.log = ((...args: unknown[]) => {
    lines.push(args.map(String).join(" "));
  }) as typeof console.log;
  process.stderr.write = ((chunk: string | Uint8Array) => {
    stderr += String(chunk);
    return true;
  }) as typeof process.stderr.write;
  try {
    return { code: await run(), stdout: lines.join("\n"), stderr };
  } finally {
    console.log = originalLog;
    process.stderr.write = originalStderr;
  }
}

async function captureStderr(run: () => Promise<number>): Promise<{ code: number; stderr: string }> {
  const { code, stderr } = await captureOutput(run);
  return { code, stderr };
}

test("invariantsCommand lists parsed blocks and flags globs matching nothing", async () => {
  const dir = makeRepo();
  mkdirSync(join(dir, ".rocky"), { recursive: true });
  writeFileSync(join(dir, ".rocky", "invariants.md"), [
    "Invariant: payment may commit at most once",
    "Guarded by: src/payment/**, src/nonexistent/**",
    "Why: duplicate settlement",
    "",
  ].join("\n"));
  const { code, stderr } = await captureStderr(() => invariantsCommand([], dir));
  assert.equal(code, 0);
  assert.match(stderr, /rocky: Parsed 1 invariant from \.rocky\/invariants\.md\./);
  assert.match(stderr, /rocky: Glob "src\/nonexistent\/\*\*" matches no tracked file\. Possible typo\./);
  assert.match(stderr, /src\/nonexistent\/\*\*.*matches no tracked file/);
  assert.doesNotMatch(stderr, /src\/payment\/\*\*.*matches no tracked file/);
});

test("invariantsCommand flags dead globs correctly when run from a repo subdirectory", async () => {
  const dir = makeRepo();
  mkdirSync(join(dir, ".rocky"), { recursive: true });
  writeFileSync(join(dir, ".rocky", "invariants.md"), [
    "Invariant: payment may commit at most once",
    "Guarded by: src/payment/**, src/nonexistent/**",
    "Why: duplicate settlement",
    "",
  ].join("\n"));
  const { code, stderr } = await captureStderr(() => invariantsCommand([], join(dir, "src")));
  assert.equal(code, 0);
  assert.match(stderr, /src\/nonexistent\/\*\*.*matches no tracked file/);
  assert.doesNotMatch(stderr, /src\/payment\/\*\*.*matches no tracked file/);
});

test("invariantsCommand exits 0 with hint when file is missing", async () => {
  const dir = makeRepo();
  const { code, stderr } = await captureStderr(() => invariantsCommand([], dir));
  assert.equal(code, 0);
  assert.match(stderr, /rocky: No invariant file yet\. Create \.rocky\/invariants\.md to declare what each invariant guards\./);
});

test("invariantsCommand exits 1 outside a git repo", async () => {
  const dir = mkdtempSync(join(tmpdir(), "rocky-nogit-"));
  const { code, stderr } = await captureStderr(() => invariantsCommand([], dir));
  assert.equal(code, 1);
  assert.match(stderr, /rocky: No git repository here\. Invariants live in the repository root\./);
});

test("invariantsCommand strips CSI and OSC escape sequences from stdout", async () => {
  const dir = makeRepo();
  mkdirSync(join(dir, ".rocky"), { recursive: true });
  writeFileSync(join(dir, ".rocky", "invariants.md"), [
    "Invariant: check \u001b[31mCANARY_ESC\u001b[0m",
    "Guarded by: src/payment/\u001b[32mretry.ts\u001b[0m",
    "Why: inert \u001b]0;CANARY_TITLE\u0007",
    "",
  ].join("\n"));
  const { code, stdout, stderr } = await captureOutput(() => invariantsCommand([], dir));
  assert.equal(code, 0);
  assert.doesNotMatch(stdout, /\u001b/);
  assert.doesNotMatch(stderr, /\u001b/);
  assert.match(stdout, /invariant: check CANARY_ESC/);
  assert.match(stdout, /guarded by: src\/payment\/retry\.ts/);
  assert.match(stdout, /why: inert/);
});

test("invariantsCommand rejects symlinked .rocky/invariants.md", { skip: process.platform === "win32" }, async () => {
  const dir = makeRepo();
  const outside = mkdtempSync(join(tmpdir(), "rocky-outside-"));
  const secretPath = join(outside, "secret.md");
  writeFileSync(secretPath, [
    "Invariant: OUTSIDE_SYMLINK_CANARY",
    "Guarded by: src/payment/**",
    "",
  ].join("\n"));
  mkdirSync(join(dir, ".rocky"), { recursive: true });
  symlinkSync(secretPath, join(dir, ".rocky", "invariants.md"));

  const { code, stdout, stderr } = await captureOutput(() => invariantsCommand([], dir));
  assert.equal(code, 1);
  assert.doesNotMatch(stdout, /OUTSIDE_SYMLINK_CANARY/);
  assert.doesNotMatch(stderr, /OUTSIDE_SYMLINK_CANARY/);
  assert.match(stderr, /rocky: Refusing to read \.rocky\/invariants\.md/);
});

test("invariantsCommand rejects symlinked .rocky directory", { skip: process.platform === "win32" }, async () => {
  const dir = makeRepo();
  const outside = mkdtempSync(join(tmpdir(), "rocky-outside-dir-"));
  writeFileSync(join(outside, "invariants.md"), [
    "Invariant: OUTSIDE_DIR_CANARY",
    "Guarded by: src/payment/**",
    "",
  ].join("\n"));
  symlinkSync(outside, join(dir, ".rocky"));

  const { code, stdout, stderr } = await captureOutput(() => invariantsCommand([], dir));
  assert.equal(code, 1);
  assert.doesNotMatch(stdout, /OUTSIDE_DIR_CANARY/);
  assert.doesNotMatch(stderr, /OUTSIDE_DIR_CANARY/);
  assert.match(stderr, /rocky: Refusing to read \.rocky\/invariants\.md/);
});

test("invariantsCommand rejects .rocky/invariants.md larger than MAX_INVARIANTS_BYTES", async () => {
  const dir = makeRepo();
  mkdirSync(join(dir, ".rocky"), { recursive: true });
  const header = "Invariant: oversized file\nGuarded by: src/payment/**\nWhy: ";
  const padding = "x".repeat(MAX_INVARIANTS_BYTES - header.length + 1);
  writeFileSync(join(dir, ".rocky", "invariants.md"), `${header}${padding}\n`);

  const { code, stdout, stderr } = await captureOutput(() => invariantsCommand([], dir));
  assert.equal(code, 1);
  assert.equal(stdout, "");
  assert.match(stderr, /rocky: Refusing to read \.rocky\/invariants\.md: file exceeds the 131072-byte limit\./);
});
