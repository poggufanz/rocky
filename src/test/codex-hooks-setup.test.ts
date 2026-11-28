import assert from "node:assert/strict";
import {
  existsSync, lstatSync, mkdirSync, mkdtempSync, readFileSync, realpathSync, rmSync, symlinkSync, writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { join, sep } from "node:path";
import test, { type TestContext } from "node:test";
import { isRockyCodexHookCommand, rockyHookCommand } from "../setup/agent-hooks.js";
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

test("validateCodexHooksRoot rejects unknown top-level keys and malformed hooks", () => {
  assert.deepEqual(validateCodexHooksRoot({ description: "user hooks", hooks: {} }), {});
  assert.equal(validateCodexHooksRoot({ description: "user hooks" }), undefined);
  assert.throws(() => validateCodexHooksRoot({ description: 42, hooks: {} }), /description must be a string/i);
  assert.throws(() => validateCodexHooksRoot({ _managed: true, hooks: {} }), /unsupported top-level/i);
  assert.throws(() => validateCodexHooksRoot({ hooks: { Stop: {} } }), /hook event must be an array/i);
});

test("inspectCodexInlineHooksConflict detects inline hooks and leaves config.toml intact", (t) => {
  const dir = mkdtempSync(join(tmpdir(), "rocky-codex-toml-"));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  const toml = join(dir, "config.toml");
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
  const dir = mkdtempSync(join(tmpdir(), "rocky-codex-toml-"));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  const toml = join(dir, "config.toml");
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
  const dir = mkdtempSync(join(tmpdir(), "rocky-codex-toml-"));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  assert.equal(inspectCodexInlineHooksConflict(dir), "unreadable");
  const toml = join(dir, "config.toml");
  const inlineHooks = "\n[hooks]\n";
  const text = "#".repeat(1024 * 1024 - inlineHooks.length) + inlineHooks;
  writeFileSync(toml, text, "utf8");
  assert.equal(inspectCodexInlineHooksConflict(toml), "conflict");
  writeFileSync(toml, `#${text}`, "utf8");
  assert.equal(inspectCodexInlineHooksConflict(toml), "unreadable");
});

test("inspectCodexInlineHooksConflict refuses a symlink to config.toml", (t) => {
  const dir = mkdtempSync(join(tmpdir(), "rocky-codex-toml-"));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  const toml = join(dir, "linked.toml");
  const link = join(dir, "config.toml");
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

test("Codex inline hooks block install and uninstall and show as a status conflict", async (t) => {
  const target = hooksFixture(t);
  const toml = "[[hooks.Stop]]\n";
  writeFileSync(target.configTomlPath, toml);
  const blocked = await installCodexAgentHooks(target, { command, confirmation: expectNoPrompt(t) });
  assert.equal(blocked.status, "error");
  assert.match(blocked.detail ?? "", /config\.toml/);
  assert.equal(existsSync(target.hooksPath), false);
  assert.equal(codexAgentHooksStatus(target, { command }), "conflict");

  const original = JSON.stringify({ hooks: buildCodexHookEntries(command) });
  writeFileSync(target.hooksPath, original);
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

test("Codex setup refuses a symlinked parent directory", async (t) => {
  if (process.platform !== "win32" && skipIfSymlinkUnavailable(t, "dir")) return;
  const root = hooksFixture(t).codexHome;
  const real = hooksTarget(join(root, "real"));
  mkdirSync(real.codexHome);
  const target = hooksTarget(join(root, "link"));
  symlinkSync(real.codexHome, target.codexHome, process.platform === "win32" ? "junction" : "dir");
  assert.equal((await installCodexAgentHooks(target, { command, confirmation: expectNoPrompt(t) })).status, "error");
  assert.equal(codexAgentHooksStatus(target, { command }), "unreadable");
  assert.equal((await uninstallCodexAgentHooks(target, {})).status, "error");
  assert.equal(existsSync(real.hooksPath), false);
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
