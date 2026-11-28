import assert from "node:assert/strict";
import {
  existsSync, lstatSync, mkdirSync, mkdtempSync, readFileSync, realpathSync, rmSync, symlinkSync, writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { join, sep } from "node:path";
import test, { type TestContext } from "node:test";
import { HOOK_INSTALL_YES_NOTE, setup, type SetupDependencies } from "../commands/setup.js";
import { CLAUDE_CAPTURE_CAPABILITY_NOTICE, isRockyCodexHookCommand, rockyHookCommand } from "../setup/agent-hooks.js";
import { writeConsentRecord } from "../setup/auto/state.js";
import {
  buildCodexHookEntries,
  CODEX_HOOK_TRUST_NOTICE,
  codexAgentHooksStatus,
  defaultCodexHooksTarget,
  inspectCodexInlineHooksConflict,
  installCodexAgentHooks,
  uninstallCodexAgentHooks,
  validateCodexHooksRoot,
} from "../setup/codex-hooks.js";
import { createPlatformServices } from "../setup/platform.js";
import { processRunner } from "../setup/process.js";
import { skipIfSymlinkUnavailable } from "./symlink-capability.js";

const home = process.platform === "win32" ? "C:\\Users\\demo" : "/home/demo";
const command = process.platform === "win32"
  ? '"C:\\Program Files\\nodejs\\node.exe" "C:\\rocky\\dist\\index.js" hook agent-event codex'
  : '"/usr/bin/node" "/opt/rocky/dist/index.js" hook agent-event codex';

test("defaultCodexHooksTarget refuses empty and noncanonical CODEX_HOME overrides", () => {
  assert.deepEqual(defaultCodexHooksTarget(home, { CODEX_HOME: "" }), { status: "refused", reason: "empty" });
  const otherSeparator = sep === "/" ? "\\" : "/";
  for (const configured of [
    "relative/codex",
    `${home}${sep}a${sep}..${sep}.codex`,
    `${home}${sep}.${sep}.codex`,
    `${home}${sep}.codex${sep}`,
    `${home}${otherSeparator}.codex`,
    `${home}${sep}Cafe\u0301`,
  ]) {
    assert.deepEqual(
      defaultCodexHooksTarget(home, { CODEX_HOME: configured }, home),
      { status: "refused", reason: "unusable" },
      configured,
    );
  }
});

test("defaultCodexHooksTarget resolves the default and canonical absolute override", () => {
  const defaultHome = join(home, ".codex");
  assert.deepEqual(defaultCodexHooksTarget(home, {}), {
    status: "resolved",
    target: {
      codexHome: defaultHome,
      hooksPath: join(defaultHome, "hooks.json"),
      configTomlPath: join(defaultHome, "config.toml"),
    },
  });
  const customHome = join(home, "custom codex");
  assert.deepEqual(defaultCodexHooksTarget(home, { CODEX_HOME: customHome }), {
    status: "resolved",
    target: {
      codexHome: customHome,
      hooksPath: join(customHome, "hooks.json"),
      configTomlPath: join(customHome, "config.toml"),
    },
  });
  assert.deepEqual(defaultCodexHooksTarget("relative", {}), { status: "refused", reason: "unusable" });
});

test("defaultCodexHooksTarget requires a drive or UNC share for the Windows fallback", {
  skip: process.platform !== "win32",
}, () => {
  for (const unqualifiedHome of ["\\Users\\demo", "/Users/demo", "C:Users\\demo"]) {
    assert.deepEqual(defaultCodexHooksTarget(unqualifiedHome, {}), { status: "refused", reason: "unusable" });
  }
  const uncHome = "\\\\server\\share\\demo";
  const codexHome = join(uncHome, ".codex");
  assert.deepEqual(defaultCodexHooksTarget(uncHome, {}), {
    status: "resolved",
    target: { codexHome, hooksPath: join(codexHome, "hooks.json"), configTomlPath: join(codexHome, "config.toml") },
  });
});

test("defaultCodexHooksTarget refuses Windows device namespace roots", () => {
  for (const CODEX_HOME of ["\\\\.\\pipe\\", "\\\\?\\GLOBALROOT\\"]) {
    assert.deepEqual(defaultCodexHooksTarget(home, { CODEX_HOME }), { status: "refused", reason: "unusable" });
  }
});

test("validateCodexHooksRoot rejects unknown top-level keys and malformed hooks", () => {
  assert.deepEqual(validateCodexHooksRoot({ description: "user hooks", hooks: {} }), {});
  assert.equal(validateCodexHooksRoot({ description: "user hooks" }), undefined);
  assert.throws(() => validateCodexHooksRoot({ description: 42, hooks: {} }), /description must be a string/i);
  assert.throws(() => validateCodexHooksRoot({ _managed: true, hooks: {} }), /unsupported top-level/i);
  assert.throws(() => validateCodexHooksRoot({ hooks: { Stop: {} } }), /hook event must be an array/i);
});

test("inspectCodexInlineHooksConflict detects inline hooks and leaves config.toml intact", (t) => {
  const toml = hooksFixture(t).configTomlPath;
  assert.equal(inspectCodexInlineHooksConflict(toml), "clear");
  writeFileSync(toml, 'model = "gpt-6.2-astra"\n', "utf8");
  assert.equal(inspectCodexInlineHooksConflict(toml), "clear");
  for (const inlineHooks of ['[hooks]\n', '[[hooks.PostToolUse]]\nmatcher = "^apply_patch$"\n']) {
    writeFileSync(toml, inlineHooks, "utf8");
    assert.equal(inspectCodexInlineHooksConflict(toml), "conflict");
    assert.equal(readFileSync(toml, "utf8"), inlineHooks);
  }
});

test("inspectCodexInlineHooksConflict decodes escapes in TOML basic-string keys", (t) => {
  const toml = hooksFixture(t).configTomlPath;
  const cases = [
    ['["h\\u006foks"]', "conflict"],
    ['[["\\U00000068ooks".PostToolUse]]', "conflict"],
    ['"h\\u006Foks" = { Stop = [] }', "conflict"],
    ['"\\x68ooks".Stop = []', "conflict"],
    ["['h\\u006foks']", "clear"],
    ['["h\\\\u006foks"]', "clear"],
    ['["h\\tooks"]', "clear"],
    ['["\\U00110000"]', "clear"],
    ['["\\uD800"]', "clear"],
  ] as const;
  for (const [config, expected] of cases) {
    writeFileSync(toml, config, "utf8");
    assert.equal(inspectCodexInlineHooksConflict(toml), expected, config);
  }
});

test("inspectCodexInlineHooksConflict refuses non-regular files and files above 1 MiB", (t) => {
  const { codexHome, configTomlPath: toml } = hooksFixture(t);
  assert.equal(inspectCodexInlineHooksConflict(codexHome), "unreadable");
  const inlineHooks = "\n[hooks]\n";
  const text = "#".repeat(1024 * 1024 - inlineHooks.length) + inlineHooks;
  writeFileSync(toml, text, "utf8");
  assert.equal(inspectCodexInlineHooksConflict(toml), "conflict");
  writeFileSync(toml, `#${text}`, "utf8");
  assert.equal(inspectCodexInlineHooksConflict(toml), "unreadable");
});

test("inspectCodexInlineHooksConflict refuses a symlink to config.toml", (t) => {
  const { codexHome, configTomlPath: link } = hooksFixture(t);
  const toml = join(codexHome, "linked.toml");
  writeFileSync(toml, "[hooks]\n", "utf8");
  try {
    symlinkSync(toml, link, "file");
  } catch (error) {
    const { code } = error as NodeJS.ErrnoException;
    if (process.platform !== "win32" || (code !== "EPERM" && code !== "EACCES")) throw error;
    t.skip("File symlink creation requires Windows Developer Mode or elevation");
    return;
  }
  assert.equal(inspectCodexInlineHooksConflict(link), "unreadable");
});

test("buildCodexHookEntries creates exact UserPromptSubmit, PostToolUse, and Stop groups", () => {
  assert.deepEqual(buildCodexHookEntries(command), {
    UserPromptSubmit: [{ hooks: [{ type: "command", command }] }],
    PostToolUse: [{ matcher: "^apply_patch$", hooks: [{ type: "command", command }] }],
    Stop: [{ hooks: [{ type: "command", command }] }],
  });
});

test("isRockyCodexHookCommand recognizes canonical commands across platforms", () => {
  assert.equal(isRockyCodexHookCommand(command), true);
  assert.equal(isRockyCodexHookCommand(rockyHookCommand("codex", "/opt/node", "/opt/rocky v2/index.js")), true);
  assert.equal(isRockyCodexHookCommand(rockyHookCommand("codex", "C:\\node.exe", "C:\\rocky v2\\index.js")), true);
  assert.equal(isRockyCodexHookCommand("rocky hook agent-event codex"), false);
  assert.equal(isRockyCodexHookCommand(`echo ${command}`), false);
  assert.equal(isRockyCodexHookCommand(`${command} extra`), false);
  assert.equal(isRockyCodexHookCommand(command.replace(/codex$/, "claude-code")), false);
});

function hooksTarget(codexHome: string) {
  return { codexHome, hooksPath: join(codexHome, "hooks.json"), configTomlPath: join(codexHome, "config.toml") };
}

function hooksFixture(t: TestContext) {
  const dir = realpathSync.native(mkdtempSync(join(tmpdir(), "rocky-codex-hooks-")));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  return hooksTarget(dir);
}

const confirmInstall = { async confirm() { return true; } };
function expectNoPrompt(t: TestContext) {
  let prompted = false;
  t.after(() => assert.equal(prompted, false, "Unexpected confirmation"));
  return { async confirm() { prompted = true; return false; } };
}

const [, nodePath, entryPath] = /^"([^"]+)" "([^"]+)"/.exec(command)!;
const staleCommand = rockyHookCommand("codex", nodePath, join(home, "old", "index.js"));
const foreignHook = { type: "command", command: "user-hook" };

function setupFixture(t: TestContext) {
  const root = hooksFixture(t).codexHome;
  const target = hooksTarget(join(root, "codex-profile"));
  mkdirSync(target.codexHome, { mode: 0o700 });
  const claudeHome = join(root, ".claude");
  mkdirSync(claudeHome, { mode: 0o700 });
  const settingsPath = join(claudeHome, "settings.json");
  const settings = '{"userSetting":true}\n';
  writeFileSync(settingsPath, settings);

  const env = { CODEX_HOME: target.codexHome };
  const dependencies: SetupDependencies = {
    runner: processRunner,
    platform: createPlatformServices({ home: root, env }),
    adapters: [],
    confirmation: confirmInstall,
    nodePath: process.execPath,
    entryPath: process.execPath,
    rockyHome: join(root, "rocky-state"),
    env,
    isTTY: true,
  };
  return { root, target, settingsPath, settings, dependencies };
}

async function captureSetup(argv: readonly string[], dependencies: SetupDependencies) {
  let stderr = "";
  const write = process.stderr.write;
  process.stderr.write = ((chunk: string | Uint8Array) => {
    stderr += String(chunk);
    return true;
  }) as typeof write;
  try {
    return { code: await setup(argv, dependencies), stderr };
  } finally {
    process.stderr.write = write;
  }
}

test("setup installs only Codex hooks even when CLAUDE_CONFIG_DIR is refused", async (t) => {
  const { root, target, settingsPath, settings, dependencies } = setupFixture(t);
  dependencies.env = { ...dependencies.env, CLAUDE_CONFIG_DIR: "" };

  const { code, stderr } = await captureSetup(["--agent-hooks", "--harness", "codex"], dependencies);
  assert.equal(code, 0, stderr);
  assert.match(stderr, /codex agent hooks: written/);
  assert.ok(stderr.includes(CODEX_HOOK_TRUST_NOTICE), stderr);
  assert.ok(!stderr.includes(CLAUDE_CAPTURE_CAPABILITY_NOTICE), stderr);
  assert.doesNotMatch(stderr, /claude-code settings|CLAUDE_CONFIG_DIR/);
  const { hooks } = JSON.parse(readFileSync(target.hooksPath, "utf8"));
  assert.deepEqual(Object.keys(hooks), ["UserPromptSubmit", "PostToolUse", "Stop"]);
  assert.match(hooks.Stop[0].hooks[0].command, / hook agent-event codex$/);
  assert.equal(readFileSync(settingsPath, "utf8"), settings);
  assert.equal(existsSync(join(root, ".codex")), false);
});

test("setup Codex install with --yes still honors withheld consent", async (t) => {
  const { target, dependencies } = setupFixture(t);
  const prompts: string[] = [];
  dependencies.confirmation = { async confirm(message) { prompts.push(message); return false; } };

  const { code, stderr } = await captureSetup(["--agent-hooks", "--harness", "codex", "--yes"], dependencies);
  assert.deepEqual(prompts, ["Install agent hooks for Codex now?"]);
  assert.equal(stderr.split(HOOK_INSTALL_YES_NOTE).length - 1, 1, stderr);
  assert.equal(code, 1, stderr);
  assert.match(stderr, /codex agent hooks: declined/);
  assert.equal(existsSync(target.hooksPath), false);
});

test("setup removes only Rocky's Codex hooks and preserves config.toml bytes", async (t) => {
  const { target, settingsPath, settings, dependencies } = setupFixture(t);
  const toml = Buffer.from('notify = ["keep"]\r\n');
  const hooks = { Stop: [{ hooks: [foreignHook, { type: "command", command }] }] };
  writeFileSync(target.configTomlPath, toml);
  writeFileSync(target.hooksPath, JSON.stringify({ hooks }));

  const { code, stderr } = await captureSetup(["--remove-agent-hooks", "--harness", "codex"], dependencies);
  assert.equal(code, 0, stderr);
  assert.match(stderr, /codex agent hooks: written/);
  assert.deepEqual(JSON.parse(readFileSync(target.hooksPath, "utf8")), {
    hooks: { Stop: [{ hooks: [foreignHook] }] },
  });
  assert.deepEqual(readFileSync(target.configTomlPath), toml);
  assert.equal(readFileSync(settingsPath, "utf8"), settings);
});

test("Desk consent refusal explains how to remove and verify Codex hooks", async (t) => {
  const { target, dependencies } = setupFixture(t);
  writeConsentRecord(dependencies.rockyHome!, {
    v: 1, scope: 1, state: "approved", at: 1, harness_off: [], shell_hook: true, config_dirs: {},
  });
  const original = JSON.stringify({ hooks: buildCodexHookEntries(command) });
  writeFileSync(target.hooksPath, original);
  dependencies.confirmation = expectNoPrompt(t);

  for (const flags of [["--harness", "codex"], []]) {
    const { code, stderr } = await captureSetup(["--remove-agent-hooks", ...flags], dependencies);
    assert.equal(code, 1, stderr);
    assert.match(stderr, /Use Remove Rocky in the desk app to clear Desk consent\./);
    assert.match(stderr, /Then run rocky setup --remove-agent-hooks --harness codex\./);
    assert.match(stderr, /rocky setup --agent-hooks-status --harness codex reports absent\./);
    assert.doesNotMatch(stderr, /Settings/);
    assert.equal(readFileSync(target.hooksPath, "utf8"), original);
  }

  const claude = await captureSetup(["--remove-agent-hooks", "--harness", "claude-code"], dependencies);
  assert.equal(claude.code, 1, claude.stderr);
  assert.match(claude.stderr, /Turn the harness off in Settings, or remove everything with Remove Rocky\./);
  assert.doesNotMatch(claude.stderr, /--harness codex/);
});

test("unscoped removal reports inline Codex hooks even without hooks.json", async (t) => {
  const { target, dependencies } = setupFixture(t);
  const toml = Buffer.from("[[hooks.Stop]]\r\n");
  writeFileSync(target.configTomlPath, toml);

  const { code, stderr } = await captureSetup(["--remove-agent-hooks"], dependencies);
  assert.equal(code, 1, stderr);
  assert.match(stderr, /codex agent hooks: error/);
  assert.match(stderr, /Codex config\.toml contains inline hooks/);
  assert.equal(existsSync(target.hooksPath), false);
  assert.deepEqual(readFileSync(target.configTomlPath), toml);
});

test("unscoped removal skips a missing Codex home and inspects an existing empty one", async (t) => {
  const { root, target, dependencies } = setupFixture(t);
  const missing = join(root, "missing");
  dependencies.env = { CODEX_HOME: missing };
  const absent = await captureSetup(["--remove-agent-hooks"], dependencies);
  assert.equal(absent.code, 0, absent.stderr);
  assert.match(absent.stderr, /codex agent hooks: absent/);
  assert.equal(existsSync(missing), false);

  dependencies.env = { CODEX_HOME: target.codexHome };
  const empty = await captureSetup(["--remove-agent-hooks"], dependencies);
  assert.equal(empty.code, 0, empty.stderr);
  assert.match(empty.stderr, /codex agent hooks: unchanged/);
  assert.equal(existsSync(target.hooksPath), false);
});

test("unscoped removal reports a refused Codex home", async (t) => {
  const { dependencies } = setupFixture(t);
  dependencies.env = { CODEX_HOME: "" };
  const { code, stderr } = await captureSetup(["--remove-agent-hooks"], dependencies);
  assert.equal(code, 1, stderr);
  assert.match(stderr, /rocky: Setup stopped: CODEX_HOME is set but empty/);
  assert.doesNotMatch(stderr, /codex agent hooks: absent/);
});

test("unscoped removal reports a symlinked Codex home as an error", async (t) => {
  if (process.platform !== "win32" && skipIfSymlinkUnavailable(t, "dir")) return;
  const { root, target, dependencies } = setupFixture(t);
  const link = join(root, "codex-link");
  symlinkSync(target.codexHome, link, process.platform === "win32" ? "junction" : "dir");
  dependencies.env = { CODEX_HOME: link };

  const { code, stderr } = await captureSetup(["--remove-agent-hooks"], dependencies);
  assert.equal(code, 1, stderr);
  assert.match(stderr, /codex agent hooks: error/);
  assert.equal(existsSync(target.hooksPath), false);
});

test("setup reports current Codex hooks after install and absent after uninstall", async (t) => {
  const { dependencies } = setupFixture(t);
  const scoped = ["--harness", "codex"];
  const install = await captureSetup(["--agent-hooks", ...scoped], dependencies);
  assert.equal(install.code, 0, install.stderr);
  const current = await captureSetup(["--agent-hooks-status", ...scoped], dependencies);
  assert.equal(current.code, 0, current.stderr);
  assert.match(current.stderr, /codex agent hooks: current/);
  assert.ok(!current.stderr.includes(CLAUDE_CAPTURE_CAPABILITY_NOTICE), current.stderr);

  const uninstall = await captureSetup(["--remove-agent-hooks", ...scoped], dependencies);
  assert.equal(uninstall.code, 0, uninstall.stderr);
  const absent = await captureSetup(["--agent-hooks-status", ...scoped], dependencies);
  assert.equal(absent.code, 0, absent.stderr);
  assert.match(absent.stderr, /codex agent hooks: absent/);
});

for (const action of ["--agent-hooks-status", "--agent-hooks", "--remove-agent-hooks"]) {
  test(`setup ${action} rejects a mixed supported and unsupported harness selection`, async (t) => {
    const { target, settingsPath, settings, dependencies } = setupFixture(t);
    const toml = Buffer.from('notify = ["keep"]\r\n');
    writeFileSync(target.configTomlPath, toml);
    const { code, stderr } = await captureSetup([action, "--harness", "codex", "--harness", "opencode"], dependencies);

    assert.equal(code, 2, stderr);
    assert.match(stderr, /rocky: .*\bopencode\b/);
    assert.doesNotMatch(stderr, /codex agent hooks:|Codex hooks file:|claude-code settings:/);
    assert.equal(existsSync(target.hooksPath), false);
    assert.deepEqual(readFileSync(target.configTomlPath), toml);
    assert.equal(readFileSync(settingsPath, "utf8"), settings);
  });
}

test("setup scoped to Claude Code leaves Codex hooks alone for every action", async (t) => {
  const { target, dependencies } = setupFixture(t);
  const hooks = JSON.stringify({ hooks: buildCodexHookEntries(command) });
  writeFileSync(target.hooksPath, hooks);

  for (const action of ["--agent-hooks", "--agent-hooks-status", "--remove-agent-hooks"]) {
    const { code, stderr } = await captureSetup([action, "--harness", "claude-code"], dependencies);
    assert.equal(code, 0, stderr);
    assert.doesNotMatch(stderr, /codex agent hooks|codex hooks file|codex config is toml/i);
    assert.equal(readFileSync(target.hooksPath, "utf8"), hooks);
  }
});

test("setup refuses an empty, noncanonical, or missing explicit Codex home before prompting", async (t) => {
  const { root, dependencies } = setupFixture(t);
  dependencies.confirmation = expectNoPrompt(t);
  for (const [CODEX_HOME, message] of [
    ["", /rocky: Setup stopped: CODEX_HOME is set but empty/],
    ["relative", /rocky: Setup stopped: CODEX_HOME must be a normalized absolute directory path/],
    [join(root, "missing"), /rocky: Setup stopped: The CODEX_HOME directory does not exist/],
  ] as const) {
    dependencies.env = { CODEX_HOME };
    const { code, stderr } = await captureSetup(["--agent-hooks", "--harness", "codex"], dependencies);
    assert.equal(code, 1, stderr);
    assert.match(stderr, message);
  }
});

test("Codex install, reinstall, status, and uninstall preserve foreign config", async (t) => {
  const target = hooksFixture(t);
  const toml = 'model = "gpt-6.2-astra"\n';
  const foreign = {
    Stop: [{ matcher: "user", hooks: [foreignHook] }],
    SessionStart: [{ hooks: [foreignHook] }],
  };
  writeFileSync(target.configTomlPath, toml);
  writeFileSync(target.hooksPath, JSON.stringify({
    description: "mine",
    hooks: {
      ...foreign,
      Stop: [{ ...foreign.Stop[0], hooks: [foreignHook, { type: "command", command: staleCommand }] }],
    },
  }));

  const details: string[] = [];
  const prompts: string[] = [];
  const options = {
    nodePath,
    entryPath,
    detail: (message: string) => details.push(message),
    confirmation: { async confirm(message: string) { prompts.push(message); return true; } },
  };
  assert.deepEqual(await installCodexAgentHooks(target, options), { status: "written" });
  const canonical = buildCodexHookEntries(command);
  const expected = {
    description: "mine",
    hooks: { ...foreign, ...canonical, Stop: [...foreign.Stop, ...canonical.Stop] },
  };
  assert.deepEqual(JSON.parse(readFileSync(target.hooksPath, "utf8")), expected);
  assert.equal(readFileSync(target.configTomlPath, "utf8"), toml);
  assert.ok(details.includes(CODEX_HOOK_TRUST_NOTICE));
  const notifyArgs = [nodePath, entryPath, "hook", "agent-event", "codex"].map((arg) => JSON.stringify(arg));
  assert.ok(details.includes(`notify = [${notifyArgs.join(", ")}]`));

  const compact = JSON.stringify(expected);
  writeFileSync(target.hooksPath, compact);
  assert.deepEqual(await installCodexAgentHooks(target, options), { status: "unchanged" });
  assert.deepEqual(prompts, ["Install agent hooks for Codex now?"]);
  assert.equal(readFileSync(target.hooksPath, "utf8"), compact);
  assert.equal(codexAgentHooksStatus(target, options), "current");

  assert.deepEqual(await uninstallCodexAgentHooks(target, options), { status: "written" });
  assert.deepEqual(JSON.parse(readFileSync(target.hooksPath, "utf8")), { description: "mine", hooks: foreign });
  assert.equal(readFileSync(target.configTomlPath, "utf8"), toml);
  assert.equal(codexAgentHooksStatus(target, options), "absent");
  assert.deepEqual(await uninstallCodexAgentHooks(target, options), { status: "unchanged" });
  assert.deepEqual(prompts, ["Install agent hooks for Codex now?"]);
});

test("Codex reinstall preserves a foreign Stop group following Rocky's current group", async (t) => {
  const target = hooksFixture(t);
  const hooks = buildCodexHookEntries(command);
  hooks.Stop.push({ matcher: "later", hooks: [foreignHook] });
  const original = Buffer.from(JSON.stringify({ hooks }, null, "\t") + "\r\n");
  writeFileSync(target.hooksPath, original);

  assert.equal(codexAgentHooksStatus(target, { command }), "current");
  assert.deepEqual(await installCodexAgentHooks(target, { command, confirmation: expectNoPrompt(t) }), { status: "unchanged" });
  assert.deepEqual(readFileSync(target.hooksPath), original);
});

test("Codex updates a stale Rocky group in its original Stop slot", async (t) => {
  const target = hooksFixture(t);
  const hooks = buildCodexHookEntries(staleCommand);
  const before = { matcher: "before", hooks: [foreignHook] };
  const after = { matcher: "after", hooks: [foreignHook] };
  hooks.Stop = [before, ...hooks.Stop, after];
  writeFileSync(target.hooksPath, JSON.stringify({ hooks }));

  assert.equal(codexAgentHooksStatus(target, { command }), "outdated");
  assert.deepEqual(await installCodexAgentHooks(target, { command, confirmation: confirmInstall }), { status: "written" });
  const expected = buildCodexHookEntries(command);
  expected.Stop = [before, ...expected.Stop, after];
  assert.deepEqual(JSON.parse(readFileSync(target.hooksPath, "utf8")), { hooks: expected });
  assert.equal(codexAgentHooksStatus(target, { command }), "current");
});

for (const spelling of ["commandWindows", "command_windows"]) {
  test("Codex keeps foreign Stop handlers with the " + spelling + " override", async (t) => {
    const target = hooksFixture(t);
    const foreign = { hooks: [{ type: "command", command, [spelling]: "my Windows command" }] };
    writeFileSync(target.hooksPath, JSON.stringify({ hooks: { Stop: [foreign] } }));

    assert.equal(codexAgentHooksStatus(target, { command }), "absent");
    assert.deepEqual(await installCodexAgentHooks(target, { command, confirmation: confirmInstall }), { status: "written" });
    assert.equal(codexAgentHooksStatus(target, { command }), "current");
    const expected = buildCodexHookEntries(command);
    expected.Stop.unshift(foreign);
    assert.deepEqual(JSON.parse(readFileSync(target.hooksPath, "utf8")), { hooks: expected });

    assert.deepEqual(await uninstallCodexAgentHooks(target, {}), { status: "written" });
    assert.equal(codexAgentHooksStatus(target, { command }), "absent");
    assert.deepEqual(JSON.parse(readFileSync(target.hooksPath, "utf8")), { hooks: { Stop: [foreign] } });
  });
}

test("Codex status distinguishes stale, partial, mismatched, and stray hooks", async (t) => {
  const target = hooksFixture(t);
  assert.equal(codexAgentHooksStatus(target, { command }), "absent");
  assert.deepEqual(await uninstallCodexAgentHooks(target, {}), { status: "unchanged" });
  const canonical = buildCodexHookEntries(command);
  for (const hooks of [
    buildCodexHookEntries(staleCommand),
    { Stop: canonical.Stop },
    { ...canonical, PostToolUse: [{ matcher: ".*", hooks: [{ type: "command", command }] }] },
    { ...canonical, SessionStart: canonical.Stop },
  ]) {
    writeFileSync(target.hooksPath, JSON.stringify({ hooks }));
    assert.equal(codexAgentHooksStatus(target, { command }), "outdated", JSON.stringify(hooks));
  }
  assert.equal((await installCodexAgentHooks(target, { command, confirmation: confirmInstall })).status, "written");
  assert.equal(codexAgentHooksStatus(target, { command }), "current");
  assert.deepEqual(JSON.parse(readFileSync(target.hooksPath, "utf8")), { hooks: canonical });
});

const codexTrustState = '[hooks.state]\r\n"stop:0:0" = { trusted_hash = "sha256:example", enabled = true }\r\n';

test("Codex trust state allows status, unchanged reinstall, and removal", async (t) => {
  const target = hooksFixture(t);
  assert.deepEqual(await installCodexAgentHooks(target, { command, confirmation: confirmInstall }), { status: "written" });
  const hooks = readFileSync(target.hooksPath);
  const toml = Buffer.from(codexTrustState);
  writeFileSync(target.configTomlPath, toml);
  const options = { command, confirmation: expectNoPrompt(t) };

  assert.equal(codexAgentHooksStatus(target, options), "current");
  assert.deepEqual(await installCodexAgentHooks(target, options), { status: "unchanged" });
  assert.deepEqual(readFileSync(target.hooksPath), hooks);
  assert.deepEqual(await uninstallCodexAgentHooks(target, {}), { status: "written" });
  assert.equal(codexAgentHooksStatus(target, options), "absent");
  assert.deepEqual(readFileSync(target.configTomlPath), toml);
});

test("Inline hooks alongside Codex trust state block status, reinstall, and removal", async (t) => {
  const target = hooksFixture(t);
  const toml = codexTrustState + '[[hooks.PostToolUse]]\r\nmatcher = "^apply_patch$"\r\n';
  writeFileSync(target.configTomlPath, toml);
  const blocked = await installCodexAgentHooks(target, { command, confirmation: expectNoPrompt(t) });
  assert.equal(blocked.status, "error");
  assert.match(blocked.detail ?? "", /config\.toml/);
  assert.equal(existsSync(target.hooksPath), false);
  assert.equal(codexAgentHooksStatus(target, { command }), "conflict");

  const original = JSON.stringify({ hooks: buildCodexHookEntries(command) });
  writeFileSync(target.hooksPath, original);
  assert.equal(codexAgentHooksStatus(target, { command }), "conflict");
  const reinstall = await installCodexAgentHooks(target, { command, confirmation: expectNoPrompt(t) });
  assert.equal(reinstall.status, "error");
  assert.match(reinstall.detail ?? "", /config\.toml contains inline hooks/);
  const removed = await uninstallCodexAgentHooks(target, {});
  assert.equal(removed.status, "error");
  assert.match(removed.detail ?? "", /config\.toml/);
  assert.equal(readFileSync(target.hooksPath, "utf8"), original);
  assert.equal(readFileSync(target.configTomlPath, "utf8"), toml);
});

test("Unreadable Codex config.toml blocks install, uninstall, and status", async (t) => {
  const target = hooksFixture(t);
  mkdirSync(target.configTomlPath);
  const result = await installCodexAgentHooks(target, { command, confirmation: expectNoPrompt(t) });
  assert.equal(result.status, "error");
  assert.match(result.detail ?? "", /config\.toml/);
  assert.equal(codexAgentHooksStatus(target, { command }), "unreadable");
  assert.equal(existsSync(target.hooksPath), false);

  const original = JSON.stringify({ hooks: buildCodexHookEntries(command) });
  writeFileSync(target.hooksPath, original);
  const removed = await uninstallCodexAgentHooks(target, {});
  assert.equal(removed.status, "error");
  assert.match(removed.detail ?? "", /config\.toml/);
  assert.equal(readFileSync(target.hooksPath, "utf8"), original);
});

test("Declining Codex hook installation leaves hooks.json absent", async (t) => {
  const target = hooksFixture(t);
  const options = { command, confirmation: { async confirm() { return false; } } };
  assert.deepEqual(await installCodexAgentHooks(target, options), { status: "declined" });
  assert.equal(existsSync(target.hooksPath), false);
});

test("Codex setup leaves invalid or unsupported hooks.json intact", async (t) => {
  const target = hooksFixture(t);
  const confirmation = expectNoPrompt(t);
  for (const text of [
    '{"_custom": 1, "hooks": {}}',
    '{"description":42,"hooks":{}}',
    '{/* comment */"hooks": {}}',
    '{"hooks": {},}',
  ]) {
    writeFileSync(target.hooksPath, text);
    assert.equal((await installCodexAgentHooks(target, { command, confirmation })).status, "error");
    assert.equal(codexAgentHooksStatus(target, { command }), "unreadable");
    assert.equal((await uninstallCodexAgentHooks(target, {})).status, "error");
    assert.equal(readFileSync(target.hooksPath, "utf8"), text);
  }
});

test("Codex refuses invalid command handlers and missing or invalid handler types before consent", async (t) => {
  const target = hooksFixture(t);
  const confirmation = expectNoPrompt(t);
  for (const handler of [
    { type: "command" },
    { type: "command", command: "" },
    { type: "command", commandWindows: "missing required command" },
    { command: "missing type" },
    { type: 42, command: "invalid type" },
    { type: "unknown", command: "unsupported type" },
  ]) {
    const original = JSON.stringify({ hooks: { Stop: [{ hooks: [handler] }] } });
    writeFileSync(target.hooksPath, original);
    assert.equal((await installCodexAgentHooks(target, { command, confirmation })).status, "error", original);
    assert.equal(codexAgentHooksStatus(target, { command }), "unreadable", original);
    assert.equal((await uninstallCodexAgentHooks(target, {})).status, "error", original);
    assert.equal(readFileSync(target.hooksPath, "utf8"), original);
  }
});

test("Codex install and removal refuse to round foreign MCP hook input numbers", async (t) => {
  const target = hooksFixture(t);
  const confirmation = expectNoPrompt(t);
  const mcpGroup = '{"hooks":[{"type":"mcp_tool","server":"mine","tool":"lookup","input":{"id":9007199254740993}}]}';
  const stale = buildCodexHookEntries(staleCommand);
  const original = JSON.stringify({ hooks: { ...stale, Stop: [...stale.Stop, "mcpGroup"] } })
    .replace('"mcpGroup"', mcpGroup);
  writeFileSync(target.hooksPath, original);

  assert.equal(codexAgentHooksStatus(target, { command }), "outdated");
  for (const result of [
    await installCodexAgentHooks(target, { command, confirmation }),
    await uninstallCodexAgentHooks(target, {}),
  ]) {
    assert.equal(result.status, "error");
    assert.match(result.detail ?? "", /changing an existing JSON number/);
  }
  assert.equal(readFileSync(target.hooksPath, "utf8"), original);
});

test("Codex setup refuses a symlinked hooks.json", async (t) => {
  if (skipIfSymlinkUnavailable(t)) return;
  const target = hooksFixture(t);
  const original = join(target.codexHome, "original.json");
  writeFileSync(original, '{"hooks":{}}');
  symlinkSync(original, target.hooksPath, "file");
  assert.equal((await installCodexAgentHooks(target, { command, confirmation: expectNoPrompt(t) })).status, "error");
  assert.equal(codexAgentHooksStatus(target, { command }), "unreadable");
  assert.equal((await uninstallCodexAgentHooks(target, {})).status, "error");
  assert.equal(lstatSync(target.hooksPath).isSymbolicLink(), true);
  assert.equal(readFileSync(original, "utf8"), '{"hooks":{}}');
});

test("Codex setup refuses a symlinked ancestor before inspecting config.toml", async (t) => {
  if (process.platform !== "win32" && skipIfSymlinkUnavailable(t, "dir")) return;
  const root = hooksFixture(t).codexHome;
  const real = hooksTarget(join(root, "real", "profile"));
  const target = hooksTarget(join(root, "link", "profile"));
  mkdirSync(real.codexHome, { recursive: true });
  symlinkSync(join(root, "real"), join(root, "link"), process.platform === "win32" ? "junction" : "dir");
  const inline = "[[hooks.PostToolUse]]\n";
  writeFileSync(real.configTomlPath, inline);

  assert.equal(inspectCodexInlineHooksConflict(real.configTomlPath), "conflict");
  assert.equal(inspectCodexInlineHooksConflict(target.configTomlPath), "unreadable");
  const installed = await installCodexAgentHooks(target, { command, confirmation: expectNoPrompt(t) });
  assert.equal(installed.status, "error");
  assert.match(installed.detail ?? "", /Unable to inspect Codex config\.toml/);
  assert.equal(codexAgentHooksStatus(target, { command }), "unreadable");
  assert.equal((await uninstallCodexAgentHooks(target, {})).status, "error");
  assert.equal(existsSync(real.hooksPath), false);
  assert.equal(readFileSync(real.configTomlPath, "utf8"), inline);
});

test("Codex install requires an existing private parent directory", async (t) => {
  const target = hooksTarget(join(hooksFixture(t).codexHome, "missing"));
  const result = await installCodexAgentHooks(target, { command, confirmation: expectNoPrompt(t) });
  assert.equal(result.status, "error");
  assert.match(result.detail ?? "", /private (?:directory|ACL)|mode 0700/);
  assert.equal(existsSync(target.codexHome), false);
});

test("Codex setup reports pending transactions without modifying their contents", async (t) => {
  const target = hooksFixture(t);
  const transaction = join(target.codexHome, ".hooks.json.transaction-test");
  mkdirSync(transaction);
  const manifest = join(transaction, "manifest.json");
  const contents = JSON.stringify({ version: 1, state: "prepared", target: target.hooksPath });
  writeFileSync(manifest, contents);
  assert.equal((await installCodexAgentHooks(target, { command, confirmation: expectNoPrompt(t) })).status, "error");
  assert.equal(codexAgentHooksStatus(target, { command }), "unreadable");
  assert.equal((await uninstallCodexAgentHooks(target, {})).status, "error");
  assert.equal(existsSync(target.hooksPath), false);
  assert.equal(readFileSync(manifest, "utf8"), contents);
});

test("Codex install rechecks inline TOML hooks and the JSON schema after confirmation", async (t) => {
  const target = hooksFixture(t);
  for (const [path, text] of [[target.configTomlPath, "[[hooks.Stop]]\n"], [target.hooksPath, '{"_custom":1}']]) {
    const result = await installCodexAgentHooks(target, {
      command,
      confirmation: { async confirm() { writeFileSync(path, text); return true; } },
    });
    assert.equal(result.status, "error");
    assert.equal(readFileSync(path, "utf8"), text);
    rmSync(path);
  }
});

test("Codex install rereads valid edits after consent and refuses a late concurrent change", async (t) => {
  const target = hooksFixture(t);
  const result = await installCodexAgentHooks(target, {
    command,
    confirmation: { async confirm() { writeFileSync(target.hooksPath, '{"description":"after prompt"}'); return true; } },
  });
  assert.equal(result.status, "written");
  assert.equal(JSON.parse(readFileSync(target.hooksPath, "utf8")).description, "after prompt");

  const concurrent = '{"description":"late writer","hooks":{}}';
  const removed = await uninstallCodexAgentHooks(target, {
    beforeWrite: () => writeFileSync(target.hooksPath, concurrent),
  });
  assert.equal(removed.status, "error");
  assert.equal(readFileSync(target.hooksPath, "utf8"), concurrent);
});

for (const [action, mutate] of [["install", installCodexAgentHooks], ["uninstall", uninstallCodexAgentHooks]] as const) {
  test(`Codex ${action} preserves hooks.json if inline hooks appear before the transaction`, async (t) => {
    const target = hooksFixture(t);
    const original = JSON.stringify({ hooks: buildCodexHookEntries(staleCommand) });
    const inline = "[[hooks.Stop]]\n";
    writeFileSync(target.hooksPath, original);
    const result = await mutate(target, {
      command,
      confirmation: confirmInstall,
      beforeWrite: () => writeFileSync(target.configTomlPath, inline),
    });
    assert.equal(result.status, "error");
    assert.equal(readFileSync(target.hooksPath, "utf8"), original);
    assert.equal(readFileSync(target.configTomlPath, "utf8"), inline);
    assert.equal(codexAgentHooksStatus(target, { command }), "conflict");
  });
}
