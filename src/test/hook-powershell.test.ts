/**
 * PowerShell hook install/uninstall/status. Fast tests (plus a light
 * status/corrupt/idempotency pass) exercise `hookInstall`/`hookUninstall`/
 * `hookStatus`'s PowerShell branch directly against an injectable profile
 * path via `ROCKY_TEST_POWERSHELL_HOSTS` — the PowerShell analogue of
 * `hook-install.test.ts`'s `HOME`/`USERPROFILE` override for `.bashrc` — so
 * none of them ever reach a real `$PROFILE`. The underlying transaction
 * safety (settle/topology-refusal/publish) is the exact same audited
 * machinery `hook-block.test.ts` already exhaustively covers for bash; this
 * file does not re-litigate that, it only pins the PowerShell-specific glue
 * (codec selection, per-host labels, asset name).
 *
 * Real-host tests (skip cleanly, with a stated reason, when the host binary
 * is absent) drive the shipped hook through a real PowerShell session and
 * stand as the regression guard for three bugs found and fixed by running
 * the actual shipped `rocky-hook.ps1` against real `powershell.exe`/
 * `pwsh.exe`, not a script-mode approximation:
 *   1. Invoking the captured inner-`prompt` FunctionInfo's own `.ScriptBlock`
 *      directly (`&`/`.Invoke()`) hangs the shell dead, or crashes it with
 *      StackOverflowException — fixed by rebuilding a fresh, unbound
 *      scriptblock from the captured text.
 *   2. Windows PowerShell 5.1's native-argument-passing bug for a captured
 *      command string containing an embedded `"` (an entirely ordinary
 *      command, e.g. `cmd /c "exit 9"`) — fixed with edition-conditional
 *      quote-doubling.
 *   3. Stale `$LASTEXITCODE` was being treated as an unconditional override
 *      of `$?`, wrongly recording a hook failure for a later, wholly
 *      successful cmdlet — fixed by making `$?` the sole failure gate.
 */
import test, { after, type TestContext } from "node:test";
import assert from "node:assert/strict";
import fs, {
  chmodSync,
  existsSync,
  lstatSync,
  mkdirSync,
  mkdtempSync,
  readFileSync,
  readdirSync,
  rmSync,
  writeFileSync,
} from "node:fs";
import { syncBuiltinESMExports } from "node:module";
import childProcess, { spawn, spawnSync } from "node:child_process";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import {
  hookInstall,
  hookStatus,
  hookUninstall,
  detectPowerShellHosts,
  profileWithinHome,
  admitHostWithinHome,
  policyBlocksProfile,
  withoutPolicyPreference,
} from "../commands/hook.js";
import { POWERSHELL_HOOK_LINE, powershellHookBlockCodec } from "../core/hook-block.js";
import { validateOutputLine } from "../ui/phrases.js";
import { verifyShellAssetsStaged } from "./shell-assets-fixture.js";
import { disposeSharedFakeHook, installFakeHook, reapShellEnvChildren, readShellEnvRecords, waitForShellEnvRecord, writeShellEnvScript } from "./shell-env-fixture.js";

const BEGIN = "# >>> rocky hook >>>";
const END = "# <<< rocky hook <<<";
const BLOCK = `${BEGIN}\n${POWERSHELL_HOOK_LINE}\n${END}\n`;

function bytes(value: string): Buffer {
  return Buffer.from(value, "utf8");
}

const packageRoot = join(dirname(fileURLToPath(import.meta.url)), "..", "..");

// hookInstall expects its shell assets next to the compiled commands, exactly
// where the production build puts them. `scripts/test.mjs` stages
// `.test-dist/shell/` once, in a single process, before any test file is
// spawned, so this file (like hook-block.test.ts and hook-install.test.ts)
// only ever needs to verify that staging already happened, never write it
// itself -- see shell-assets-fixture.ts for why writing here raced the other
// two files' identical writes to this same shared path.
verifyShellAssetsStaged();

/**
 * Every real-host test below can leave a genuinely detached
 * `rocky`/host-exe child process still holding its scratch sandbox open when
 * the test function returns and `t.after` fires -- fire-and-forget
 * means nothing in this file's own control flow ever waits for that
 * child, so a plain `rmSync` races it. Windows refuses to remove a directory
 * a live process holds (EPERM), and that race is real, not theoretical: it
 * was reproduced on this exact suite. The two tests with a KNOWN, deliberate
 * spawn delay (the non-blocking test, the overlap test) additionally wait
 * for an explicit completion marker before ever reaching their own `t.after`
 * — that is the precise fix. This helper is the safety net underneath it for
 * every real-host test, including the ones with no deliberate delay at all
 * (a fast spawn still has a non-zero window): retry briefly, and tolerate
 * EPERM/EBUSY as a known-benign end state rather than failing the test.
 * Windows' own delayed-delete semantics reclaim an orphaned temp directory
 * later regardless, so a cleanup that ultimately gives up here loses nothing
 * but eagerness -- this must never become a new failure path.
 */
async function safeRmSync(path: string, attempts = 8, delayMs = 250): Promise<void> {
  for (let attempt = 0; attempt < attempts; attempt += 1) {
    try {
      rmSync(path, { recursive: true, force: true });
      return;
    } catch (error) {
      const code = (error as NodeJS.ErrnoException).code;
      if (code !== "EPERM" && code !== "EBUSY" && code !== "ENOTEMPTY") throw error;
      if (attempt === attempts - 1) return; // benign end state, not a test failure
      await new Promise((resolve) => setTimeout(resolve, delayMs));
    }
  }
}

interface PowerShellSandbox {
  profile: string;
  stderr: () => string;
}

/**
 * Injects exactly one fake "Windows PowerShell" host pointed at a temp
 * profile file, and suppresses bashrc management too (a fixed, absent-HOME
 * bashrc keeps every assertion below about PowerShell's own exit code, not a
 * bash side effect neither host under test needs). `policy`, when given, is
 * the effective execution policy the fake host reports; left out, the host
 * reports none, exactly like a probe whose third line never came back.
 */
function powerShellSandbox(t: TestContext, policy?: string): PowerShellSandbox {
  const root = mkdtempSync(join(tmpdir(), "rocky-hook-ps-"));
  t.after(() => rmSync(root, { recursive: true, force: true }));
  const home = join(root, "home");
  mkdirSync(home, { recursive: true });
  const profile = join(root, "profile.ps1");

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
  process.env.ROCKY_TEST_POWERSHELL_HOSTS = JSON.stringify([
    { label: "Windows PowerShell", profile, version: "5.1.26100.9168", ...(policy === undefined ? {} : { policy }) },
  ]);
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

  return { profile, stderr: captureStderr(t) };
}

/** Collects everything written to stderr until the test ends, so Rocky's words are asserted on and never leak into the run's output. */
function captureStderr(t: TestContext): () => string {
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
  return () => chunks.join("");
}

// --- install then uninstall returns the profile byte-for-byte ---

test("PowerShell hook install then uninstall restores the profile, leaving only the one separator line the shared codec always leaves (matches bash's own pinned behavior)", (t) => {
  const sandbox = powerShellSandbox(t);
  const original = bytes("# my profile\nSet-Alias ll Get-ChildItem\n");
  writeFileSync(sandbox.profile, original);

  assert.equal(hookInstall(), 0, sandbox.stderr());
  assert.notDeepEqual(readFileSync(sandbox.profile), original, "install actually changed the profile");
  assert.equal(powershellHookBlockCodec.classify(readFileSync(sandbox.profile)), "managed");

  assert.equal(hookUninstall(), 0, sandbox.stderr());
  // Same byte-level contract `hook-block.test.ts` already pins for bash
  // ("removeHookBlockBytes after addHookBlockBytes leaves only the separator
  // line"): one add/remove cycle leaves the one blank separator line install
  // added before the block; a second cycle reuses it rather than growing it
  // further (also pinned there). Not a PowerShell-specific quirk.
  assert.deepEqual(readFileSync(sandbox.profile), Buffer.concat([original, bytes("\n")]));
  assert.equal(powershellHookBlockCodec.classify(readFileSync(sandbox.profile)), "absent");
});

test("a second PowerShell install/uninstall cycle does not grow the separator line further", (t) => {
  const sandbox = powerShellSandbox(t);
  const original = bytes("# my profile\nSet-Alias ll Get-ChildItem\n");
  writeFileSync(sandbox.profile, original);

  for (let cycle = 0; cycle < 3; cycle += 1) {
    assert.equal(hookInstall(), 0, sandbox.stderr());
    assert.equal(hookUninstall(), 0, sandbox.stderr());
  }

  assert.deepEqual(readFileSync(sandbox.profile), Buffer.concat([original, bytes("\n")]));
});

test("PowerShell hook install creates a missing profile with exactly the managed block", (t) => {
  const sandbox = powerShellSandbox(t);
  assert.equal(existsSync(sandbox.profile), false);

  assert.equal(hookInstall(), 0, sandbox.stderr());

  assert.deepEqual(readFileSync(sandbox.profile), bytes(`\n${BLOCK}`));
  assert.match(sandbox.stderr(), /Hook installed in Windows PowerShell\. Open a new shell to activate it\./);
});

// --- installing twice does not duplicate the block -----------

test("PowerShell hook install twice does not duplicate the block", (t) => {
  const sandbox = powerShellSandbox(t);
  writeFileSync(sandbox.profile, bytes("Set-Alias ll Get-ChildItem\n"));

  assert.equal(hookInstall(), 0, sandbox.stderr());
  const afterFirst = readFileSync(sandbox.profile);
  assert.equal(hookInstall(), 0, sandbox.stderr());

  assert.deepEqual(readFileSync(sandbox.profile), afterFirst, "second install is a no-op");
  assert.equal(readFileSync(sandbox.profile, "utf8").match(/rocky hook >>>/g)?.length, 1);
});

// --- a profile with existing user content is not damaged -----

test("PowerShell hook install preserves existing profile content around the block", (t) => {
  const sandbox = powerShellSandbox(t);
  const original = bytes("Import-Module posh-git\nfunction prompt { \"PS> \" }\n");
  writeFileSync(sandbox.profile, original);

  assert.equal(hookInstall(), 0, sandbox.stderr());

  const installed = readFileSync(sandbox.profile, "utf8");
  assert.ok(installed.startsWith(original.toString("utf8")), "prior content survives untouched");
  assert.match(installed, /rocky hook >>>/);
});

// --- status / corrupt / uninstall-absent: light PowerShell-specific pass ---

test("PowerShell hook status reports absent, then installed, per host", (t) => {
  const sandbox = powerShellSandbox(t);

  assert.equal(hookStatus(), 0, sandbox.stderr());
  assert.match(sandbox.stderr(), /Windows PowerShell: not installed\. Run rocky hook install to enable it\./);

  assert.equal(hookInstall(), 0, sandbox.stderr());
  assert.equal(hookStatus(), 0, sandbox.stderr());
  assert.match(sandbox.stderr(), /Windows PowerShell: installed, hook version 0\.7\.0, PowerShell 5\.1\.26100\.9168\./);
  // The $Error[0] shift must be disclosed where a user actually
  // meets it -- rocky hook status for the PowerShell hosts.
  assert.match(sandbox.stderr(), /\$Error/, "status must disclose the $Error shift for a PowerShell host");
});

test("the $Error-shift disclosure follows the output rules and says the entry names rocky-hook", (t) => {
  const sandbox = powerShellSandbox(t);
  assert.equal(hookInstall(), 0, sandbox.stderr());
  assert.equal(hookStatus(), 0, sandbox.stderr());

  const line = sandbox.stderr().split("\n").find((entry) => entry.includes("$Error"));
  assert.equal(
    line,
    "Exit status stays exact. Forcing it back to false pushes one entry onto $Error first; that entry names rocky-hook.",
  );
  assert.deepEqual(validateOutputLine(line!), []);
});

test("PowerShell hook uninstall on an absent profile stays a quiet success", (t) => {
  const sandbox = powerShellSandbox(t);
  assert.equal(hookUninstall(), 0, sandbox.stderr());
  assert.match(sandbox.stderr(), /No hook installed in Windows PowerShell\. Nothing to remove\./);
  assert.equal(existsSync(sandbox.profile), false);
});

// --- execution policy: a profile PowerShell refuses to load is not a working hook ---
//
// Windows PowerShell 5.1 ships with the `Restricted` policy, which refuses
// every script file, `$PROFILE` included. Install used to say the hook was
// installed and status used to say "installed" from the file's bytes alone, so
// a person could follow every step and still record nothing. The seam host's
// optional `policy` stands in for the third line the real probe reads from the
// host.

const BLOCKED_POLICY_LINE = "Windows PowerShell blocks scripts under its current execution policy, so the hook cannot load.";
const EXECUTION_POLICY_FIX = "Set-ExecutionPolicy -Scope CurrentUser RemoteSigned";
const PROBE_WAIT_LINE = "Asking PowerShell where its profile lives. This can take a moment.";

