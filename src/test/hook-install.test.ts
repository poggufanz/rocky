import test, { before, type TestContext } from "node:test";
import assert from "node:assert/strict";
import {
  chmodSync,
  existsSync,
  lstatSync,
  mkdirSync,
  mkdtempSync,
  readFileSync,
  rmSync,
  writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { addHookBlock, hasHookBlock, hookInstall, hookUninstall, removeHookBlock } from "../commands/hook.js";
import { phrase, validateOutputLine } from "../ui/phrases.js";
import { verifyShellAssetsStaged } from "./shell-assets-fixture.js";

const BLOCK_RE = /# >>> rocky hook >>>[\s\S]*# <<< rocky hook <<</;
const DISCLOSURE = phrase("bashrc-write-protected");

test("addHookBlock appends managed block once", () => {
  const once = addHookBlock("# my bashrc\nalias ll='ls -l'\n");
  assert.match(once, BLOCK_RE);
  const twice = addHookBlock(once);
  assert.equal(twice, once, "idempotent");
  assert.equal(twice.match(/rocky hook >>>/g)?.length, 1);
});

test("removeHookBlock strips block and leaves rest intact", () => {
  const content = addHookBlock("# my bashrc\nalias ll='ls -l'\n");
  const removed = removeHookBlock(content);
  assert.ok(!hasHookBlock(removed));
  assert.ok(removed.includes("alias ll='ls -l'"));
  assert.equal(removeHookBlock(removed), removed, "idempotent on absent block");
});

test("removeHookBlock leaves content unchanged when END marker is missing", () => {
  // BEGIN present, END hand-deleted: nothing may be stripped, the bashrc tail survives
  const content = "# my bashrc\n# >>> rocky hook >>>\nalias ll='ls -l'\nexport EDITOR=vim\n";
  assert.equal(removeHookBlock(content), content, "truncated block: return content byte-for-byte");
});

// --- write-protected bashrc disclosure --------------------------------------

// hookInstall expects its shell assets next to the compiled commands.
// `scripts/test.mjs` stages `.test-dist/shell/` once, in a single process,
// before any test file is spawned -- including a filtered run of this file
// alone (`node scripts/test.mjs hook-install`), so this only ever needs to
// verify that staging already happened, never write it itself. See
// shell-assets-fixture.ts for why writing here raced hook-block.test.ts's and
// hook-powershell.test.ts's identical writes to this same shared path.
before(verifyShellAssetsStaged);

interface BashrcSandbox {
  bashrc: string;
  stderr: () => string;
}

function bashrcSandbox(t: TestContext): BashrcSandbox {
  const root = mkdtempSync(join(tmpdir(), "rocky-hook-install-"));
  t.after(() => rmSync(root, { recursive: true, force: true }));
  const home = join(root, "home");
  mkdirSync(home, { recursive: true });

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
  process.env.ROCKY_HOME = join(root, "rocky-home");
  // This sandbox exercises bashrc only — see the identical note in
  // hook-block.test.ts's bashrcSandbox.
  process.env.ROCKY_TEST_POWERSHELL_HOSTS = "[]";
  process.env.SHELL = "/bin/bash";
  delete process.env.ZDOTDIR;
  delete process.env.ZSH_VERSION;
  delete process.env.FISH_VERSION;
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

  return { bashrc: join(home, ".bashrc"), stderr: () => chunks.join("") };
}

test("bashrc write-protected disclosure follows the output rules and names the file", () => {
  assert.deepEqual(validateOutputLine(DISCLOSURE), []);
  assert.match(DISCLOSURE, /^\.bashrc is write-protected\./);
});

test("hookInstall discloses a write-protected bashrc, replaces it anyway, keeps mode and user lines", (t) => {
  // Root bypasses the file mode entirely (chmod 0o400 would not stop the
  // write), so this case would pass for the wrong reason under root.
  if (process.getuid?.() === 0) {
    t.skip("root bypasses file mode; write-protection cannot be exercised");
    return;
  }
  const sandbox = bashrcSandbox(t);
  writeFileSync(sandbox.bashrc, "export MY_VAR=1\n");
  chmodSync(sandbox.bashrc, 0o400);

  assert.equal(hookInstall(), 0, sandbox.stderr());

  assert.ok(sandbox.stderr().includes(DISCLOSURE), sandbox.stderr());
  // Windows has no per-class permission bits: chmod(0o400) sets the
  // read-only attribute, and stat reports back 0o444, not 0o400. The bit
  // that actually matters on both platforms is the owner write bit staying
  // absent (0o400 on POSIX, 0o444 on Windows both clear it) — that's what
  // proves the file is still write-protected, not the exact POSIX octal.
  assert.equal(lstatSync(sandbox.bashrc).mode & 0o200, 0, "owner write bit must stay absent: still write-protected");
  const content = readFileSync(sandbox.bashrc, "utf8");
  assert.ok(content.includes("export MY_VAR=1"), "user line survives");
  assert.match(content, BLOCK_RE);
});

test("hookUninstall discloses a write-protected bashrc, replaces it anyway, keeps mode and user lines", (t) => {
  if (process.getuid?.() === 0) {
    t.skip("root bypasses file mode; write-protection cannot be exercised");
    return;
  }
  const sandbox = bashrcSandbox(t);
  writeFileSync(sandbox.bashrc, addHookBlock("export MY_VAR=1\n"));
  chmodSync(sandbox.bashrc, 0o400);

  assert.equal(hookUninstall(), 0, sandbox.stderr());

  assert.ok(sandbox.stderr().includes(DISCLOSURE), sandbox.stderr());
  // See the parallel hookInstall test above: Windows reports 0o444 (no
  // per-class bits, chmod just sets read-only), not POSIX's 0o400, so assert
  // the owner write bit is absent rather than the exact octal.
  assert.equal(lstatSync(sandbox.bashrc).mode & 0o200, 0, "owner write bit must stay absent: still write-protected");
  const content = readFileSync(sandbox.bashrc, "utf8");
  assert.ok(content.includes("export MY_VAR=1"), "user line survives");
  assert.ok(!hasHookBlock(content), "hook block removed");
});

test("hookInstall never prints the write-protected disclosure for an ordinary mode-644 bashrc", (t) => {
  const sandbox = bashrcSandbox(t);
  writeFileSync(sandbox.bashrc, "export MY_VAR=1\n");
  chmodSync(sandbox.bashrc, 0o644);

  assert.equal(hookInstall(), 0, sandbox.stderr());

  assert.ok(!sandbox.stderr().includes(DISCLOSURE), sandbox.stderr());
});

// --- a bashrc made out of nothing -------------------------------------------
//
// On a machine whose people live in PowerShell, `hook install` still creates
// ~/.bashrc, and the bash success line says "Open a new shell to activate it".
// Only Git Bash reads that file on Windows, so the creation is said out loud --
// once, only when the file really was made, and only on win32.

const BASHRC_CREATED_DISCLOSURE = phrase("bashrc-created");

test("the bashrc-created disclosure follows the output rules and names Git Bash", () => {
  assert.deepEqual(validateOutputLine(BASHRC_CREATED_DISCLOSURE), []);
  assert.match(BASHRC_CREATED_DISCLOSURE, /^\.bashrc was missing, so a new one was created\./);
  assert.match(BASHRC_CREATED_DISCLOSURE, /Only Git Bash reads it here\.$/);
});

test(
  "hookInstall says it made a missing bashrc on Windows, where only Git Bash reads it",
  { skip: process.platform === "win32" ? false : "the bashrc-created line is a win32-only disclosure" },
  (t) => {
    const sandbox = bashrcSandbox(t);
    assert.equal(existsSync(sandbox.bashrc), false);

    assert.equal(hookInstall(), 0, sandbox.stderr());

    assert.equal(existsSync(sandbox.bashrc), true, "install still creates the file");
    assert.ok(sandbox.stderr().includes(BASHRC_CREATED_DISCLOSURE), sandbox.stderr());
  },
);

test(
  "hookInstall stays quiet about a missing bashrc off Windows",
  { skip: process.platform === "win32" ? "win32 speaks this line; the test above covers it" : false },
  (t) => {
    const sandbox = bashrcSandbox(t);

    assert.equal(hookInstall(), 0, sandbox.stderr());

    assert.equal(existsSync(sandbox.bashrc), true, "install still creates the file");
    assert.ok(!sandbox.stderr().includes(BASHRC_CREATED_DISCLOSURE), sandbox.stderr());
  },
);

test("hookInstall never claims it made a bashrc that already existed, or one it made on an earlier call", (t) => {
  const sandbox = bashrcSandbox(t);
  writeFileSync(sandbox.bashrc, "export MY_VAR=1\n");

  assert.equal(hookInstall(), 0, sandbox.stderr());
  assert.equal(hookInstall(), 0, sandbox.stderr());

  assert.ok(!sandbox.stderr().includes(BASHRC_CREATED_DISCLOSURE), sandbox.stderr());
});

test(
  "a second hookInstall does not repeat the bashrc-created line",
  { skip: process.platform === "win32" ? false : "the bashrc-created line is a win32-only disclosure" },
  (t) => {
    const sandbox = bashrcSandbox(t);

    assert.equal(hookInstall(), 0, sandbox.stderr());
    assert.equal(hookInstall(), 0, sandbox.stderr());

    assert.equal(sandbox.stderr().split(BASHRC_CREATED_DISCLOSURE).length - 1, 1, sandbox.stderr());
  },
);

test("hook install discloses that it changes the shell history setting", (t) => {
  // bash-preexec strips ignorespace/ignoreboth from HISTCONTROL so it can read
  // commands via `history 1`. A command typed with a leading space — the usual
  // way to keep a token out of shell history — starts being recorded. rocky
  // changes it, so rocky has to say it.
  const sandbox = bashrcSandbox(t);
  writeFileSync(sandbox.bashrc, "export MY_VAR=1\n");

  assert.equal(hookInstall(), 0, sandbox.stderr());
  assert.ok(sandbox.stderr().includes(phrase("hook-histcontrol")), sandbox.stderr());
  assert.deepEqual(validateOutputLine(phrase("hook-histcontrol")), []);
});

test(
  "hookInstall creates ROCKY_HOME with mode 0o700 on Unix for Bash and PowerShell",
  { skip: process.platform === "win32" ? "POSIX directory modes only apply on Unix" : false },
  (t) => {
    const sandbox = bashrcSandbox(t);
    const rockyHome = process.env.ROCKY_HOME!;
    assert.equal(existsSync(rockyHome), false);

    assert.equal(hookInstall(), 0, sandbox.stderr());
    assert.equal(lstatSync(rockyHome).mode & 0o777, 0o700, "Bash hookInstall must create ROCKY_HOME with 0o700");

    // Also exercise the PowerShell install path with a fresh ROCKY_HOME.
    const psRockyHome = `${rockyHome}-ps`;
    const psProfile = `${sandbox.bashrc}.ps1`;
    process.env.ROCKY_HOME = psRockyHome;
    process.env.ROCKY_TEST_POWERSHELL_HOSTS = JSON.stringify([
      { label: "PowerShell 7", profile: psProfile, version: "7.4.0" },
    ]);
    assert.equal(hookInstall(), 0, sandbox.stderr());
    assert.equal(lstatSync(psRockyHome).mode & 0o777, 0o700, "PowerShell hookInstall must create ROCKY_HOME with 0o700");
  },
);
