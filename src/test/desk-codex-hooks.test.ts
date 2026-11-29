import assert from "node:assert/strict";
import { existsSync, mkdirSync, mkdtempSync, readdirSync, readFileSync, realpathSync, renameSync, rmSync, statSync, symlinkSync, unlinkSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { test, type TestContext } from "node:test";
import { rockyHookCommand } from "../setup/agent-hooks.js";
import { runAutoCommand } from "../setup/auto/command.js";
import { validateConfigLocation } from "../setup/auto/detect.js";
import type { AutoContext, AutoResult } from "../setup/auto/engine.js";
import { readConsentRecord, readExpected, writeConsentRecord, writeExpected } from "../setup/auto/state.js";
import { CODEX_HOOK_TRUST_NOTICE } from "../setup/codex-hooks.js";
import {
  buildCodexDeskHookEntries,
  CODEX_DESK_EVENTS,
  CODEX_DESK_MARKER,
  codexDeskHookCommand,
  deskHookCommand,
  deskHookCommandFor,
  isRockyCodexDeskHookCommand,
  mergeCodexDeskHooks,
  removeCodexDeskHooks,
} from "../setup/desk-hooks.js";
import type { HarnessId } from "../setup/harness-registry.js";
import { codexRockyBlock } from "../setup/harness-codex.js";

test("Desk hook builder preserves legacy quoting and emits the selected harness ID", () => {
  const bin = "/path with spaces/rocky-hook";
  const exists = (path: string) => path === bin;
  const claude = '"/path with spaces/rocky-hook" desk-hook claude-code';
  assert.equal(deskHookCommand(bin, exists), claude);
  assert.equal(deskHookCommandFor(bin, "claude-code", exists), claude);
  assert.equal(deskHookCommandFor(bin, "gemini-cli", exists), '"/path with spaces/rocky-hook" desk-hook gemini-cli');
  assert.equal(deskHookCommandFor(bin, "generic", exists), '"/path with spaces/rocky-hook" desk-hook generic');
  assert.equal(deskHookCommandFor(bin, "codex", exists), '"/path with spaces/rocky-hook" desk-hook codex');
  const windows = "C:\\Rocky's tools\\rocky-hook.exe";
  assert.equal(deskHookCommandFor(windows, "codex", () => true), "& 'C:\\Rocky''s tools\\rocky-hook.exe' desk-hook codex");
  assert.throws(() => deskHookCommandFor(bin, "generic", () => false), /does not exist/);
  assert.throws(() => deskHookCommandFor(bin, "generic & other" as HarnessId, exists), /unknown desk hook harness/);
});

const binDir = process.platform === "win32" ? "C:\\Program Files\\Rocky" : "/opt/Rocky Desk";
const binName = process.platform === "win32" ? "rocky-hook.exe" : "rocky-hook";
const deskBin = join(binDir, binName);
const deskCommand = process.platform === "win32" ? `& '${deskBin}' desk-hook codex` : '"' + deskBin + '" desk-hook codex';
const previousDeskCommand = '"C:\\Program Files\\Rocky\\previous\\rocky-hook.exe" desk-hook codex';
const cliCommand = rockyHookCommand("codex");
const description = "Keep my hook settings";

function commandHandler(command: string) {
  return { type: "command", command };
}

function deskGroup(timeout = 5) {
  return {
    hooks: [{ ...commandHandler(deskCommand), timeout }],
  };
}

const expectedEntries = {
  SessionStart: [deskGroup()],
  UserPromptSubmit: [deskGroup()],
  PreToolUse: [deskGroup()],
  PermissionRequest: [deskGroup()],
  PostToolUse: [deskGroup()],
  SubagentStart: [deskGroup()],
  SubagentStop: [deskGroup()],
  Stop: [deskGroup()],
  Interrupt: [deskGroup(3)],
};

test("Codex Desk invokes Windows hook paths as PowerShell literals", () => {
  for (const [bin, expected] of [
    ["C:\\Rocky\\rocky-hook.exe", "& 'C:\\Rocky\\rocky-hook.exe' desk-hook codex"],
    ["C:\\Program Files\\Rocky\\rocky-hook", "& 'C:\\Program Files\\Rocky\\rocky-hook' desk-hook codex"],
    ["C:\\Rocky's $bin\\‘current’\\rocky-hook.exe", "& 'C:\\Rocky''s $bin\\‘‘current’’\\rocky-hook.exe' desk-hook codex"],
  ]) {
    const command = codexDeskHookCommand(bin, (path) => path === bin);
    assert.equal(command, expected);
    assert.equal(isRockyCodexDeskHookCommand(command), true);
    assert.equal(isRockyCodexDeskHookCommand('"' + bin + '" desk-hook codex'), true);
  }
});

test("Codex Desk keeps POSIX double quoting and shell escapes", () => {
  const path = "/opt/Rocky $Desk/rocky-hook";
  const command = '"/opt/Rocky \\$Desk/rocky-hook" desk-hook codex';
  assert.equal(codexDeskHookCommand(path, () => true), command);
  assert.equal(isRockyCodexDeskHookCommand(command), true);
});

test("Codex Desk only recognizes its exact command forms", () => {
  for (const foreign of [
    deskBin + " desk-hook codex",
    deskCommand + " extra",
    deskCommand.replace(" codex", " claude-code"),
    '"' + join(binDir, "other") + '" desk-hook codex',
    "& '/opt/Rocky/rocky-hook' desk-hook codex",
    "& 'C:\\Rocky\\rocky-hook.exe' ; & 'C:\\Rocky\\rocky-hook.exe' desk-hook codex",
    "& 'C:\\Rocky%HOME%\\rocky-hook.exe' desk-hook codex",
    cliCommand,
  ]) {
    assert.equal(isRockyCodexDeskHookCommand(foreign), false, foreign);
  }
});

test("Codex Desk refuses a relative, missing, misnamed, or shell-unsafe executable", () => {
  assert.throws(() => codexDeskHookCommand(binName, () => true), /absolute/);
  assert.throws(() => codexDeskHookCommand(deskBin, () => false), /exist/);
  assert.throws(() => codexDeskHookCommand(join(binDir, "other"), () => true), /rocky-hook/);
  for (const directory of ['d"ir', "dir%HOME%", "dir!HOME!", "dir\nnext"]) {
    assert.throws(() => codexDeskHookCommand(join(binDir, directory, binName), () => true), /unsafe/);
  }
});

test("Codex Desk requires a Windows drive or UNC share for a backslash-rooted path", () => {
  assert.throws(() => codexDeskHookCommand("\\Rocky\\rocky-hook.exe", () => true), /absolute/);
  for (const bin of ["C:\\Rocky\\rocky-hook.exe", "\\\\server\\share\\Rocky\\rocky-hook.exe"]) {
    const command = codexDeskHookCommand(bin, () => true);
    assert.equal(isRockyCodexDeskHookCommand(command), true, bin);
  }
});

test("Codex Desk builds all nine synchronous hooks without a matcher", () => {
  assert.equal(CODEX_DESK_MARKER, "desk-hook codex");
  assert.deepEqual(CODEX_DESK_EVENTS, Object.keys(expectedEntries));
  assert.deepEqual(buildCodexDeskHookEntries(deskCommand), expectedEntries);
  assert.throws(() => buildCodexDeskHookEntries(cliCommand), /command/);
  assert.deepEqual(mergeCodexDeskHooks({}, deskCommand), { hooks: expectedEntries });
});

test("Codex Desk merge replaces owned hooks and preserves foreign groups and their order", () => {
  const cli = commandHandler(cliCommand);
  const npmCli = commandHandler('"/usr/bin/node" "/opt/lib/node_modules/@poggufanz/rocky-cli/dist/index.js" hook agent-event codex');
  const previousDesk = commandHandler(previousDeskCommand);
  const foreign = commandHandler("echo foreign");
  const foreignCli = commandHandler('"/opt/team/bin/runner" "/opt/team/capture.js" hook agent-event codex');
  const foreignNode = commandHandler('"/usr/bin/node" "/opt/team/dist/index.js" hook agent-event codex');
  const foreignPackage = commandHandler('"/usr/bin/node" "/opt/lib/node_modules/rocky/dist/index.js" hook agent-event codex');
  const override = { ...cli, commandWindows: "echo user override" };
  const mixed = {
    matcher: "shell_command",
    hooks: [cli, foreign, foreignCli, previousDesk, override, foreignNode, foreignPackage],
  };
  const later = { matcher: "apply_patch", hooks: [commandHandler("echo later")] };
  const existing = {
    description,
    hooks: {
      PostToolUse: [mixed, { matcher: "*", hooks: [previousDesk] }, later],
      Stop: [{ hooks: [npmCli] }],
      SessionEnd: [{ hooks: [previousDesk] }, { hooks: [foreign] }],
    },
  };
  const before = structuredClone(existing);
  const merged = mergeCodexDeskHooks(existing, deskCommand);

  assert.deepEqual(merged, {
    description,
    hooks: {
      ...expectedEntries,
      PostToolUse: [{ ...mixed, hooks: [foreign, foreignCli, override, foreignNode, foreignPackage] }, deskGroup(), later],
      SessionEnd: [{ hooks: [foreign] }],
    },
  });
  assert.deepEqual(existing, before);
  assert.deepEqual(mergeCodexDeskHooks(merged, deskCommand), merged);
});

test("Codex Desk checks package identity before retiring hooks from other checkouts", (t) => {
  const workspace = realpathSync.native(mkdtempSync(join(tmpdir(), "rocky-desk-checkout-")));
  t.after(() => rmSync(workspace, { recursive: true, force: true }));

  function checkoutHook(project: string, name?: string, built = true) {
    const dist = join(project, "dist");
    const script = join(dist, "index.js");
    mkdirSync(dist, { recursive: true });
    if (built) writeFileSync(script, "// checkout fixture\n");
    if (name !== undefined) writeFileSync(join(project, "package.json"), JSON.stringify({ name }));
    return commandHandler(rockyHookCommand("codex", process.execPath, script));
  }

  const foreign = checkoutHook(join(workspace, "team", "rocky"), "rocky");
  const missingManifest = checkoutHook(join(workspace, "team", "rocky-cli"));
  const missingBuild = checkoutHook(join(workspace, "unfinished", "rocky"), "@poggufanz/rocky-cli", false);
  const sourceCli = checkoutHook(join(workspace, "custom checkout"), "@poggufanz/rocky-cli");
  const existing = { hooks: { Stop: [{ hooks: [foreign, missingManifest, sourceCli, missingBuild] }] } };

  assert.deepEqual(mergeCodexDeskHooks(existing, deskCommand), {
    hooks: {
      ...expectedEntries,
      Stop: [{ hooks: [foreign, missingManifest, missingBuild] }, deskGroup()],
    },
  });
});

test("Codex Desk removal leaves CLI hooks, Windows overrides, and foreign hooks in place", () => {
  const cli = commandHandler(cliCommand);
  const foreign = commandHandler("echo desk-hook codex");
  const override = { ...commandHandler(deskCommand), command_windows: "echo user override" };
  const existing = {
    description,
    hooks: {
      PreToolUse: [{ matcher: "*", ...deskGroup() }],
      Stop: [{ hooks: [foreign, commandHandler(deskCommand), commandHandler(previousDeskCommand), cli, override] }],
    },
  };
  const before = structuredClone(existing);

  assert.deepEqual(removeCodexDeskHooks(existing), {
    description,
    hooks: { Stop: [{ hooks: [foreign, cli, override] }] },
  });
  assert.deepEqual(existing, before);
  assert.deepEqual(removeCodexDeskHooks({ description, hooks: expectedEntries }), { description });
});

test("Codex Desk merge and removal refuse incompatible Codex hooks.json roots", () => {
  for (const root of [
    { hooks: {}, foreign: true },
    { description: null },
    { description: ["not a string"] },
    { hooks: { Stop: [{ hooks: [{ type: "command" }] }] } },
  ]) {
    assert.throws(() => mergeCodexDeskHooks(root, deskCommand));
    assert.throws(() => removeCodexDeskHooks(root));
  }
});

function autoFixture(t: TestContext) {
  const root = realpathSync.native(mkdtempSync(join(tmpdir(), "rocky-desk-auto-")));
  t.after(() => rmSync(root, { recursive: true, force: true }));
  const home = join(root, "home");
  const codexHome = join(home, "codex home");
  const rockyHome = join(root, "rocky");
  const bin = join(root, "bin");
  for (const path of [home, rockyHome, bin]) mkdirSync(path);
  const deskHookBin = join(bin, binName);
  const codexShim = join(bin, process.platform === "win32" ? "codex.cmd" : "codex");
  writeFileSync(deskHookBin, "");
  writeFileSync(codexShim, "");

  const ctx: AutoContext = {
    rockyHome,
    detect: {
      home,
      env: { CODEX_HOME: codexHome, PATH: bin },
      platform: process.platform,
      fileExists: existsSync,
      isFile: (path) => statSync(path, { throwIfNoEntry: false })?.isFile() ?? false,
    },
    paths: { nodePath: process.execPath, entryPath: join(root, "entry.js"), deskHookBin },
    registration: {
      name: "rocky", command: process.execPath, args: ["entry.js", "mcp"],
      env: { ROCKY_HOME: rockyHome, ROCKY_MCP_EXPOSURE: "sanitized" },
    },
    shell: {
      install: () => 0,
      uninstall: () => 0,
      bashrcPath: () => join(home, ".bashrc"),
      powerShellProfiles: () => [],
      rockyHome: () => rockyHome,
    },
    now: () => 1_700_000_000_000,
  };
  writeConsentRecord(rockyHome, {
    v: 1, scope: 1, state: "approved", at: ctx.now(), harness_off: [], shell_hook: false, config_dirs: {},
  });

  async function auto(...args: string[]): Promise<AutoResult> {
    const chunks: string[] = [];
    const exit = await runAutoCommand([...args, "--json"], ctx, (json) => chunks.push(json));
    assert.equal(chunks.length, 1);
    assert.equal(exit, 0, chunks[0]);
    return JSON.parse(chunks[0]) as AutoResult;
  }

  return { ctx, home, codexHome, auto, hooksPath: join(codexHome, "hooks.json"), tomlPath: join(codexHome, "config.toml") };
}

function codexDeskReport(result: AutoResult, path: string) {
  return result.targets.find((target) => target.harness === "codex" && target.kind === "desk-hooks" && target.path === path);
}

function orcaRuntimeHome(ctx: AutoContext, base = join(ctx.detect.home, "runtime config")) {
  const { detect } = ctx;
  if (detect.platform === "win32") detect.appData = base;
  else if (detect.platform === "darwin") base = join(detect.home, "Library", "Application Support");
  else detect.env.XDG_CONFIG_HOME = base;
  return join(base, "orca", "codex-runtime-home", "home");
}

const orcaHooks = { description, hooks: { Stop: [{ hooks: [commandHandler("codex-hook.cmd")] }] } };

test("auto setup plans and installs Desk hooks in both default and Orca Codex homes", async (t) => {
  const { ctx, home, auto } = autoFixture(t);
  delete ctx.detect.env.CODEX_HOME;
  const defaultHome = join(home, ".codex");
  const orcaHome = orcaRuntimeHome(ctx);
  const defaultHooksPath = join(defaultHome, "hooks.json");
  const orcaHooksPath = join(orcaHome, "hooks.json");
  mkdirSync(defaultHome);
  mkdirSync(orcaHome, { recursive: true });
  const tomlPath = join(defaultHome, "config.toml");
  const toml = '# user config\r\nmodel = "gpt-5"\r\n';
  writeFileSync(tomlPath, toml);
  const original = JSON.stringify(orcaHooks);
  writeFileSync(orcaHooksPath, original);

  const plan = await auto("plan");
  assert.equal(codexDeskReport(plan, defaultHooksPath)?.state, "missing");
  assert.equal(codexDeskReport(plan, orcaHooksPath)?.state, "missing");
  assert.equal(existsSync(defaultHooksPath), false);
  assert.equal(readFileSync(orcaHooksPath, "utf8"), original);

  const applied = await auto("apply");
  assert.ok(ctx.paths.deskHookBin);
  const command = codexDeskHookCommand(ctx.paths.deskHookBin);
  const entries = buildCodexDeskHookEntries(command);
  assert.ok(Array.isArray(entries.Stop));
  for (const path of [defaultHooksPath, orcaHooksPath]) {
    assert.equal(codexDeskReport(applied, path)?.state, "written");
  }
  assert.deepEqual(JSON.parse(readFileSync(defaultHooksPath, "utf8")), { hooks: entries });
  assert.deepEqual(JSON.parse(readFileSync(orcaHooksPath, "utf8")), {
    ...orcaHooks,
    hooks: { ...entries, Stop: [...orcaHooks.hooks.Stop, ...entries.Stop] },
  });
  assert.equal(readFileSync(tomlPath, "utf8"), toml);
  assert.equal(existsSync(join(orcaHome, "config.toml")), false);
  const expected = readExpected(ctx.rockyHome).files;
  assert.deepEqual(expected.map(({ path }) => path), [defaultHooksPath, orcaHooksPath]);
  assert.ok(expected.every(({ snippets }) => snippets.includes(JSON.stringify(command))));

  const recorded = await auto("config-dir", "codex", orcaHome);
  assert.equal(recorded.targets.filter(({ path }) => path === orcaHooksPath).length, 1);
});

test("auto setup finds an Orca-only Codex profile with a config.toml marker", async (t) => {
  const { ctx, home, auto } = autoFixture(t);
  ctx.detect.env = {};
  const base = process.platform === "win32" ? join(home, "AppData", "Roaming")
    : process.platform === "darwin" ? join(home, "Library", "Application Support") : join(home, ".config");
  const orcaHome = join(base, "orca", "codex-runtime-home", "home");
  const tomlPath = join(orcaHome, "config.toml");
  const toml = '# Orca config\r\nmodel = "gpt-5"\r\n';
  mkdirSync(orcaHome, { recursive: true });
  writeFileSync(tomlPath, toml);

  const applied = await auto("apply");
  assert.equal(codexDeskReport(applied, join(orcaHome, "hooks.json"))?.state, "written");
  assert.equal(readFileSync(tomlPath, "utf8"), toml);
  assert.equal(existsSync(join(home, ".codex")), false);
});

test("auto setup silently skips absent and unmarked Orca Codex homes", async (t) => {
  const { ctx, auto } = autoFixture(t);
  const orcaHome = orcaRuntimeHome(ctx);
  const codexReports = (result: AutoResult) => result.targets.filter(({ harness }) => harness === "codex");
  assert.deepEqual(codexReports(await auto("apply")), []);
  assert.equal(existsSync(dirname(orcaHome)), false);

  mkdirSync(orcaHome, { recursive: true });
  assert.deepEqual(codexReports(await auto("apply")), []);
  assert.equal(existsSync(join(orcaHome, "hooks.json")), false);

  mkdirSync(join(orcaHome, "config.toml"));
  mkdirSync(join(orcaHome, "hooks.json"));
  assert.deepEqual(codexReports(await auto("apply")), []);
  assert.deepEqual(readExpected(ctx.rockyHome).files, []);
});

test("auto apply requires a marker when CODEX_HOME is the Orca runtime home", async (t) => {
  const { ctx, auto } = autoFixture(t);
  const orcaHome = orcaRuntimeHome(ctx);
  ctx.detect.env.CODEX_HOME = orcaHome;
  const hooksPath = join(orcaHome, "hooks.json");
  mkdirSync(orcaHome, { recursive: true });

  await auto("apply");
  assert.deepEqual(readdirSync(orcaHome), []);
  assert.deepEqual(readExpected(ctx.rockyHome).files, []);

  writeFileSync(join(orcaHome, "config.toml"), '# Orca profile\n');
  const recordedHome = process.platform === "win32" ? join(dirname(orcaHome), "HOME") : orcaHome;
  const applied = await auto("config-dir", "codex", recordedHome);
  const targets = applied.targets.filter(({ harness, kind }) => harness === "codex" && kind === "desk-hooks");
  assert.deepEqual(targets.map(({ path, state }) => [path, state]), [[hooksPath, "written"]]);
  assert.deepEqual(readExpected(ctx.rockyHome).files.map(({ path }) => path), [hooksPath]);
});

test("auto apply refuses to create Orca hooks.json when the sole marker disappears after validation", async (t) => {
  const { ctx, auto } = autoFixture(t);
  const orcaHome = orcaRuntimeHome(ctx);
  const hooksPath = join(orcaHome, "hooks.json");
  const tomlPath = join(orcaHome, "config.toml");
  mkdirSync(orcaHome, { recursive: true });
  writeFileSync(tomlPath, "# Orca profile\n");
  assert.deepEqual(validateConfigLocation("codex", orcaHome, ctx.detect), { ok: true, location: orcaHome });

  // Apply reaches the pre-write await after it has validated the target and read hooks.json.
  const applying = auto("apply");
  unlinkSync(tomlPath);
  const applied = await applying;
  const report = codexDeskReport(applied, hooksPath);
  assert.equal(report?.state, "refused");
  assert.match(report.detail ?? "", /no longer has a regular config.toml or hooks.json/);
  assert.deepEqual(readdirSync(orcaHome), []);
  const expected = readExpected(ctx.rockyHome);
  assert.deepEqual(expected.files, []);
  assert.deepEqual(expected.managed_codex_homes ?? [], []);
});

test("auto apply keeps distinct Codex targets whose paths differ by a zero-width character", async (t) => {
  const { ctx, auto } = autoFixture(t);
  const orcaHome = orcaRuntimeHome(ctx);
  const otherHome = join(dirname(orcaHome), "ho\u200bme");
  ctx.detect.env.CODEX_HOME = otherHome;
  const orcaHooksPath = join(orcaHome, "hooks.json");
  const otherHooksPath = join(otherHome, "hooks.json");
  mkdirSync(orcaHome, { recursive: true });
  mkdirSync(otherHome);
  writeFileSync(orcaHooksPath, JSON.stringify(orcaHooks));
  writeFileSync(otherHooksPath, '{"hooks":{}}\n');

  const applied = await auto("apply");
  for (const path of [otherHooksPath, orcaHooksPath]) {
    assert.equal(codexDeskReport(applied, path)?.state, "written", path);
    assert.match(readFileSync(path, "utf8"), /desk-hook codex/);
  }
  const expected = readExpected(ctx.rockyHome);
  assert.deepEqual(expected.files.map(({ path }) => path), [otherHooksPath, orcaHooksPath]);
  assert.deepEqual(expected.managed_codex_homes, [otherHome, orcaHome]);
});

test("case-insensitive macOS requires an Orca marker and plans one target for case aliases", async (t) => {
  const { ctx, auto } = autoFixture(t);
  ctx.detect.platform = "darwin";
  const orcaHome = orcaRuntimeHome(ctx);
  const alias = join(dirname(orcaHome), "HOME");
  const hooksPath = join(alias, "hooks.json");
  ctx.detect.env.CODEX_HOME = alias;
  Object.assign(ctx.detect, { realPath: (path: string) => realpathSync.native(path === alias ? orcaHome : path) });
  mkdirSync(orcaHome, { recursive: true });
  if (!existsSync(alias)) mkdirSync(alias);

  const empty = await auto("apply");
  assert.deepEqual(readdirSync(alias), []);
  assert.deepEqual(readExpected(ctx.rockyHome).files, []);
  assert.equal(codexDeskReport(empty, hooksPath)?.detail, "no-harness-file");

  for (const home of [orcaHome, alias]) writeFileSync(join(home, "config.toml"), '# Orca profile\n');
  const plan = await auto("plan");
  assert.deepEqual(plan.targets.filter(({ kind }) => kind === "desk-hooks").map(({ path, state }) => [path, state]), [
    [hooksPath, "missing"],
  ]);
  assert.equal(codexDeskReport(await auto("apply"), hooksPath)?.state, "written");
  assert.deepEqual(readExpected(ctx.rockyHome).files.map(({ path }) => path), [hooksPath]);
});

test("case-sensitive Windows plans distinct Codex profiles whose directory names differ only by case", async (t) => {
  const { ctx, auto } = autoFixture(t);
  ctx.detect.platform = "win32";
  const orcaHome = orcaRuntimeHome(ctx);
  const otherHome = join(dirname(orcaHome), "HOME");
  ctx.detect.env.CODEX_HOME = otherHome;
  Object.assign(ctx.detect, { realPath: (path: string) => path === otherHome ? otherHome : realpathSync.native(path) });
  mkdirSync(orcaHome, { recursive: true });
  if (!existsSync(otherHome)) mkdirSync(otherHome);
  for (const home of [orcaHome, otherHome]) writeFileSync(join(home, "config.toml"), '# Codex profile\n');

  const plan = await auto("plan");
  assert.deepEqual(plan.targets.filter(({ kind }) => kind === "desk-hooks").map(({ path, state }) => [path, state]), [
    [join(otherHome, "hooks.json"), "missing"],
    [join(orcaHome, "hooks.json"), "missing"],
  ]);
});

test("auto setup ignores a symlinked Orca Codex home", async (t) => {
  const { ctx, home, auto } = autoFixture(t);
  const orcaHome = orcaRuntimeHome(ctx);
  const target = join(home, "actual runtime home");
  const hooksPath = join(target, "hooks.json");
  const original = JSON.stringify(orcaHooks);
  mkdirSync(target);
  writeFileSync(hooksPath, original);
  mkdirSync(dirname(orcaHome), { recursive: true });
  symlinkSync(target, orcaHome, process.platform === "win32" ? "junction" : "dir");

  assert.deepEqual(validateConfigLocation("codex", orcaHome, ctx.detect), { ok: false, reason: "symlink" });
  assert.equal(codexDeskReport(await auto("apply"), join(orcaHome, "hooks.json")), undefined);
  assert.equal(readFileSync(hooksPath, "utf8"), original);
});

test("auto setup ignores an Orca Codex home outside the user's home", async (t) => {
  const { ctx, home, auto } = autoFixture(t);
  // XDG_CONFIG_HOME is the configurable POSIX base for this case.
  if (ctx.detect.platform !== "win32") ctx.detect.platform = "linux";
  const orcaHome = orcaRuntimeHome(ctx, `${home}\u200b`);
  const hooksPath = join(orcaHome, "hooks.json");
  const original = JSON.stringify(orcaHooks);
  mkdirSync(orcaHome, { recursive: true });
  writeFileSync(hooksPath, original);

  assert.deepEqual(validateConfigLocation("codex", orcaHome, ctx.detect), { ok: false, reason: "outside-home" });
  assert.equal(codexDeskReport(await auto("apply"), hooksPath), undefined);
  assert.equal(readFileSync(hooksPath, "utf8"), original);
});

test("Codex validation rejects an outside path whose ancestor has the home's identity", async (t) => {
  const { ctx, home, auto } = autoFixture(t);
  const outsideAlias = `${home}-mount`;
  const candidate = join(outsideAlias, "codex profile");
  const hooksPath = join(candidate, "hooks.json");
  const original = JSON.stringify(orcaHooks);
  mkdirSync(candidate, { recursive: true });
  writeFileSync(hooksPath, original);
  ctx.detect.env.CODEX_HOME = candidate;
  // Simulate the ancestor identity of a bind mount while retaining its outside path.
  ctx.detect.realPath = (path) => realpathSync.native(path === outsideAlias ? home : path);

  assert.deepEqual(validateConfigLocation("codex", candidate, ctx.detect), { ok: false, reason: "outside-home" });
  assert.equal(codexDeskReport(await auto("apply"), hooksPath)?.detail, "outside-home");
  assert.equal(readFileSync(hooksPath, "utf8"), original);
  assert.deepEqual(readExpected(ctx.rockyHome).files, []);
});

test("Codex setup refuses a nested directory with the same identity as home", async (t) => {
  const { ctx, home, auto } = autoFixture(t);
  const candidate = join(home, "home-mount");
  const hooksPath = join(candidate, "hooks.json");
  const original = JSON.stringify(orcaHooks);
  mkdirSync(candidate);
  writeFileSync(hooksPath, original);
  ctx.detect.env.CODEX_HOME = candidate;
  // Simulate a bind mount of home without changing the candidate's resolved path.
  ctx.detect.realPath = (path) => realpathSync.native(path === candidate ? home : path);

  assert.deepEqual(validateConfigLocation("codex", candidate, ctx.detect), { ok: false, reason: "outside-home" });
  const report = codexDeskReport(await auto("apply"), hooksPath);
  assert.equal(report?.state, "refused");
  assert.equal(report.detail, "outside-home");
  assert.equal(readFileSync(hooksPath, "utf8"), original);
  assert.deepEqual(readExpected(ctx.rockyHome).files, []);
});

for (const boundary of ["profile", "ancestor"] as const) {
  test(`Codex validation and setup refuse a same-device bind mount at an Orca ${boundary}`, async (t) => {
    const { ctx, home, auto } = autoFixture(t);
    const orcaHome = orcaRuntimeHome(ctx);
    const hooksPath = join(orcaHome, "hooks.json");
    ctx.detect.env.CODEX_HOME = orcaHome;
    mkdirSync(orcaHome, { recursive: true });
    assert.ok(ctx.paths.deskHookBin);
    const entries = buildCodexDeskHookEntries(codexDeskHookCommand(ctx.paths.deskHookBin));
    const original = JSON.stringify({ hooks: { Stop: entries.Stop } });
    writeFileSync(hooksPath, original);

    const mount = boundary === "profile" ? orcaHome : dirname(orcaHome);
    assert.equal(statSync(mount).dev, statSync(home).dev);
    const escaped = realpathSync.native(mount).replace(/[ \\]/gu, (char) => char === " " ? "\\040" : "\\134");
    ctx.detect.readMountInfo = () => `42 1 0:1 /outside ${escaped} rw - ext4 /dev/test rw\n`;

    assert.deepEqual(validateConfigLocation("codex", orcaHome, ctx.detect), { ok: false, reason: "outside-home" });
    for (const action of ["apply", "remove"]) {
      const report = codexDeskReport(await auto(action), hooksPath);
      assert.equal(report?.state, "refused", action);
      assert.equal(report.detail, "outside-home", action);
      assert.equal(readFileSync(hooksPath, "utf8"), original, action);
      assert.deepEqual(readExpected(ctx.rockyHome).files, [], action);
    }
  });
}

test("auto apply rechecks mount boundaries before publishing Codex hooks", async (t) => {
  const { ctx, auto } = autoFixture(t);
  const orcaHome = orcaRuntimeHome(ctx);
  const hooksPath = join(orcaHome, "hooks.json");
  const tomlPath = join(orcaHome, "config.toml");
  mkdirSync(orcaHome, { recursive: true });
  writeFileSync(tomlPath, "# Orca profile\n");

  const applying = auto("apply");
  const escaped = realpathSync.native(orcaHome).replace(/[ \\]/gu, (char) => char === " " ? "\\040" : "\\134");
  ctx.detect.readMountInfo = () => `42 1 0:1 /outside ${escaped} rw - ext4 /dev/test rw\n`;
  const report = codexDeskReport(await applying, hooksPath);
  assert.equal(report?.state, "refused");
  assert.match(report.detail ?? "", /Codex home changed/);
  assert.deepEqual(readdirSync(orcaHome), ["config.toml"]);
  assert.deepEqual(readExpected(ctx.rockyHome).files, []);
});

test("auto removal finds both Codex homes without recorded expectations", async (t) => {
  const { ctx, home, auto } = autoFixture(t);
  delete ctx.detect.env.CODEX_HOME;
  const defaultHome = join(home, ".codex");
  const orcaHome = orcaRuntimeHome(ctx);
  const defaultHooksPath = join(defaultHome, "hooks.json");
  const orcaHooksPath = join(orcaHome, "hooks.json");
  mkdirSync(defaultHome);
  mkdirSync(orcaHome, { recursive: true });
  assert.ok(ctx.paths.deskHookBin);
  const entries = buildCodexDeskHookEntries(codexDeskHookCommand(ctx.paths.deskHookBin));
  assert.ok(Array.isArray(entries.Stop));
  writeFileSync(defaultHooksPath, JSON.stringify({ hooks: entries }));
  writeFileSync(orcaHooksPath, JSON.stringify({
    ...orcaHooks,
    hooks: { ...entries, Stop: [...orcaHooks.hooks.Stop, ...entries.Stop] },
  }));

  const removed = await auto("remove");
  assert.equal(codexDeskReport(removed, defaultHooksPath)?.state, "written");
  assert.equal(codexDeskReport(removed, orcaHooksPath)?.state, "written");
  assert.deepEqual(JSON.parse(readFileSync(defaultHooksPath, "utf8")), {});
  assert.deepEqual(JSON.parse(readFileSync(orcaHooksPath, "utf8")), orcaHooks);
});

test("auto setup plans and installs Codex Desk hooks, retiring CLI capture and recording the trust notice", async (t) => {
  const { ctx, codexHome, auto, hooksPath, tomlPath } = autoFixture(t);
  mkdirSync(codexHome);
  const toml = '# user config\r\nmodel = "gpt-5"\r\n';
  writeFileSync(tomlPath, toml);
  const before = JSON.stringify({ hooks: { Stop: [{ hooks: [commandHandler(cliCommand)] }] } });
  writeFileSync(hooksPath, before);

  const plan = await auto("plan");
  assert.equal(codexDeskReport(plan, hooksPath)?.state, "missing");
  assert.equal(readFileSync(hooksPath, "utf8"), before);

  const result = await auto("apply");
  assert.equal(codexDeskReport(result, hooksPath)?.state, "written");
  const after = readFileSync(hooksPath, "utf8");
  assert.match(after, /desk-hook codex/);
  assert.doesNotMatch(after, /hook agent-event codex/);
  assert.deepEqual(Object.keys(JSON.parse(after).hooks), Object.keys(expectedEntries));
  assert.equal(readFileSync(tomlPath, "utf8"), toml);
  const expected = readExpected(ctx.rockyHome).files.find((file) => file.path === hooksPath);
  assert.ok(expected?.snippets.some((snippet) => snippet.includes(CODEX_DESK_MARKER) && after.includes(snippet)));
  assert.ok(result.notes.includes(CODEX_HOOK_TRUST_NOTICE));
  assert.equal(codexDeskReport(await auto("apply"), hooksPath)?.state, "ok");
  assert.equal(readFileSync(hooksPath, "utf8"), after);
});

test("auto setup refuses Codex inline hooks without writing either config file", async (t) => {
  const { codexHome, auto, hooksPath, tomlPath } = autoFixture(t);
  mkdirSync(codexHome);
  const toml = '[[hooks.Stop]]\ncommand = "echo mine"\n';
  writeFileSync(tomlPath, toml);

  const result = await auto("apply");
  const report = codexDeskReport(result, hooksPath);
  assert.equal(report?.state, "refused");
  assert.match(report.detail ?? "", /config\.toml.*inline hooks/i);
  assert.equal(existsSync(hooksPath), false);
  assert.equal(readFileSync(tomlPath, "utf8"), toml);
  assert.equal(result.notes.includes(CODEX_HOOK_TRUST_NOTICE), false);
});

test("auto setup waits for the Codex home and can install once the directory exists", async (t) => {
  const { ctx, home, codexHome, auto, hooksPath, tomlPath } = autoFixture(t);
  const defaultHome = join(home, ".codex");
  const configured = ctx.detect.env.CODEX_HOME;
  delete ctx.detect.env.CODEX_HOME;
  for (const action of ["plan", "apply"]) {
    assert.equal((await auto(action)).targets.some((target) => target.harness === "codex"), false);
    assert.equal(existsSync(defaultHome), false);
  }
  ctx.detect.env.CODEX_HOME = configured;
  assert.equal((await auto("apply")).targets.some((target) => target.harness === "codex"), false);
  assert.equal(existsSync(codexHome), false);

  mkdirSync(codexHome);
  assert.equal(codexDeskReport(await auto("apply"), hooksPath)?.state, "written");
  assert.equal(existsSync(tomlPath), false);
});

test("auto setup skips an absent default Codex home even when it was recorded", async (t) => {
  const { ctx, codexHome, home, auto } = autoFixture(t);
  mkdirSync(codexHome);
  await auto("config-dir", "codex", codexHome);
  renameSync(codexHome, join(home, "moved"));
  const consent = readConsentRecord(ctx.rockyHome);
  assert.equal(consent.status, "valid");
  assert.equal(consent.record.config_dirs.codex?.[0]?.location, codexHome);

  for (const action of ["plan", "apply", "remove"]) {
    const result = await auto(action);
    assert.deepEqual(result.targets.filter((target) => target.harness === "codex"), [], action);
    assert.equal(existsSync(codexHome), false);
  }
});

test("auto apply rejects a Codex hook set stripped after the write and repairs it on retry", async (t) => {
  const { ctx, codexHome, auto, hooksPath } = autoFixture(t);
  mkdirSync(codexHome);
  const consent = readConsentRecord(ctx.rockyHome);
  assert.equal(consent.status, "valid");
  writeConsentRecord(ctx.rockyHome, { ...consent.record, shell_hook: true });

  // Another in-scope setup step runs after the hook write and before the final verification.
  ctx.shell.install = () => {
    const { hooks } = JSON.parse(readFileSync(hooksPath, "utf8"));
    assert.deepEqual(Object.keys(hooks), Object.keys(expectedEntries));
    writeFileSync(hooksPath, JSON.stringify({ hooks: { Stop: hooks.Stop } }));
    return 0;
  };
  const applied = await auto("apply");
  const report = codexDeskReport(applied, hooksPath);
  assert.equal(report?.state, "error");
  assert.match(report.detail ?? "", /verify all Codex Desk hook events/);
  assert.equal(applied.notes.includes(CODEX_HOOK_TRUST_NOTICE), false);
  assert.equal(readExpected(ctx.rockyHome).files.some((file) => file.path === hooksPath), false);
  assert.equal(codexDeskReport(await auto("plan"), hooksPath)?.state, "stale");

  ctx.shell.install = () => 0;
  const retried = await auto("apply");
  assert.equal(codexDeskReport(retried, hooksPath)?.state, "written");
  assert.ok(retried.notes.includes(CODEX_HOOK_TRUST_NOTICE));
  assert.deepEqual(Object.keys(JSON.parse(readFileSync(hooksPath, "utf8")).hooks), Object.keys(expectedEntries));
});

for (const field of ["matcher", "async"] as const) {
  test(`auto apply refuses to publish expectations when Codex Stop gains ${field} after the write`, async (t) => {
    const { ctx, codexHome, auto, hooksPath } = autoFixture(t);
    mkdirSync(codexHome);
    const consent = readConsentRecord(ctx.rockyHome);
    assert.equal(consent.status, "valid");
    writeConsentRecord(ctx.rockyHome, { ...consent.record, shell_hook: true });

    ctx.shell.install = () => {
      const value = JSON.parse(readFileSync(hooksPath, "utf8"));
      const group = value.hooks.Stop[0];
      if (field === "matcher") group.matcher = "*";
      else group.hooks[0].async = true;
      writeFileSync(hooksPath, JSON.stringify(value));
      return 0;
    };

    const applied = await auto("apply");
    const report = codexDeskReport(applied, hooksPath);
    assert.equal(report?.state, "error");
    assert.match(report.detail ?? "", /verify all Codex Desk hook events/);
    assert.equal(applied.notes.includes(CODEX_HOOK_TRUST_NOTICE), false);
    assert.deepEqual(readExpected(ctx.rockyHome).files, []);
  });
}

test("auto removal clears Codex Desk hooks while preserving foreign hooks and config.toml", async (t) => {
  const { ctx, codexHome, auto, hooksPath, tomlPath } = autoFixture(t);
  mkdirSync(codexHome);
  const toml = 'model = "gpt-5"\n';
  const foreign = { description, hooks: { Stop: [{ hooks: [commandHandler("echo mine")] }] } };
  writeFileSync(tomlPath, toml);
  writeFileSync(hooksPath, JSON.stringify(foreign));
  await auto("apply");

  assert.equal(codexDeskReport(await auto("remove"), hooksPath)?.state, "written");
  assert.deepEqual(JSON.parse(readFileSync(hooksPath, "utf8")), foreign);
  assert.equal(readFileSync(tomlPath, "utf8"), toml);
  assert.equal(readExpected(ctx.rockyHome).files.some((file) => file.path === hooksPath), false);

  const emptyHooks = '{ "hooks": {} }\r\n';
  writeFileSync(hooksPath, emptyHooks);
  assert.equal(codexDeskReport(await auto("remove"), hooksPath)?.state, "ok");
  assert.equal(readFileSync(hooksPath, "utf8"), emptyHooks);
});

test("auto setup refuses an unknown Codex hooks.json top-level key", async (t) => {
  const { codexHome, auto, hooksPath, tomlPath } = autoFixture(t);
  mkdirSync(codexHome);
  const before = '{ "hooks": {}, "extra": true }\n';
  writeFileSync(hooksPath, before);

  for (const action of ["plan", "apply", "remove"]) {
    const report = codexDeskReport(await auto(action), hooksPath);
    assert.equal(report?.state, "refused");
    assert.match(report.detail ?? "", /unsupported top-level key/);
    assert.equal(readFileSync(hooksPath, "utf8"), before);
    assert.equal(existsSync(tomlPath), false);
  }
});

test("turning Codex off drops the hook expectation when the default home has disappeared", async (t) => {
  const { ctx, home, codexHome, auto, hooksPath } = autoFixture(t);
  mkdirSync(codexHome);
  await auto("apply");
  assert.ok(readExpected(ctx.rockyHome).files.some((file) => file.path === hooksPath));
  renameSync(codexHome, join(home, "moved"));

  const result = await auto("harness", "codex", "off");
  assert.ok(result.harness_off.includes("codex"));
  assert.equal(result.targets.some((target) => target.harness === "codex"), false);
  assert.equal(readExpected(ctx.rockyHome).files.some((file) => file.path === hooksPath), false);
  assert.equal(existsSync(codexHome), false);
});

for (const action of [["remove"], ["harness", "codex", "off"]]) {
  test(`auto ${action.join(" ")} skips a deleted recorded Codex home`, async (t) => {
    const { ctx, codexHome, home, auto, hooksPath } = autoFixture(t);
    const secondaryHome = join(home, "secondary");
    const secondaryHooks = join(secondaryHome, "hooks.json");
    mkdirSync(codexHome);
    mkdirSync(secondaryHome);
    writeFileSync(secondaryHooks, "{}\n");
    const applied = await auto("config-dir", "codex", secondaryHome);
    assert.equal(codexDeskReport(applied, secondaryHooks)?.state, "written");
    const consent = readConsentRecord(ctx.rockyHome);
    assert.equal(consent.status, "valid");
    assert.equal(consent.record.config_dirs.codex?.[0]?.location, secondaryHome);
    assert.ok(readExpected(ctx.rockyHome).managed_codex_homes?.includes(secondaryHome));
    rmSync(secondaryHome, { recursive: true });

    const result = await auto(...action);
    assert.deepEqual(result.targets.filter(({ state }) => state === "refused" || state === "error"), []);
    assert.equal(codexDeskReport(result, secondaryHooks), undefined);
    assert.equal(codexDeskReport(result, hooksPath)?.state, "written");
    assert.deepEqual(readExpected(ctx.rockyHome).managed_codex_homes, []);
    assert.equal(existsSync(secondaryHome), false);
  });

  test(`auto apply skips former Codex homes but ${action.join(" ")} still cleans them up`, async (t) => {
    const { ctx, codexHome, home, auto, hooksPath } = autoFixture(t);
    const nextHome = join(home, "next");
    const nextHooks = join(nextHome, "hooks.json");
    const foreign = { description, hooks: { Stop: [{ hooks: [commandHandler("echo mine")] }] } };
    const manualEdit = JSON.stringify(foreign);
    mkdirSync(codexHome);
    mkdirSync(nextHome);
    writeFileSync(hooksPath, manualEdit);
    assert.equal(codexDeskReport(await auto("apply"), hooksPath)?.state, "written");
    const installed = readFileSync(hooksPath, "utf8");

    ctx.detect.env.CODEX_HOME = nextHome;
    writeFileSync(hooksPath, manualEdit);
    const plan = await auto("plan");
    assert.equal(codexDeskReport(plan, hooksPath), undefined);
    assert.equal(codexDeskReport(plan, nextHooks)?.state, "missing");
    const applied = await auto("apply");
    assert.equal(codexDeskReport(applied, hooksPath), undefined);
    assert.equal(codexDeskReport(applied, nextHooks)?.state, "written");
    assert.equal(readFileSync(hooksPath, "utf8"), manualEdit);
    const expected = readExpected(ctx.rockyHome);
    assert.deepEqual(expected.managed_codex_homes, [codexHome, nextHome]);
    assert.deepEqual(expected.files.map(({ path }) => path), [nextHooks]);

    // If the former profile's hook file is restored, opt-out can still find it.
    writeFileSync(hooksPath, installed);
    const removed = await auto(...action);
    assert.equal(codexDeskReport(removed, hooksPath)?.state, "written");
    assert.equal(codexDeskReport(removed, nextHooks)?.state, "written");
    assert.deepEqual(JSON.parse(readFileSync(hooksPath, "utf8")), foreign);
    assert.deepEqual(JSON.parse(readFileSync(nextHooks, "utf8")), {});
    assert.deepEqual(readExpected(ctx.rockyHome).managed_codex_homes, []);
  });

  test(`auto ${action.join(" ")} removes Desk hooks from a previous Codex home`, async (t) => {
    const { ctx, codexHome, home, auto, hooksPath } = autoFixture(t);
    mkdirSync(codexHome);
    const nextHome = join(home, "next");
    mkdirSync(nextHome);
    const foreign = { description, hooks: { Stop: [{ hooks: [commandHandler("echo mine")] }] } };
    writeFileSync(hooksPath, JSON.stringify(foreign));
    assert.equal(codexDeskReport(await auto("apply"), hooksPath)?.state, "written");
    const expected = readExpected(ctx.rockyHome);
    assert.deepEqual(expected.managed_codex_homes, [codexHome]);

    // Exercise removal of pre-upgrade records as well as newly persisted ownership.
    if (action[0] === "remove") {
      writeExpected(ctx.rockyHome, { v: 1, files: expected.files, history: expected.history });
    }
    ctx.detect.env.CODEX_HOME = nextHome;
    const result = await auto(...action);
    assert.equal(codexDeskReport(result, hooksPath)?.state, "written");
    assert.deepEqual(JSON.parse(readFileSync(hooksPath, "utf8")), foreign);
    assert.equal(readExpected(ctx.rockyHome).files.some((file) => file.path === hooksPath), false);
    assert.deepEqual(readExpected(ctx.rockyHome).managed_codex_homes, []);
  });

  test(`auto ${action.join(" ")} discloses a recorded Codex MCP registration and preserves config.toml`, async (t) => {
    const { ctx, codexHome, home, auto, tomlPath } = autoFixture(t);
    mkdirSync(codexHome);
    const previousHome = join(home, "previous");
    mkdirSync(previousHome);
    const previousToml = join(previousHome, "config.toml");
    const expectedOnlyHome = join(home, "expected only");
    mkdirSync(expectedOnlyHome);
    const expectedOnlyToml = join(expectedOnlyHome, "config.toml");
    const legacyBlock = codexRockyBlock(ctx.registration);
    const olderBlock = codexRockyBlock({ ...ctx.registration, command: "node" });
    const toml = Buffer.from(["# user configuration", ...legacyBlock, ""].join("\r\n"));
    const olderToml = Buffer.from(["# previous user configuration", ...olderBlock, ""].join("\r\n"));
    writeFileSync(tomlPath, toml);
    writeFileSync(previousToml, toml);
    writeFileSync(expectedOnlyToml, olderToml);
    writeExpected(ctx.rockyHome, {
      v: 1,
      files: [
        { path: tomlPath, snippets: [legacyBlock[1]] },
        { path: expectedOnlyToml, snippets: [olderBlock[1]] },
      ],
      history: { [previousToml]: [legacyBlock.join("\n")] },
    });

    assert.equal(codexDeskReport(await auto("apply"), join(codexHome, "hooks.json"))?.state, "written");
    assert.equal(readExpected(ctx.rockyHome).files.some((file) => file.path === expectedOnlyToml), false);
    const result = await auto(...action);
    for (const [path, before] of [[tomlPath, toml], [previousToml, toml], [expectedOnlyToml, olderToml]] as const) {
      assert.ok(result.notes.some((note) => note.includes(path) && /MCP.*explicit.*removal/i.test(note)), path);
      assert.deepEqual(readFileSync(path), before);
    }
    assert.equal(readExpected(ctx.rockyHome).files.some((file) => file.path === tomlPath), false);
  });
}

test("auto setup covers recorded Codex homes and revalidates a redirected location", async (t) => {
  const { ctx, home, codexHome, auto, hooksPath } = autoFixture(t);
  const recordedHome = join(home, "alternate");
  const recordedHooks = join(recordedHome, "hooks.json");
  const recordedToml = join(recordedHome, "config.toml");
  const toml = '# alternate profile\n';
  mkdirSync(codexHome);
  mkdirSync(recordedHome);
  writeFileSync(recordedToml, toml);
  const applied = await auto("config-dir", "codex", recordedHome);
  assert.equal(codexDeskReport(applied, hooksPath)?.state, "written");
  assert.equal(codexDeskReport(applied, recordedHooks)?.state, "written");
  assert.equal(readFileSync(recordedToml, "utf8"), toml);
  assert.ok(readExpected(ctx.rockyHome).files.some((file) => file.path === recordedHooks));

  const displacedHome = join(home, "displaced");
  renameSync(recordedHome, displacedHome);
  symlinkSync(displacedHome, recordedHome, process.platform === "win32" ? "junction" : "dir");
  const before = readFileSync(join(displacedHome, "hooks.json"), "utf8");
  for (const action of ["plan", "apply", "remove"]) {
    const report = codexDeskReport(await auto(action), recordedHooks);
    assert.equal(report?.state, "refused");
    assert.equal(report.detail, "symlink");
    assert.equal(readFileSync(join(displacedHome, "hooks.json"), "utf8"), before);
    assert.equal(readFileSync(join(displacedHome, "config.toml"), "utf8"), toml);
  }
});