test("policyBlocksProfile is true only for the policies that refuse an unsigned profile", () => {
  const cases: ReadonlyArray<readonly [string | undefined, boolean]> = [
    ["Restricted", true],
    ["AllSigned", true],
    ["RemoteSigned", false],
    ["Bypass", false],
    ["Unrestricted", false],
    [undefined, false],
  ];
  for (const [policy, blocks] of cases) {
    assert.equal(policyBlocksProfile(policy), blocks, `policy ${String(policy)}`);
  }
});

test("withoutPolicyPreference drops the preference variable in any letter case, keeps the rest, and never mutates its input", () => {
  const env: NodeJS.ProcessEnv = {
    psexecutionpolicypreference: "Bypass",
    PSExecutionPolicyPreference: "Bypass",
    PATH: "x",
  };

  const cleaned = withoutPolicyPreference(env);

  assert.deepEqual(cleaned, { PATH: "x" });
  assert.equal(env.psexecutionpolicypreference, "Bypass");
  assert.equal(env.PSExecutionPolicyPreference, "Bypass");
});

test("the blocked-policy and probe-wait words follow the output rules", () => {
  for (const label of ["Windows PowerShell", "PowerShell 7"]) {
    assert.deepEqual(
      validateOutputLine(`${label} blocks scripts under its current execution policy, so the hook cannot load.`),
      [],
      label,
    );
  }
  assert.deepEqual(validateOutputLine(`fix: ${EXECUTION_POLICY_FIX}`), []);
  assert.deepEqual(validateOutputLine(PROBE_WAIT_LINE), []);
});

for (const policy of ["Restricted", "AllSigned"]) {
  test(`hookInstall under ${policy} says PowerShell blocks scripts and names the fix instead of claiming the hook works, still writes the profile, and exits 0`, (t) => {
    const sandbox = powerShellSandbox(t, policy);

    assert.equal(hookInstall(), 0, sandbox.stderr());

    const output = sandbox.stderr();
    assert.ok(output.includes(BLOCKED_POLICY_LINE), output);
    assert.ok(output.includes(EXECUTION_POLICY_FIX), output);
    assert.doesNotMatch(output, /Hook installed in (Windows PowerShell|PowerShell 7)/, output);
    assert.equal(powershellHookBlockCodec.classify(readFileSync(sandbox.profile)), "managed", "the profile is still written");
  });
}

test("hookStatus reports the same blocked state for an installed profile, still exits 0, and claims nothing before install", (t) => {
  const sandbox = powerShellSandbox(t, "Restricted");

  assert.equal(hookStatus(), 0, sandbox.stderr());
  assert.match(sandbox.stderr(), /Windows PowerShell: not installed\. Run rocky hook install to enable it\./);
  assert.ok(!sandbox.stderr().includes(BLOCKED_POLICY_LINE), "nothing is installed yet, so nothing is blocked");

  assert.equal(hookInstall(), 0, sandbox.stderr());
  const beforeStatus = sandbox.stderr().length;
  assert.equal(hookStatus(), 0, sandbox.stderr());

  const statusOutput = sandbox.stderr().slice(beforeStatus);
  assert.ok(statusOutput.includes(BLOCKED_POLICY_LINE), statusOutput);
  assert.ok(statusOutput.includes(EXECUTION_POLICY_FIX), statusOutput);
  assert.ok(!statusOutput.includes("Windows PowerShell: installed"), statusOutput);
});

for (const policy of [undefined, "RemoteSigned", "Bypass", "Unrestricted"]) {
  test(`hookInstall under ${policy ?? "an unreported policy"} keeps the ordinary success line and makes no blocked claim`, (t) => {
    const sandbox = powerShellSandbox(t, policy);

    assert.equal(hookInstall(), 0, sandbox.stderr());
    assert.equal(hookStatus(), 0, sandbox.stderr());

    const output = sandbox.stderr();
    assert.match(output, /Hook installed in Windows PowerShell\. Open a new shell to activate it\./);
    assert.match(output, /Windows PowerShell: installed, hook version 0\.7\.0/);
    assert.ok(!output.includes("blocks scripts"), output);
    assert.ok(!output.includes(EXECUTION_POLICY_FIX), output);
  });
}

// --- the real detection path, with the one process spawn it makes replaced ---

interface ProbeCall {
  executable: string;
  command: string;
  env: NodeJS.ProcessEnv | undefined;
  /** Everything Rocky had already said when this probe started. */
  spokenBefore: string;
}

/**
 * Replaces the one process spawn `detectPowerShellHosts` makes, so its real
 * path (the probe's command and environment, its three-line answer, the home
 * guard, the waiting line) runs without ever starting PowerShell or reaching
 * this machine's real profile. `powershell.exe` answers with `answer` and exits
 * with `status`; every other executable fails to start, as `pwsh` does on a
 * machine without it.
 */
function stubPowerShellProbe(t: TestContext, spoken: () => string, answer: string, status = 0): ProbeCall[] {
  const calls: ProbeCall[] = [];
  const original = childProcess.spawnSync;
  (childProcess as unknown as { spawnSync: unknown }).spawnSync = (
    executable: string,
    args: readonly string[] = [],
    options: { env?: NodeJS.ProcessEnv } = {},
  ) => {
    calls.push({ executable, command: args.at(-1) ?? "", env: options.env, spokenBefore: spoken() });
    return executable === "powershell.exe"
      ? { pid: 0, output: [], signal: null, status, stdout: answer, stderr: "" }
      : { pid: 0, output: [], signal: null, status: null, stdout: "", stderr: "", error: new Error(`spawn ${executable} ENOENT`) };
  };
  syncBuiltinESMExports();
  t.after(() => {
    (childProcess as unknown as { spawnSync: unknown }).spawnSync = original;
    syncBuiltinESMExports();
  });
  return calls;
}

/** Sets one environment variable for the rest of the test, then puts the caller's value back. */
function setEnvForTest(t: TestContext, name: string, value: string | undefined): void {
  const saved = process.env[name];
  if (value === undefined) delete process.env[name];
  else process.env[name] = value;
  t.after(() => {
    if (saved === undefined) delete process.env[name];
    else process.env[name] = saved;
  });
}

const WIN32_ONLY_PROBE = { skip: process.platform === "win32" ? false : "the PowerShell host probe only runs on win32" };

/** The probe's answer for a profile under the sandbox home: where the real guard admits it. */
function probeAnswerUnderHome(policyLine: string): string {
  const profile = join(process.env.USERPROFILE ?? "", "Documents", "WindowsPowerShell", "Microsoft.PowerShell_profile.ps1");
  return `${profile}\r\n5.1.26100.9168\r\n${policyLine}`;
}

test("the real detection path asks for the effective policy in a fresh shell's environment, and speaks before it probes", WIN32_ONLY_PROBE, (t) => {
  const sandbox = powerShellSandbox(t);
  // No injected host: the real detection path runs. The sandbox's own cleanup
  // puts the caller's value for this variable back.
  delete process.env.ROCKY_TEST_POWERSHELL_HOSTS;
  setEnvForTest(t, "PSExecutionPolicyPreference", "Bypass");
  setEnvForTest(t, "PSModulePath", "C:\\Program Files\\PowerShell\\7\\Modules");
  const calls = stubPowerShellProbe(t, sandbox.stderr, probeAnswerUnderHome("Restricted\r\n"));

  assert.equal(hookInstall(), 0, sandbox.stderr());

  const first = calls[0];
  assert.ok(first, "powershell.exe was probed");
  assert.equal(first.executable, "powershell.exe");
  assert.match(first.command, /\$PROFILE; \$PSVersionTable\.PSVersion\.ToString\(\); \(Get-ExecutionPolicy\)\.ToString\(\)/);
  const probeEnvKeys = Object.keys(first.env ?? {}).map((key) => key.toLowerCase());
  assert.ok(first.env !== undefined, "the probe gets an environment of its own");
  assert.ok(!probeEnvKeys.includes("psexecutionpolicypreference"), "an inherited Process-scope policy would mask the real one");
  assert.ok(!probeEnvKeys.includes("psmodulepath"), "a PowerShell 7 module path keeps Windows PowerShell from loading Get-ExecutionPolicy");
  assert.ok(probeEnvKeys.includes("path"), "every other variable still reaches the probe");
  assert.ok(first.spokenBefore.includes(PROBE_WAIT_LINE), "rocky says so before the first probe starts");
  assert.equal(sandbox.stderr().split(PROBE_WAIT_LINE).length - 1, 1, "one waiting line, not one per host");
  assert.ok(sandbox.stderr().includes(BLOCKED_POLICY_LINE), "the policy the probe read reaches the install words");
  assert.equal(process.env.PSExecutionPolicyPreference, "Bypass", "the caller's own environment is untouched");
  assert.equal(process.env.PSModulePath, "C:\\Program Files\\PowerShell\\7\\Modules", "the caller's own environment is untouched");
});

test("a probe answer with no policy line makes no blocked claim", WIN32_ONLY_PROBE, (t) => {
  const sandbox = powerShellSandbox(t);
  delete process.env.ROCKY_TEST_POWERSHELL_HOSTS;
  stubPowerShellProbe(t, sandbox.stderr, probeAnswerUnderHome(""));

  assert.equal(hookInstall(), 0, sandbox.stderr());

  assert.match(sandbox.stderr(), /Hook installed in Windows PowerShell\./);
  assert.ok(!sandbox.stderr().includes("blocks scripts"), sandbox.stderr());
});

// `Get-ExecutionPolicy` can fail while `$PROFILE` and the version already came
// back (a module that will not load turns the exit status to 1). The optional
// third line must never cost Rocky a host it found before it asked for it.
test("a probe whose policy statement failed still yields its host, with no claim about policy", WIN32_ONLY_PROBE, (t) => {
  const sandbox = powerShellSandbox(t);
  delete process.env.ROCKY_TEST_POWERSHELL_HOSTS;
  stubPowerShellProbe(t, sandbox.stderr, probeAnswerUnderHome(""), 1);

  assert.equal(hookInstall(), 0, sandbox.stderr());

  assert.match(sandbox.stderr(), /Hook installed in Windows PowerShell\./);
  assert.ok(!sandbox.stderr().includes("blocks scripts"), sandbox.stderr());
});

test("a probe that never answered with two lines yields no host", WIN32_ONLY_PROBE, (t) => {
  const sandbox = powerShellSandbox(t);
  delete process.env.ROCKY_TEST_POWERSHELL_HOSTS;
  stubPowerShellProbe(t, sandbox.stderr, "C:\\only\\a\\profile.ps1\r\n", 1);

  assert.equal(hookInstall(), 0, sandbox.stderr());

  assert.doesNotMatch(sandbox.stderr(), /Hook installed in (Windows PowerShell|PowerShell 7)/, sandbox.stderr());
});

test("a profile outside home is refused with the variable that allows it, and install still exits 0", WIN32_ONLY_PROBE, (t) => {
  const sandbox = powerShellSandbox(t);
  delete process.env.ROCKY_TEST_POWERSHELL_HOSTS;
  setEnvForTest(t, "ROCKY_HOOK_ALLOW_PROFILE_OUTSIDE_HOME", undefined);
  const outsideProfile = join(dirname(sandbox.profile), "outside-home", "Microsoft.PowerShell_profile.ps1");
  stubPowerShellProbe(t, sandbox.stderr, `${outsideProfile}\r\n5.1.26100.9168\r\nRestricted\r\n`);

  assert.equal(hookInstall(), 0, sandbox.stderr());

  const output = sandbox.stderr();
  assert.ok(output.includes(HOST_OUTSIDE_HOME_DISCLOSURE), output);
  assert.ok(!output.includes("blocks scripts"), "a refused host is never reported on further");
  assert.equal(existsSync(outsideProfile), false, "nothing was written outside home");
});

// Every other new string in this
// release has a dedicated validateOutputLine test and/or a behavioral test;
// this one (hook.ts's publishTarget, the non-bashrc branch) shipped with
// neither. The string itself already passes the voice rules -- this closes
// the gate, it does not change the wording.
const WRITE_PROTECTED_PROFILE_DISCLOSURE = "Windows PowerShell profile is write-protected. Replacing it anyway; your lines are kept.";

test("the write-protected PowerShell profile disclosure follows Rocky's voice rules", () => {
  assert.deepEqual(validateOutputLine(WRITE_PROTECTED_PROFILE_DISCLOSURE), []);
});

