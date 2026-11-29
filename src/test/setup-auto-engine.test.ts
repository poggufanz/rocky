import test from "node:test";
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import fs, {
  existsSync,
  mkdirSync,
  mkdtempSync,
  readFileSync,
  readdirSync,
  realpathSync,
  rmSync,
  statSync,
  symlinkSync,
  writeFileSync,
} from "node:fs";
import { syncBuiltinESMExports } from "node:module";
import { tmpdir } from "node:os";
import { basename, dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { addHookBlockBytes, removeHookBlockBytes } from "../core/hook-block.js";
import { PACKAGE_NAME } from "../core/package-info.js";
import { COPILOT_HOOK_EVENTS } from "../harnesses/decoders/copilot-cli.js";
import { hostEventsPath } from "../listening/store-paths.js";
import { applyAll, inspectAll, removeAll, removeCardData, removeHarness, type AutoContext } from "../setup/auto/engine.js";
import { deskHookCommandFor } from "../setup/desk-hooks.js";
import { copilotCliHookCommand, copilotEventCommand, copilotHookEdits } from "../setup/copilot-hooks.js";
import { cursorCliHookCommand, cursorHookEdits } from "../setup/cursor-hooks.js";
import { geminiCliHookCommand } from "../setup/gemini-hooks.js";
import { antigravityCliHookCommand } from "../setup/antigravity-hooks.js";
import { antigravityMcpPaths } from "../setup/harness-antigravity.js";
import { toGeminiEntry } from "../setup/harness-gemini-cli.js";
import { piPluginPath } from "../setup/pi-plugin.js";
import { opencodePluginPath, toOpencodeEntry } from "../setup/harness-opencode.js";
import { editJsoncPathAtomicSync, editJsoncPathsAtomicSync, readJsoncObject } from "../setup/json-config.js";
import { AUTO_HOOK_ADAPTERS } from "../setup/auto/hook-adapters.js";
import { mcpTargets } from "../setup/auto/mcp.js";
import type { ShellHookPort } from "../setup/auto/shell.js";
import { readExpected, type ConsentRecord } from "../setup/auto/state.js";
import { skipIfSymlinkUnavailable } from "./symlink-capability.js";

interface Fixture {
  root: string;
  home: string;
  ctx: AutoContext;
}

function isFile(path: string): boolean {
  try {
    return statSync(path).isFile();
  } catch {
    return false;
  }
}

function idleShell(home: string, rockyHome: string): ShellHookPort {
  return {
    install: () => 0,
    uninstall: () => 0,
    bashrcPath: () => join(home, ".bashrc"),
    powerShellProfiles: () => [],
    rockyHome: () => rockyHome,
  };
}

function fixture(t: test.TestContext, env: NodeJS.ProcessEnv = {}): Fixture {
  const root = realpathSync.native(mkdtempSync(join(tmpdir(), "rocky-auto-engine-")));
  t.after(() => rmSync(root, { recursive: true, force: true }));
  const home = join(root, "home");
  const rh = join(root, "rocky-home");
  mkdirSync(home);
  mkdirSync(rh);
  return {
    root,
    home,
    ctx: {
      rockyHome: rh,
      detect: { home, env, platform: process.platform, fileExists: existsSync, isFile },
      paths: { nodePath: process.execPath, entryPath: fileURLToPath(new URL("../../dist/index.js", import.meta.url)) },
      registration: {
        name: "rocky",
        command: process.execPath,
        args: [join(root, "entry.js"), "mcp"],
        env: { ROCKY_HOME: rh, ROCKY_MCP_EXPOSURE: "sanitized" },
      },
      shell: idleShell(home, rh),
      now: () => 1_700_000_000_000,
    },
  };
}

function hookFixture(t: test.TestContext) {
  const f = fixture(t);
  const claudeDir = join(f.home, ".claude");
  const codexHome = join(f.home, ".codex");
  mkdirSync(claudeDir);
  mkdirSync(codexHome);
  f.ctx.paths.deskHookBin = join(f.root, process.platform === "win32" ? "rocky-hook.exe" : "rocky-hook");
  writeFileSync(f.ctx.paths.deskHookBin, "");
  const record: ConsentRecord = {
    v: 1, scope: 1, state: "approved", at: f.ctx.now(), harness_off: [], shell_hook: false, config_dirs: {},
  };
  return { ...f, record, settings: join(claudeDir, "settings.json"), hooks: join(codexHome, "hooks.json") };
}

test("registered hook adapters plan and apply in detection order, and remove even when disabled", async (t) => {
  const { ctx, home, record, settings, hooks } = hookFixture(t);
  assert.deepEqual(AUTO_HOOK_ADAPTERS.map(({ harness }) => harness), [
    "claude-code", "codex", "gemini-cli", "cursor", "copilot-cli", "antigravity", "opencode", "pi", "omp",
  ]);
  const orderedTargets = [
    ["claude-code", "agent-hooks", settings],
    ["claude-code", "desk-hooks", settings],
    ["claude-code", "mcp", join(home, ".claude.json")],
    ["codex", "desk-hooks", hooks],
  ];
  const targetOrder = ({ harness, kind, path }: ReturnType<typeof inspectAll>[number]) => [harness, kind, path];
  assert.deepEqual(inspectAll(ctx, { ...record, shell_hook: true }).map(targetOrder), [
    ...orderedTargets,
    ["shell", "shell-hook", join(home, ".bashrc")],
  ]);
  assert.equal(existsSync(settings), false);
  assert.equal(existsSync(hooks), false);

  const applied = await applyAll(ctx, record);
  assert.deepEqual(applied.map(targetOrder), orderedTargets);
  assert.ok(applied.every(({ state }) => state === "written"));
  assert.deepEqual(readExpected(ctx.rockyHome).files.map(({ path }) => path), [settings, join(home, ".claude.json"), hooks]);

  record.harness_off = ["claude-code", "codex"];
  const removed = (await removeAll(ctx, record)).map(targetOrder);
  assert.deepEqual(removed.slice(0, 7), [
    orderedTargets[0], orderedTargets[1], orderedTargets[3],
    ["opencode", "desk-hooks", opencodePluginPath(ctx.detect)],
    ["pi", "desk-hooks", join(home, ".pi", "agent", "extensions", "rocky.ts")],
    ["omp", "desk-hooks", join(home, ".omp", "agent", "extensions", "rocky.ts")],
    orderedTargets[2],
  ]);
  assert.deepEqual(JSON.parse(readFileSync(settings, "utf8")), {});
  assert.deepEqual(JSON.parse(readFileSync(hooks, "utf8")), {});
  assert.deepEqual(readExpected(ctx.rockyHome).files, []);
});

test("removeAll isolates a corrupt OpenCode receipt and continues MCP and shell cleanup", async (t) => {
  const { ctx, home, record } = hookFixture(t);
  const config = join(home, ".config", "opencode");
  mkdirSync(config, { recursive: true });
  record.harness_on = ["opencode"];
  const plugin = opencodePluginPath(ctx.detect);
  await applyAll(ctx, record);
  const originalPlugin = readFileSync(plugin);
  const receipts = join(ctx.rockyHome, "setup", "plugins", "opencode");
  const [receipt] = readdirSync(receipts);
  const receiptFile = join(receipts, receipt);
  writeFileSync(receiptFile, "{corrupt");

  const mcp = join(home, ".claude.json");
  assert.ok(JSON.parse(readFileSync(mcp, "utf8")).mcpServers.rocky);
  const bashrc = ctx.shell.bashrcPath();
  const originalShell = Buffer.from("export USER_SETTING=1\n\n");
  const installedShell = addHookBlockBytes(originalShell);
  assert.notDeepEqual(installedShell, originalShell);
  writeFileSync(bashrc, installedShell);
  ctx.shell.uninstall = () => {
    writeFileSync(bashrc, removeHookBlockBytes(readFileSync(bashrc)));
    return 0;
  };

  // The unreadable receipt belongs to a previous plugin location.
  ctx.detect.env = { OPENCODE_CONFIG_DIR: join(home, "new-opencode-config") };
  const reports = await removeAll(ctx, record);
  assert.ok(reports.some(({ harness, path, state, detail }) =>
    harness === "opencode" && path === receiptFile && state === "error" && detail?.includes("ownership")));
  assert.deepEqual(readFileSync(plugin), originalPlugin);
  assert.equal(readFileSync(receiptFile, "utf8"), "{corrupt");
  assert.equal(JSON.parse(readFileSync(mcp, "utf8")).mcpServers.rocky, undefined);
  assert.ok(reports.some(({ kind, state }) => kind === "shell-hook" && state === "missing"));
  assert.deepEqual(readFileSync(bashrc), removeHookBlockBytes(installedShell));
});

test("Pi and OMP require auto-setup opt-in and isolate a corrupt receipt during removal", async (t) => {
  const { ctx, record } = hookFixture(t);
  const pi = piPluginPath("pi", ctx.detect);
  const omp = piPluginPath("omp", ctx.detect);
  mkdirSync(dirname(pi), { recursive: true });
  mkdirSync(dirname(omp), { recursive: true });
  assert.ok((await applyAll(ctx, record)).every(({ harness }) => harness !== "pi" && harness !== "omp"));
  assert.equal(existsSync(pi), false);
  assert.equal(existsSync(omp), false);

  record.harness_on = ["pi", "omp"];
  const applied = await applyAll(ctx, record);
  assert.ok(applied.some(({ path, state }) => path === pi && state === "written"));
  assert.ok(applied.some(({ path, state }) => path === omp && state === "written"));
  const owned = readFileSync(pi);
  const receipts = join(ctx.rockyHome, "setup", "plugins", "pi");
  const receiptFile = join(receipts, readdirSync(receipts)[0]);
  writeFileSync(receiptFile, "{corrupt");

  assert.ok(inspectAll(ctx, record).some(({ path, state }) => path === pi && state === "error"));
  const removed = await removeAll(ctx, record);
  assert.ok(removed.some(({ path, state }) => path === pi && state === "error"));
  assert.ok(removed.some(({ path, state }) => path === omp && state === "written"));
  assert.ok(removed.some(({ kind }) => kind === "shell-hook"));
  assert.deepEqual(readFileSync(pi), owned);
  assert.equal(existsSync(omp), false);
});

for (const disabled of ["claude-code", "codex"] as const) {
  test(`harness_off skips the ${disabled} hook adapter in plan and apply`, async (t) => {
    const { ctx, record, settings, hooks } = hookFixture(t);
    record.harness_off = [disabled];
    const active = disabled === "claude-code" ? "codex" : "claude-code";
    const activePath = active === "claude-code" ? settings : hooks;
    const disabledPath = disabled === "claude-code" ? settings : hooks;
    for (const reports of [inspectAll(ctx, record), await applyAll(ctx, record)]) {
      assert.ok(reports.some(({ harness, path }) => harness === active && path === activePath));
      assert.ok(reports.every(({ harness }) => harness !== disabled));
    }
    assert.equal(existsSync(activePath), true);
    assert.equal(existsSync(disabledPath), false);
  });
}

test("hook adapter dispatch preserves outside-home refusals throughout setup", async (t) => {
  const { ctx, root, record } = hookFixture(t);
  const outside = join(root, "outside");
  mkdirSync(outside);
  const settings = join(outside, "settings.json");
  const hooks = join(outside, "hooks.json");
  const original = '{"user": true}\n';
  writeFileSync(settings, original);
  writeFileSync(hooks, original);
  record.config_dirs = {
    "claude-code": [{ location: outside, last_seen: ctx.now() }],
    codex: [{ location: outside, last_seen: ctx.now() }],
  };
  const refusals = [
    { harness: "claude-code", kind: "agent-hooks", path: settings, state: "refused", detail: "outside-home" },
    { harness: "codex", kind: "desk-hooks", path: hooks, state: "refused", detail: "outside-home" },
  ];
  for (const reports of [inspectAll(ctx, record), await applyAll(ctx, record), await removeAll(ctx, record)]) {
    assert.deepEqual(reports.filter(({ path }) => path === settings || path === hooks), refusals);
  }
  assert.equal(readFileSync(settings, "utf8"), original);
  assert.equal(readFileSync(hooks, "utf8"), original);
});

function transactionFixture(
  directory: string,
  path: string,
  suffix: string,
  state: "displaced" | "committed",
  displaced: string,
): string {
  const transactionDirectory = join(directory, `.${basename(path)}.transaction-${suffix}`);
  mkdirSync(transactionDirectory, { mode: 0o700 });
  writeFileSync(
    join(transactionDirectory, "manifest.json"),
    `${JSON.stringify({ version: 1, state, target: path })}\n`,
    "utf8",
  );
  writeFileSync(join(transactionDirectory, "displaced"), displaced);
  return transactionDirectory;
}

test("remove keeps the recovery copy beside a refused MCP path", async (t) => {
  if (skipIfSymlinkUnavailable(t, "dir")) return;
  const dir = realpathSync.native(mkdtempSync(join(tmpdir(), "rocky-auto-engine-link-")));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  const real = join(dir, "real-config");
  mkdirSync(real);
  const link = join(dir, "link-config");
  symlinkSync(real, link, "dir");
  const f = fixture(t, { CLAUDE_CONFIG_DIR: link });
  const target = join(link, ".claude.json");
  const retained = transactionFixture(real, target, "1234-abcd", "committed", "{}\n");

  const reports = await removeAll(f.ctx, undefined);

  assert.equal(existsSync(retained), true);
  const mine = reports.find((report) => report.path === target);
  assert.equal(mine?.state, "refused");
});

test("remove recovers a pending transaction when the target file is gone", async (t) => {
  const f = fixture(t);
  const target = join(f.home, ".claude.json");
  const pending = transactionFixture(f.home, target, "4242-0123", "displaced", "{\"keep\":true}\n");
  assert.equal(existsSync(target), false);

  const reports = await removeAll(f.ctx, undefined);

  const mine = reports.find((report) => report.path === target);
  assert.notEqual(mine?.state, "refused");
  assert.equal(existsSync(pending), false);
  assert.deepEqual(
    readdirSync(f.home).filter((name) => name.includes(".transaction-")),
    [],
  );
});

test("remove reports a missing MCP target with no pending transaction as ok", async (t) => {
  const f = fixture(t);
  const target = join(f.home, ".claude.json");
  const reports = await removeAll(f.ctx, undefined);
  assert.equal(reports.find((report) => report.path === target)?.state, "ok");
});

test("remove keeps the recovery copy beside settings the engine refuses to rewrite", async (t) => {
  const f = fixture(t);
  const claudeDir = join(f.home, ".claude");
  mkdirSync(claudeDir);
  const settings = join(claudeDir, "settings.json");
  writeFileSync(settings, "{ not json");
  const retained = transactionFixture(claudeDir, settings, "1234-abcd", "committed", "{}\n");

  const reports = await removeAll(f.ctx, undefined);

  assert.equal(reports.some((report) => report.path === settings && report.state === "refused"), true);
  assert.equal(existsSync(retained), true);
});

function profileWithHome(t: test.TestContext, homeSettings: boolean): { f: Fixture; homeFile: string; profileFile: string } {
  const f = fixture(t);
  // `~/.claude.json` makes claude-code detected without creating `~/.claude`.
  writeFileSync(join(f.home, ".claude.json"), "{}\n");
  const ownProfile = join(f.home, "profile");
  mkdirSync(ownProfile);
  writeFileSync(join(ownProfile, ".claude.json"), "{}\n");
  f.ctx.detect.env.CLAUDE_CONFIG_DIR = ownProfile;
  const homeFile = join(f.home, ".claude", "settings.json");
  if (homeSettings) {
    mkdirSync(join(f.home, ".claude"));
    writeFileSync(homeFile, "{}\n");
  }
  return { f, homeFile, profileFile: join(ownProfile, "settings.json") };
}

test("home settings stay a target when CLAUDE_CONFIG_DIR points at a profile", (t) => {
  const { f, homeFile, profileFile } = profileWithHome(t, true);

  const paths = inspectAll(f.ctx, undefined)
    .filter((report) => report.harness === "claude-code" && report.kind === "agent-hooks")
    .map((report) => report.path);

  assert.deepEqual([...paths].sort(), [homeFile, profileFile].sort());
});

test("a missing home .claude adds no target and no refusal under CLAUDE_CONFIG_DIR", (t) => {
  const { f, homeFile, profileFile } = profileWithHome(t, false);

  const reports = inspectAll(f.ctx, undefined).filter((report) => report.harness === "claude-code");

  assert.equal(reports.some((report) => report.path === homeFile), false);
  assert.equal(
    reports.some((report) => report.path === profileFile && report.kind === "agent-hooks"),
    true,
    JSON.stringify(reports.map((report) => [report.kind, report.state, report.path, report.detail])),
  );
});

test("removal also covers home settings when CLAUDE_CONFIG_DIR points at a profile", async (t) => {
  const { f, homeFile } = profileWithHome(t, true);

  const reports = await removeAll(f.ctx, undefined);

  assert.equal(reports.some((report) => report.path === homeFile && report.kind === "agent-hooks"), true);
});

function geminiOnPath(f: Fixture): string {
  const bin = join(f.root, "bin");
  mkdirSync(bin);
  writeFileSync(join(bin, process.platform === "win32" ? "gemini.cmd" : "gemini"), "");
  f.ctx.detect.env.PATH = bin;
  const target = mcpTargets("gemini-cli", f.ctx.detect, [])[0];
  assert.ok(target);
  return target.path;
}

test("a detected harness whose config folder does not exist yet gets no target", async (t) => {
  const f = fixture(t);
  const geminiPath = geminiOnPath(f);

  const gemini = inspectAll(f.ctx, undefined).filter((report) => report.harness === "gemini-cli");

  assert.deepEqual(gemini, []);
  assert.equal((await removeAll(f.ctx, undefined)).some((report) => report.path === geminiPath), false);
});

for (const [profile, folder] of [["antigravity-cli", "config"], ["antigravity-ide", "antigravity"]]) {
  test(`auto setup uses the correct MCP path for a ${profile} profile`, async (t) => {
    const { home, ctx } = fixture(t);
    mkdirSync(join(home, ".gemini", profile), { recursive: true });
    const parent = join(home, ".gemini", folder);
    const path = join(parent, "mcp_config.json");
    const record: ConsentRecord = {
      v: 1, scope: 1, state: "approved", at: ctx.now(), harness_off: [], harness_on: ["antigravity"], shell_hook: false, config_dirs: {},
    };
    const target = { harness: "antigravity", kind: "mcp", path };
    const mcpReport = (reports: ReturnType<typeof inspectAll>) => reports.find((report) => report.path === path);
    const unresolved = { ...target, state: "refused", detail: "parent directory is missing" };
    assert.deepEqual(mcpReport(inspectAll(ctx, record)), unresolved);
    if (profile === "antigravity-ide") {
      assert.deepEqual(mcpReport(await applyAll(ctx, record)), unresolved);
      assert.equal(existsSync(parent), false);
      mkdirSync(parent);
    }
    assert.deepEqual(mcpReport(await applyAll(ctx, record)), { ...target, state: "written" });
  });
}

test("auto-apply keeps an owned OpenCode MCP entry disabled through a rewrite", async (t) => {
  const { ctx } = fixture(t);
  const { path } = mcpTargets("opencode", ctx.detect, [])[0];
  mkdirSync(dirname(path), { recursive: true });
  const record: ConsentRecord = {
    v: 1, scope: 1, state: "approved", at: ctx.now(), harness_off: [], shell_hook: false, config_dirs: {},
  };
  const disabled = { ...toOpencodeEntry(ctx.registration), enabled: false };
  const original = JSON.stringify({ mcp: { rocky: disabled } });
  writeFileSync(path, original);

  assert.deepEqual((await applyAll(ctx, record)).map(({ state }) => state), ["ok"]);
  assert.equal(readFileSync(path, "utf8"), original);
  ctx.registration = { ...ctx.registration, env: { ...ctx.registration.env, ROCKY_TEST_UPDATED: "1" } };
  assert.deepEqual((await applyAll(ctx, record)).map(({ state }) => state), ["written"]);
  assert.deepEqual(JSON.parse(readFileSync(path, "utf8")).mcp.rocky, {
    ...toOpencodeEntry(ctx.registration), enabled: false,
  });
  assert.deepEqual((await applyAll(ctx, record)).map(({ state }) => state), ["ok"]);
});

test("Antigravity still tracks and removes the CLI MCP registration after the IDE appears", async (t) => {
  const { ctx, home, record } = hookFixture(t);
  const [ide, cli] = antigravityMcpPaths(home);
  const other = { command: "keep" };
  const config = JSON.stringify({ mcpServers: { other, rocky: toGeminiEntry(ctx.registration) } });
  mkdirSync(dirname(cli), { recursive: true });
  writeFileSync(cli, config);
  mkdirSync(dirname(ide));
  const emptyIde = JSON.stringify({ mcpServers: { other } });
  writeFileSync(ide, emptyIde);

  const forAntigravity = (reports: ReturnType<typeof inspectAll>) =>
    reports.filter(({ harness }) => harness === "antigravity");
  const current = [{ harness: "antigravity", kind: "mcp", path: cli, state: "ok" }];
  assert.deepEqual(forAntigravity(inspectAll(ctx, record)), current);
  assert.deepEqual(forAntigravity(await applyAll(ctx, record)), current);
  assert.equal(readFileSync(ide, "utf8"), emptyIde);
  assert.ok(readExpected(ctx.rockyHome).files.some(({ path }) => path === cli));

  for (const remove of [() => removeHarness(ctx, record, "antigravity"), () => removeAll(ctx, record)]) {
    for (const path of [ide, cli]) writeFileSync(path, config);
    const removed = forAntigravity(await remove()).filter(({ kind, state }) => kind === "mcp" && state === "written");
    assert.deepEqual(removed.map(({ path }) => path), [ide, cli]);
    for (const path of [ide, cli]) assert.deepEqual(JSON.parse(readFileSync(path, "utf8")), { mcpServers: { other } });
    assert.equal(readExpected(ctx.rockyHome).files.some(({ path }) => path === cli || path === ide), false);
  }
});

test("Antigravity migrates hooks to Desk in place and leaves conflicting workspace hooks read-only", async (t) => {
  const { root, home, ctx } = fixture(t);
  const configDir = join(home, ".gemini", "config");
  const path = join(configDir, "hooks.json");
  const mcpDir = join(home, ".gemini", "antigravity");
  mkdirSync(mcpDir, { recursive: true });
  const mcp = join(mcpDir, "mcp_config.json");
  writeFileSync(mcp, '{ "mcpServers": { /* keep MCP */ "other": { "command": "other" } } }');
  ctx.paths.entryPath = join(root, "rocky", "dist", "index.js");
  mkdirSync(dirname(ctx.paths.entryPath), { recursive: true });
  writeFileSync(ctx.paths.entryPath, "");
  writeFileSync(join(root, "rocky", "package.json"), JSON.stringify({ name: PACKAGE_NAME }));

  const repo = join(root, "repo");
  const subdir = join(repo, "subdir");
  mkdirSync(subdir, { recursive: true });
  mkdirSync(join(repo, ".git"));
  mkdirSync(join(repo, ".agents"));
  const workspace = join(repo, ".agents", "hooks.json");
  const record: ConsentRecord = {
    v: 1, scope: 1, state: "approved", at: ctx.now(), harness_off: [], harness_on: ["antigravity"], shell_hook: false, config_dirs: {},
  };
  const cli = antigravityCliHookCommand(ctx.paths.nodePath, ctx.paths.entryPath);
  const conflict = `{ "workspace": { /* keep workspace */ "Stop": [{ "command": ${JSON.stringify(`${cli} Stop`)} }] } }`;
  const workspaceForeign = '{ "workspace": { "Stop": [{ "command": "foreign" }] } }';
  const cwd = process.cwd();
  try {
    process.chdir(subdir);
    writeFileSync(workspace, conflict);
    assert.ok(inspectAll(ctx, record).some((report) => report.path === path && report.state === "refused"));
    const blocked = (await applyAll(ctx, record)).find((report) => report.path === path);
    assert.equal(blocked?.state, "refused");
    assert.ok(blocked?.detail?.includes(workspace));
    assert.equal(existsSync(path), false);
    assert.equal(readFileSync(workspace, "utf8"), conflict);

    writeFileSync(workspace, workspaceForeign);
    assert.ok((await applyAll(ctx, record)).some((report) => report.path === path && report.state === "written"));
    assert.equal(readFileSync(workspace, "utf8"), workspaceForeign);
  } finally {
    process.chdir(cwd);
  }
  const foreign = `${antigravityCliHookCommand(ctx.paths.nodePath, join(root, "foreign", "dist", "index.js"))} Stop`;
  const hookName = process.platform === "win32" ? "rocky-hook.exe" : "rocky-hook";
  const foreignDeskPath = join(root, "foreign", hookName);
  const foreignDesk = `${deskHookCommandFor(foreignDeskPath, "antigravity", () => true)} Stop`;
  const narrowPath = ["rocky", "PreToolUse", 0];
  assert.equal(editJsoncPathsAtomicSync(path, [
    { path: [...narrowPath, "matcher"], value: "run_command" },
    { path: [...narrowPath, "hooks", 0, "timeout"], value: 2 },
    { path: [...narrowPath, "hooks", 0, "name"], value: "custom-audit" },
    { path: [...narrowPath, "hooks", 0], value: { command: "user-shell-audit" }, insert: true },
    { path: ["rocky", "PostToolUse", 0, "matcher"], value: undefined },
  ]).status, "written");
  assert.equal(inspectAll(ctx, record).find((report) => report.path === path)?.state, "stale");
  const current = readFileSync(path, "utf8")
    .replace(JSON.stringify(`${cli} Stop`), `${JSON.stringify(`${cli} Stop`)} /* keep command */, "timeout": 11`)
    .replace(/"Stop":\s*\[/u, `"Stop": [ /* keep foreign */ { "command": ${JSON.stringify(foreign)} }, { "command": ${JSON.stringify(foreignDesk)} },`);
  writeFileSync(path, current.replace(/\{/, '{\n  "other": { "Stop": [{ "command": "user-hook" }] }, // keep root sibling\n'));
  ctx.paths.deskHookBin = join(root, hookName);
  writeFileSync(ctx.paths.deskHookBin, "");
  const desk = deskHookCommandFor(ctx.paths.deskHookBin, "antigravity");
  assert.ok((await applyAll(ctx, record)).some((report) => report.path === path && report.kind === "desk-hooks"
    && report.state === "written"));
  const installed = readFileSync(path, "utf8");
  for (const fragment of ["keep command", "keep root sibling", "keep foreign", '"timeout": 11',
    JSON.stringify(foreign), JSON.stringify(foreignDesk), "user-hook"]) {
    assert.ok(installed.includes(fragment), fragment);
  }
  for (const event of ["PreToolUse", "PostToolUse", "Stop"]) assert.ok(installed.includes(JSON.stringify(`${desk} ${event}`)));
  const parsed = readJsoncObject(path);
  assert.equal(parsed.status, "valid");
  const hooks = JSON.parse(JSON.stringify(parsed.value.rocky));
  assert.deepEqual(hooks.PreToolUse, [
    { matcher: "run_command", hooks: [{ command: "user-shell-audit" }] },
    { matcher: "*", hooks: [{ type: "command", command: `${desk} PreToolUse`, timeout: 2, name: "custom-audit" }] },
  ]);
  assert.deepEqual(hooks.PostToolUse, [{ hooks: [{ type: "command", command: `${desk} PostToolUse` }] }]);
  assert.ok(readFileSync(mcp, "utf8").includes("/* keep MCP */"));
  assert.ok((await applyAll(ctx, record)).every(({ state }) => state === "ok"));
  assert.equal(readFileSync(path, "utf8"), installed);
  assert.ok((await removeHarness(ctx, record, "antigravity")).some(({ path: target, state }) => target === path && state === "written"));
  const removed = readFileSync(path, "utf8");
  assert.ok(removed.includes(JSON.stringify(foreign)));
  assert.ok(removed.includes(JSON.stringify(foreignDesk)));
  assert.ok(!removed.includes(JSON.stringify(`${desk} Stop`)));
  assert.equal(readFileSync(workspace, "utf8"), workspaceForeign);
});

test("the harness gets its target once its config folder appears", (t) => {
  const f = fixture(t);
  f.ctx.detect.appData = join(f.home, "AppData");
  const geminiPath = geminiOnPath(f);
  mkdirSync(dirname(geminiPath), { recursive: true });

  const gemini = inspectAll(f.ctx, undefined).filter((report) => report.harness === "gemini-cli");

  assert.deepEqual(gemini.map(({ kind, path, state }) => [kind, path, state]), [
    ["agent-hooks", geminiPath, "missing"], ["mcp", geminiPath, "missing"],
  ]);
});

test("Gemini CLI, Desk and removal preserve user settings and comments inside mixed hook groups", async (t) => {
  const { root, home, ctx } = fixture(t);
  const path = join(home, ".gemini", "settings.json");
  mkdirSync(dirname(path));
  const foreignCommand = JSON.stringify(geminiCliHookCommand(ctx.paths.nodePath, join(root, "audit.js")));
  const original = '{\n'
    + '  "mcpServers": { /* keep server */ "user": { "command" : "local-server" } },\n'
    + '  "hooks": {\n'
    + '    "BeforeTool": [{ "matcher": "read_file", "hooks": [\n'
    + `      /* keep matching foreign command */ { "type": "command", "command": ${foreignCommand} },\n`
    + `      { "type": "command", "command": ${JSON.stringify(geminiCliHookCommand(ctx.paths.nodePath, ctx.paths.entryPath))} },\n`
    + '      /* keep foreign hook */ { "type" : "command", "command" : "user-hook" },\n'
    + '    ] }],\n'
    + '    "SessionEnd": [ /* keep event */ { "hooks": [{"command":"bye"}] } ],\n'
    + '  },\n'
    + '  "theme"  : "dark", // keep theme\n'
    + '}\n';
  writeFileSync(path, original);
  const record: ConsentRecord = {
    v: 1, scope: 1, state: "approved", at: ctx.now(), harness_off: [], shell_hook: false, config_dirs: {},
  };
  const preserved = [
    '/* keep server */ "user": { "command" : "local-server" }',
    '/* keep foreign hook */ { "type" : "command", "command" : "user-hook" }',
    `/* keep matching foreign command */ { "type": "command", "command": ${foreignCommand} }`,
    '"SessionEnd": [ /* keep event */ { "hooks": [{"command":"bye"}] } ]',
    '"theme"  : "dark", // keep theme',
  ];
  const commands = () => {
    const raw = readFileSync(path, "utf8");
    for (const fragment of preserved) assert.ok(raw.includes(fragment), fragment);
    const parsed = readJsoncObject(path);
    assert.equal(parsed.status, "valid");
    const hooks = parsed.value.hooks as Record<string, { hooks: { command: string; timeout: number }[] }[]>;
    return Object.entries(hooks).flatMap(([event, groups]) => groups.flatMap(({ hooks }) =>
      hooks.filter(({ command }) => command.endsWith(" gemini-cli") && JSON.stringify(command) !== foreignCommand)
        .map((hook) => ({ event, ...hook }))));
  };
  const events = ["AfterAgent", "AfterTool", "BeforeAgent", "BeforeTool", "SessionStart"];
  const cli = geminiCliHookCommand(ctx.paths.nodePath, ctx.paths.entryPath);
  const cliReport = (await applyAll(ctx, record)).find(({ kind }) => kind === "agent-hooks");
  assert.equal(cliReport?.state, "written", JSON.stringify(cliReport));
  assert.deepEqual(commands().map(({ event }) => event).sort(), events);
  assert.ok(commands().every(({ command, timeout }) => command === cli && timeout === 5000));
  assert.ok(readExpected(ctx.rockyHome).files.find((file) => file.path === path)?.snippets.includes(JSON.stringify(cli)));

  const annotated = readFileSync(path, "utf8")
    .replace(/"matcher"\s*:\s*"\*"/u, '"matcher": "*" /* keep matcher */')
    .replace(/"timeout"\s*:\s*5000/u, '"timeout": 5000 /* keep timeout */');
  assert.match(annotated, /keep matcher/u);
  assert.match(annotated, /keep timeout/u);
  writeFileSync(path, annotated);

  ctx.paths.deskHookBin = join(root, process.platform === "win32" ? "rocky-hook.exe" : "rocky-hook");
  writeFileSync(ctx.paths.deskHookBin, "");
  const desk = deskHookCommandFor(ctx.paths.deskHookBin, "gemini-cli");
  const deskReport = (await applyAll(ctx, record)).find(({ kind }) => kind === "desk-hooks");
  assert.equal(deskReport?.state, "written", JSON.stringify(deskReport));
  assert.deepEqual(commands().map(({ event }) => event).sort(), events);
  assert.ok(commands().every(({ command, timeout }) => command === desk && timeout === 5000));
  const installed = readFileSync(path, "utf8");
  assert.ok(installed.includes('"matcher": "*" /* keep matcher */'));
  assert.ok(installed.includes('"timeout": 5000 /* keep timeout */'));
  assert.ok((await applyAll(ctx, record)).every(({ state }) => state === "ok"));
  assert.equal(readFileSync(path, "utf8"), installed);

  record.harness_off = ["gemini-cli"];
  assert.ok((await removeAll(ctx, record)).some(({ kind, state }) => kind === "desk-hooks" && state === "written"));
  assert.deepEqual(commands(), []);
});

test("Gemini keeps newly verified hook expectations when MCP fails on the same file", async (t) => {
  const { root, home, ctx } = fixture(t);
  const path = join(home, ".gemini", "settings.json");
  mkdirSync(dirname(path));
  const record: ConsentRecord = {
    v: 1, scope: 1, state: "approved", at: ctx.now(), harness_off: [], shell_hook: false, config_dirs: {},
  };
  assert.deepEqual((await applyAll(ctx, record)).map(({ kind, state }) => [kind, state]), [
    ["agent-hooks", "written"], ["mcp", "written"],
  ]);
  const prior = readExpected(ctx.rockyHome).files.find((file) => file.path === path);
  assert.ok(prior);

  assert.equal(editJsoncPathAtomicSync(path, ["mcpServers"], []).status, "written");
  ctx.paths.deskHookBin = join(root, process.platform === "win32" ? "rocky-hook.exe" : "rocky-hook");
  writeFileSync(ctx.paths.deskHookBin, "");
  const snippet = JSON.stringify(deskHookCommandFor(ctx.paths.deskHookBin, "gemini-cli"));
  const reports = await applyAll(ctx, record);
  assert.deepEqual(reports.map(({ kind, path, state }) => [kind, path, state]), [
    ["desk-hooks", path, "written"], ["mcp", path, "error"],
  ]);
  assert.match(reports[1].detail ?? "", /MCP container mcpServers is not an object/u);
  assert.ok(readFileSync(path, "utf8").includes(snippet));
  assert.deepEqual(readExpected(ctx.rockyHome).files, [{ path, snippets: [...prior.snippets, snippet] }]);
});

test("Cursor auto setup updates CLI hooks in place for Desk and preserves foreign JSONC", async (t) => {
  const { root, home, ctx } = fixture(t);
  const dir = join(home, ".cursor");
  const path = join(dir, "hooks.json");
  mkdirSync(dir);
  ctx.paths.entryPath = join(root, "rocky-current", "dist", "index.js");
  const oldEntry = join(root, "rocky-previous", "dist", "index.js");
  for (const entry of [ctx.paths.entryPath, oldEntry]) {
    mkdirSync(dirname(entry), { recursive: true });
    writeFileSync(entry, "");
    writeFileSync(join(dirname(dirname(entry)), "package.json"), JSON.stringify({ name: PACKAGE_NAME }));
  }
  const cli = cursorCliHookCommand(ctx.paths.nodePath, oldEntry);
  const foreign = { command: '"/usr/bin/node" "/opt/tools/audit.js" hook agent-event cursor' };
  writeFileSync(path, `{
    // user root comment
    "hooks": {
      "stop": [
        ${JSON.stringify(foreign)},
        { "command": ${JSON.stringify(cli)} /* preserve command comment */, "timeout": 7 }
      ],
      "afterFileEdit": [{ "command": "user-edit" }] // user event comment
    }
  }`);
  const mcp = join(dir, "mcp.json");
  writeFileSync(mcp, '{ "mcpServers": { /* keep MCP */ "other": { "url": "https://example.invalid" } } }');
  const record: ConsentRecord = {
    v: 1, scope: 1, state: "approved", at: ctx.now(), harness_off: [], harness_on: ["cursor"], shell_hook: false, config_dirs: {},
  };
  assert.deepEqual(inspectAll(ctx, record).map(({ harness, kind, state }) => [harness, kind, state]), [
    ["cursor", "agent-hooks", "stale"], ["cursor", "mcp", "missing"],
  ]);
  assert.ok((await applyAll(ctx, record)).every(({ state }) => state === "written"));
  const readHooks = () => {
    const parsed = readJsoncObject(path);
    assert.equal(parsed.status, "valid");
    assert.equal(parsed.value.version, 1);
    return JSON.parse(JSON.stringify(parsed.value.hooks)) as Record<string, { command: string; timeout?: number }[]>;
  };
  const cliHooks = readHooks();
  assert.deepEqual(cliHooks.stop, [foreign, {
    command: cursorCliHookCommand(ctx.paths.nodePath, ctx.paths.entryPath), timeout: 7,
  }]);
  assert.ok(cliHooks.beforeSubmitPrompt[0].command.endsWith(" hook agent-event cursor beforeSubmitPrompt"));
  ctx.paths.deskHookBin = join(root, process.platform === "win32" ? "rocky-hook.exe" : "rocky-hook");
  writeFileSync(ctx.paths.deskHookBin, "");
  const desk = deskHookCommandFor(ctx.paths.deskHookBin, "cursor");
  const applied = await applyAll(ctx, record);
  assert.equal(applied.find(({ kind }) => kind === "desk-hooks")?.state, "written", JSON.stringify(applied));
  assert.deepEqual(readHooks(), {
    stop: [foreign, { command: desk, timeout: 7 }],
    afterFileEdit: [{ command: "user-edit" }],
    beforeSubmitPrompt: [{ command: `${desk} beforeSubmitPrompt` }],
    preToolUse: [{ command: `${desk} preToolUse` }],
    afterShellExecution: [{ command: desk }],
    postToolUse: [{ command: desk }],
    postToolUseFailure: [{ command: desk }],
  });
  const installed = readFileSync(path, "utf8");
  for (const comment of ["user root comment", "user event comment", "preserve command comment"]) {
    assert.ok(installed.includes(comment));
  }
  assert.ok(readFileSync(mcp, "utf8").includes("/* keep MCP */"));
  assert.ok((await applyAll(ctx, record)).every(({ state }) => state === "ok"));
  assert.equal(readFileSync(path, "utf8"), installed);
  const removed = await removeHarness(ctx, record, "cursor");
  assert.deepEqual(removed.map(({ kind, state }) => [kind, state]), [["desk-hooks", "written"], ["mcp", "written"]]);
  assert.deepEqual(readHooks().stop, [foreign]);
  assert.deepEqual(readHooks().afterFileEdit, [{ command: "user-edit" }]);
  assert.ok(readFileSync(path, "utf8").includes("// user event comment"));
});

test("Copilot auto setup creates a personal hook file, migrates Rocky to Desk and preserves foreign commands", async (t) => {
  const { root, home, ctx } = fixture(t);
  const copilotHome = join(home, "copilot home");
  mkdirSync(copilotHome);
  writeFileSync(join(copilotHome, "config.json"), "{}");
  ctx.detect.env.COPILOT_HOME = copilotHome;
  ctx.paths.entryPath = join(root, "rocky", "dist", "index.js");
  mkdirSync(dirname(ctx.paths.entryPath), { recursive: true });
  writeFileSync(ctx.paths.entryPath, "");
  writeFileSync(join(root, "rocky", "package.json"), JSON.stringify({ name: PACKAGE_NAME }));
  const dir = join(copilotHome, "hooks");
  const path = join(dir, "rocky.json");
  const key = process.platform === "win32" ? "powershell" : "bash";
  const otherKey = key === "bash" ? "powershell" : "bash";
  const events = ["sessionStart", "userPromptSubmitted", "preToolUse", "postToolUse", "postToolUseFailure", "agentStop", "sessionEnd"];
  const record: ConsentRecord = {
    v: 1, scope: 1, state: "approved", at: ctx.now(), harness_off: [], harness_on: ["copilot-cli"], shell_hook: false, config_dirs: {},
  };
  assert.ok(inspectAll(ctx, record).some((report) => report.path === path && report.state === "missing"));
  assert.equal(existsSync(dir), false);
  assert.ok((await applyAll(ctx, record)).some((report) => report.path === path && report.state === "written"));
  const cli = copilotCliHookCommand(ctx.paths.nodePath, ctx.paths.entryPath);
  const config = JSON.parse(readFileSync(path, "utf8"));
  assert.equal(config.version, 1);
  assert.deepEqual(Object.keys(config.hooks).sort(), [...events].sort());
  for (const event of events) {
    assert.deepEqual(config.hooks[event], [{ type: "command", [key]: copilotEventCommand(cli, event) }]);
  }
  config.hooks.sessionStart[0][key] = copilotEventCommand(cli, "sessionStart", false);
  config.hooks.sessionStart[0].command = "foreign-fallback";
  config.hooks.sessionEnd = [
    { type: "command", command: copilotEventCommand(cli, "sessionEnd", false), [otherKey]: "foreign-platform" },
    ...config.hooks.sessionEnd,
  ];
  const foreignCli = {
    [key]: copilotEventCommand(copilotCliHookCommand(ctx.paths.nodePath, join(root, "foreign", "dist", "index.js")), "sessionStart"),
  };
  const hookName = process.platform === "win32" ? "rocky-hook.exe" : "rocky-hook";
  const foreignDesk = {
    [key]: copilotEventCommand(deskHookCommandFor(join(root, "foreign", hookName), "copilot-cli", () => true), "sessionStart"),
  };
  config.hooks.sessionStart.push(foreignCli, foreignDesk);
  writeFileSync(path, JSON.stringify(config));
  ctx.paths.deskHookBin = join(root, hookName);
  writeFileSync(ctx.paths.deskHookBin, "");
  const desk = deskHookCommandFor(ctx.paths.deskHookBin, "copilot-cli");
  const applied = await applyAll(ctx, record);
  assert.ok(applied.some((report) => report.path === path && report.kind === "desk-hooks" && report.state === "written"), JSON.stringify(applied));
  const installed = readFileSync(path, "utf8");
  const installedHooks = JSON.parse(installed).hooks;
  const foreign = [{ type: "command", command: "foreign-fallback" }, foreignCli, foreignDesk];
  assert.deepEqual(installedHooks.sessionStart, [
    { ...foreign[0], [key]: copilotEventCommand(desk, "sessionStart") }, foreignCli, foreignDesk,
  ]);
  const effective = (entry: Record<string, string>, platform: string) => entry[platform] ?? entry.command;
  assert.equal(effective(installedHooks.sessionStart[0], otherKey), effective(config.hooks.sessionStart[0], otherKey));
  assert.equal(effective(installedHooks.sessionStart[0], key), copilotEventCommand(desk, "sessionStart"));
  assert.deepEqual(installedHooks.sessionEnd, [
    { type: "command", command: copilotEventCommand(desk, "sessionEnd"), [otherKey]: "foreign-platform" },
  ]);
  for (const event of events.filter((event) => event !== "sessionStart" && event !== "sessionEnd")) {
    assert.deepEqual(installedHooks[event].at(-1), { type: "command", [key]: copilotEventCommand(desk, event) });
  }
  assert.equal(readExpected(ctx.rockyHome).files.find((file) => file.path === path)?.snippets.length, events.length);
  assert.ok((await applyAll(ctx, record)).every(({ state }) => state === "ok"));
  assert.equal(readFileSync(path, "utf8"), installed);
  assert.ok((await removeHarness(ctx, record, "copilot-cli")).some((report) => report.path === path && report.state === "written"));
  const remaining = JSON.parse(readFileSync(path, "utf8")).hooks;
  assert.deepEqual(remaining.sessionStart, foreign);
  assert.deepEqual(remaining.preToolUse, []);
});

test("Copilot auto setup refuses duplicate repository hooks without editing the repository", async (t) => {
  const { root, home, ctx } = fixture(t);
  ctx.paths.entryPath = fileURLToPath(new URL("../../dist/index.js", import.meta.url));
  mkdirSync(join(home, ".copilot"));
  const repo = join(root, "repo");
  const repoHooks = join(repo, ".github", "hooks");
  const nested = join(repo, "src");
  mkdirSync(join(repo, ".git"), { recursive: true });
  mkdirSync(repoHooks, { recursive: true });
  mkdirSync(nested);
  const path = join(repoHooks, "shared.json");
  const foreign = JSON.stringify({ version: 1, hooks: { SessionStart: [
    { command: "echo /usr/bin/rocky hook agent-event vscode" },
    { command: "rocky hook\nagent-event vscode" },
  ] } });
  writeFileSync(path, foreign);
  const record: ConsentRecord = {
    v: 1, scope: 1, state: "approved", at: ctx.now(), harness_off: [], harness_on: ["copilot-cli"], shell_hook: false, config_dirs: {},
  };
  const cwd = process.cwd();
  try {
    process.chdir(nested);
    assert.equal(inspectAll(ctx, record).find(({ kind }) => kind === "agent-hooks")?.state, "missing");
    const commented = '// Rocky repo hook\n{"version":1,"hooks":{"SessionStart":[{"command":"rocky  hook agent-event vscode"}]}}';
    writeFileSync(path, commented);
    assert.equal(inspectAll(ctx, record).find(({ kind }) => kind === "agent-hooks")?.state, "missing");
    assert.equal(readFileSync(path, "utf8"), commented);
    for (const command of [
      { command: "rocky hook agent-event vscode" },
      { command: "\nrocky hook agent-event vscode\r\n" },
      { command: "rocky  hook\tlisten-event  vscode  --surface local" },
      { exec: "rocky-hook", args: ["desk-hook", "copilot-cli", "sessionStart"] },
      { hooks: [{ command: "rocky hook agent-event vscode" }] },
      { hooks: [{ command: "rocky hook listen-event vscode --surface local" }] },
      { command: "rocky hook listen-event copilot-cli --surface local" },
    ]) {
      const bytes = JSON.stringify({ version: 1, hooks: { SessionStart: [command] } });
      writeFileSync(path, bytes);
      for (const reports of [inspectAll(ctx, record), await applyAll(ctx, record)]) {
        const hook = reports.find(({ kind }) => kind === "agent-hooks");
        assert.equal(hook?.state, "refused");
        assert.ok(hook.detail?.includes(path), hook.detail);
      }
      assert.equal(readFileSync(path, "utf8"), bytes);
    }
    assert.equal(existsSync(join(home, ".copilot", "hooks")), false);
    const disabled = JSON.stringify({ version: 1, disableAllHooks: true, hooks: {
      SessionStart: [{ command: "rocky hook listen-event vscode --surface local" }],
    } });
    writeFileSync(path, disabled);
    assert.equal(inspectAll(ctx, record).find(({ kind }) => kind === "agent-hooks")?.state, "missing");
    assert.equal((await applyAll(ctx, record)).find(({ kind }) => kind === "agent-hooks")?.state, "written");
    assert.equal(readFileSync(path, "utf8"), disabled);
  } finally {
    process.chdir(cwd);
  }
});

test("Copilot setup leaves a disabled personal hook file untouched", async (t) => {
  const { home, ctx } = fixture(t);
  const path = join(home, ".copilot", "hooks", "rocky.json");
  mkdirSync(dirname(path), { recursive: true });
  const bytes = '{ "disableAllHooks": true, "hooks": {} }\n';
  writeFileSync(path, bytes);
  const record: ConsentRecord = {
    v: 1, scope: 1, state: "approved", at: ctx.now(), harness_off: [], harness_on: ["copilot-cli"], shell_hook: false, config_dirs: {},
  };
  for (const reports of [inspectAll(ctx, record), await applyAll(ctx, record)]) {
    const hook = reports.find((report) => report.path === path);
    assert.equal(hook?.state, "refused");
    assert.match(hook.detail ?? "", /disable/u);
  }
  assert.equal(readFileSync(path, "utf8"), bytes);
});

test("setup migrates and deduplicates legacy Copilot hooks from a conflicting repo", async (t) => {
  const { root, home, ctx } = fixture(t);
  const repoA = join(root, "repo-a");
  const repoB = join(root, "repo-b");
  const nested = join(repoB, "src");
  const repoFile = join(repoB, ".github", "hooks", "rocky.json");
  const personalFile = join(home, ".copilot", "hooks", "rocky.json");
  for (const dir of [join(repoA, ".git"), join(repoB, ".git"), nested, dirname(repoFile), join(home, ".copilot")]) {
    mkdirSync(dir, { recursive: true });
  }
  ctx.paths.entryPath = fileURLToPath(new URL("../../dist/index.js", import.meta.url));
  const record: ConsentRecord = {
    v: 1, scope: 1, state: "approved", at: ctx.now(), harness_off: [], harness_on: ["copilot-cli"], shell_hook: false, config_dirs: {},
  };
  const cwd = process.cwd();
  try {
    process.chdir(repoA);
    assert.ok((await applyAll(ctx, record)).some((report) => report.path === personalFile && report.state === "written"));
  } finally {
    process.chdir(cwd);
  }
  const repoArgs = [ctx.paths.entryPath, "hook", "listen-event", "vscode", "--surface", "local"];
  const repoConfig = {
    version: 1,
    hooks: { PreToolUse: [{ hooks: [{ exec: process.execPath, args: repoArgs }] }] },
  };
  const repoBytes = JSON.stringify(repoConfig);
  writeFileSync(repoFile, repoBytes);
  const key = process.platform === "win32" ? "powershell" : "bash";
  const otherKey = key === "powershell" ? "bash" : "powershell";
  const cli = copilotCliHookCommand(ctx.paths.nodePath, ctx.paths.entryPath);
  const foreign = { command: "foreign-hook" };
  const oldCommand = copilotEventCommand(cli, "preToolUse", false);
  const fallback = { command: oldCommand, [otherKey]: "foreign-platform" };
  const oldStart = copilotEventCommand(cli, "sessionStart", false);
  const legacy = { version: 1, hooks: {
    preToolUse: [{ [key]: oldCommand }, fallback, foreign],
    sessionStart: [{ [key]: oldStart }, { command: oldStart }],
  } };
  writeFileSync(personalFile, JSON.stringify(legacy));
  try {
    process.chdir(nested);
    const personalReport = (reports: ReturnType<typeof inspectAll>) => reports.find((report) => report.path === personalFile);
    assert.equal(personalReport(inspectAll(ctx, record))?.state, "stale");
    assert.equal(personalReport(await applyAll(ctx, record))?.state, "written");
    assert.equal(personalReport(await applyAll(ctx, record))?.state, "ok");
  } finally {
    process.chdir(cwd);
  }
  const installed = copilotEventCommand(cli, "preToolUse");
  const installedStart = copilotEventCommand(cli, "sessionStart");
  assert.deepEqual(JSON.parse(readFileSync(personalFile, "utf8")), {
    version: 1, hooks: {
      preToolUse: [{ ...fallback, command: installed }, foreign],
      sessionStart: [{ command: installedStart }],
    },
  });
  assert.deepEqual(readExpected(ctx.rockyHome).files.find((file) => file.path === personalFile)?.snippets,
    [JSON.stringify(installed), JSON.stringify(installedStart)]);
  assert.equal(readFileSync(repoFile, "utf8"), repoBytes);
  const [shell, ...shellArgs] = process.platform === "win32"
    ? ["powershell.exe", "-NoProfile", "-NonInteractive", "-Command", installed] : ["bash", "-c", installed];
  const env = { ...process.env, ROCKY_HOME: ctx.rockyHome, ROCKY_LISTEN_HOSTS: "copilot-cli,vscode" };
  const runHook = (executable: string, args: string[], cwd: string, sessionId: string, toolName = "view") => {
    const input = JSON.stringify({ cwd, sessionId, toolName });
    const result = spawnSync(executable, args, { cwd: repoA, input, env, encoding: "utf8", timeout: 30_000 });
    assert.ifError(result.error);
    assert.equal(result.status, 0, result.stderr);
    return result.stdout.trim();
  };
  const allow = '{"permissionDecision":"allow"}';
  assert.equal(runHook(shell, shellArgs, repoA, "repo-a"), allow);
  assert.equal(runHook(shell, shellArgs, nested, "repo-b"), allow);
  assert.equal(runHook(process.execPath, repoArgs, nested, "repo-b"), "");
  const sessions = (harness: "copilot-cli" | "vscode") => readFileSync(hostEventsPath(harness, ctx.rockyHome), "utf8")
    .trim().split("\n").map((line) => JSON.parse(line).nodeId);
  assert.deepEqual(sessions("copilot-cli"), ["repo-a"]);
  assert.deepEqual(sessions("vscode"), ["repo-b"]);

  const command = cli.replace(/ hook agent-event copilot-cli$/u, "  hook\tlisten-event  vscode  --surface local\r\n");
  const shellConfig = { version: 1, hooks: { PreToolUse: [{ command }] } };
  writeFileSync(repoFile, JSON.stringify(shellConfig));
  assert.equal(runHook(shell, shellArgs, nested, "repo-b-spaced"), allow);
  assert.deepEqual(sessions("copilot-cli"), ["repo-a"]);

  writeFileSync(repoFile, `// Commented JSON\n${JSON.stringify(shellConfig)}`);
  assert.equal(runHook(shell, shellArgs, nested, "repo-b-commented"), allow);
  writeFileSync(repoFile, JSON.stringify({ ...repoConfig, disableAllHooks: true }));
  assert.equal(runHook(shell, shellArgs, nested, "repo-b-disabled"), allow);
  assert.deepEqual(sessions("copilot-cli"), ["repo-a", "repo-b-commented", "repo-b-disabled"]);

  writeFileSync(repoFile, JSON.stringify({ version: 1, hooks: { preToolUse: [
    { matcher: "edit", hooks: [{ exec: process.execPath, args: repoArgs }] },
  ] } }));
  assert.equal(runHook(shell, shellArgs, nested, "repo-b-edit", "edit"), allow);
  assert.equal(runHook(shell, shellArgs, nested, "repo-b-bash", "bash"), allow);
  assert.deepEqual(sessions("copilot-cli"), ["repo-a", "repo-b-commented", "repo-b-disabled", "repo-b-bash"]);
  writeFileSync(repoFile, JSON.stringify({ version: 1, hooks: { agentStop: [{ exec: process.execPath, args: repoArgs }] } }));
  const stopArgs = [ctx.paths.entryPath, "hook", "agent-event", "copilot-cli", "agentStop", "--personal"];
  assert.equal(runHook(process.execPath, stopArgs, nested, "repo-b-stop"), "");
  assert.deepEqual(sessions("copilot-cli"), ["repo-a", "repo-b-commented", "repo-b-disabled", "repo-b-bash"]);

  env.ROCKY_LISTEN_HOSTS = "copilot-cli";
  for (const [session, config] of [["unconsented-exec", repoConfig], ["unconsented-shell", shellConfig]] as const) {
    writeFileSync(repoFile, JSON.stringify(config));
    assert.equal(runHook(shell, shellArgs, nested, session), allow);
    assert.equal(runHook(process.execPath, repoArgs, nested, session), "");
  }
  assert.deepEqual(sessions("copilot-cli"), [
    "repo-a", "repo-b-commented", "repo-b-disabled", "repo-b-bash", "unconsented-exec", "unconsented-shell",
  ]);
  assert.deepEqual(sessions("vscode"), ["repo-b"]);
});

test("ordinary Copilot apply preserves separate hooks and shared POSIX launchers", (t) => {
  const { root } = fixture(t);
  const path = join(root, "rocky.json");
  const windows = copilotCliHookCommand("C:\\node.exe", "C:\\node_modules\\@poggufanz\\rocky-cli\\dist\\index.js");
  const posix = copilotCliHookCommand("/usr/bin/node", "/usr/local/node_modules/@poggufanz/rocky-cli/dist/index.js");
  const event = "sessionStart";
  const oldWindows = copilotEventCommand(windows, event, false);
  const oldBash = copilotEventCommand(posix, event, false);
  const apply = (config: Parameters<typeof copilotHookEdits>[0], command: string) => {
    assert.equal(editJsoncPathsAtomicSync(path, copilotHookEdits(config, command, []).edits).status, "written");
    return JSON.parse(readFileSync(path, "utf8"));
  };
  const config = { version: 1, hooks: { sessionStart: [{ powershell: oldWindows }, { bash: oldBash }] } };
  writeFileSync(path, JSON.stringify(config));
  const afterWindows = apply(config, windows);
  assert.deepEqual(afterWindows.hooks.sessionStart, [{ powershell: copilotEventCommand(windows, event) }, { bash: oldBash }]);
  const afterPosix = apply(afterWindows, posix);
  assert.deepEqual(afterPosix.hooks.sessionStart, [
    { powershell: copilotEventCommand(windows, event) }, { bash: copilotEventCommand(posix, event) },
  ]);
  const shared = { version: 1, hooks: { sessionStart: [{ command: oldBash }] } };
  writeFileSync(path, JSON.stringify(shared));
  const updated = apply(shared, windows);
  assert.deepEqual(updated.hooks.sessionStart, [{ command: oldBash, powershell: copilotEventCommand(windows, event) }]);
  assert.deepEqual(copilotHookEdits(updated, windows, []).edits, []);
});

test("Desk's replay fixtures contain exactly the installed Cursor and Copilot events", (t) => {
  const { root } = fixture(t);
  const bin = join(root, process.platform === "win32" ? "rocky-hook.exe" : "rocky-hook");
  const fixturePath = new URL("../../src/test/fixtures/harnesses/desk-wave2-hook-events.json", import.meta.url);
  const replay = JSON.parse(readFileSync(fixturePath, "utf8")) as Record<"cursor" | "copilot-cli", [string, unknown][]>;
  for (const harness of ["cursor", "copilot-cli"] as const) {
    const command = deskHookCommandFor(bin, harness, () => true);
    const edits = harness === "cursor" ? cursorHookEdits({}, command).edits : copilotHookEdits({}, command, [bin]).edits;
    const file = join(root, `${harness}.json`);
    assert.equal(editJsoncPathsAtomicSync(file, edits).status, "written");
    const hooks = JSON.parse(readFileSync(file, "utf8")).hooks;
    assert.deepEqual(Object.keys(hooks).sort(), replay[harness].map(([event]) => event).sort());
  }
});

test("Linux Copilot conflict migration keeps Bash coverage for macOS", (t) => {
  const { root } = fixture(t);
  const path = join(root, "rocky.json");
  const platform = process.platform;
  const bin = "/tmp/rocky-hook";
  const base = deskHookCommandFor(bin, "copilot-cli", () => true);
  const legacy = copilotEventCommand(base, "sessionStart", false);
  const config = { version: 1, hooks: { sessionStart: [{ linux: legacy }, { bash: legacy }] } };
  writeFileSync(path, JSON.stringify(config));
  let plan: ReturnType<typeof copilotHookEdits>;
  try {
    Object.defineProperty(process, "platform", { value: "linux" });
    plan = copilotHookEdits(config, undefined, [bin], true);
    const mixed = { version: 1, hooks: { sessionStart: [{ linux: legacy, command: "foreign" }, { bash: legacy }] } };
    assert.throws(() => copilotHookEdits(mixed, undefined, [bin], true), /remove platform coverage/u);
  } finally {
    Object.defineProperty(process, "platform", { value: platform });
  }
  assert.equal(editJsoncPathsAtomicSync(path, plan.edits).status, "written");
  assert.deepEqual(JSON.parse(readFileSync(path, "utf8")).hooks.sessionStart, [{ bash: copilotEventCommand(base, "sessionStart") }]);
});

test("Copilot setup reports repository scan errors even when personal hooks are current", async (t) => {
  const { root, home, ctx } = fixture(t);
  ctx.paths.entryPath = fileURLToPath(new URL("../../dist/index.js", import.meta.url));
  const personalFile = join(home, ".copilot", "hooks", "rocky.json");
  mkdirSync(dirname(personalFile), { recursive: true });
  const key = process.platform === "win32" ? "powershell" : "bash";
  const cli = copilotCliHookCommand(ctx.paths.nodePath, ctx.paths.entryPath);
  const bytes = JSON.stringify({ version: 1, hooks: Object.fromEntries(COPILOT_HOOK_EVENTS.map((event) =>
    [event, [{ [key]: copilotEventCommand(cli, event) }]])) });
  writeFileSync(personalFile, bytes);
  const repo = join(root, "repo");
  const hooks = join(repo, ".github", "hooks");
  mkdirSync(join(repo, ".git"), { recursive: true });
  mkdirSync(hooks, { recursive: true });
  const unreadable = join(hooks, "unreadable.json");
  writeFileSync(unreadable, "{}");
  const record: ConsentRecord = {
    v: 1, scope: 1, state: "approved", at: ctx.now(), harness_off: [], harness_on: ["copilot-cli"], shell_hook: false, config_dirs: {},
  };
  const cwd = process.cwd();
  const read = fs.readFileSync;
  try {
    process.chdir(repo);
    assert.equal(inspectAll(ctx, record).find((report) => report.path === personalFile)?.state, "ok");
    const assertScanError = async () => {
      for (const reports of [inspectAll(ctx, record), await applyAll(ctx, record)]) {
        const hook = reports.find((report) => report.path === personalFile);
        assert.equal(hook?.state, "error");
        assert.match(hook.detail ?? "", /Unable to check repository/u);
      }
      assert.equal(readFileSync(personalFile, "utf8"), bytes);
      assert.equal(readExpected(ctx.rockyHome).files.some((file) => file.path === personalFile), false);
    };
    fs.readFileSync = ((...args: Parameters<typeof read>) => {
      if (args[0] === unreadable) throw Object.assign(new Error("Test read failure"), { code: "EACCES" });
      return read(...args);
    }) as typeof read;
    syncBuiltinESMExports();
    await assertScanError();
    writeFileSync(join(hooks, "conflict.json"), '{"hooks":{"preToolUse":[{"command":"rocky hook agent-event vscode"}]}}');
    await assertScanError();
    fs.readFileSync = read;
    syncBuiltinESMExports();
    for (let i = 0; i < 127; i++) writeFileSync(join(hooks, `${i}.json`), "{}");
    await assertScanError();
  } finally {
    fs.readFileSync = read;
    syncBuiltinESMExports();
    process.chdir(cwd);
  }
});

test("a disabled Gemini CLI hook stays disabled when Desk becomes available", async (t) => {
  const { root, home, ctx } = fixture(t);
  const path = join(home, ".gemini", "settings.json");
  mkdirSync(dirname(path));
  const record: ConsentRecord = {
    v: 1, scope: 1, state: "approved", at: ctx.now(), harness_off: [], shell_hook: false, config_dirs: {},
  };
  const cli = geminiCliHookCommand(ctx.paths.nodePath, ctx.paths.entryPath);
  assert.equal((await applyAll(ctx, record)).find(({ kind }) => kind === "agent-hooks")?.state, "written");
  assert.equal(editJsoncPathAtomicSync(path, ["hooksConfig", "disabled"], [cli]).status, "written");
  const before = readFileSync(path, "utf8");

  ctx.paths.deskHookBin = join(root, process.platform === "win32" ? "rocky-hook.exe" : "rocky-hook");
  writeFileSync(ctx.paths.deskHookBin, "");
  for (const result of [inspectAll(ctx, record), await applyAll(ctx, record)]) {
    const report = result.find(({ kind }) => kind === "desk-hooks");
    assert.equal(report?.state, "refused");
    assert.match(report.detail ?? "", /disable/u);
  }
  assert.equal(readFileSync(path, "utf8"), before);
});

test("removeCardData returns zero counts when desk is absent", (t) => {
  const f = fixture(t);
  assert.deepEqual(removeCardData(f.ctx.rockyHome), { removed: 0, errors: 0 });
});

test("removeCardData deletes cards and spool data while keeping other desk files", (t) => {
  const f = fixture(t);
  const desk = join(f.ctx.rockyHome, "desk");
  const cards = join(desk, "cards");
  const spool = join(desk, "spool");
  const bad = join(spool, "bad");
  mkdirSync(cards, { recursive: true });
  mkdirSync(bad, { recursive: true });
  writeFileSync(join(cards, "repo.jsonl"), "{}\n");
  writeFileSync(join(spool, "event.json"), "{}\n");
  writeFileSync(join(bad, "bad.json"), "bad");
  writeFileSync(join(desk, "settings.json"), "{}\n");

  const outcome = removeCardData(f.ctx.rockyHome);

  assert.equal(outcome.errors, 0);
  assert.ok(outcome.removed >= 3);
  assert.equal(existsSync(cards), false);
  assert.equal(existsSync(join(spool, "event.json")), false);
  assert.equal(existsSync(bad), false);
  assert.equal(existsSync(join(desk, "settings.json")), true);
});

test("removeCardData unlinks directory links without deleting their targets", (t) => {
  const f = fixture(t);
  const cards = join(f.ctx.rockyHome, "desk", "cards");
  const outside = join(f.root, "outside-target");
  mkdirSync(cards, { recursive: true });
  mkdirSync(outside, { recursive: true });
  writeFileSync(join(outside, "keep.txt"), "keep");
  try {
    symlinkSync(outside, join(cards, "linked"), process.platform === "win32" ? "junction" : "dir");
  } catch {
    t.skip("the platform cannot create a directory link");
    return;
  }

  const outcome = removeCardData(f.ctx.rockyHome);

  assert.equal(outcome.errors, 0);
  assert.equal(existsSync(cards), false);
  assert.equal(existsSync(join(outside, "keep.txt")), true);
});

test("removeCardData counts errors on unremovable entries without stopping deletion", (t) => {
  const f = fixture(t);
  const desk = join(f.ctx.rockyHome, "desk");
  const cards = join(desk, "cards");
  const spool = join(desk, "spool");
  const bad = join(spool, "bad");
  const dirOne = join(spool, "one.json");
  const dirTwo = join(spool, "two.json");
  mkdirSync(cards, { recursive: true });
  mkdirSync(bad, { recursive: true });
  mkdirSync(dirOne, { recursive: true });
  mkdirSync(dirTwo, { recursive: true });
  writeFileSync(join(dirOne, "keep"), "1");
  writeFileSync(join(cards, "repo.jsonl"), "{}\n");
  writeFileSync(join(spool, "removable.json"), "{}\n");
  writeFileSync(join(bad, "bad.json"), "bad");

  const outcome = removeCardData(f.ctx.rockyHome);

  assert.equal(outcome.errors, 2);
  assert.ok(outcome.removed >= 3);
  assert.equal(existsSync(cards), false);
  assert.equal(existsSync(join(spool, "removable.json")), false);
  assert.equal(existsSync(bad), false);
  assert.equal(existsSync(dirOne), true);
  assert.equal(existsSync(dirTwo), true);
});
