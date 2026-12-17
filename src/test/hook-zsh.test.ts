import test, { after, before, type TestContext } from "node:test";
import assert from "node:assert/strict";
import { spawnSync, type SpawnSyncReturns } from "node:child_process";
import {
  chmodSync,
  copyFileSync,
  existsSync,
  lstatSync,
  mkdirSync,
  mkdtempSync,
  readFileSync,
  rmSync,
  symlinkSync,
  writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { basename, dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import {
  ROCKY_HOOK_PROTOCOL_VERSION,
  SHELL_HOOK_ADAPTERS,
  detectedShellName,
  hookInstall,
  hookStatus,
  hookUninstall,
  isZshDetected,
  zshrcPath,
} from "../commands/hook.js";
import { ZSH_HOOK_LINE, zshHookBlockCodec } from "../core/hook-block.js";
import { validateOutputLine } from "../ui/phrases.js";
import { verifyShellAssetsStaged } from "./shell-assets-fixture.js";
import {
  disposeSharedFakeHook,
  installFakeHook,
  readShellEnvRecords,
  reapShellEnvChildren,
  removeTreeWithRetry,
  waitForShellEnvRecord,
  writeShellEnvScript,
} from "./shell-env-fixture.js";

const packageRoot = join(dirname(fileURLToPath(import.meta.url)), "..", "..");
const stagedShell = join(packageRoot, ".test-dist", "shell");
const ZSH_RUN_GUARD_MS = 30_000;

function zshAvailable(): boolean {
  if (process.platform === "win32") return false;
  const probe = spawnSync("zsh", ["--version"], { stdio: "ignore" });
  return !probe.error && probe.status === 0;
}

const zshOk = zshAvailable();
const zshSkip = "Zsh executable unavailable on this host";

before(verifyShellAssetsStaged);
after(disposeSharedFakeHook);

interface HookSandbox {
  root: string;
  home: string;
  rockyHome: string;
  bashrc: string;
  zshrc: string;
  stderr: () => string;
}

function createSandbox(
  t: TestContext,
  options: { shell?: string; zdotdir?: string; zshVersion?: string; fishVersion?: string } = {},
): HookSandbox {
  const root = mkdtempSync(join(tmpdir(), "rocky-hook-zsh-"));
  t.after(() => removeTreeWithRetry(root));
  const home = join(root, "home");
  const rockyHome = join(root, "rocky-home");
  mkdirSync(home, { recursive: true });
  if (options.zdotdir !== undefined) mkdirSync(options.zdotdir, { recursive: true });

  const saved = {
    HOME: process.env.HOME,
    USERPROFILE: process.env.USERPROFILE,
    ROCKY_HOME: process.env.ROCKY_HOME,
    ROCKY_TEST_POWERSHELL_HOSTS: process.env.ROCKY_TEST_POWERSHELL_HOSTS,
    SHELL: process.env.SHELL,
    ZDOTDIR: process.env.ZDOTDIR,
    ZSH_VERSION: process.env.ZSH_VERSION,
    FISH_VERSION: process.env.FISH_VERSION,
  };
  process.env.HOME = home;
  process.env.USERPROFILE = home;
  process.env.ROCKY_HOME = rockyHome;
  process.env.ROCKY_TEST_POWERSHELL_HOSTS = "[]";
  if (options.shell === undefined) delete process.env.SHELL;
  else process.env.SHELL = options.shell;
  if (options.zdotdir === undefined) delete process.env.ZDOTDIR;
  else process.env.ZDOTDIR = options.zdotdir;
  if (options.zshVersion === undefined) delete process.env.ZSH_VERSION;
  else process.env.ZSH_VERSION = options.zshVersion;
  if (options.fishVersion === undefined) delete process.env.FISH_VERSION;
  else process.env.FISH_VERSION = options.fishVersion;

  t.after(() => {
    for (const [key, value] of Object.entries(saved)) {
      if (value === undefined) delete process.env[key];
      else process.env[key] = value;
    }
  });

  const chunks: string[] = [];
  const originalWrite = process.stderr.write;
  process.stderr.write = ((chunk: unknown, ...rest: unknown[]) => {
    chunks.push(typeof chunk === "string" ? chunk : Buffer.from(chunk as Uint8Array).toString("utf8"));
    const callback = rest.find((argument) => typeof argument === "function") as (() => void) | undefined;
    callback?.();
    return true;
  }) as typeof process.stderr.write;
  t.after(() => {
    process.stderr.write = originalWrite;
  });

  const zshrc = options.zdotdir !== undefined ? join(options.zdotdir, ".zshrc") : join(home, ".zshrc");
  return { root, home, rockyHome, bashrc: join(home, ".bashrc"), zshrc, stderr: () => chunks.join("") };
}

// --- Adapter table & codec unit tests ---------------------------------------

test("SHELL_HOOK_ADAPTERS exposes typed bash, zsh, and powershell adapters", () => {
  assert.deepEqual(Object.keys(SHELL_HOOK_ADAPTERS).sort(), ["bash", "powershell", "zsh"]);
  for (const id of ["bash", "zsh", "powershell"] as const) {
    const adapter = SHELL_HOOK_ADAPTERS[id];
    assert.equal(adapter.id, id);
    assert.equal(typeof adapter.detect, "function");
    assert.equal(typeof adapter.install, "function");
    assert.equal(typeof adapter.uninstall, "function");
    assert.equal(typeof adapter.status, "function");
  }
});

test("zshrcPath honors ZDOTDIR and falls back to HOME/.zshrc", () => {
  assert.equal(zshrcPath({ ZDOTDIR: "/custom/zdot" }, "/home/ada"), join("/custom/zdot", ".zshrc"));
  assert.equal(zshrcPath({ ZDOTDIR: "   " }, "/home/ada"), join("/home/ada", ".zshrc"));
  assert.equal(zshrcPath({}, "/home/ada"), join("/home/ada", ".zshrc"));
});

test("zshHookBlockCodec classifies, adds, removes, and preserves CRLF bytes", () => {
  const original = Buffer.from("export PATH=\"$HOME/bin:$PATH\"\r\nalias gs='git status'\r\n", "utf8");
  assert.equal(zshHookBlockCodec.classify(original), "absent");

  const added = zshHookBlockCodec.add(original);
  assert.equal(zshHookBlockCodec.classify(added), "managed");
  assert.ok(added.toString("utf8").includes(ZSH_HOOK_LINE));
  assert.ok(added.toString("utf8").startsWith("export PATH=\"$HOME/bin:$PATH\"\r\nalias gs='git status'\r\n"));
  assert.deepEqual(zshHookBlockCodec.add(added), added, "idempotent add");

  const removed = zshHookBlockCodec.remove(added);
  assert.equal(zshHookBlockCodec.classify(removed), "absent");
  assert.ok(removed.toString("utf8").includes("alias gs='git status'\r\n"));

  const corrupt = Buffer.from("# >>> rocky hook >>>\necho tampered\n# <<< rocky hook <<<\n", "utf8");
  assert.equal(zshHookBlockCodec.classify(corrupt), "corrupt");
  assert.deepEqual(zshHookBlockCodec.add(corrupt), corrupt);
  assert.deepEqual(zshHookBlockCodec.remove(corrupt), corrupt);
});

// --- Zsh install / status / uninstall tests ---------------------------------

test("Zsh install, status, and uninstall manage ~/.zshrc cleanly when SHELL=/bin/zsh", (t) => {
  const sandbox = createSandbox(t, { shell: "/bin/zsh" });
  writeFileSync(sandbox.zshrc, "export EDITOR=vim\n", "utf8");

  assert.equal(hookStatus(), 0, sandbox.stderr());
  assert.match(sandbox.stderr(), /Zsh: not installed\. Run rocky hook install to enable it\./);

  assert.equal(hookInstall(), 0, sandbox.stderr());
  assert.match(sandbox.stderr(), /Hook installed in Zsh\. Open a new shell to activate it\./);
  assert.equal(zshHookBlockCodec.classify(readFileSync(sandbox.zshrc)), "managed");
  assert.ok(readFileSync(sandbox.zshrc, "utf8").includes("export EDITOR=vim\n"));
  assert.equal(existsSync(join(sandbox.rockyHome, "rocky-hook.zsh")), true);

  assert.equal(hookStatus(), 0, sandbox.stderr());
  assert.match(sandbox.stderr(), new RegExp(`Zsh: installed, hook version ${ROCKY_HOOK_PROTOCOL_VERSION}\\.`));

  assert.equal(hookUninstall(), 0, sandbox.stderr());
  assert.match(sandbox.stderr(), /Hook removed from Zsh\./);
  assert.equal(zshHookBlockCodec.classify(readFileSync(sandbox.zshrc)), "absent");
  assert.ok(readFileSync(sandbox.zshrc, "utf8").includes("export EDITOR=vim\n"));

  assert.equal(hookUninstall(), 0, sandbox.stderr());
  assert.match(sandbox.stderr(), /No hook installed in Zsh\. Nothing to remove\./);
});

test("Zsh install creates missing $ZDOTDIR/.zshrc and status/uninstall honor ZDOTDIR", (t) => {
  const zdotRoot = mkdtempSync(join(tmpdir(), "rocky-zdotdir-"));
  t.after(() => rmSync(zdotRoot, { recursive: true, force: true }));
  const zdotdir = join(zdotRoot, "zsh-config");
  const sandbox = createSandbox(t, { shell: "/bin/zsh", zdotdir });

  assert.equal(existsSync(sandbox.zshrc), false);
  assert.equal(hookInstall(), 0, sandbox.stderr());
  assert.equal(existsSync(sandbox.zshrc), true, "$ZDOTDIR/.zshrc must be created");
  assert.equal(existsSync(join(sandbox.home, ".zshrc")), false, "~/.zshrc must not be created when ZDOTDIR is set");
  assert.equal(zshHookBlockCodec.classify(readFileSync(sandbox.zshrc)), "managed");

  assert.equal(hookStatus(), 0, sandbox.stderr());
  assert.match(sandbox.stderr(), /Zsh: installed, hook version /);

  assert.equal(hookUninstall(), 0, sandbox.stderr());
  assert.equal(zshHookBlockCodec.classify(readFileSync(sandbox.zshrc)), "absent");
});

test("Zsh install refuses corrupt block and symlinks without modifying .zshrc", (t) => {
  const corruptSandbox = createSandbox(t, { shell: "/bin/zsh" });
  const broken = "# >>> rocky hook >>>\necho hand-edited\n";
  writeFileSync(corruptSandbox.zshrc, broken, "utf8");

  assert.equal(hookInstall(), 1, corruptSandbox.stderr());
  assert.match(corruptSandbox.stderr(), /The hook block in \.zshrc is corrupt\./);
  assert.equal(readFileSync(corruptSandbox.zshrc, "utf8"), broken);

  if (process.platform !== "win32") {
    const symlinkSandbox = createSandbox(t, { shell: "/bin/zsh" });
    const realFile = join(symlinkSandbox.home, "real-zshrc");
    writeFileSync(realFile, "export A=1\n", "utf8");
    symlinkSync(realFile, symlinkSandbox.zshrc);

    assert.equal(hookInstall(), 1, symlinkSandbox.stderr());
    assert.match(symlinkSandbox.stderr(), /\.zshrc is a symlink\. Nothing was changed\./);
    assert.equal(lstatSync(symlinkSandbox.zshrc).isSymbolicLink(), true);
  }
});

test("Zsh status reports stale hook version when rocky-hook.zsh is outdated", (t) => {
  const sandbox = createSandbox(t, { shell: "/bin/zsh" });
  assert.equal(hookInstall(), 0, sandbox.stderr());
  writeFileSync(join(sandbox.rockyHome, "rocky-hook.zsh"), 'ROCKY_HOOK_VERSION="0.1.0"\n', "utf8");

  assert.equal(hookStatus(), 0, sandbox.stderr());
  assert.match(sandbox.stderr(), /Zsh: installed, hook version 0\.1\.0\./);
  assert.match(sandbox.stderr(), /Run rocky hook install to update it\./);
});

test("isZshDetected triggers when ~/.zshrc exists even if SHELL is /bin/bash", (t) => {
  const sandbox = createSandbox(t, { shell: "/bin/bash" });
  assert.equal(isZshDetected(process.env, sandbox.home), false);
  writeFileSync(sandbox.zshrc, "# user zshrc\n", "utf8");
  assert.equal(isZshDetected(process.env, sandbox.home), true);
});

// --- Fish graceful failure tests --------------------------------------------

test("Fish shell detection via SHELL fails gracefully without touching .bashrc or .zshrc", (t) => {
  const sandbox = createSandbox(t, { shell: "/usr/bin/fish" });
  assert.equal(detectedShellName(process.env), "fish");

  for (const fn of [hookInstall, hookStatus, hookUninstall]) {
    assert.equal(fn(), 1, sandbox.stderr());
  }
  assert.equal(existsSync(sandbox.bashrc), false, ".bashrc must not be created under Fish");
  assert.equal(existsSync(sandbox.zshrc), false, ".zshrc must not be created under Fish");
  assert.equal(existsSync(sandbox.rockyHome), false, "ROCKY_HOME must not be created under Fish");

  const line = "Fish shell hook is not supported yet. Nothing was changed.";
  assert.deepEqual(validateOutputLine(line), []);
  assert.ok(sandbox.stderr().includes(line), sandbox.stderr());
});

test("Fish shell detection via FISH_VERSION fails gracefully even when SHELL is /bin/bash", (t) => {
  const sandbox = createSandbox(t, { shell: "/bin/bash", fishVersion: "3.7.1" });
  writeFileSync(sandbox.bashrc, "export KEEP_ME=1\n", "utf8");

  assert.equal(hookInstall(), 1, sandbox.stderr());
  assert.equal(readFileSync(sandbox.bashrc, "utf8"), "export KEEP_ME=1\n", ".bashrc must remain untouched");
  assert.match(sandbox.stderr(), /Fish shell hook is not supported yet\. Nothing was changed\./);
});

// --- Real Zsh interactive shell-invocation tests ----------------------------

interface ZshShellHome {
  userHome: string;
  home: string;
  cwd: string;
  hook: string;
  log: string;
}

function makeZshShellHome(t: TestContext, withFakeHook: boolean): ZshShellHome {
  const root = mkdtempSync(join(tmpdir(), "rocky-zsh-exec-"));
  t.after(() => removeTreeWithRetry(root));
  const home = join(root, "rocky-home");
  const shellHome: ZshShellHome = {
    userHome: join(root, "user-home"),
    home,
    cwd: join(root, "cwd"),
    hook: join(home, "rocky-hook.zsh"),
    log: join(home, "shell-env.log"),
  };
  for (const dir of [shellHome.userHome, home, shellHome.cwd]) mkdirSync(dir, { recursive: true });
  copyFileSync(join(stagedShell, "rocky-hook.zsh"), shellHome.hook);
  writeShellEnvScript(shellHome.cwd, shellHome.log);
  if (withFakeHook) installFakeHook(home);
  return shellHome;
}

function runInteractiveZsh(shellHome: ZshShellHome, script: string, extraEnv: NodeJS.ProcessEnv = {}): SpawnSyncReturns<string> {
  const env: NodeJS.ProcessEnv = {
    ...process.env,
    HOME: shellHome.userHome,
    ZDOTDIR: shellHome.userHome,
    ROCKY_HOME: shellHome.home,
    ...extraEnv,
  };
  delete env.CLAUDE_CONFIG_DIR;
  if (extraEnv.CLAUDE_CONFIG_DIR !== undefined) env.CLAUDE_CONFIG_DIR = extraEnv.CLAUDE_CONFIG_DIR;
  return spawnSync("zsh", ["--no-rcs", "--no-globalrcs", "-i"], {
    input: script,
    cwd: shellHome.cwd,
    env,
    encoding: "utf8",
    timeout: ZSH_RUN_GUARD_MS,
  });
}

test("zsh hook reports config env once at load and is idempotent on re-source", { skip: zshOk ? false : zshSkip }, async (t) => {
  const shellHome = makeZshShellHome(t, true);
  const script = [
    `. "${shellHome.hook}"`,
    `. "${shellHome.hook}"`,
    "echo first",
    "exit 0",
    "",
  ].join("\n");
  const run = runInteractiveZsh(shellHome, script, { CLAUDE_CONFIG_DIR: "/zsh-cfg" });
  assert.equal(run.error, undefined, `zsh must start: ${run.error?.message}`);
  assert.equal(run.status, 0, `zsh must exit cleanly; stderr: ${run.stderr}`);
  assert.equal(await waitForShellEnvRecord(shellHome.log), true, "load must start shell-env hook");
  const exitedOnItsOwn = await reapShellEnvChildren(readShellEnvRecords(shellHome.log));
  const records = readShellEnvRecords(shellHome.log);
  assert.equal(records.length, 1, `re-sourcing must still spawn shell-env once; got ${JSON.stringify(records)}`);
  assert.equal(records[0]?.configDir, "/zsh-cfg");
  assert.equal(basename(records[0]?.argv[0] ?? ""), "shell-env");
  assert.equal(exitedOnItsOwn, true);
});

test("zsh hook streams commands via stdin pipe with zero secrets in argv and respects denylist and ROCKY_OFF", { skip: zshOk ? false : zshSkip }, (t) => {
  const hookSrc = readFileSync(join(stagedShell, "rocky-hook.zsh"), "utf8");
  assert.equal(hookSrc.includes("<<<"), false, "rocky-hook.zsh must not use here-strings");
  assert.match(hookSrc, /add-zsh-hook preexec __rocky_preexec/);
  assert.match(hookSrc, /add-zsh-hook precmd __rocky_precmd/);
  assert.match(hookSrc, /printf '%s' "\$cmd" \| .*_hookfail --stdin/);
  assert.match(hookSrc, /printf '%s' "\$cmd" \| .*_hooksuccess --stdin/);

  const shellHome = makeZshShellHome(t, false);
  const captureLog = join(shellHome.home, "hook-invocations.jsonl");
  const helper = join(shellHome.home, "capture.cjs");
  const fakeBin = join(shellHome.home, "fake-rocky");
  writeFileSync(
    helper,
    [
      'const fs = require("node:fs");',
      'const stdin = fs.readFileSync(0, "utf8");',
      `fs.appendFileSync(${JSON.stringify(captureLog)}, JSON.stringify({ argv: process.argv.slice(2), stdin, speech: process.env.ROCKY_HOOK_SPEECH_FILE || null }) + "\\n", "utf8");`,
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

  const secretToken = "zsh_secret_token_abc123456";
  const script = [
    `export ROCKY_BIN="${fakeBin}"`,
    `. "${shellHome.hook}"`,
    // Normal failure fired natively via add-zsh-hook preexec/precmd -> _hookfail --stdin
    `sh -c 'exit 7' -- "--token=${secretToken}"`,
    // Normal success with pending fired natively -> _hooksuccess --stdin
    `true "--token=${secretToken}"`,
    // Denylisted builtin -> must NOT spawn
    "cd /nonexistent-rocky-dir-that-does-not-exist 2>/dev/null",
    // Denylisted rocky command -> must NOT spawn
    "rocky --help >/dev/null 2>&1 || true",
    // ROCKY_OFF=1 -> must NOT spawn
    "ROCKY_OFF=1",
    'sh -c "exit 3" -- "--off-secret"',
    "exit 0",
    "",
  ].join("\n");
  const run = runInteractiveZsh(shellHome, script);
  assert.equal(run.error, undefined, `zsh must start: ${run.error?.message}`);
  assert.equal(run.status, 0, `stderr: ${run.stderr}`);

  let records: Array<{ argv: string[]; stdin: string; speech: string | null }> = [];
  for (let attempt = 0; attempt < 50; attempt += 1) {
    if (existsSync(captureLog)) {
      records = readFileSync(captureLog, "utf8")
        .split("\n")
        .filter((line) => line.length > 0)
        .map((line) => JSON.parse(line) as { argv: string[]; stdin: string; speech: string | null });
      if (records.length >= 2) break;
    }
    Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, 50);
  }
  const failRec = records.find((r) => r.argv[0] === "_hookfail");
  const okRec = records.find((r) => r.argv[0] === "_hooksuccess" && r.stdin.includes("true"));
  assert.ok(failRec, `expected _hookfail record, got ${JSON.stringify(records)}`);
  assert.ok(okRec, `expected _hooksuccess record, got ${JSON.stringify(records)}`);
  assert.equal(
    records.some((r) => r.stdin.includes("cd /nonexistent") || r.stdin.includes("rocky --help") || r.stdin.includes("--off-secret")),
    false,
    `denylist and ROCKY_OFF commands must not be captured; got ${JSON.stringify(records)}`,
  );

  assert.equal(failRec.argv[1], "--stdin");
  assert.equal(failRec.argv[2], "7");
  assert.equal(failRec.argv.some((a) => a.includes(secretToken)), false, "secret token must not appear in _hookfail argv");
  assert.ok(failRec.stdin.includes(`--token=${secretToken}`), `expected command in stdin, got ${failRec.stdin}`);
  assert.ok(failRec.speech && failRec.speech.includes("hook-speech"), "speech file env must be passed");

  assert.equal(okRec.argv[1], "--stdin");
  assert.equal(okRec.argv.some((a) => a.includes(secretToken)), false, "secret token must not appear in _hooksuccess argv");
  assert.ok(okRec.stdin.includes(`--token=${secretToken}`), `expected command in stdin, got ${okRec.stdin}`);
});

test("zsh hook drains claimed speech files and keeps hot-path p95 under 10 ms", { skip: zshOk ? false : zshSkip }, (t) => {
  const shellHome = makeZshShellHome(t, false);
  const speechDir = join(shellHome.home, "hook-speech");
  mkdirSync(speechDir, { recursive: true });

  // Measure 50 pure-Zsh preexec+precmd cycles on the hot path (successful commands, no pending file)
  // and verify speech file draining in the same interactive session.
  const script = [
    'export ROCKY_BIN="true"',
    `. "${shellHome.hook}"`,
    "zmodload zsh/datetime",
    "__rocky_speech_claim",
    'printf "rocky: buffered zsh speech\\n" > "$__rocky_speech_file"',
    "true",
    "for i in {1..50}; do",
    "  t0=$EPOCHREALTIME",
    '  __rocky_preexec "echo hello $i"',
    "  (exit 0)",
    "  __rocky_precmd",
    "  t1=$EPOCHREALTIME",
    '  printf "DUR=%.6f\\n" $(( (t1 - t0) * 1000 ))',
    "done",
    "exit 0",
    "",
  ].join("\n");

  const run = runInteractiveZsh(shellHome, script);
  assert.equal(run.error, undefined, `zsh must start: ${run.error?.message}`);
  assert.equal(run.status, 0, `stderr: ${run.stderr}`);
  assert.match(run.stderr, /rocky: buffered zsh speech/, "claimed speech file must be drained to stderr");
  assert.equal(run.stderr.includes("rocky binary not found"), false, `hook must stay active; stderr: ${run.stderr}`);

  const durations = [...run.stdout.matchAll(/^DUR=([0-9.]+)$/gm)]
    .map((m) => Number(m[1]))
    .sort((a, b) => a - b);
  assert.equal(durations.length, 50, `expected 50 latency samples, got ${durations.length}`);
  const p95 = durations[Math.floor(durations.length * 0.95) - 1]!;
  assert.ok(p95 < 10, `expected Zsh hook hot-path p95 < 10 ms, measured ${p95.toFixed(3)} ms`);
});