test("hookInstall discloses a write-protected PowerShell profile, replaces it anyway, keeps mode and user lines", (t) => {
  // Root bypasses the file mode entirely (chmod 0o400 would not stop the
  // write), so this case would pass for the wrong reason under root. Mirrors
  // hook-install.test.ts's identical bashrc guard.
  if (process.getuid?.() === 0) {
    t.skip("root bypasses file mode; write-protection cannot be exercised");
    return;
  }
  const sandbox = powerShellSandbox(t);
  writeFileSync(sandbox.profile, bytes("Set-Alias ll Get-ChildItem\n"));
  chmodSync(sandbox.profile, 0o400);

  assert.equal(hookInstall(), 0, sandbox.stderr());

  assert.ok(sandbox.stderr().includes(WRITE_PROTECTED_PROFILE_DISCLOSURE), sandbox.stderr());
  // Windows has no per-class permission bits: chmod(0o400) sets the
  // read-only attribute, and stat reports back 0o444, not 0o400. The bit
  // that actually matters on both platforms is the owner write bit staying
  // absent (0o400 on POSIX, 0o444 on Windows both clear it) -- see the
  // parallel assertion in hook-install.test.ts for bashrc.
  assert.equal(lstatSync(sandbox.profile).mode & 0o200, 0, "owner write bit must stay absent: still write-protected");
  const content = readFileSync(sandbox.profile, "utf8");
  assert.ok(content.includes("Set-Alias ll Get-ChildItem"), "user line survives");
  assert.equal(powershellHookBlockCodec.classify(bytes(content)), "managed");
});

test("hookInstall never prints the write-protected disclosure for an ordinary-mode PowerShell profile", (t) => {
  const sandbox = powerShellSandbox(t);
  writeFileSync(sandbox.profile, bytes("Set-Alias ll Get-ChildItem\n"));

  assert.equal(hookInstall(), 0, sandbox.stderr());

  assert.ok(!sandbox.stderr().includes(WRITE_PROTECTED_PROFILE_DISCLOSURE), sandbox.stderr());
});

test("PowerShell hook install refuses a corrupt block and preserves every byte", (t) => {
  const sandbox = powerShellSandbox(t);
  const original = bytes(`export IMPORTANT=preserve-me\n${BEGIN}\nexport B=2\n`);
  writeFileSync(sandbox.profile, original);

  assert.equal(hookInstall(), 1);

  assert.deepEqual(readFileSync(sandbox.profile), original);
  assert.match(sandbox.stderr(), /corrupt/);
});

// --- bash and PowerShell both run in one call, independently -------------

test("hookInstall installs bash and the PowerShell host independently, aggregating exit codes", (t) => {
  const root = mkdtempSync(join(tmpdir(), "rocky-hook-both-"));
  t.after(() => rmSync(root, { recursive: true, force: true }));
  const home = join(root, "home");
  mkdirSync(home, { recursive: true });
  const profile = join(root, "profile.ps1");

  const saved = {
    HOME: process.env.HOME,
    USERPROFILE: process.env.USERPROFILE,
    ROCKY_HOME: process.env.ROCKY_HOME,
    ROCKY_TEST_POWERSHELL_HOSTS: process.env.ROCKY_TEST_POWERSHELL_HOSTS,
  };
  process.env.HOME = home;
  process.env.USERPROFILE = home;
  process.env.ROCKY_HOME = join(root, "rocky-home");
  process.env.ROCKY_TEST_POWERSHELL_HOSTS = JSON.stringify([
    { label: "Windows PowerShell", profile, version: "5.1.26100.9168" },
    { label: "PowerShell 7", profile: join(root, "profile7.ps1"), version: "7.6.5" },
  ]);
  t.after(() => {
    for (const [key, value] of Object.entries(saved)) {
      if (value === undefined) delete process.env[key];
      else process.env[key] = value;
    }
  });

  assert.equal(hookInstall(), 0);
  assert.equal(powershellHookBlockCodec.classify(readFileSync(profile)), "managed");
  assert.equal(powershellHookBlockCodec.classify(readFileSync(join(root, "profile7.ps1"))), "managed");
  assert.equal(existsSync(join(home, ".bashrc")), true, "bash still runs in the same call");

  assert.equal(hookUninstall(), 0);
  assert.equal(powershellHookBlockCodec.classify(readFileSync(profile)), "absent");
  assert.equal(powershellHookBlockCodec.classify(readFileSync(join(root, "profile7.ps1"))), "absent");
});

// --- profile's parent directory does not exist ---------
//
// Real machine, real bug: `Documents\WindowsPowerShell\` is not created by a
// default Windows install -- only `Documents\PowerShell\` (PowerShell 7)
// existed, because that host had been run at least once. bashrc never hit
// this because bashrcPath()'s parent, $HOME, always exists; $PROFILE's own
// parent has no such guarantee. `mkdtempSync` sandboxes elsewhere in this
// file always create their profile's parent directory (`root` itself), so
// none of them exercise this path -- these do, deliberately.

test("PowerShell hook install creates the profile's missing parent directory, for both hosts, then uninstall leaves the same one-separator-line state an ordinary install/uninstall cycle does", (t) => {
  const root = mkdtempSync(join(tmpdir(), "rocky-hook-ps-missing-parent-"));
  t.after(() => rmSync(root, { recursive: true, force: true }));
  const home = join(root, "home");
  mkdirSync(home, { recursive: true });
  const profile = join(root, "Documents", "WindowsPowerShell", "Microsoft.PowerShell_profile.ps1");
  const profile7 = join(root, "Documents", "PowerShell", "Microsoft.PowerShell_profile.ps1");

  const saved = {
    HOME: process.env.HOME,
    USERPROFILE: process.env.USERPROFILE,
    ROCKY_HOME: process.env.ROCKY_HOME,
    ROCKY_TEST_POWERSHELL_HOSTS: process.env.ROCKY_TEST_POWERSHELL_HOSTS,
  };
  process.env.HOME = home;
  process.env.USERPROFILE = home;
  process.env.ROCKY_HOME = join(root, "rocky-home");
  process.env.ROCKY_TEST_POWERSHELL_HOSTS = JSON.stringify([
    { label: "Windows PowerShell", profile, version: "5.1.26100.9168" },
    { label: "PowerShell 7", profile: profile7, version: "7.6.5" },
  ]);
  t.after(() => {
    for (const [key, value] of Object.entries(saved)) {
      if (value === undefined) delete process.env[key];
      else process.env[key] = value;
    }
  });

  assert.equal(existsSync(dirname(profile)), false, "the default state this bug reproduces: the parent must not exist yet");
  assert.equal(existsSync(dirname(profile7)), false);

  assert.equal(hookInstall(), 0);
  assert.equal(existsSync(dirname(profile)), true, "install must create the missing parent directory");
  assert.equal(powershellHookBlockCodec.classify(readFileSync(profile)), "managed");
  assert.equal(existsSync(dirname(profile7)), true);
  assert.equal(powershellHookBlockCodec.classify(readFileSync(profile7)), "managed");

  assert.equal(hookUninstall(), 0);
  // Same byte-level contract the single-host "install then uninstall" test
  // above pins for an absent profile: install onto nothing leaves
  // `\n${BLOCK}`, and one remove strips the block back down to just the one
  // separator line install added.
  assert.deepEqual(readFileSync(profile), bytes("\n"));
  assert.deepEqual(readFileSync(profile7), bytes("\n"));
});

const MISSING_PROFILE_FOLDER_DISCLOSURE =
  "Windows PowerShell profile's folder does not exist and could not be created. Nothing was changed. Check permissions, then try again.";

test("the missing-profile-folder disclosure follows the output rules", () => {
  assert.deepEqual(validateOutputLine(MISSING_PROFILE_FOLDER_DISCLOSURE), []);
});

test("hookInstall reports a distinct message when the profile's folder genuinely cannot be created, not the generic write-fail message", (t) => {
  const root = mkdtempSync(join(tmpdir(), "rocky-hook-ps-unmakeable-parent-"));
  t.after(() => rmSync(root, { recursive: true, force: true }));
  const home = join(root, "home");
  mkdirSync(home, { recursive: true });
  const missingParent = join(root, "WindowsPowerShell");
  const profile = join(missingParent, "Microsoft.PowerShell_profile.ps1");

  const saved = {
    HOME: process.env.HOME,
    USERPROFILE: process.env.USERPROFILE,
    ROCKY_HOME: process.env.ROCKY_HOME,
    ROCKY_TEST_POWERSHELL_HOSTS: process.env.ROCKY_TEST_POWERSHELL_HOSTS,
  };
  process.env.HOME = home;
  process.env.USERPROFILE = home;
  process.env.ROCKY_HOME = join(root, "rocky-home");
  process.env.ROCKY_TEST_POWERSHELL_HOSTS = JSON.stringify([
    { label: "Windows PowerShell", profile, version: "5.1.26100.9168" },
  ]);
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

  // Simulates a directory creation that is genuinely impossible (e.g. a real
  // permission denial), not merely "not yet created" -- the success path
  // proven above. Only this one path is intercepted so every other
  // mkdirSync this same install makes (~/.rocky and its assets) is
  // untouched, following this file's existing lstatSync-injection pattern
  // (as in hook-block.test.ts's settle-disclosure test).
  const originalMkdirSync = fs.mkdirSync;
  (fs as unknown as { mkdirSync: typeof fs.mkdirSync }).mkdirSync = ((
    ...args: Parameters<typeof fs.mkdirSync>
  ) => {
    if (args[0] === missingParent) {
      const error = new Error("injected EACCES on profile parent mkdir") as NodeJS.ErrnoException;
      error.code = "EACCES";
      throw error;
    }
    return originalMkdirSync(...args);
  }) as typeof fs.mkdirSync;
  syncBuiltinESMExports();
  t.after(() => {
    (fs as unknown as { mkdirSync: typeof fs.mkdirSync }).mkdirSync = originalMkdirSync;
    syncBuiltinESMExports();
  });

  const result = hookInstall();

  assert.equal(result, 1);
  const output = chunks.join("");
  assert.ok(output.includes(MISSING_PROFILE_FOLDER_DISCLOSURE), output);
  assert.ok(
    !output.includes("check disk space and permissions"),
    "must be the distinct directory-missing message, not the generic write-fail sentence",
  );
  assert.equal(existsSync(profile), false, "nothing was written");
  assert.equal(existsSync(missingParent), false, "the blocked directory was genuinely never created");
});

// --- real-host tests: skip cleanly when the host is absent ---

function findRealPwsh(): string | undefined {
  const candidates = ["pwsh"];
  if (process.env.LOCALAPPDATA) candidates.push(join(process.env.LOCALAPPDATA, "Microsoft", "WindowsApps", "pwsh.exe"));
  if (process.env.ProgramFiles) candidates.push(join(process.env.ProgramFiles, "PowerShell", "7", "pwsh.exe"));
  for (const candidate of candidates) {
    if (candidate !== "pwsh" && !existsSync(candidate)) continue;
    const probe = spawnSync(candidate, ["-NoProfile", "-Command", "$PSVersionTable.PSVersion.ToString()"], {
      encoding: "utf8", windowsHide: true,
    });
    if (!probe.error && probe.status === 0) return candidate;
  }
  return undefined;
}

const windowsPowerShellAvailable = process.platform === "win32"
  && !spawnSync("powershell.exe", ["-NoProfile", "-Command", "exit 0"], { windowsHide: true }).error;

// `pwsh` is a real, spawnable binary on Linux/macOS -- GitHub's ubuntu-latest
// and macos-latest runners ship it preinstalled -- but rocky-hook.ps1 is a
// Windows-only surface (managed-block install story, `$PROFILE` semantics,
// console codepage handling). Finding a pwsh executable is necessary but not
// sufficient for these real-host tests to apply, so gate on platform too, not
// just on whether the binary resolves. Skipped here, `detectPwshHost` in
// `src/commands/hook.ts` carries the identical platform gate so `rocky hook
// install` cannot mistake a Linux/macOS pwsh for an installable host either.
const realPwsh = process.platform === "win32" ? findRealPwsh() : undefined;
const pwshSkipReason = process.platform !== "win32"
  ? `PowerShell 7.x real-host tests are a Windows-only surface, skipped on ${process.platform} even though pwsh may be on PATH there`
  : "PowerShell 7 (pwsh) is unavailable on this machine";

test(
  "detectPowerShellHosts finds real Windows PowerShell with a sane profile and version",
  { skip: windowsPowerShellAvailable ? false : "Windows PowerShell is unavailable on this machine/platform" },
  (t) => {
    // The waiting line Rocky speaks before a real probe is for people, not for this run's output.
    const spoken = captureStderr(t);
    const saved = process.env.ROCKY_TEST_POWERSHELL_HOSTS;
    delete process.env.ROCKY_TEST_POWERSHELL_HOSTS;
    try {
      const hosts = detectPowerShellHosts();
      const windows = hosts.find((h) => h.label === "Windows PowerShell");
      assert.ok(windows, "Windows PowerShell must be detected on a machine that has it");
      assert.ok(windows!.profile.length > 0);
      assert.match(windows!.version, /^\d+\.\d+/);
      // The one assertion no stub can make: the real host answers the policy question.
      assert.match(windows!.policy ?? "", /^(Restricted|AllSigned|RemoteSigned|Unrestricted|Bypass)$/);
      assert.ok(spoken().includes(PROBE_WAIT_LINE), "rocky says so while the real probe runs");
    } finally {
      if (saved === undefined) delete process.env.ROCKY_TEST_POWERSHELL_HOSTS;
      else process.env.ROCKY_TEST_POWERSHELL_HOSTS = saved;
    }
  },
);

