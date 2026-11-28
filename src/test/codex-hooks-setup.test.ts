import assert from "node:assert/strict";
import { mkdtempSync, readFileSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, sep } from "node:path";
import test from "node:test";
import { isRockyCodexHookCommand, rockyHookCommand } from "../setup/agent-hooks.js";
import {
  buildCodexHookEntries,
  defaultCodexHooksTarget,
  inspectCodexInlineHooksConflict,
  validateCodexHooksRoot,
} from "../setup/codex-hooks.js";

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
