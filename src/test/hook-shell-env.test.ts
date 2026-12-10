import test, { after, type TestContext } from "node:test";
import assert from "node:assert/strict";
import { spawnSync, type SpawnSyncReturns } from "node:child_process";
import { chmodSync, copyFileSync, existsSync, mkdirSync, mkdtempSync, readFileSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { basename, dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { ROCKY_HOOK_PROTOCOL_VERSION } from "../commands/hook.js";
import { verifyShellAssetsStaged } from "./shell-assets-fixture.js";
import {
  bashAvailable,
  disposeSharedFakeHook,
  installFakeHook,
  reapShellEnvChildren,
  readShellEnvRecords,
  removeTreeWithRetry,
  toBashPath,
  waitForShellEnvRecord,
  writeShellEnvScript,
} from "./shell-env-fixture.js";

// The shell hooks start `rocky-hook shell-env` once, at load. These tests drive
// the staged shell assets (.test-dist/shell, see shell-assets-fixture.ts) in an
// interactive bash started with --norc and --noprofile, so the developer's own
// profile never runs. The detached start is observed through the fake hook, and
// that process is reaped before any record count is asserted.

const packageRoot = join(dirname(fileURLToPath(import.meta.url)), "..", "..");
const stagedShell = join(packageRoot, ".test-dist", "shell");
const BASH_RUN_GUARD_MS = 30_000;
const bashOk = bashAvailable();
const bashSkip = "Bash executable unavailable; owner: Linux/WSL hook smoke CI";

after(disposeSharedFakeHook);

interface ShellHome {
  userHome: string;
  home: string;
  cwd: string;
  hook: string;
  log: string;
}

function makeShellHome(t: TestContext, withHook: boolean): ShellHome {
  verifyShellAssetsStaged();
  const root = mkdtempSync(join(tmpdir(), "rocky-shell-env-"));
  t.after(() => removeTreeWithRetry(root));
  const home = join(root, "rocky-home");
  const shellHome: ShellHome = {
    userHome: join(root, "user-home"),
    home,
    cwd: join(root, "cwd"),
    hook: join(home, "rocky-hook.bash"),
    log: join(home, "shell-env.log"),
  };
  for (const dir of [shellHome.userHome, home, shellHome.cwd]) mkdirSync(dir, { recursive: true });
  copyFileSync(join(stagedShell, "rocky-hook.bash"), shellHome.hook);
  copyFileSync(join(stagedShell, "bash-preexec.sh"), join(home, "bash-preexec.sh"));
  writeShellEnvScript(shellHome.cwd, shellHome.log);
  if (withHook) installFakeHook(home);
  return shellHome;
}

function runInteractiveBash(shellHome: ShellHome, script: string, configDir?: string): SpawnSyncReturns<string> {
  // Git Bash rewrites POSIX-looking environment values (such as /cfg) for native
  // children. CLAUDE_CONFIG_DIR is excluded from that rewrite so the hook sees the
  // value exactly as the test set it; other MSYS exclusions are kept.
  const msysExclusions = [process.env.MSYS2_ENV_CONV_EXCL, "CLAUDE_CONFIG_DIR"].filter(Boolean).join(";");
  const env: NodeJS.ProcessEnv = {
    ...process.env,
    HOME: toBashPath(shellHome.userHome),
    USERPROFILE: shellHome.userHome,
    ROCKY_HOME: toBashPath(shellHome.home),
    MSYS2_ENV_CONV_EXCL: msysExclusions,
  };
  delete env.BASH_ENV;
  delete env.PROMPT_COMMAND;
  delete env.CLAUDE_CONFIG_DIR;
  if (configDir !== undefined) env.CLAUDE_CONFIG_DIR = configDir;
  return spawnSync("bash", ["--norc", "--noprofile", "-i"], {
    input: script,
    cwd: shellHome.cwd,
    env,
    encoding: "utf8",
    timeout: BASH_RUN_GUARD_MS,
    windowsHide: true,
  });
}

test("bash hook reports config env once at load", { skip: bashOk ? false : bashSkip }, async (t) => {
  const shellHome = makeShellHome(t, true);
  const script = `. "${toBashPath(shellHome.hook)}"\necho first\necho second\nexit\n`;
  const run = runInteractiveBash(shellHome, script, "/cfg");
  assert.equal(run.error, undefined, `bash must start: ${run.error?.message}`);
  assert.equal(run.status, 0, `the session must exit cleanly; stderr: ${run.stderr}`);
  assert.equal(await waitForShellEnvRecord(shellHome.log), true, "the load must start the hook; no record appeared before the guard");
  const exitedOnItsOwn = await reapShellEnvChildren(readShellEnvRecords(shellHome.log));
  const records = readShellEnvRecords(shellHome.log);
  assert.equal(records.length, 1, `the load must start the hook exactly once; got: ${JSON.stringify(records)}`);
  assert.equal(records[0]?.configDir, "/cfg", "the hook must inherit CLAUDE_CONFIG_DIR from its shell");
  assert.equal(basename(records[0]?.argv[0] ?? ""), "shell-env", "node must have run the shell-env argument");
  assert.equal(exitedOnItsOwn, true, "the hook must exit on its own after its one write");
});

test("bash hook load keeps status and prints nothing", { skip: bashOk ? false : bashSkip }, async (t) => {
  // One home for both runs: interactive bash echoes the typed script to
  // stderr, so the two runs must type byte-identical text.
  const shellHome = makeShellHome(t, false);
  const script = `. "${toBashPath(shellHome.hook)}"\necho "rc=$?"\nexit\n`;
  const withoutHook = runInteractiveBash(shellHome, script);
  assert.equal(withoutHook.error, undefined, `bash must start without the hook: ${withoutHook.error?.message}`);
  assert.equal(readShellEnvRecords(shellHome.log).length, 0, "with no hook binary the load starts nothing");
  installFakeHook(shellHome.home);
  const withHook = runInteractiveBash(shellHome, script);
  assert.equal(withHook.error, undefined, `bash must start with the hook: ${withHook.error?.message}`);
  assert.match(withHook.stdout, /^rc=\d+$/m, "the load must leave a status line behind");
  assert.equal(withHook.stdout, withoutHook.stdout, "a present hook must not change stdout");
  assert.equal(withHook.stderr, withoutHook.stderr, "a present hook must not change stderr");
  assert.equal(await waitForShellEnvRecord(shellHome.log), true, "the fake hook must have started, or this comparison proves nothing");
  const exitedOnItsOwn = await reapShellEnvChildren(readShellEnvRecords(shellHome.log));
  const records = readShellEnvRecords(shellHome.log);
  assert.equal(records.length, 1, `the present hook must start exactly once; got: ${JSON.stringify(records)}`);
  assert.equal(exitedOnItsOwn, true, "the hook must exit on its own after its one write");
});

test("shell hook protocol version is 0.7.0", () => {
  assert.equal(ROCKY_HOOK_PROTOCOL_VERSION, "0.7.0");
});

test("bash hook streams commands via printf stdin pipe and never uses here-strings", { skip: bashOk && process.platform !== "win32" ? false : bashSkip }, (t) => {
  const hookSrc = readFileSync(join(stagedShell, "rocky-hook.bash"), "utf8");
  assert.equal(hookSrc.includes("<<<"), false, "rocky-hook.bash must not use here-strings (Bash < 5.1 creates TMPDIR files)");
  assert.match(hookSrc, /printf '%s' "\$cmd" \| .*_hookfail --stdin/);
  assert.match(hookSrc, /printf '%s' "\$cmd" \| .*_hooksuccess --stdin/);

  const shellHome = makeShellHome(t, false);
  const captureLog = join(shellHome.home, "hook-invocations.jsonl");
  const helper = join(shellHome.home, "capture.cjs");
  const fakeBin = join(shellHome.home, "fake-rocky");
  writeFileSync(
    helper,
    [
      'const fs = require("node:fs");',
      'const stdin = fs.readFileSync(0, "utf8");',
      `fs.appendFileSync(${JSON.stringify(captureLog)}, JSON.stringify({ argv: process.argv.slice(2), stdin }) + "\\n", "utf8");`,
      "",
    ].join("\n"),
    "utf8",
  );
  writeFileSync(
    fakeBin,
    [
      "#!/usr/bin/env sh",
      `exec ${JSON.stringify(process.execPath)} ${JSON.stringify(helper)} "$@"`,
      "",
    ].join("\n"),
    "utf8",
  );
  chmodSync(fakeBin, 0o755);
  writeFileSync(join(shellHome.home, "pending"), "1\n", "utf8");

  const secretToken = "bash_secret_token_xyz987654";
  const script = [
    `export ROCKY_BIN="${toBashPath(fakeBin)}"`,
    `. "${toBashPath(shellHome.hook)}"`,
    `__rocky_preexec "false --token=${secretToken}"; (exit 1); __rocky_precmd`,
    `echo "fail_rc=$?"`,
    `__rocky_preexec "true --token=${secretToken}"; (exit 0); __rocky_precmd`,
    `echo "ok_rc=$?"`,
    "exit",
    "",
  ].join("\n");
  const run = runInteractiveBash(shellHome, script);
  assert.equal(run.error, undefined, `bash must start: ${run.error?.message}`);
  assert.match(run.stdout, /fail_rc=0/);
  assert.match(run.stdout, /ok_rc=0/);

  let records: Array<{ argv: string[]; stdin: string }> = [];
  for (let attempt = 0; attempt < 50; attempt += 1) {
    if (existsSync(captureLog)) {
      records = readFileSync(captureLog, "utf8")
        .split("\n")
        .filter((line) => line.length > 0)
        .map((line) => JSON.parse(line) as { argv: string[]; stdin: string });
      if (records.length >= 2) break;
    }
    Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, 50);
  }
  const failRec = records.find((r) => r.argv[0] === "_hookfail");
  const okRec = records.find((r) => r.argv[0] === "_hooksuccess");
  assert.ok(failRec, `expected _hookfail record, got ${JSON.stringify(records)}`);
  assert.ok(okRec, `expected _hooksuccess record, got ${JSON.stringify(records)}`);

  assert.equal(failRec.argv[1], "--stdin");
  assert.equal(failRec.argv[2], "1");
  assert.equal(failRec.argv.some((a) => a.includes(secretToken)), false, "secret token must not appear in _hookfail argv");
  assert.equal(failRec.stdin, `false --token=${secretToken}`);

  assert.equal(okRec.argv[1], "--stdin");
  assert.equal(okRec.argv.some((a) => a.includes(secretToken)), false, "secret token must not appear in _hooksuccess argv");
  assert.equal(okRec.stdin, `true --token=${secretToken}`);
});