test(
  "detectPowerShellHosts never reports a PowerShell 7 host off Windows, even when a pwsh binary is on PATH (product bug guard)",
  (t) => {
    captureStderr(t);
    const saved = process.env.ROCKY_TEST_POWERSHELL_HOSTS;
    delete process.env.ROCKY_TEST_POWERSHELL_HOSTS;
    try {
      const hosts = detectPowerShellHosts();
      const pwshHost = hosts.find((h) => h.label === "PowerShell 7");
      if (process.platform === "win32") {
        // Not this test's concern on Windows -- the earlier real-host tests
        // in this file already cover PowerShell 7 detection there. Only
        // assert the invariant this test exists for: never contradict the
        // platform gate itself.
        return;
      }
      assert.equal(
        pwshHost,
        undefined,
        "rocky-hook.ps1 is a Windows-only surface; a pwsh binary being reachable on " +
          process.platform + " must never make detectPowerShellHosts() report an installable host",
      );
    } finally {
      if (saved === undefined) delete process.env.ROCKY_TEST_POWERSHELL_HOSTS;
      else process.env.ROCKY_TEST_POWERSHELL_HOSTS = saved;
    }
  },
);

// --- profileWithinHome: the home-containment guard (pure function) -------
//
// `detectPowerShellHosts` used
// to trust `$PROFILE` from a real, unsandboxed `powershell.exe`/`pwsh.exe`
// probe unconditionally -- that probe never passes through
// `homedir()`/`USERPROFILE`, so a sandboxed USERPROFILE/HOME (CI, tests,
// stress sandboxes) never redirected it. `hook install`/`uninstall` run
// inside such a sandbox could then write to, or strip the block from, this
// machine's real profile -- reproduced for real during stress testing (a
// real, OneDrive-redirected profile got written outside its sandbox).
// `profileWithinHome` is the pure containment check behind the fix, tested
// directly here per this task's instruction not to add another real
// `powershell.exe` spawn to this file's already load-sensitive suite.

// Fixture paths must speak the host platform's own dialect: on POSIX a
// backslash is an ordinary filename character, so a literal
// `C:\Users\astronaut\OneDrive\...` is ONE path segment there and every
// containment expectation built on it silently inverts (this exact mistake
// shipped once and turned the ubuntu/macos CI lanes red while Windows stayed
// green). Windows-only *semantics* (drive letters, backslash separators,
// case folding) keep their Windows-literal fixtures and skip off win32.
const FIXTURE_HOME = process.platform === "win32" ? "C:\\Users\\astronaut" : "/home/astronaut";
const FIXTURE_PROFILE_UNDER_HOME = join(FIXTURE_HOME, "OneDrive", "Documents", "WindowsPowerShell", "Microsoft.PowerShell_profile.ps1");
const FIXTURE_SANDBOX_HOME = process.platform === "win32"
  ? "C:\\Users\\RUNNER~1\\AppData\\Local\\Temp\\rocky-sandbox-abcd"
  : "/tmp/rocky-sandbox-abcd";
const FIXTURE_PROFILE_OUTSIDE_HOME = process.platform === "win32"
  ? "\\\\fileserver\\home\\astronaut\\Documents\\WindowsPowerShell\\Microsoft.PowerShell_profile.ps1"
  : "/srv/fileserver/home/astronaut/.config/powershell/Microsoft.PowerShell_profile.ps1";

test("profileWithinHome keeps a profile nested deep under home, including an OneDrive-redirected path", () => {
  assert.equal(profileWithinHome(FIXTURE_PROFILE_UNDER_HOME, FIXTURE_HOME), true);
});

test("profileWithinHome drops a real user's profile when home is a sandbox temp directory (the exact bug this guard fixes)", () => {
  assert.equal(profileWithinHome(FIXTURE_PROFILE_UNDER_HOME, FIXTURE_SANDBOX_HOME), false);
});

test("profileWithinHome does not mistake a sibling directory whose name prefixes home for containment (prefix-boundary trap)", () => {
  const home = process.platform === "win32" ? "C:\\Users\\mf" : "/home/mf";
  const profile = process.platform === "win32"
    ? "C:\\Users\\mfaiq\\Documents\\WindowsPowerShell\\Microsoft.PowerShell_profile.ps1"
    : "/home/mfaiq/.config/powershell/Microsoft.PowerShell_profile.ps1";
  assert.equal(profileWithinHome(profile, home), false);
});

test("profileWithinHome treats the home directory itself as contained", () => {
  assert.equal(profileWithinHome(FIXTURE_HOME, FIXTURE_HOME), true);
});

test(
  "profileWithinHome drops a profile that lives on a different drive entirely",
  { skip: process.platform === "win32" ? false : "drive letters are a win32-only concept" },
  () => {
    const home = "C:\\Users\\astronaut";
    const profile = "D:\\Profiles\\WindowsPowerShell\\Microsoft.PowerShell_profile.ps1";
    assert.equal(profileWithinHome(profile, home), false);
  },
);

test(
  "profileWithinHome normalizes forward and back slashes before comparing",
  { skip: process.platform === "win32" ? false : "backslash is a path separator only on win32" },
  () => {
    const home = "C:\\Users\\astronaut";
    const profile = "C:/Users/astronaut/Documents/WindowsPowerShell/Microsoft.PowerShell_profile.ps1";
    assert.equal(profileWithinHome(profile, home), true);
  },
);

test(
  "profileWithinHome folds case on win32, where NTFS/ReFS are case-preserving but not case-sensitive",
  { skip: process.platform === "win32" ? false : "case-folding is a win32-only behavior of profileWithinHome" },
  () => {
    const home = "C:\\Users\\Astronaut";
    const profile = "c:\\users\\astronaut\\documents\\windowspowershell\\microsoft.powershell_profile.ps1";
    assert.equal(profileWithinHome(profile, home), true);
  },
);

// The refusal is the only place a person learns the escape hatch exists, so it
// names the variable on the same line: a refused host with no way forward was
// the bug.
const HOST_OUTSIDE_HOME_DISCLOSURE =
  "Windows PowerShell profile is outside the home folder, so it is skipped and nothing there is changed. To allow it, set ROCKY_HOOK_ALLOW_PROFILE_OUTSIDE_HOME=1.";

test("the profile-outside-home disclosure follows the output rules", () => {
  assert.deepEqual(validateOutputLine(HOST_OUTSIDE_HOME_DISCLOSURE), []);
});

// Group-Policy Folder Redirection points Documents (and so `$PROFILE`) at a
// UNC share entirely outside `%USERPROFILE%` -- a legitimate setup no
// containment check can bless. `ROCKY_HOOK_ALLOW_PROFILE_OUTSIDE_HOME=1` is
// the explicit-consent escape hatch; anything else keeps the guard's refusal.
test("admitHostWithinHome drops an outside-home host unless the explicit consent env var is exactly \"1\"", (t) => {
  const spoken = captureStderr(t);
  const home = FIXTURE_HOME;
  const host = {
    label: "Windows PowerShell",
    profile: FIXTURE_PROFILE_OUTSIDE_HOME,
    version: "5.1",
  };
  const saved = process.env.ROCKY_HOOK_ALLOW_PROFILE_OUTSIDE_HOME;
  try {
    delete process.env.ROCKY_HOOK_ALLOW_PROFILE_OUTSIDE_HOME;
    assert.equal(admitHostWithinHome(host, home), undefined);
    assert.ok(spoken().includes(HOST_OUTSIDE_HOME_DISCLOSURE), spoken());
    assert.ok(spoken().includes("ROCKY_HOOK_ALLOW_PROFILE_OUTSIDE_HOME=1"), "the refusal names the variable that allows the profile");
    process.env.ROCKY_HOOK_ALLOW_PROFILE_OUTSIDE_HOME = "true";
    assert.equal(admitHostWithinHome(host, home), undefined, "consent must be the exact literal \"1\", never a truthy lookalike");
    process.env.ROCKY_HOOK_ALLOW_PROFILE_OUTSIDE_HOME = "1";
    assert.equal(admitHostWithinHome(host, home), host);
  } finally {
    if (saved === undefined) delete process.env.ROCKY_HOOK_ALLOW_PROFILE_OUTSIDE_HOME;
    else process.env.ROCKY_HOOK_ALLOW_PROFILE_OUTSIDE_HOME = saved;
  }
});

test("admitHostWithinHome passes an under-home host through untouched, with or without the consent env var", () => {
  const home = FIXTURE_HOME;
  const host = {
    label: "PowerShell 7",
    profile: FIXTURE_PROFILE_UNDER_HOME,
    version: "7.4.0",
  };
  const saved = process.env.ROCKY_HOOK_ALLOW_PROFILE_OUTSIDE_HOME;
  try {
    delete process.env.ROCKY_HOOK_ALLOW_PROFILE_OUTSIDE_HOME;
    assert.equal(admitHostWithinHome(host, home), host);
    process.env.ROCKY_HOOK_ALLOW_PROFILE_OUTSIDE_HOME = "1";
    assert.equal(admitHostWithinHome(host, home), host);
  } finally {
    if (saved === undefined) delete process.env.ROCKY_HOOK_ALLOW_PROFILE_OUTSIDE_HOME;
    else process.env.ROCKY_HOOK_ALLOW_PROFILE_OUTSIDE_HOME = saved;
  }
});

const HOST_OUTSIDE_HOME_CONSENT_DISCLOSURE = "Windows PowerShell profile is outside the home folder. You allowed it, so it will be changed.";

test("the outside-home consent disclosure follows the output rules", () => {
  assert.deepEqual(validateOutputLine(HOST_OUTSIDE_HOME_CONSENT_DISCLOSURE), []);
});

function parseCheck(exe: string, scriptPath: string): { ok: boolean; message: string } {
  const probe = spawnSync(
    exe,
    [
      "-NoProfile", "-Command",
      `$errors = $null; [System.Management.Automation.Language.Parser]::ParseFile('${scriptPath}', [ref]$null, [ref]$errors) | Out-Null; if ($errors.Count -gt 0) { $errors | ForEach-Object { Write-Output $_.ToString() }; exit 1 } else { exit 0 }`,
    ],
    { encoding: "utf8", windowsHide: true, timeout: 15_000 },
  );
  return { ok: !probe.error && probe.status === 0, message: probe.stdout + probe.stderr };
}

test(
  "rocky-hook.ps1 parses without syntax errors on real Windows PowerShell 5.1",
  { skip: windowsPowerShellAvailable ? false : "Windows PowerShell is unavailable on this machine/platform" },
  () => {
    const scriptPath = join(packageRoot, ".test-dist", "shell", "rocky-hook.ps1");
    const result = parseCheck("powershell.exe", scriptPath);
    assert.equal(result.ok, true, result.message);
  },
);

test(
  "rocky-hook.ps1 parses without syntax errors on real PowerShell 7.x",
  { skip: realPwsh ? false : pwshSkipReason },
  () => {
    const scriptPath = join(packageRoot, ".test-dist", "shell", "rocky-hook.ps1");
    const result = parseCheck(realPwsh!, scriptPath);
    assert.equal(result.ok, true, result.message);
  },
);

/**
 * The regression guard for the three bugs found by running the real, built
 * rocky-hook.ps1 against a real interactive host: the inner-prompt
 * recursion/hang, the $LASTEXITCODE-overrides-$? false positive, and Windows
 * PowerShell 5.1's embedded-quote argument-splitting bug. Drives a real
 * interactive session (RedirectStandardInput over a plain pipe) through a
 * failing cmdlet, a failing native command, and a successful cmdlet, then
 * asserts on the *effects* a real user would see: $?/$LASTEXITCODE unchanged
 * from what the unhooked shell would show, and memory.jsonl holding exactly
 * the right records with no false positive for the successful command.
 * Hard-timeout bounded so a reintroduced hang fails this test within the
 * guard bound instead of hanging the suite.
 */
interface FeedResult {
  stdout: string;
  timedOut: boolean;
  /** Wall-clock milliseconds from spawn until the process exited or the guard fired. */
  elapsedMs: number;
  /** Scripted lines already written to the session's stdin when it ended. */
  linesFed: number;
  linesTotal: number;
}

/**
 * Suffix for every hang-guard assertion. The feed timer writes each scripted
 * line on its own schedule whether or not the session has read the previous
 * one, so when the guard fires `fed` is always total/total and `elapsed` is
 * about the guard bound. Neither tells a slow session from a stuck one. Only
 * `stdout_tail`, the last 2000 characters the session printed, does.
 */
