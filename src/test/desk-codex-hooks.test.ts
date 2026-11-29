import assert from "node:assert/strict";
import { mkdirSync, mkdtempSync, realpathSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { test } from "node:test";
import { rockyHookCommand } from "../setup/agent-hooks.js";
import {
  buildCodexDeskHookEntries,
  CODEX_DESK_EVENTS,
  CODEX_DESK_MARKER,
  codexDeskHookCommand,
  isRockyCodexDeskHookCommand,
  mergeCodexDeskHooks,
  removeCodexDeskHooks,
} from "../setup/desk-hooks.js";

const binDir = process.platform === "win32" ? "C:\\Program Files\\Rocky" : "/opt/Rocky Desk";
const binName = process.platform === "win32" ? "rocky-hook.exe" : "rocky-hook";
const deskBin = join(binDir, binName);
const deskCommand = '"' + deskBin + '" desk-hook codex';
const previousDeskCommand = '"' + join(binDir, "previous", binName) + '" desk-hook codex';
const cliCommand = rockyHookCommand("codex");
const description = "Keep my hook settings";

function commandHandler(command: string) {
  return { type: "command", command };
}

function deskGroup(matcher?: string, timeout = 5) {
  return {
    ...(matcher === undefined ? {} : { matcher }),
    hooks: [{ ...commandHandler(deskCommand), timeout, async: true }],
  };
}

const expectedEntries = {
  SessionStart: [deskGroup("*")],
  UserPromptSubmit: [deskGroup()],
  PreToolUse: [deskGroup("*")],
  PermissionRequest: [deskGroup("*")],
  PostToolUse: [deskGroup("*")],
  SubagentStart: [deskGroup("*")],
  SubagentStop: [deskGroup("*")],
  Stop: [deskGroup()],
  Interrupt: [deskGroup(undefined, 3)],
};

test("Codex Desk builds and recognizes the canonical quoted rocky-hook command", () => {
  for (const name of ["rocky-hook", "rocky-hook.exe"]) {
    const bin = join(binDir, name);
    const command = codexDeskHookCommand(bin, (path) => path === bin);
    assert.equal(command, '"' + bin + '" desk-hook codex');
    assert.equal(isRockyCodexDeskHookCommand(command), true);
  }

  for (const foreign of [
    deskBin + " desk-hook codex",
    deskCommand + " extra",
    deskCommand.replace(" codex", " claude-code"),
    '"' + join(binDir, "other") + '" desk-hook codex',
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

test("Codex Desk builds all nine hooks with the matchers accepted by Codex 0.171.0", () => {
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
      PostToolUse: [mixed, { hooks: [previousDesk] }, later],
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
      PostToolUse: [{ ...mixed, hooks: [foreign, foreignCli, override, foreignNode, foreignPackage] }, deskGroup("*"), later],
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
      PreToolUse: [deskGroup("*")],
      Stop: [{ hooks: [foreign, commandHandler(deskCommand), cli, override] }],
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