function describeFeed(r: FeedResult): string {
  return `elapsed=${r.elapsedMs} fed=${r.linesFed}/${r.linesTotal} stdout_tail=${r.stdout.slice(-2000)}`;
}

const DEFAULT_SMOKE_LINES = (rockyHome: string): string[] => [
  `. "${join(rockyHome, "rocky-hook.ps1")}"`,
  "Get-Item ./__rocky_nope__ -ErrorAction SilentlyContinue 2>$null",
  "echo LIVE1_DOLLARQ=$? LIVE1_EXIT=$LASTEXITCODE",
  'cmd /c "exit 9" | Out-Null',
  "echo LIVE2_DOLLARQ=$? LIVE2_EXIT=$LASTEXITCODE",
  "Get-Item .",
  "echo LIVE3_DOLLARQ=$? LIVE3_EXIT=$LASTEXITCODE",
  "exit",
];

/**
 * How long one scripted session may run before it is killed and reported as
 * hung. Anti-hang only: no assertion reads this value as a timing claim; it
 * exists so a stuck session fails the test instead of stalling the suite.
 *
 * Shared by the Windows PowerShell 5.1 and PowerShell 7.x tests, so it is
 * sized from the slower host under measured contention, not guessed. The
 * denylist session took at most 2086 ms (5.1) and 2143 ms (7.x) idle, and
 * 2782 ms and 6326 ms with 12 CPU burners spread over all 12 logical CPUs
 * (N=30 each). With the same 12 burners and the session confined to a single
 * CPU it took up to 19423 ms (5.1) and 21106 ms (7.x) (N=13 each, 9.3x and
 * 9.8x idle), and every one of those runs exited with correct results, so
 * the old 20 s bound failed sessions that were merely slow. E is the larger,
 * 21106 ms; 3 x E is 63.3 s, so the guard is max(60 s, 3 x E) rounded up to a
 * whole second = 64 s.
 */
const SESSION_HANG_GUARD_MS = 64_000;

function spawnAndFeed(exe: string, rockyHome: string, shim: string, lines?: string[], intervalMs = 400, cwd?: string, extraEnv?: Record<string, string>): Promise<FeedResult> {
  return new Promise((resolve) => {
    const startedAt = Date.now();
    const child = spawn(exe, ["-NoProfile", "-NoLogo"], {
      env: { ...process.env, ROCKY_HOME: rockyHome, ROCKY_BIN: shim, ...extraEnv },
      cwd,
      stdio: ["pipe", "pipe", "pipe"],
      windowsHide: true,
    });
    let stdout = "";
    let settled = false;
    child.stdout.on("data", (chunk: Buffer) => { stdout += chunk.toString("utf8"); });
    child.stderr.on("data", () => { /* discarded, matches how the real hook is invoked */ });

    const feedLines = lines ?? DEFAULT_SMOKE_LINES(rockyHome);
    let index = 0;
    const feed = setInterval(() => {
      if (index >= feedLines.length) { clearInterval(feed); return; }
      child.stdin.write(`${feedLines[index]}\n`);
      index += 1;
    }, intervalMs);

    const finish = (timedOut: boolean) => {
      if (settled) return;
      settled = true;
      clearInterval(feed);
      clearTimeout(watchdog);
      if (timedOut) { try { child.kill("SIGKILL"); } catch { /* best effort */ } }
      resolve({ stdout, timedOut, elapsedMs: Date.now() - startedAt, linesFed: index, linesTotal: feedLines.length });
    };

    // Hard-bounded: a reintroduced hang (the exact bug this test guards
    // against) must fail this test within the guard bound, not hang the
    // whole suite.
    const watchdog = setTimeout(() => finish(true), SESSION_HANG_GUARD_MS);
    child.on("exit", () => finish(false));
    child.on("error", () => finish(false));
  });
}

interface FeedResultWithStderr extends FeedResult {
  stderr: string;
}

/**
 * Identical to `spawnAndFeed`, except stderr is captured
 * instead of discarded. Every other real-host test in this file discards it
 * deliberately (hook-origin speech reaches the console through `\\.\CON`,
 * not through this process's own redirected streams) -- but the speech
 * buffer moves the actual print into
 * `prompt`, which runs inside THIS interactive session, not a detached
 * child, so unlike a detached child's `\\.\CON` write, its
 * `[Console]::Error` write goes through this session's own stderr handle,
 * the exact handle Node's `spawn` already redirects to a pipe here. This is
 * therefore the one helper in this file that can observe Rocky's actual
 * spoken words landing, not merely infer success from memory.jsonl.
 */
function spawnAndFeedCapturingStderr(exe: string, rockyHome: string, shim: string, lines: string[], intervalMs = 400): Promise<FeedResultWithStderr> {
  return new Promise((resolve) => {
    const startedAt = Date.now();
    const child = spawn(exe, ["-NoProfile", "-NoLogo"], {
      env: { ...process.env, ROCKY_HOME: rockyHome, ROCKY_BIN: shim },
      stdio: ["pipe", "pipe", "pipe"],
      windowsHide: true,
    });
    let stdout = "";
    let stderr = "";
    let settled = false;
    child.stdout.on("data", (chunk: Buffer) => { stdout += chunk.toString("utf8"); });
    child.stderr.on("data", (chunk: Buffer) => { stderr += chunk.toString("utf8"); });

    let index = 0;
    const feed = setInterval(() => {
      if (index >= lines.length) { clearInterval(feed); return; }
      child.stdin.write(`${lines[index]}\n`);
      index += 1;
    }, intervalMs);

    const finish = (timedOut: boolean) => {
      if (settled) return;
      settled = true;
      clearInterval(feed);
      clearTimeout(watchdog);
      if (timedOut) { try { child.kill("SIGKILL"); } catch { /* best effort */ } }
      resolve({ stdout, stderr, timedOut, elapsedMs: Date.now() - startedAt, linesFed: index, linesTotal: lines.length });
    };

    const watchdog = setTimeout(() => finish(true), SESSION_HANG_GUARD_MS);
    child.on("exit", () => finish(false));
    child.on("error", () => finish(false));
  });
}

/**
 * The spawn is genuinely non-blocking, which means
 * the detached `rocky` process can still be running after the interactive
 * PowerShell session itself has already exited (proven correct by the
 * non-blocking test above — it does not wait for the spawn either). Every
 * real-host test that inspects `memory.jsonl` right after the session ends
 * needs to poll for it settling rather than assume it is already there.
 *
 * The original "stable across one poll" check
 * had no notion of how many records a caller actually expects, so a
 * coincidental quiet gap -- one still-in-flight detached write simply not
 * yet scheduled, genuinely common under CI load -- could read as "settled"
 * with fewer records than were ever going to land (observed: `expected
 * exactly 2 failures ... got: 1`). `minRecords` is the caller's own known
 * floor (how many records this scenario is supposed to produce), required
 * so this cannot silently decay back into a guess. `parsed.length >=
 * minRecords` gates the settle check: below the floor, a quiet gap is never
 * trusted, no matter how many polls agree, so the loop keeps waiting (up to
 * `timeoutMs`) for records that are still genuinely arriving. This does not
 * shortcut to "return the instant minRecords is reached" either -- the
 * existing stable-across-one-poll requirement still applies once at the
 * floor, so a straggling *extra* record (the false positive some of these
 * tests exist to catch) still has one full poll window to show up before
 * this returns. A scenario that never reaches `minRecords` by the deadline
 * returns whatever it has, so the caller's own assertion fails with a clear
 * count mismatch instead of this function hanging past its bound.
 */
// eslint-disable-next-line @typescript-eslint/no-explicit-any -- test-only JSONL parse, shape varies by record kind
async function readMemoryRecordsSettled(memoryPath: string, minRecords: number, timeoutMs = 5_000): Promise<any[]> {
  const deadline = Date.now() + timeoutMs;
  let last: any[] = [];
  while (Date.now() < deadline) {
    if (existsSync(memoryPath)) {
      const parsed = readFileSync(memoryPath, "utf8").trim().split("\n").filter(Boolean).map((line) => JSON.parse(line));
      // Only trust "unchanged since the last poll" as settled once the
      // expected floor has actually been reached -- see doc comment above.
      if (parsed.length >= minRecords && JSON.stringify(parsed) === JSON.stringify(last)) return parsed;
      last = parsed;
    }
    await new Promise((resolve) => setTimeout(resolve, 300));
  }
  return last;
}

/**
 * Polls for a file a detached shim writes as its own last statement, i.e. a
 * reliable proxy for "this process's meaningful work is done and it is about
 * to exit" -- the precise fix for the two tests
 * whose shims have a known, deliberate delay: wait for the process to
 * actually finish rather than assume a fixed sleep duration is over, or
 * sleep past it without checking.
 */
async function waitForMarker(markerPath: string, timeoutMs: number): Promise<boolean> {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    if (existsSync(markerPath)) return true;
    await new Promise((resolve) => setTimeout(resolve, 200));
  }
  return existsSync(markerPath);
}

/** Same idea as `waitForMarker`, for the overlap test's two distinct, $PID-named completion markers. */
async function waitForMarkerCount(markerDir: string, count: number, timeoutMs: number): Promise<boolean> {
  const deadline = Date.now() + timeoutMs;
  const countMarkers = () => (existsSync(markerDir) ? readdirSync(markerDir).filter((f) => f.endsWith(".done")).length : 0);
  while (Date.now() < deadline) {
    if (countMarkers() >= count) return true;
    await new Promise((resolve) => setTimeout(resolve, 200));
  }
  return countMarkers() >= count;
}

async function realHostSmoke(t: TestContext, exe: string): Promise<void> {
  const root = mkdtempSync(join(tmpdir(), "rocky-hook-ps-e2e-"));
  t.after(() => safeRmSync(root));
  const rockyHome = join(root, "rocky-home");
  mkdirSync(rockyHome, { recursive: true });
  writeFileSync(
    join(rockyHome, "rocky-hook.ps1"),
    readFileSync(join(packageRoot, ".test-dist", "shell", "rocky-hook.ps1")),
  );
  const shim = join(root, "rocky-shim.ps1");
  const entry = join(packageRoot, "dist", "index.js").replace(/'/g, "''");
  writeFileSync(shim, `& node '${entry}' @args\nexit $LASTEXITCODE\n`);

  const result = await spawnAndFeed(exe, rockyHome, shim);
  assert.equal(result.timedOut, false, `the session must not hang (recursion/hang regression guard) (${describeFeed(result)})`);
  // `echo a b` prints each argument on its own line, so DOLLARQ/EXIT land on
  // consecutive lines rather than sharing one -- matches what the real
  // interactive session actually prints (confirmed empirically, both hosts).
  assert.match(result.stdout, /LIVE1_DOLLARQ=False\r?\nLIVE1_EXIT=\r?\n/, `$? must read False after a failing cmdlet; got: ${result.stdout}`);
  assert.match(result.stdout, /LIVE2_DOLLARQ=False\r?\nLIVE2_EXIT=9\r?\n/, `$?/$LASTEXITCODE must read False/9 after a failing native command; got: ${result.stdout}`);
  assert.match(result.stdout, /LIVE3_DOLLARQ=True\r?\nLIVE3_EXIT=9\r?\n/, `a later successful cmdlet must not flip $? and must leave stale $LASTEXITCODE alone; got: ${result.stdout}`);

  const memoryPath = join(rockyHome, "memory.jsonl");
  // Two failing commands above, each its own detached write -- wait for
  // that known floor rather than guessing from a coincidental quiet gap
  // (flake class 4: under CI load the second write can simply not have
  // started yet by the first poll that happens to look stable).
  const records = await readMemoryRecordsSettled(memoryPath, 2);
  assert.ok(records.length > 0, "the failing commands must have recorded memory");
  const failures = records.filter((r) => r.kind === "failure");
  assert.equal(failures.length, 2, `expected exactly 2 failures, no false positive for the successful Get-Item; got: ${JSON.stringify(records)}`);
  assert.ok(failures.every((f) => f.origin === "hook"), "every PowerShell-hook record must carry origin:hook");
  assert.ok(
    failures.every((f) => /^exit -?\d+$/.test(f.excerpt)),
    "the no-stderr marker: excerpt must be the command-only 'exit N' fallback, never stderr-derived text",
  );
  const nativeFailure = failures.find((f) => f.cmd.includes("exit 9"));
  assert.ok(nativeFailure, "the native failure's own command text must survive with its embedded quote intact");
  assert.equal(nativeFailure.exitCode, 9, "the native command's real exit code must be recovered, not a synthetic 1");
}

test(
  "real interactive Windows PowerShell 5.1 preserves $?/$LASTEXITCODE and records exactly the right memory (regression guard)",
  { skip: windowsPowerShellAvailable ? false : "Windows PowerShell is unavailable on this machine/platform" },
  async (t) => {
    await realHostSmoke(t, "powershell.exe");
  },
);

test(
  "real interactive PowerShell 7.x preserves $?/$LASTEXITCODE and records exactly the right memory (regression guard)",
  { skip: realPwsh ? false : pwshSkipReason },
  async (t) => {
    await realHostSmoke(t, realPwsh!);
  },
);

after(disposeSharedFakeHook);

/**
 * The shell-env start under a real host. Same $?/$LASTEXITCODE sequence as
 * `realHostSmoke`, plus two checks: the one line that loads the hook adds
 * nothing to $Error (measured within that line, so prompt bookkeeping between
 * lines cannot skew it), and the fake desktop hook starts exactly once. The
 * session runs in a temp directory holding the fake `shell-env` script, since
 * the hook is started from the session's working directory, under a temp user
 * home (USERPROFILE and HOME). The started process is reaped before the record
 * count is asserted.
 */
async function realHostShellEnvSmoke(t: TestContext, exe: string): Promise<void> {
  const root = mkdtempSync(join(tmpdir(), "rocky-hook-ps-shell-env-"));
  t.after(() => safeRmSync(root));
  const rockyHome = join(root, "rocky-home");
  const sessionCwd = join(root, "cwd");
  const userHome = join(root, "user-home");
  mkdirSync(rockyHome, { recursive: true });
  mkdirSync(sessionCwd, { recursive: true });
  mkdirSync(userHome, { recursive: true });
  writeFileSync(
    join(rockyHome, "rocky-hook.ps1"),
    readFileSync(join(packageRoot, ".test-dist", "shell", "rocky-hook.ps1")),
  );
  const log = join(rockyHome, "shell-env.log");
  writeShellEnvScript(sessionCwd, log);
  installFakeHook(rockyHome);
  const shim = join(root, "rocky-shim.ps1");
  const entry = join(packageRoot, "dist", "index.js").replace(/'/g, "''");
  writeFileSync(shim, `& node '${entry}' @args\nexit $LASTEXITCODE\n`);

  const hook = join(rockyHome, "rocky-hook.ps1");
  const lines = [
    `$__rockyErrBefore = $Error.Count; . "${hook}"; echo "LOAD_ERR_DELTA=$($Error.Count - $__rockyErrBefore)"`,
    "Get-Item ./__rocky_nope__ -ErrorAction SilentlyContinue 2>$null",
    "echo LIVE1_DOLLARQ=$? LIVE1_EXIT=$LASTEXITCODE",
    'cmd /c "exit 9" | Out-Null',
    "echo LIVE2_DOLLARQ=$? LIVE2_EXIT=$LASTEXITCODE",
    "Get-Item .",
    "echo LIVE3_DOLLARQ=$? LIVE3_EXIT=$LASTEXITCODE",
    "exit",
  ];
  const result = await spawnAndFeed(exe, rockyHome, shim, lines, 400, sessionCwd, { USERPROFILE: userHome, HOME: userHome });
  assert.equal(result.timedOut, false, `the session must not hang (${describeFeed(result)})`);
  assert.match(result.stdout, /LOAD_ERR_DELTA=0\r?\n/, `the profile load must add nothing to $Error; got: ${result.stdout}`);
  assert.match(result.stdout, /LIVE1_DOLLARQ=False\r?\nLIVE1_EXIT=\r?\n/, `$? must read False after a failing cmdlet; got: ${result.stdout}`);
  assert.match(result.stdout, /LIVE2_DOLLARQ=False\r?\nLIVE2_EXIT=9\r?\n/, `$?/$LASTEXITCODE must read False/9 after a failing native command; got: ${result.stdout}`);
  assert.match(result.stdout, /LIVE3_DOLLARQ=True\r?\nLIVE3_EXIT=9\r?\n/, `a later successful cmdlet must not flip $? and must leave stale $LASTEXITCODE alone; got: ${result.stdout}`);
  assert.equal(await waitForShellEnvRecord(log), true, "the profile load must start the shell-env hook; no record appeared before the guard");
  const exitedOnItsOwn = await reapShellEnvChildren(readShellEnvRecords(log));
  const records = readShellEnvRecords(log);
  assert.equal(records.length, 1, `the profile load must start the shell-env hook exactly once; got: ${JSON.stringify(records)}`);
  assert.equal(exitedOnItsOwn, true, "the shell-env hook must exit on its own after its one write");
}

test(
  "real interactive Windows PowerShell 5.1 starts the shell-env hook once and keeps $?/$LASTEXITCODE",
  { skip: windowsPowerShellAvailable ? false : "Windows PowerShell is unavailable on this machine/platform" },
  async (t) => {
    await realHostShellEnvSmoke(t, "powershell.exe");
  },
);

test(
  "real interactive PowerShell 7.x starts the shell-env hook once and keeps $?/$LASTEXITCODE",
  { skip: realPwsh ? false : pwshSkipReason },
  async (t) => {
    await realHostShellEnvSmoke(t, realPwsh!);
  },
);

/**
 * Regression guard: the whole point of
 * `__rockySpawnDetached` (`Start-Process -NoNewWindow`, replacing the
 * original synchronous `& $__rockyBin ...` call) is that the shell must
 * never wait on Rocky's own bookkeeping. Proven directly with a
 * deliberately slow `ROCKY_BIN` shim (a multi-second sleep before it ever
 * writes anything) — if the spawn were still synchronous, the interactive
 * session's wall-clock time would be dominated by that sleep; non-blocking,
 * it is not, regardless of how slow the spawned process itself is.
 *
 * The shim's sleep and the pass/fail
 * threshold below are deliberately far apart, not close together. A prior
 * version used a 4000ms sleep with an `elapsedMs < 4000` ceiling -- the
 * SAME number for both, leaving zero margin between "this session's own
 * ordinary overhead" and "a synchronous spawn would need at least the full
 * sleep". Reproduced directly (not guessed): a synthetic sustained load of
 * 24-36 concurrent real `powershell.exe` processes (simulating what this
 * suite's own many concurrent real-host test files already do to each
 * other under `node --test`'s default per-file concurrency, on a machine
 * with active real-time AV scanning of every freshly-spawned process -- the
 * same interference that made the spawn non-blocking in the first place)
 * pushed this exact test's own elapsed time as high as 6268ms measured, and
 * to a median of 4952ms at the higher end tested -- comfortably past a
 * 4000ms ceiling despite the session genuinely never blocking (`timedOut`
 * stayed `false` and `NEXT_PROMPT_REACHED` still arrived promptly in every
 * one of those runs; only the WHOLE session's wall-clock time, not the
 * spawn's own blocking-ness, was what heavy unrelated system load
 * inflated). Widening the 4000 ceiling alone would only have hidden that
 * conflation, not fixed it -- the actual defect is that the test measured
 * "total session wall-clock time" as a stand-in for "did the spawn block",
 * a proxy that degrades under load the property itself never does. The fix
 * is a large, fixed separation between the two regimes instead: a much
 * longer sleep (so a genuinely synchronous spawn is unmistakably far over
 * any sane ceiling) paired with a ceiling well below that sleep but still
 * generously above the worst overhead observed above, so ordinary
 * contention on this exact kind of machine cannot make the two regimes
 * ambiguous again.
 */
const SLOW_SHIM_SLEEP_MS = 12_000;
// Comfortably above the worst non-blocking overhead measured under
// synthetic heavy load (6268ms) with real margin to spare, and comfortably
// below what a genuinely blocking spawn would need at minimum
// (SLOW_SHIM_SLEEP_MS plus this same session's own ~1.6s ordinary
// overhead) -- the two regimes stay unambiguous even under real machine
// contention that materially exceeds anything actually reproduced above.
const NON_BLOCKING_CEILING_MS = 9_000;

async function realHostNonBlockingSmoke(t: TestContext, exe: string): Promise<void> {
  const root = mkdtempSync(join(tmpdir(), "rocky-hook-ps-nonblocking-"));
  t.after(() => safeRmSync(root));
  const rockyHome = join(root, "rocky-home");
  mkdirSync(rockyHome, { recursive: true });
  writeFileSync(
    join(rockyHome, "rocky-hook.ps1"),
    readFileSync(join(packageRoot, ".test-dist", "shell", "rocky-hook.ps1")),
  );
  const slowMarker = join(root, "slow-shim-ran.txt");
  const slowShim = join(root, "slow-shim.ps1");
  // Sleeps far longer than any reasonable prompt render should ever take,
  // then proves it actually ran (and how late) by writing a marker file.
  writeFileSync(
    slowShim,
    `Start-Sleep -Milliseconds ${SLOW_SHIM_SLEEP_MS}\n"ran" | Set-Content -Path "${slowMarker.replace(/\\/g, "\\\\")}"\nexit 0\n`,
  );

  const before = Date.now();
  const result = await spawnAndFeed(exe, rockyHome, slowShim, [
    `. "${join(rockyHome, "rocky-hook.ps1")}"`,
    "Get-Item ./__rocky_nope__ -ErrorAction SilentlyContinue 2>$null",
    "echo NEXT_PROMPT_REACHED",
    "exit",
  ]);
  const elapsedMs = Date.now() - before;

  assert.equal(result.timedOut, false, `the session must not hang (${describeFeed(result)})`);
  assert.match(result.stdout, /NEXT_PROMPT_REACHED/, `the next command must run without waiting on the slow spawn; got: ${result.stdout}`);
  assert.ok(
    elapsedMs < NON_BLOCKING_CEILING_MS,
    `session wall-clock time (${elapsedMs}ms) must not be dominated by the spawned process's ${SLOW_SHIM_SLEEP_MS}ms sleep -- a synchronous spawn would fail this`,
  );
  assert.equal(existsSync(slowMarker), false, "the slow shim must still be running in the background when this assertion runs");

  // The whole property this test proves is that nothing waited
  // for the slow spawn above -- so this function's own `t.after` must not
  // become the thing that races it either. Wait for the shim's own marker
  // (its last statement, written only after its full sleep) so the
  // detached process has genuinely finished and released its handle on
  // `root` before teardown ever runs. This does not weaken what was already
  // proven above; it only sequences cleanup after a process this test itself
  // spawned, the same ordering discipline any of these tests would need
  // regardless of the specific race that surfaced it. Bounded generously
  // past SLOW_SHIM_SLEEP_MS itself: this wait must
  // not become a second flake of its own once the sleep grew past this
  // constant's old, now-too-tight 8000ms bound.
  const markerAppeared = await waitForMarker(slowMarker, SLOW_SHIM_SLEEP_MS + 10_000);
  assert.ok(markerAppeared, "the deliberately slow spawn must eventually complete on its own (not still hung)");
}

test(
  "the hook body never blocks the next prompt on a deliberately slow spawn, Windows PowerShell 5.1",
  { skip: windowsPowerShellAvailable ? false : "Windows PowerShell is unavailable on this machine/platform" },
  async (t) => {
    await realHostNonBlockingSmoke(t, "powershell.exe");
  },
);

test(
  "the hook body never blocks the next prompt on a deliberately slow spawn, PowerShell 7.x",
  { skip: realPwsh ? false : pwshSkipReason },
  async (t) => {
    await realHostNonBlockingSmoke(t, realPwsh!);
  },
);

/**
 * Denylist parity with rocky-hook.bash's
 * cd|pushd|popd|export|alias|source|.|rocky, translated to PowerShell
 * equivalents rather than copied literally. Drives a real interactive
 * session through a failing `Push-Location` and a failing dot-source (the
 * two entries that were once missing, both idiomatic and heavily used),
 * then a genuine non-denylisted failure, so the test proves
 * the denylist actually suppresses the first two rather than the whole
 * mechanism being silent for unrelated reasons.
 */
async function realHostDenylistSmoke(t: TestContext, exe: string): Promise<void> {
  const root = mkdtempSync(join(tmpdir(), "rocky-hook-ps-denylist-"));
  t.after(() => safeRmSync(root));
  const rockyHome = join(root, "rocky-home");
  mkdirSync(rockyHome, { recursive: true });
  writeFileSync(
    join(rockyHome, "rocky-hook.ps1"),
    readFileSync(join(packageRoot, ".test-dist", "shell", "rocky-hook.ps1")),
  );
  const shim = join(root, "rocky-shim.ps1");
  const entry = join(packageRoot, "dist", "index.js").replace(/'/g, "''");
  writeFileSync(shim, `& node '${entry}' @args\nexit $LASTEXITCODE\n`);

  const result = await spawnAndFeed(exe, rockyHome, shim, [
    `. "${join(rockyHome, "rocky-hook.ps1")}"`,
    "Push-Location -Path ./__rocky_denylist_nope__ -ErrorAction SilentlyContinue 2>$null",
    ". ./__rocky_denylist_nope_dotsource__.ps1 2>$null",
    "Get-Item ./__rocky_denylist_should_record__ -ErrorAction SilentlyContinue 2>$null",
    "exit",
  ]);
  assert.equal(result.timedOut, false, `the session must not hang (${describeFeed(result)})`);

  const memoryPath = join(rockyHome, "memory.jsonl");
  // Exactly one detached write is ever expected here: the two denylisted
  // commands never spawn one at all.
  const records = await readMemoryRecordsSettled(memoryPath, 1);
  const failureCmds: string[] = records.filter((r) => r.kind === "failure").map((r) => r.cmd);

  assert.ok(
    !failureCmds.some((cmd) => cmd.includes("Push-Location")),
    `Push-Location must be denylisted like bash's pushd/popd; got failures: ${JSON.stringify(failureCmds)}`,
  );
  assert.ok(
    !failureCmds.some((cmd) => cmd.startsWith(". ")),
    `dot-sourcing must be denylisted like bash's source/.; got failures: ${JSON.stringify(failureCmds)}`,
  );
  assert.ok(
    failureCmds.some((cmd) => cmd.includes("__rocky_denylist_should_record__")),
    `a genuine non-denylisted failure must still be recorded (proves the mechanism isn't just silent); got: ${JSON.stringify(failureCmds)}`,
  );
}

test(
  "Push-Location and dot-sourcing are denylisted like bash's pushd/popd/source, Windows PowerShell 5.1",
  { skip: windowsPowerShellAvailable ? false : "Windows PowerShell is unavailable on this machine/platform" },
  async (t) => {
    await realHostDenylistSmoke(t, "powershell.exe");
  },
);

test(
  "Push-Location and dot-sourcing are denylisted like bash's pushd/popd/source, PowerShell 7.x",
  { skip: realPwsh ? false : pwshSkipReason },
  async (t) => {
    await realHostDenylistSmoke(t, realPwsh!);
  },
);

/**
 * "A hook that fails midway does not change the exit code of the user's
 * command." Held by construction (the outer try/catch), but never
 * adversarially tested — this genuinely injects a fault, rather than
 * relying on construction. After dot-sourcing
 * the real hook, `__rockySpawnDetached` (the one function that actually
 * touches `_hookfail`/`_hooksuccess`) is redefined to unconditionally
 * `throw`, with no inner catch of its own left to absorb it, so the
 * exception can only be swallowed by `prompt`'s own outer try/catch. Then a
 * real failing command runs, and the assertion is on what the user
 * genuinely observes on the *next* real prompt: `$?`/`$LASTEXITCODE` must
 * read exactly what the user's own failing command produced, unrelated to
 * and unaffected by the injected internal fault.
 */
async function realHostFaultInjectionSmoke(t: TestContext, exe: string): Promise<void> {
  const root = mkdtempSync(join(tmpdir(), "rocky-hook-ps-fault-"));
  t.after(() => safeRmSync(root));
  const rockyHome = join(root, "rocky-home");
  mkdirSync(rockyHome, { recursive: true });
  writeFileSync(
    join(rockyHome, "rocky-hook.ps1"),
    readFileSync(join(packageRoot, ".test-dist", "shell", "rocky-hook.ps1")),
  );

  const result = await spawnAndFeed(exe, rockyHome, join(root, "unused-shim.ps1"), [
    `. "${join(rockyHome, "rocky-hook.ps1")}"`,
    // Genuine fault injection: replace the one function that ever touches
    // _hookfail/_hooksuccess with one that always throws, with no inner
    // catch left to absorb it -- only prompt's own outer try/catch can.
    'function global:__rockySpawnDetached { throw "INJECTED-FAULT-FOR-TEST" }',
    "cmd /c \"exit 7\" | Out-Null",
    "echo AFTER_FAULT_DOLLARQ=$? AFTER_FAULT_EXIT=$LASTEXITCODE",
    "exit",
  ]);

  assert.equal(result.timedOut, false, `an injected internal fault must never hang the shell (${describeFeed(result)})`);
  assert.match(
    result.stdout,
    /AFTER_FAULT_DOLLARQ=False\r?\nAFTER_FAULT_EXIT=7\r?\n/,
    `the user's own command's $?/$LASTEXITCODE must be exactly what it produced (False/7), untouched by the injected internal fault; got: ${result.stdout}`,
  );
  // The fault fired before any write could happen -- confirms this genuinely
  // exercised the failure path, not a no-op that happened to look silent.
  assert.equal(existsSync(join(rockyHome, "memory.jsonl")), false, "the injected fault must have prevented the memory write it would otherwise have made");
}

test(
  "an injected internal hook-body fault never changes the user's own exit code, Windows PowerShell 5.1",
  { skip: windowsPowerShellAvailable ? false : "Windows PowerShell is unavailable on this machine/platform" },
  async (t) => {
    await realHostFaultInjectionSmoke(t, "powershell.exe");
  },
);

test(
  "an injected internal hook-body fault never changes the user's own exit code, PowerShell 7.x",
  { skip: realPwsh ? false : pwshSkipReason },
  async (t) => {
    await realHostFaultInjectionSmoke(t, realPwsh!);
  },
);

/**
 * Overlap race: `__rockySpawnDetached`'s discard-file paths used to be static
 * (not unique per invocation), so two near-concurrent spawns could collide on
 * the redirect-file handle and silently drop a memory write. Fixed by
 * discarding to the
 * null device (`\\.\NUL` / `NUL`) instead of a file at all — no file, no
 * collision, nothing to make unique. This test proves the fix on real
 * overlap, not merely on two commands that happen to run close in time: the
 * `ROCKY_BIN` shim does its real work (writes to memory.jsonl via the real
 * CLI) and then deliberately stays alive for 2 additional seconds before
 * exiting, so the *first* spawned process is still running, by construction,
 * when the *second* spawn is issued a mere 30ms later — genuine overlap of
 * two live detached processes, not just two closely-timed prompt renders.
 * Both memory writes must land.
 */
async function realHostConcurrentSpawnSmoke(t: TestContext, exe: string): Promise<void> {
  const root = mkdtempSync(join(tmpdir(), "rocky-hook-ps-concurrent-"));
  t.after(() => safeRmSync(root));
  const rockyHome = join(root, "rocky-home");
  mkdirSync(rockyHome, { recursive: true });
  writeFileSync(
    join(rockyHome, "rocky-hook.ps1"),
    readFileSync(join(packageRoot, ".test-dist", "shell", "rocky-hook.ps1")),
  );
  const shim = join(root, "rocky-shim.ps1");
  const entry = join(packageRoot, "dist", "index.js").replace(/'/g, "''");
  const markerDir = join(root, "spawn-markers");
  mkdirSync(markerDir, { recursive: true });
  const markerDirLiteral = markerDir.replace(/'/g, "''");
  // Real work finishes fast; the wrapping process then idles for 2s so its
  // own lifetime is long enough to guarantee genuine overlap with a second
  // spawn issued shortly after, regardless of scheduler jitter. `$PID` is
  // this specific invocation's own process id, unique between the two
  // overlapping spawns sharing this same shim file, so each writes its own
  // completion marker rather than colliding on one shared name.
  writeFileSync(
    shim,
    `& node '${entry}' @args\n$code = $LASTEXITCODE\nStart-Sleep -Milliseconds 2000\n"done" | Set-Content -Path (Join-Path '${markerDirLiteral}' "$PID.done")\nexit $code\n`,
  );

  const result = await spawnAndFeed(
    exe,
    rockyHome,
    shim,
    [
      `. "${join(rockyHome, "rocky-hook.ps1")}"`,
      "Get-Item ./__rocky_concurrent_first__ -ErrorAction SilentlyContinue 2>$null",
      "Get-Item ./__rocky_concurrent_second__ -ErrorAction SilentlyContinue 2>$null",
      "exit",
    ],
    30, // far tighter than the shim's own 2000ms lifetime -- forces real overlap
  );

  assert.equal(result.timedOut, false, `two overlapping detached spawns must never hang the shell (${describeFeed(result)})`);

  const memoryPath = join(rockyHome, "memory.jsonl");
  // Both overlapping spawns must land their own write -- the shim's own
  // artificial 2s tail means settling takes longer than the other
  // real-host tests' default poll window, hence the taller timeoutMs.
  const records = await readMemoryRecordsSettled(memoryPath, 2, 8_000);
  const failureCmds: string[] = records.filter((r) => r.kind === "failure").map((r) => r.cmd);

  assert.ok(
    failureCmds.some((cmd) => cmd.includes("__rocky_concurrent_first__")),
    `the first overlapping spawn's memory write must land; got: ${JSON.stringify(failureCmds)}`,
  );
  assert.ok(
    failureCmds.some((cmd) => cmd.includes("__rocky_concurrent_second__")),
    `the second overlapping spawn's memory write must land, not silently dropped by a redirect-handle collision; got: ${JSON.stringify(failureCmds)}`,
  );

  // Both proofs above already stand on their own; this only
  // sequences teardown after the two detached processes this test spawned
  // have genuinely finished (each writes its own $PID-named marker as its
  // last statement, after its 2000ms tail), so `t.after`'s cleanup of `root`
  // never races a still-live child holding it open.
  const bothMarkersAppeared = await waitForMarkerCount(markerDir, 2, 8_000);
  assert.ok(bothMarkersAppeared, "both overlapping spawns must eventually finish on their own (not still hung)");
}

test(
  "two genuinely overlapping detached spawns both land their memory write, Windows PowerShell 5.1",
  { skip: windowsPowerShellAvailable ? false : "Windows PowerShell is unavailable on this machine/platform" },
  async (t) => {
    await realHostConcurrentSpawnSmoke(t, "powershell.exe");
  },
);

test(
  "two genuinely overlapping detached spawns both land their memory write, PowerShell 7.x",
  { skip: realPwsh ? false : pwshSkipReason },
  async (t) => {
    await realHostConcurrentSpawnSmoke(t, realPwsh!);
  },
);

/**
 * The wrap-don't-replace claim, checked directly rather than only via the
 * default-prompt case above: a real, already-installed custom prompt
 * (oh-my-posh/starship-shaped — a function whose output changes on every
 * call, here keyed off `$MyInvocation.HistoryId`) must keep rendering, live,
 * after `rocky-hook.ps1` wraps it. Regression guard for exactly the bug this
 * release found and fixed: invoking the captured inner-prompt the wrong way
 * either hangs the shell (never advancing past the *first* prompt call) or
 * crashes it outright — either failure mode would make this test's `after-
 * hook-2` sentinel simply never appear, and a hang is caught by the same
 * watchdog `spawnAndFeed` already uses.
 */
async function realHostCustomPromptSmoke(t: TestContext, exe: string): Promise<void> {
  const root = mkdtempSync(join(tmpdir(), "rocky-hook-ps-custom-prompt-"));
  t.after(() => safeRmSync(root));
  const rockyHome = join(root, "rocky-home");
  mkdirSync(rockyHome, { recursive: true });
  writeFileSync(
    join(rockyHome, "rocky-hook.ps1"),
    readFileSync(join(packageRoot, ".test-dist", "shell", "rocky-hook.ps1")),
  );
  const customPromptScript = join(root, "custom-prompt.ps1");
  writeFileSync(customPromptScript, 'function global:prompt {\n    "CUSTOM-PROMPT[$($MyInvocation.HistoryId)]> "\n}\n');

  const result = await spawnAndFeed(exe, rockyHome, join(root, "unused-shim.ps1"), [
    `. "${customPromptScript}"`,
    "echo before-hook",
    `. "${join(rockyHome, "rocky-hook.ps1")}"`,
    "echo after-hook-1",
    "echo after-hook-2",
    "exit",
  ]);
  assert.equal(result.timedOut, false, `the session must not hang (recursion/hang regression guard) (${describeFeed(result)})`);
  assert.match(result.stdout, /CUSTOM-PROMPT\[\d+\]> echo after-hook-1/, `the custom prompt must keep rendering, live, after being wrapped; got: ${result.stdout}`);
  assert.match(result.stdout, /CUSTOM-PROMPT\[\d+\]> echo after-hook-2/, `and keep rendering for more than one call after the wrap; got: ${result.stdout}`);
}

test(
  "a real custom prompt keeps rendering after rocky-hook.ps1 wraps it on Windows PowerShell 5.1",
  { skip: windowsPowerShellAvailable ? false : "Windows PowerShell is unavailable on this machine/platform" },
  async (t) => {
    await realHostCustomPromptSmoke(t, "powershell.exe");
  },
);

test(
  "a real custom prompt keeps rendering after rocky-hook.ps1 wraps it on PowerShell 7.x",
  { skip: realPwsh ? false : pwshSkipReason },
  async (t) => {
    await realHostCustomPromptSmoke(t, realPwsh!);
  },
);

/**
 * The strongest proof this harness can offer: before the speech buffer, a
 * repeat-occurrence message was written by a detached child straight
 * to `\\.\CON`, invisible to any pipe (confirmed by `Start-Transcript` and
 * by every other real-host test in this file discarding stderr on
 * purpose). The buffer moves the actual print into
 * `prompt`, which runs inside THIS interactive session rather than a
 * detached child, so its `[Console]::Error` write goes through the session's
 * own redirected stderr handle -- which this smoke captures, unlike every
 * other helper here. This asserts the complete actionable command on stderr,
 * not incidental English wording or merely that a memory write or directory
 * drain implies success.
 *
 * The full match through the hint command's closing quote, terminated by a
 * real newline, is the no-truncation proof: the exact real-console defect
 * this fix closes cut the equivalent line off mid-word
 * ("... rocky run 'Get-Item ./this-does-not"). A regression back to
 * the old fire-and-forget console write would fail this assertion outright
 * (nothing would ever reach this session's own stderr at all), not just
 * produce a shorter match.
 *
 * Condition-driven rendezvous for the speech round-trip,
 * replacing the old fixed settle echoes. A detached `_hookfail` child
 * publishes its `.txt` file asynchronously, and `prompt` only speaks a file
 * present at a prompt draw -- so feeding `exit` on a fixed schedule races
 * publication (observed live: memory held both failures, stderr stayed
 * empty, the published file sat undrained after exit). Each stage below
 * waits on the observable filesystem event it actually needs, each with its
 * own hang guard, so no fixed sleep has to guess how slow a loaded machine
 * is:
 *   1. the first failure's detached memory write is durable before the
 *      repeat is even issued (otherwise both handlers can read an empty
 *      memory and both stay silent -- no file, nothing to drain);
 *   2. the repeat's `.txt` publication lands before the draining prompt is
 *      triggered (otherwise exit wins and stderr stays empty);
 *   3. the drain itself (the file's deletion by `prompt`) happens before
 *      `exit` is fed, so the spoken message is already on stderr.
 * The drain trigger is `cd .`: denylisted, so it draws exactly one prompt
 * cycle -- the one that speaks -- without spawning another detached child.
 */
async function waitForSpeechFiles(
  speechDir: string,
  want: "published" | "drained",
  timeoutMs: number,
): Promise<string[]> {
  // Integration exception: this polls a real detached child's filesystem
  // publication across processes, which fake timers cannot drive, so a
  // short real poll interval stands in for the awaited condition.
  const deadline = Date.now() + timeoutMs;
  let last: string[] = [];
  for (;;) {
    try {
      last = existsSync(speechDir)
        ? readdirSync(speechDir).filter((name) => name.endsWith(".txt"))
        : [];
    } catch {
      last = [];
    }
    if (want === "published" ? last.length > 0 : last.length === 0) return last;
    if (Date.now() >= deadline) return last;
    await new Promise<void>((resolve) => setTimeout(resolve, 150));
  }
}

async function realHostSpeechRoundTripSmoke(t: TestContext, exe: string): Promise<void> {
  const root = mkdtempSync(join(tmpdir(), "rocky-hook-ps-speech-"));
  t.after(() => safeRmSync(root));
  const rockyHome = join(root, "rocky-home");
  mkdirSync(rockyHome, { recursive: true });
  writeFileSync(
    join(rockyHome, "rocky-hook.ps1"),
    readFileSync(join(packageRoot, ".test-dist", "shell", "rocky-hook.ps1")),
  );
  const shim = join(root, "rocky-shim.ps1");
  const entry = join(packageRoot, "dist", "index.js").replace(/'/g, "''");
  writeFileSync(shim, `& node '${entry}' @args\nexit $LASTEXITCODE\n`);

  const memoryPath = join(rockyHome, "memory.jsonl");
  const speechDir = join(rockyHome, "hook-speech");
  const repeatCmd = "Get-Item ./__rocky_speech_repeat__ -ErrorAction SilentlyContinue 2>$null";

  const child = spawn(exe, ["-NoProfile", "-NoLogo"], {
    env: { ...process.env, ROCKY_HOME: rockyHome, ROCKY_BIN: shim, ROCKY_ATTEMPT_ADVISORY: "off" },
    stdio: ["pipe", "pipe", "pipe"],
    windowsHide: true,
  });
  let stderr = "";
  let timedOut = false;
  child.stdout.resume();
  child.stderr.setEncoding("utf8");
  child.stderr.on("data", (chunk: string) => { stderr += chunk; });
  const exited = new Promise<void>((resolve) => {
    child.once("close", () => resolve());
    child.once("error", () => resolve());
  });
  const feed = (line: string): void => {
    try {
      child.stdin.write(`${line}\n`);
    } catch {
      // The session is already gone; the bounded exit wait below reports it.
    }
  };
  const finish = async (): Promise<void> => {
    feed("exit");
    // Integration exception: bounds a real interactive host process that
    // fake timers cannot drive; the kill below is the hang guard, not a
    // guessed settle delay.
    // Shared hang bound: on one loaded CPU, shutdown after `exit` alone took 12 to 18 s across both hosts.
    const guard = setTimeout(() => {
      timedOut = true;
      try { child.kill("SIGKILL"); } catch { /* best effort */ }
    }, SESSION_HANG_GUARD_MS);
    try {
      await exited;
    } finally {
      clearTimeout(guard);
    }
  };

  try {
    feed(`. "${join(rockyHome, "rocky-hook.ps1")}"`);
    feed(repeatCmd);
    const first = await readMemoryRecordsSettled(memoryPath, 1, 15_000);
    assert.ok(
      first.length >= 1,
      `the first failure's detached write must be durable before the repeat is issued, or both handlers read an empty memory and both stay silent; got: ${JSON.stringify(first)}`,
    );
    feed(repeatCmd);
    const second = await readMemoryRecordsSettled(memoryPath, 2, 15_000);
    assert.ok(
      second.length >= 2,
      `the repeat command must have recorded at least 2 failures (the first-occurrence silence must not have suppressed the second too); got: ${JSON.stringify(second)}`,
    );
    const published = await waitForSpeechFiles(speechDir, "published", 15_000);
    assert.ok(
      published.length > 0,
      `the repeat-occurrence speech file must be published before the draining prompt runs, or exit wins the race and stderr stays empty; got: ${JSON.stringify(published)}`,
    );
    feed("cd .");
    const undrained = await waitForSpeechFiles(speechDir, "drained", 15_000);
    assert.ok(
      undrained.length === 0,
      `prompt must have spoken and deleted the published speech before exit; leftover: ${JSON.stringify(undrained)}`,
    );
    await finish();
  } catch (error) {
    try { child.kill("SIGKILL"); } catch { /* best effort, then t.after cleans up */ }
    await exited;
    throw error;
  }
  assert.equal(timedOut, false, "the session must not hang");

  const records = await readMemoryRecordsSettled(memoryPath, 2);
  const failures = records.filter((r) => r.kind === "failure");
  assert.ok(
    failures.length >= 2,
    `the repeat command must have recorded at least 2 failures (the first-occurrence silence must not have suppressed the second too); got: ${JSON.stringify(records)}`,
  );

  assert.ok(
    stderr.endsWith(`rocky run '${repeatCmd}'\n`)
      || stderr.endsWith(`rocky run '${repeatCmd}'\r\n`),
    `the repeat-occurrence command must arrive complete via this session's own stderr, never truncated, never missing; got stderr: ${JSON.stringify(stderr)}`,
  );

  assert.ok(
    !existsSync(speechDir) || readdirSync(speechDir).filter((f) => f.endsWith(".txt")).length === 0,
    `every published speech file must have been read and deleted by prompt before the session exits; leftover: ${
      existsSync(speechDir) ? JSON.stringify(readdirSync(speechDir)) : "(absent)"
    }`,
  );
}

test(
  "a repeat-occurrence message arrives complete through this session's own stderr, Windows PowerShell 5.1",
  { skip: windowsPowerShellAvailable ? false : "Windows PowerShell is unavailable on this machine/platform" },
  async (t) => {
    await realHostSpeechRoundTripSmoke(t, "powershell.exe");
  },
);

test(
  "a repeat-occurrence message arrives complete through this session's own stderr, PowerShell 7.x",
  { skip: realPwsh ? false : pwshSkipReason },
  async (t) => {
    await realHostSpeechRoundTripSmoke(t, realPwsh!);
  },
);

async function realHostNotFoundExitCodeSmoke(t: TestContext, exe: string): Promise<void> {
  const root = mkdtempSync(join(tmpdir(), "rocky-hook-ps-notfound-"));
  t.after(() => safeRmSync(root));
  const rockyHome = join(root, "rocky-home");
  mkdirSync(rockyHome, { recursive: true });
  writeFileSync(
    join(rockyHome, "rocky-hook.ps1"),
    readFileSync(join(packageRoot, ".test-dist", "shell", "rocky-hook.ps1")),
  );
  const shim = join(root, "rocky-shim.ps1");
  const entry = join(packageRoot, "dist", "index.js").replace(/'/g, "''");
  writeFileSync(shim, `& node '${entry}' @args\nexit $LASTEXITCODE\n`);

  await spawnAndFeedCapturingStderr(exe, rockyHome, shim, [
    `. "${join(rockyHome, "rocky-hook.ps1")}"`,
    "__rocky_no_such_command_at_all__",
    "echo settle-1",
    "echo settle-2",
    "echo settle-3",
    "exit",
  ]);

  const records = await readMemoryRecordsSettled(join(rockyHome, "memory.jsonl"), 1);
  const failure = records.find((r) => r.kind === "failure");
  assert.ok(failure, `a missing command must be recorded; got: ${JSON.stringify(records)}`);
  assert.equal(
    failure.exitCode,
    127,
    `CommandNotFoundException must reach the handler as 127, the same code Bash sends; got: ${JSON.stringify(failure)}`,
  );
}

test(
  "a command that does not exist reaches the handler as exit 127, Windows PowerShell 5.1",
  { skip: windowsPowerShellAvailable ? false : "Windows PowerShell is unavailable on this machine/platform" },
  async (t) => {
    await realHostNotFoundExitCodeSmoke(t, "powershell.exe");
  },
);

test(
  "a command that does not exist reaches the handler as exit 127, PowerShell 7.x",
  { skip: realPwsh ? false : pwshSkipReason },
  async (t) => {
    await realHostNotFoundExitCodeSmoke(t, realPwsh!);
  },
);

test("rocky-hook.ps1 streams $__rockyCmd over ProcessStartInfo StandardInput and keeps it out of Arguments/ArgumentList", () => {
  const ps1Path = join(packageRoot, "src", "shell", "rocky-hook.ps1");
  const src = readFileSync(ps1Path, "utf8");

  assert.match(src, /ROCKY_HOOK_VERSION="0\.7\.0"/);

  const spawnStart = src.indexOf("\nfunction global:__rockySpawnDetached");
  const spawnEnd = src.indexOf("\nfunction global:prompt");
  assert.ok(spawnStart !== -1 && spawnEnd !== -1 && spawnStart < spawnEnd);
  const spawnBody = src.slice(spawnStart, spawnEnd);

  assert.equal(spawnBody.includes("Start-Process"), false, "__rockySpawnDetached must use ProcessStartInfo instead of Start-Process");
  assert.match(spawnBody, /New-Object System\.Diagnostics\.ProcessStartInfo/);
  assert.match(spawnBody, /UseShellExecute\s*=\s*\$false/);
  assert.match(spawnBody, /CreateNoWindow\s*=\s*\$true/);
  assert.match(spawnBody, /RedirectStandardInput\s*=\s*\$true/);
  assert.match(spawnBody, /EnvironmentVariables\['ROCKY_HOOK_SPEECH_FILE'\]/);
  assert.match(spawnBody, /\[System\.Text\.Encoding\]::UTF8\.GetBytes\(\$stdinText\)/);
  assert.match(spawnBody, /StandardInput\.BaseStream\.Write/);
  assert.match(spawnBody, /StandardInput\.Close\(\)/);
  assert.equal(spawnBody.includes("WaitForExit"), false, "__rockySpawnDetached must remain non-blocking");

  // Call sites must pass --stdin in args and $__rockyCmd as the separate stdin parameter, never in the argument array.
  assert.match(src, /__rockySpawnDetached \$__rockyBin @\('_hookfail', '--stdin', "\$__rockyEffectiveExit", \(Get-Location\)\.Path\) \$__rockyCmd/);
  assert.match(src, /__rockySpawnDetached \$__rockyBin @\('_hooksuccess', '--stdin', \(Get-Location\)\.Path\) \$__rockyCmd/);
  assert.doesNotMatch(src, /@\('_hookfail',\s*\$__rockyCmd/);
  assert.doesNotMatch(src, /@\('_hooksuccess',\s*\$__rockyCmd/);

  // Preserve $? and $LASTEXITCODE restoration in prompt.
  assert.match(src, /\$global:LASTEXITCODE\s*=\s*\$__rockyExit/);
  assert.match(src, /if \(-not \$__rockyQ\)/);
});

