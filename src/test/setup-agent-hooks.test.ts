import test from "node:test";
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import {
  appendFileSync,
  chmodSync,
  existsSync,
  lstatSync,
  mkdirSync,
  mkdtempSync,
  readdirSync,
  readFileSync,
  realpathSync,
  renameSync,
  rmSync,
  statSync,
  symlinkSync,
  writeFileSync,
} from "node:fs";
import { basename, dirname, join, sep } from "node:path";
import { tmpdir } from "node:os";
import {
  buildClaudeHookEntries,
  agentHooksStatus,
  codexConfigSnippet,
  defaultAgentHooksTarget,
  installClaudeAgentHooks,
  mergeClaudeHooks,
  removeAgentEventHooks,
  removeClaudeHooks,
  retainedCopyMatches,
  rockyGateHookCommand,
  rockyHookCommand,
  rockySessionStartHookCommand,
  rockyToolResultHookCommand,
  uninstallClaudeAgentHooks,
} from "../setup/agent-hooks.js";
import { createPlatformServices } from "../setup/platform.js";
import { setup, type SetupDependencies } from "../commands/setup.js";
import { skipIfSymlinkUnavailable } from "./symlink-capability.js";

const LEGACY_CLAUDE_HOOK_COMMAND = "rocky hook agent-event claude-code";

test("rockyHookCommand is absolute, quoted, and never bare rocky", () => {
  const command = rockyHookCommand("claude-code", "/usr/bin/node", "/opt/rocky/dist/index.js");
  assert.equal(command, '"/usr/bin/node" "/opt/rocky/dist/index.js" hook agent-event claude-code');
});

test("rockyHookCommand escapes POSIX metacharacters without changing the suffix", () => {
  const command = rockyHookCommand(
    "claude-code",
    "/opt/Rocky CLI/bin/node!",
    '/opt/Rocky CLI/$dist/rocky"cli/index.js',
  );
  assert.equal(
    command,
    '"/opt/Rocky CLI/bin/node!" "/opt/Rocky CLI/\\$dist/rocky\\"cli/index.js" hook agent-event claude-code',
  );
});

test("POSIX hook command round-trips metacharacters through sh", () => {
  if (process.platform === "win32") return;
  const nodePath = "/tmp/Rocky CLI/node!bin";
  const scriptPath = "/tmp/Rocky CLI/$dist/rocky`cli/quo\"te\\bin/index.js";
  const command = rockyHookCommand("codex", nodePath, scriptPath);
  const result = spawnSync(
    "sh",
    ["-c", `set -- ${command}; printf '%s\\n' "$1" "$2"`],
    { encoding: "utf8" },
  );
  assert.equal(result.status, 0, result.stderr);
  assert.deepEqual(result.stdout.split("\n").slice(0, 2), [nodePath, scriptPath]);
});

test("rockyHookCommand rejects relative, control, and ephemeral paths", () => {
  assert.throws(() => rockyHookCommand("claude-code", "node", "/opt/rocky/index.js"), /absolute/);
  assert.throws(() => rockyHookCommand("claude-code", "/usr/bin/node\n", "/opt/rocky/index.js"), /unsafe/);
  assert.throws(() => rockyHookCommand("claude-code", "/usr/bin/node", "/home/a/.npm/_npx/a/index.js"), /ephemeral/);
});

test("rockySessionStartHookCommand is absolute, quoted, and targets session-start claude-code", () => {
  const command = rockySessionStartHookCommand("/usr/bin/node", "/opt/rocky/dist/index.js");
  assert.equal(command, '"/usr/bin/node" "/opt/rocky/dist/index.js" hook session-start claude-code');
  assert.throws(() => rockySessionStartHookCommand("node", "/opt/rocky/index.js"), /absolute/);
  assert.throws(() => rockySessionStartHookCommand("/usr/bin/node\n", "/opt/rocky/index.js"), /unsafe/);
  assert.throws(() => rockySessionStartHookCommand("/usr/bin/node", "/home/a/.npm/_npx/a/index.js"), /ephemeral/);
});

test("rockyToolResultHookCommand is absolute, quoted, and targets tool-result claude-code", () => {
  const command = rockyToolResultHookCommand("/usr/bin/node", "/opt/rocky/dist/index.js");
  assert.equal(command, '"/usr/bin/node" "/opt/rocky/dist/index.js" hook tool-result claude-code');
  assert.throws(() => rockyToolResultHookCommand("node", "/opt/rocky/index.js"), /absolute/);
  assert.throws(() => rockyToolResultHookCommand("/usr/bin/node\n", "/opt/rocky/index.js"), /unsafe/);
  assert.throws(() => rockyToolResultHookCommand("/usr/bin/node", "/home/a/.npm/_npx/a/index.js"), /ephemeral/);
});

test("buildClaudeHookEntries emits exact five-event shape", () => {
  assert.deepEqual(buildClaudeHookEntries({ agent: "CMD", session: "SESSION-CMD", toolResult: "TOOL-RESULT-CMD" }), {
    SessionStart: [{ hooks: [{ type: "command", command: "SESSION-CMD" }] }],
    UserPromptSubmit: [{ hooks: [{ type: "command", command: "CMD" }] }],
    PostToolUse: [
      {
        matcher: "Edit|Write|MultiEdit|NotebookEdit",
        hooks: [{ type: "command", command: "CMD" }],
      },
      {
        matcher: "Bash|PowerShell",
        hooks: [{ type: "command", command: "TOOL-RESULT-CMD", async: true }],
      },
    ],
    PostToolUseFailure: [{
      matcher: "Bash|PowerShell",
      hooks: [{ type: "command", command: "TOOL-RESULT-CMD", timeout: 5 }],
    }],
    Stop: [{ hooks: [{ type: "command", command: "CMD" }] }],
  });
});

test("mergeClaudeHooks adds PostToolUseFailure and a Bash|PowerShell PostToolUse group with the exact shape", () => {
  const agent = rockyHookCommand("claude-code", "/usr/bin/node", "/opt/rocky/dist/index.js");
  const session = rockySessionStartHookCommand("/usr/bin/node", "/opt/rocky/dist/index.js");
  const toolResult = rockyToolResultHookCommand("/usr/bin/node", "/opt/rocky/dist/index.js");
  const merged = mergeClaudeHooks({}, { agent, session, toolResult, gate: undefined });
  const hooks = merged.hooks as Record<string, unknown[]>;
  assert.deepEqual(hooks.PostToolUse, [
    {
      matcher: "Edit|Write|MultiEdit|NotebookEdit",
      hooks: [{ type: "command", command: agent }],
    },
    {
      matcher: "Bash|PowerShell",
      hooks: [{ type: "command", command: toolResult, async: true }],
    },
  ]);
  assert.deepEqual(hooks.PostToolUseFailure, [
    {
      matcher: "Bash|PowerShell",
      hooks: [{ type: "command", command: toolResult, timeout: 5 }],
    },
  ]);
});

test("mergeClaudeHooks is idempotent and keeps foreign PostToolUse/PostToolUseFailure groups in order", () => {
  const sessionCommand = rockySessionStartHookCommand("/usr/bin/node", "/opt/rocky/dist/index.js");
  const toolResultCommand = rockyToolResultHookCommand("/usr/bin/node", "/opt/rocky/dist/index.js");
  const foreign = {
    keep: { answer: 42 },
    hooks: {
      PostToolUse: [
        { matcher: "Bash", hooks: [{ type: "command", command: "other-tool-1" }] },
        { matcher: "Read", hooks: [{ type: "command", command: "other-tool-2" }] },
      ],
      PostToolUseFailure: [
        { matcher: "Bash", hooks: [{ type: "command", command: "other-fail-1" }] },
        { matcher: "PowerShell", hooks: [{ type: "command", command: "other-fail-2" }] },
      ],
    },
  };
  const commands = {
    agent: LEGACY_CLAUDE_HOOK_COMMAND,
    session: sessionCommand,
    toolResult: toolResultCommand,
    gate: undefined,
  };
  const once = mergeClaudeHooks(structuredClone(foreign), commands);
  const twice = mergeClaudeHooks(structuredClone(once), commands);
  assert.deepEqual(twice, once);
  const hooks = once.hooks as Record<string, unknown[]>;
  assert.deepEqual(hooks.PostToolUse, [
    ...foreign.hooks.PostToolUse,
    { matcher: "Edit|Write|MultiEdit|NotebookEdit", hooks: [{ type: "command", command: LEGACY_CLAUDE_HOOK_COMMAND }] },
    { matcher: "Bash|PowerShell", hooks: [{ type: "command", command: toolResultCommand, async: true }] },
  ]);
  assert.deepEqual(hooks.PostToolUseFailure, [
    ...foreign.hooks.PostToolUseFailure,
    { matcher: "Bash|PowerShell", hooks: [{ type: "command", command: toolResultCommand, timeout: 5 }] },
  ]);
  assert.deepEqual(mergeClaudeHooks({}, { agent: "X", session: "S", toolResult: "T", gate: undefined }), {
    hooks: {
      SessionStart: [{ hooks: [{ type: "command", command: "S" }] }],
      UserPromptSubmit: [{ hooks: [{ type: "command", command: "X" }] }],
      PostToolUse: [
        { matcher: "Edit|Write|MultiEdit|NotebookEdit", hooks: [{ type: "command", command: "X" }] },
        { matcher: "Bash|PowerShell", hooks: [{ type: "command", command: "T", async: true }] },
      ],
      PostToolUseFailure: [{ matcher: "Bash|PowerShell", hooks: [{ type: "command", command: "T", timeout: 5 }] }],
      Stop: [{ hooks: [{ type: "command", command: "X" }] }],
    },
  });
});

test("mergeClaudeHooks keeps foreign nested hooks in mixed groups", () => {
  const sessionCommand = rockySessionStartHookCommand("/usr/bin/node", "/opt/rocky/dist/index.js");
  const toolResultCommand = rockyToolResultHookCommand("/usr/bin/node", "/opt/rocky/dist/index.js");
  const existing = {
    hooks: {
      Stop: [{
        name: "foreign-group",
        hooks: [
          { type: "command", command: LEGACY_CLAUDE_HOOK_COMMAND },
          { type: "command", command: "other-tool" },
        ],
      }],
    },
  };
  const merged = mergeClaudeHooks(existing, {
    agent: LEGACY_CLAUDE_HOOK_COMMAND,
    session: sessionCommand,
    toolResult: toolResultCommand,
    gate: undefined,
  });
  assert.deepEqual((merged.hooks as Record<string, unknown[]>).Stop?.[0], {
    name: "foreign-group",
    hooks: [{ type: "command", command: "other-tool" }],
  });
  assert.notStrictEqual(merged, existing);
  assert.deepEqual(existing.hooks.Stop[0].hooks, [
    { type: "command", command: LEGACY_CLAUDE_HOOK_COMMAND },
    { type: "command", command: "other-tool" },
  ]);
});

test("merge and remove reject malformed hook containers", () => {
  const commands = { agent: "X", session: "S", toolResult: "T", gate: undefined };
  assert.throws(() => mergeClaudeHooks({ hooks: [] }, commands), /hooks/);
  assert.throws(() => mergeClaudeHooks({ hooks: { Stop: {} } }, commands), /array/);
  assert.throws(() => mergeClaudeHooks({ hooks: { Stop: [{ hooks: "bad" }] } }, commands), /array/);
  assert.throws(() => removeClaudeHooks({ hooks: { Stop: null } }), /array/);
});

test("removeClaudeHooks strips only Rocky entries and drops empty containers", () => {
  const sessionCommand = rockySessionStartHookCommand("/usr/bin/node", "/opt/rocky/dist/index.js");
  const toolResultCommand = rockyToolResultHookCommand("/usr/bin/node", "/opt/rocky/dist/index.js");
  const commands = {
    agent: LEGACY_CLAUDE_HOOK_COMMAND,
    session: sessionCommand,
    toolResult: toolResultCommand,
    gate: undefined,
  };
  const foreign = {
    root: true,
    hooks: {
      PostToolUse: [{ matcher: "Bash", hooks: [{ type: "command", command: "other-tool" }] }],
    },
  };
  const merged = mergeClaudeHooks(structuredClone(foreign), commands);
  assert.deepEqual(removeClaudeHooks(merged), foreign);
  assert.deepEqual(removeClaudeHooks(mergeClaudeHooks({}, commands)), {});
});

test("removeClaudeHooks preserves noncanonical or foreign tool-result commands", () => {
  const commands = [
    "rocky hook tool-result claude-code",
    "foreign-tool --label 'hook tool-result claude-code'",
    '"/opt/Rocky\\! CLI/node" "/opt/Rocky\\! CLI/index.js" hook tool-result claude-code',
    '"C:\\Program Files\\%PATH%\\node.exe" "C:\\Rocky\\dist\\index.js" hook tool-result claude-code',
  ];
  for (const command of commands) {
    const foreign = { hooks: { PostToolUseFailure: [{ matcher: "Bash|PowerShell", hooks: [{ type: "command", command, timeout: 5 }] }] } };
    assert.deepEqual(removeClaudeHooks(foreign), foreign, command);
  }
});

test("removeClaudeHooks preserves noncanonical or foreign session-start commands", () => {
  const commands = [
    "rocky hook session-start claude-code",
    "foreign-tool --label 'hook session-start claude-code'",
    '"/opt/Rocky\\! CLI/node" "/opt/Rocky\\! CLI/index.js" hook session-start claude-code',
    '"C:\\Program Files\\%PATH%\\node.exe" "C:\\Rocky\\dist\\index.js" hook session-start claude-code',
  ];
  for (const command of commands) {
    const foreign = { hooks: { SessionStart: [{ hooks: [{ type: "command", command }] }] } };
    assert.deepEqual(removeClaudeHooks(foreign), foreign, command);
  }
});

test("removeClaudeHooks preserves a foreign command that embeds Rocky marker as an argument", () => {
  const foreign = {
    hooks: {
      Stop: [{ hooks: [{ type: "command", command: "foreign-tool --label 'hook agent-event claude-code'" }] }],
    },
  };
  assert.deepEqual(removeClaudeHooks(foreign), foreign);
});

test("removeClaudeHooks preserves parsed but noncanonical or unsafe Windows commands", () => {
  const commands = [
    '"C:\\Program Files\\%PATH%\\node.exe" "C:\\Rocky\\dist\\index.js" hook agent-event claude-code',
    '"C:\\Program Files\\!\\node.exe" "C:\\Rocky\\dist\\index.js" hook agent-event claude-code',
    String.raw`"C:\Program Files\\\"evil\node.exe" "C:\Rocky\dist\index.js" hook agent-event claude-code`,
  ];
  for (const command of commands) {
    const foreign = { hooks: { Stop: [{ hooks: [{ type: "command", command }] }] } };
    assert.deepEqual(removeClaudeHooks(foreign), foreign, command);
  }
});

test("removeClaudeHooks still strips the exact pre-canonical POSIX bang spelling", () => {
  const command = '"/opt/Rocky\\! CLI/node" "/opt/Rocky\\! CLI/index.js" hook agent-event claude-code';
  const existing = { hooks: { Stop: [{ hooks: [{ type: "command", command }] }] } };
  assert.deepEqual(removeClaudeHooks(existing), {});
});

test("removeAgentEventHooks strips canonical, legacy bang, and bare spellings while keeping SessionStart, gate, and foreign", () => {
  const canonical = rockyHookCommand("claude-code", "/usr/bin/node", "/opt/rocky/dist/index.js");
  const legacyBang = '"/opt/Rocky\\! CLI/node" "/opt/Rocky\\! CLI/index.js" hook agent-event claude-code';
  const sessionCommand = rockySessionStartHookCommand("/usr/bin/node", "/opt/rocky/dist/index.js");
  const gateCommand = rockyGateHookCommand("/usr/bin/node", "/opt/rocky/dist/index.js");
  const unsafeWindows = '"C:\\Program Files\\%PATH%\\node.exe" "C:\\Rocky\\dist\\index.js" hook agent-event claude-code';
  const existing = {
    keep: 1,
    hooks: {
      SessionStart: [{ hooks: [{ type: "command", command: sessionCommand }] }],
      UserPromptSubmit: [{ hooks: [{ type: "command", command: canonical }] }],
      PostToolUse: [{ matcher: "Edit|Write|MultiEdit|NotebookEdit", hooks: [{ type: "command", command: legacyBang }] }],
      Stop: [
        { hooks: [{ type: "command", command: LEGACY_CLAUDE_HOOK_COMMAND }] },
        {
          hooks: [
            { type: "command", command: "foreign-tool --label 'hook agent-event claude-code'" },
            { type: "command", command: LEGACY_CLAUDE_HOOK_COMMAND },
            { type: "command", command: unsafeWindows },
          ],
        },
      ],
      PreToolUse: [{ matcher: "Edit|Write|MultiEdit", hooks: [{ type: "command", command: gateCommand }] }],
    },
  };

  assert.deepEqual(removeAgentEventHooks(existing), {
    keep: 1,
    hooks: {
      SessionStart: [{ hooks: [{ type: "command", command: sessionCommand }] }],
      Stop: [
        {
          hooks: [
            { type: "command", command: "foreign-tool --label 'hook agent-event claude-code'" },
            { type: "command", command: unsafeWindows },
          ],
        },
      ],
      PreToolUse: [{ matcher: "Edit|Write|MultiEdit", hooks: [{ type: "command", command: gateCommand }] }],
    },
  });
});

test("removeAgentEventHooks keeps SessionStart and both tool-result groups", () => {
  const agent = rockyHookCommand("claude-code", "/usr/bin/node", "/opt/rocky/dist/index.js");
  const session = rockySessionStartHookCommand("/usr/bin/node", "/opt/rocky/dist/index.js");
  const toolResult = rockyToolResultHookCommand("/usr/bin/node", "/opt/rocky/dist/index.js");
  const gate = rockyGateHookCommand("/usr/bin/node", "/opt/rocky/dist/index.js");
  const merged = mergeClaudeHooks({}, { agent, session, toolResult, gate });
  assert.deepEqual(removeAgentEventHooks(merged), {
    hooks: {
      SessionStart: [{ hooks: [{ type: "command", command: session }] }],
      PostToolUse: [{ matcher: "Bash|PowerShell", hooks: [{ type: "command", command: toolResult, async: true }] }],
      PostToolUseFailure: [{ matcher: "Bash|PowerShell", hooks: [{ type: "command", command: toolResult, timeout: 5 }] }],
      PreToolUse: [{ matcher: "Edit|Write|MultiEdit", hooks: [{ type: "command", command: gate }] }],
    },
  });
});

function fixture(t: test.TestContext): {
  root: string;
  settings: string;
  command: string;
  sessionCommand: string;
  toolResultCommand: string;
} {
  const root = realpathSync(mkdtempSync(join(tmpdir(), "rocky-agent-hooks-")));
  t.after(() => rmSync(root, { recursive: true, force: true }));
  return {
    root,
    settings: join(root, "nested", "claude-settings.json"),
    command: rockyHookCommand("claude-code", process.execPath, process.execPath),
    sessionCommand: rockySessionStartHookCommand(process.execPath, process.execPath),
    toolResultCommand: rockyToolResultHookCommand(process.execPath, process.execPath),
  };
}

// The env objects below are built from scratch on purpose: spreading
// process.env would let the owner's real CLAUDE_CONFIG_DIR decide the answer.

test("defaultAgentHooksTarget: unset CLAUDE_CONFIG_DIR keeps home .claude settings", (t) => {
  const home = fixture(t).root;
  assert.deepEqual(defaultAgentHooksTarget(home, {}, home), {
    status: "resolved",
    target: { settingsPath: join(home, ".claude", "settings.json") },
  });
});

test("defaultAgentHooksTarget: absolute CLAUDE_CONFIG_DIR wins", (t) => {
  const home = fixture(t).root;
  const cfg = fixture(t).root;
  assert.deepEqual(defaultAgentHooksTarget(home, { CLAUDE_CONFIG_DIR: cfg }, home), {
    status: "resolved",
    target: { settingsPath: join(cfg, "settings.json") },
  });
});

test("defaultAgentHooksTarget: empty CLAUDE_CONFIG_DIR is refused", (t) => {
  const home = fixture(t).root;
  assert.deepEqual(defaultAgentHooksTarget(home, { CLAUDE_CONFIG_DIR: "" }, home), {
    status: "refused",
    reason: "empty",
  });
});

test("defaultAgentHooksTarget: relative or trailing-separator CLAUDE_CONFIG_DIR is refused", (t) => {
  const home = fixture(t).root;
  const cfg = fixture(t).root;
  for (const configured of ["cfg", `${cfg}${sep}`]) {
    assert.deepEqual(defaultAgentHooksTarget(home, { CLAUDE_CONFIG_DIR: configured }, home), {
      status: "refused",
      reason: "unusable",
    }, configured);
  }
});

test("defaultAgentHooksTarget: every shape the refusal message names is refused as unusable", (t) => {
  const home = fixture(t).root;
  const cfg = fixture(t).root;
  const shapes: ReadonlyArray<readonly [string, string]> = [
    ["dot segment", `${cfg}${sep}.${sep}profile`],
    ["dot-dot segment", `${cfg}${sep}..${sep}profile`],
    ["doubled separator", `${cfg}${sep}${sep}profile`],
    ["decomposed unicode", `${cfg}${sep}é`],
    ["non-native separator", sep === "\\" ? cfg.replaceAll("\\", "/") : `${cfg}\\profile`],
  ];
  for (const [name, configured] of shapes) {
    assert.deepEqual(defaultAgentHooksTarget(home, { CLAUDE_CONFIG_DIR: configured }, home), {
      status: "refused",
      reason: "unusable",
    }, name);
  }
});

test("missing parent fails before consent or proposed JSON and never mutates filesystem", async (t) => {
  const value = fixture(t);
  const details: string[] = [];
  let prompted = false;
  const result = await installClaudeAgentHooks({ settingsPath: value.settings }, {
    command: value.command,
    detail: (message) => details.push(message),
    confirmation: {
      async confirm() {
        prompted = true;
        return true;
      },
    },
  });
  assert.equal(result.status, "error");
  assert.equal(prompted, false);
  assert.equal(details.length, 0);
  assert.match(result.detail ?? "", /rerun setup/i);
  assert.match(result.detail ?? "", /private directory/i);
  assert.doesNotMatch(result.detail ?? "", /SessionStart|UserPromptSubmit|PostToolUse|Stop/);
  assert.equal(existsSync(dirname(value.settings)), false);
  assert.equal(existsSync(value.settings), false);
});

test("install preserves foreign settings and is unchanged on repeat", async (t) => {
  const value = fixture(t);
  const existing = {
    custom: { keep: true },
    hooks: { OtherEvent: [{ matcher: "foreign", hooks: [{ type: "command", command: "foreign" }] }] },
  };
  mkdirSync(dirname(value.settings), { recursive: true, mode: 0o700 });
  writeFileSync(value.settings, `${JSON.stringify(existing)}\n`);
  const details: string[] = [];
  const confirmation = { async confirm(): Promise<boolean> { return true; } };
  const options = {
    command: value.command,
    sessionCommand: value.sessionCommand,
    toolResultCommand: value.toolResultCommand,
    confirmation,
    detail: (message: string) => details.push(message),
  };
  const first = await installClaudeAgentHooks({ settingsPath: value.settings }, options);
  assert.equal(first.status, "written");
  const bytes = readFileSync(value.settings);
  assert.deepEqual(
    JSON.parse(details[0] ?? "null"),
    buildClaudeHookEntries({ agent: value.command, session: value.sessionCommand, toolResult: value.toolResultCommand }),
  );
  const parsed = JSON.parse(bytes.toString("utf8")) as Record<string, unknown>;
  assert.deepEqual(parsed.custom, existing.custom);
  assert.deepEqual((parsed.hooks as Record<string, unknown>).OtherEvent, existing.hooks.OtherEvent);
  assert.deepEqual(agentHooksStatus({ settingsPath: value.settings }, options), { claudeCode: "installed" });
  if (process.platform !== "win32") {
    assert.equal(statSync(dirname(value.settings)).mode & 0o777, 0o700);
  }

  const second = await installClaudeAgentHooks({ settingsPath: value.settings }, options);
  assert.equal(second.status, "unchanged");
  assert.deepEqual(readFileSync(value.settings), bytes);
  assert.equal(details.length, 2);
});

test("uninstall removes the tool-result groups and drops PostToolUseFailure when nothing foreign remains", async (t) => {
  const value = fixture(t);
  mkdirSync(dirname(value.settings), { recursive: true });
  const foreign = { custom: "keep", hooks: { PostToolUse: [{ matcher: "Bash", hooks: [{ type: "command", command: "foreign" }] }] } };
  writeFileSync(
    value.settings,
    `${JSON.stringify(mergeClaudeHooks(structuredClone(foreign), {
      agent: value.command,
      session: value.sessionCommand,
      toolResult: value.toolResultCommand,
      gate: undefined,
    }))}\n`,
  );
  const options = {
    command: value.command,
    sessionCommand: value.sessionCommand,
    toolResultCommand: value.toolResultCommand,
  };
  const first = await uninstallClaudeAgentHooks({ settingsPath: value.settings }, options);
  assert.equal(first.status, "written");
  const after = JSON.parse(readFileSync(value.settings, "utf8")) as { hooks: Record<string, unknown> };
  assert.equal(after.hooks.PostToolUseFailure, undefined);
  assert.deepEqual(after, foreign);
  const bytes = readFileSync(value.settings);
  const second = await uninstallClaudeAgentHooks({ settingsPath: value.settings }, options);
  assert.equal(second.status, "unchanged");
  assert.deepEqual(readFileSync(value.settings), bytes);
});

test("retainedCopyMatches: identical bytes true, different bytes false, missing file false", (t) => {
  const { root } = fixture(t);
  const copy = join(root, "copy.json");
  const bytes = Buffer.from('{"foreign":true}\n', "utf8");
  writeFileSync(copy, bytes);

  assert.equal(retainedCopyMatches(copy, bytes), true);
  assert.equal(retainedCopyMatches(copy, Buffer.from('{"foreign":false}\n', "utf8")), false);
  assert.equal(retainedCopyMatches(copy, Buffer.concat([bytes, Buffer.from("\n")])), false);
  assert.equal(retainedCopyMatches(join(root, "absent.json"), bytes), false);
  // A path that cannot be read as a file is a read error, so it also reports false.
  assert.equal(retainedCopyMatches(root, bytes), false);
});

function retainedTransactions(settingsPath: string): string[] {
  return readdirSync(dirname(settingsPath))
    .filter((name) => name.startsWith(`.${basename(settingsPath)}.transaction-`));
}

test("agent hooks: reinstall over existing settings reports no retained copy", async (t) => {
  const value = fixture(t);
  const settings = join(dirname(value.settings), "settings.json");
  const existing = { custom: { keep: true } };
  mkdirSync(dirname(settings), { recursive: true, mode: 0o700 });
  writeFileSync(settings, `${JSON.stringify(existing)}\n`);
  const options = {
    command: value.command,
    confirmation: { async confirm(): Promise<boolean> { return true; } },
    detail: () => undefined,
  };

  const installed = await installClaudeAgentHooks({ settingsPath: settings }, options);
  assert.equal(installed.status, "written");
  assert.equal(installed.detail, undefined);
  assert.deepEqual((JSON.parse(readFileSync(settings, "utf8")) as Record<string, unknown>).custom, existing.custom);
  const installedBytes = readFileSync(settings);

  // The copy is not reported, but it is still kept: one transaction directory
  // stays beside the file after a second write, older ones pruned, and it holds
  // the bytes the second write replaced.
  const removed = await uninstallClaudeAgentHooks({ settingsPath: settings }, options);
  assert.equal(removed.status, "written");
  assert.equal(removed.detail, undefined);
  const kept = retainedTransactions(settings);
  assert.equal(kept.length, 1);
  assert.deepEqual(readFileSync(join(dirname(settings), kept[0], "displaced")), installedBytes);
});

test("writeMutation reports the retained copy when it changed after the write", async (t) => {
  const value = fixture(t);
  const settings = join(dirname(value.settings), "settings.json");
  mkdirSync(dirname(settings), { recursive: true, mode: 0o700 });
  writeFileSync(settings, `${JSON.stringify({ custom: { keep: true } })}\n`);
  const retained: string[] = [];

  const result = await installClaudeAgentHooks({ settingsPath: settings }, {
    command: value.command,
    confirmation: { async confirm(): Promise<boolean> { return true; } },
    detail: () => undefined,
    // Alter the retained copy once the write has landed. Its bytes then differ
    // from what setup read, so the report must appear.
    afterWrite: (recoveryPath) => {
      if (recoveryPath === undefined) return;
      retained.push(recoveryPath);
      appendFileSync(recoveryPath, "\n");
    },
  });

  assert.equal(retained.length, 1, "the write must leave a retained copy for the seam to alter");
  assert.equal(result.status, "written");
  assert.match(result.detail ?? "", /previous config retained; manual recovery: /);
  assert.ok(result.detail?.startsWith("Claude Code agent hooks "), result.detail);
  assert.ok(result.detail?.endsWith(retained[0]), result.detail);
});

test("malformed settings are unreadable before consent and never overwritten", async (t) => {
  const value = fixture(t);
  mkdirSync(dirname(value.settings), { recursive: true });
  writeFileSync(value.settings, JSON.stringify({ hooks: { Stop: {} }, secret: "must-stay" }));
  let prompted = false;
  const result = await installClaudeAgentHooks({ settingsPath: value.settings }, {
    command: value.command,
    confirmation: { async confirm(): Promise<boolean> { prompted = true; return true; } },
  });
  assert.equal(result.status, "error");
  assert.equal(prompted, false);
  assert.match(result.detail ?? "", /cannot complete/);
  assert.match(readFileSync(value.settings, "utf8"), /must-stay/);
  assert.deepEqual(agentHooksStatus({ settingsPath: value.settings }, { command: value.command }), { claudeCode: "unreadable" });
});

test("consent re-read preserves a config change made while prompt is open", async (t) => {
  const value = fixture(t);
  mkdirSync(dirname(value.settings), { recursive: true, mode: 0o700 });
  const lateForeign = { whilePrompt: true };
  const result = await installClaudeAgentHooks({ settingsPath: value.settings }, {
    command: value.command,
    confirmation: {
      async confirm(): Promise<boolean> {
        mkdirSync(dirname(value.settings), { recursive: true });
        writeFileSync(value.settings, `${JSON.stringify(lateForeign)}\n`);
        return true;
      },
    },
  });
  assert.equal(result.status, "written");
  assert.deepEqual((JSON.parse(readFileSync(value.settings, "utf8")) as Record<string, unknown>).whilePrompt, true);
});

test("authorized install creates missing settings in an existing parent and CAS refuses a late write race", async (t) => {
  const value = fixture(t);
  mkdirSync(dirname(value.settings), { recursive: true, mode: 0o700 });
  const result = await installClaudeAgentHooks({ settingsPath: value.settings }, {
    command: value.command,
    confirmation: { async confirm(): Promise<boolean> { return true; } },
  });
  assert.equal(result.status, "written");
  assert.equal(existsSync(dirname(value.settings)), true);
  if (process.platform !== "win32") {
    assert.equal(statSync(dirname(value.settings)).mode & 0o777, 0o700);
  }

  const before = readFileSync(value.settings);
  const race = await installClaudeAgentHooks({ settingsPath: value.settings }, {
    command: `${value.command} changed`,
    confirmation: { async confirm(): Promise<boolean> { return true; } },
    beforeWrite: () => writeFileSync(value.settings, `${JSON.stringify({ concurrent: true })}\n`),
  });
  assert.equal(race.status, "error");
  assert.notDeepEqual(readFileSync(value.settings), before);
  assert.deepEqual(JSON.parse(readFileSync(value.settings, "utf8")), { concurrent: true });
});

test("same-byte same-mode inode replacement is a CAS change, not a successful write", async (t) => {
  const value = fixture(t);
  mkdirSync(dirname(value.settings), { recursive: true });
  const originalBytes = Buffer.from('{"foreign":true}\n', "utf8");
  writeFileSync(value.settings, originalBytes, { mode: 0o640 });
  chmodSync(value.settings, 0o640);
  const replacement = join(value.root, "replacement.json");
  const result = await installClaudeAgentHooks({ settingsPath: value.settings }, {
    command: `${value.command} replacement`,
    confirmation: { async confirm(): Promise<boolean> { return true; } },
    beforeWrite: () => {
      writeFileSync(replacement, originalBytes, { mode: 0o640 });
      chmodSync(replacement, 0o640);
      renameSync(replacement, value.settings);
    },
  });
  assert.equal(result.status, "error");
  assert.deepEqual(readFileSync(value.settings), originalBytes);
  if (process.platform !== "win32") {
    assert.equal(lstatSync(value.settings).mode & 0o777, 0o640);
  }
});

test("Windows hook paths double a trailing backslash before closing quote", () => {
  const command = rockyHookCommand(
    "claude-code",
    "C:\\Program Files\\node.exe",
    "C:\\Rocky CLI\\",
  );
  assert.equal(
    command,
    '"C:\\Program Files\\node.exe" "C:\\Rocky CLI\\\\" hook agent-event claude-code',
  );
});

test("pending transactions, symlink targets, and symlink parents fail closed", async (t) => {
  if (skipIfSymlinkUnavailable(t)) return;
  const value = fixture(t);
  mkdirSync(dirname(value.settings), { recursive: true });
  const transaction = join(dirname(value.settings), `.${basename(value.settings)}.transaction-test`);
  mkdirSync(transaction);
  writeFileSync(join(transaction, "manifest.json"), JSON.stringify({ version: 1, state: "prepared", target: value.settings }));
  const pending = await uninstallClaudeAgentHooks({ settingsPath: value.settings }, { command: value.command });
  assert.equal(pending.status, "error");
  rmSync(transaction, { recursive: true, force: true });

  const target = join(value.root, "target.json");
  writeFileSync(target, "{}");
  const link = join(value.root, "link.json");
  symlinkSync(target, link);
  assert.equal((await uninstallClaudeAgentHooks({ settingsPath: link }, { command: value.command })).status, "error");

  const realParent = join(value.root, "real-parent");
  mkdirSync(realParent);
  const parentLink = join(value.root, "parent-link");
  symlinkSync(realParent, parentLink);
  assert.equal((await uninstallClaudeAgentHooks({ settingsPath: join(parentLink, "settings.json") }, { command: value.command })).status, "error");
  assert.equal(lstatSync(link).isSymbolicLink(), true);
});

test("non-regular targets and parent components fail closed", async (t) => {
  const value = fixture(t);
  mkdirSync(dirname(value.settings), { recursive: true });
  mkdirSync(value.settings);
  assert.equal(
    (await installClaudeAgentHooks({ settingsPath: value.settings }, {
      command: value.command,
      confirmation: { async confirm(): Promise<boolean> { return true; } },
    })).status,
    "error",
  );
  rmSync(value.settings, { recursive: true, force: true });

  const parentFile = join(value.root, "parent-file");
  writeFileSync(parentFile, "not a directory");
  const child = join(parentFile, "settings.json");
  assert.equal(
    (await installClaudeAgentHooks({ settingsPath: child }, {
      command: value.command,
      confirmation: { async confirm(): Promise<boolean> { return true; } },
    })).status,
    "error",
  );
  assert.equal(existsSync(child), false);
});

test("status is absent for partial, stale, duplicate, or unknown owned markers", (t) => {
  const value = fixture(t);
  mkdirSync(dirname(value.settings), { recursive: true });
  const write = (config: Record<string, unknown>) => writeFileSync(value.settings, `${JSON.stringify(config)}\n`);
  const command = value.command;
  const sessionCommand = value.sessionCommand;
  const toolResultCommand = value.toolResultCommand;
  const commands = { agent: command, session: sessionCommand, toolResult: toolResultCommand, gate: undefined };
  const statusOptions = { command, sessionCommand, toolResultCommand };
  const complete = mergeClaudeHooks({}, commands);
  write(complete);
  assert.deepEqual(agentHooksStatus({ settingsPath: value.settings }, statusOptions), { claudeCode: "installed" });
  const hooks = complete.hooks as Record<string, unknown[]>;
  hooks.Stop = [...hooks.Stop, ...hooks.Stop];
  write(complete);
  assert.deepEqual(agentHooksStatus({ settingsPath: value.settings }, statusOptions), { claudeCode: "absent" });
  const stale = mergeClaudeHooks({}, commands);
  (stale.hooks as Record<string, unknown[]>).Stop = [{ hooks: [{ type: "command", command: "old hook agent-event claude-code" }] }];
  write(stale);
  assert.deepEqual(agentHooksStatus({ settingsPath: value.settings }, statusOptions), { claudeCode: "absent" });
  const unknown = mergeClaudeHooks({}, commands);
  (unknown.hooks as Record<string, unknown[]>).OtherEvent = [{ hooks: [{ type: "command", command }] }];
  write(unknown);
  assert.deepEqual(agentHooksStatus({ settingsPath: value.settings }, statusOptions), { claudeCode: "absent" });
  const sessionWithMatcher = mergeClaudeHooks({}, commands);
  (sessionWithMatcher.hooks as Record<string, unknown[]>).SessionStart = [{
    matcher: "startup",
    hooks: [{ type: "command", command: sessionCommand }],
  }];
  write(sessionWithMatcher);
  assert.deepEqual(agentHooksStatus({ settingsPath: value.settings }, statusOptions), { claudeCode: "absent" });
  const sessionAsync = mergeClaudeHooks({}, commands);
  (sessionAsync.hooks as Record<string, unknown[]>).SessionStart = [{
    hooks: [{ type: "command", command: sessionCommand, async: true }],
  }];
  write(sessionAsync);
  assert.deepEqual(agentHooksStatus({ settingsPath: value.settings }, statusOptions), { claudeCode: "absent" });
  t.after(() => rmSync(value.root, { recursive: true, force: true }));
});

test("agentHooksStatus is installed for a fresh merge and absent when the tool-result groups are missing or have a wrong matcher, timeout, or async flag", (t) => {
  const value = fixture(t);
  mkdirSync(dirname(value.settings), { recursive: true });
  const write = (config: Record<string, unknown>) => writeFileSync(value.settings, `${JSON.stringify(config)}\n`);
  const commands = {
    agent: value.command,
    session: value.sessionCommand,
    toolResult: value.toolResultCommand,
    gate: undefined,
  };
  const statusOptions = {
    command: value.command,
    sessionCommand: value.sessionCommand,
    toolResultCommand: value.toolResultCommand,
  };

  write(mergeClaudeHooks({}, commands));
  assert.deepEqual(agentHooksStatus({ settingsPath: value.settings }, statusOptions), { claudeCode: "installed" });

  const cases: ReadonlyArray<readonly [string, (hooks: Record<string, unknown[]>) => void]> = [
    ["missing PostToolUseFailure", (hooks) => { delete hooks.PostToolUseFailure; }],
    ["missing PostToolUse tool-result group", (hooks) => { hooks.PostToolUse = hooks.PostToolUse.slice(0, 1); }],
    ["reversed PostToolUse group order", (hooks) => { hooks.PostToolUse = [...hooks.PostToolUse].reverse(); }],
    ["PostToolUse tool-result wrong matcher", (hooks) => {
      hooks.PostToolUse = [
        hooks.PostToolUse[0],
        { matcher: "Bash", hooks: [{ type: "command", command: value.toolResultCommand, async: true }] },
      ];
    }],
    ["PostToolUse tool-result missing async", (hooks) => {
      hooks.PostToolUse = [
        hooks.PostToolUse[0],
        { matcher: "Bash|PowerShell", hooks: [{ type: "command", command: value.toolResultCommand }] },
      ];
    }],
    ["PostToolUse tool-result async false", (hooks) => {
      hooks.PostToolUse = [
        hooks.PostToolUse[0],
        { matcher: "Bash|PowerShell", hooks: [{ type: "command", command: value.toolResultCommand, async: false }] },
      ];
    }],
    ["PostToolUse tool-result unexpected timeout", (hooks) => {
      hooks.PostToolUse = [
        hooks.PostToolUse[0],
        { matcher: "Bash|PowerShell", hooks: [{ type: "command", command: value.toolResultCommand, async: true, timeout: 5 }] },
      ];
    }],
    ["PostToolUseFailure wrong matcher", (hooks) => {
      hooks.PostToolUseFailure = [
        { matcher: "Bash", hooks: [{ type: "command", command: value.toolResultCommand, timeout: 5 }] },
      ];
    }],
    ["PostToolUseFailure missing timeout", (hooks) => {
      hooks.PostToolUseFailure = [
        { matcher: "Bash|PowerShell", hooks: [{ type: "command", command: value.toolResultCommand }] },
      ];
    }],
    ["PostToolUseFailure wrong timeout", (hooks) => {
      hooks.PostToolUseFailure = [
        { matcher: "Bash|PowerShell", hooks: [{ type: "command", command: value.toolResultCommand, timeout: 10 }] },
      ];
    }],
    ["PostToolUseFailure async true", (hooks) => {
      hooks.PostToolUseFailure = [
        { matcher: "Bash|PowerShell", hooks: [{ type: "command", command: value.toolResultCommand, timeout: 5, async: true }] },
      ];
    }],
  ];

  for (const [name, mutate] of cases) {
    const config = mergeClaudeHooks({}, commands);
    mutate(config.hooks as Record<string, unknown[]>);
    write(config);
    assert.deepEqual(
      agentHooksStatus({ settingsPath: value.settings }, statusOptions),
      { claudeCode: "absent" },
      name,
    );
  }
});

test("dedicated setup branch installs only Claude hooks and never invokes MCP adapters", async (t) => {
  const value = fixture(t);
  mkdirSync(join(value.root, ".claude"), { mode: 0o700 });
  const calls: string[] = [];
  const dependencies: SetupDependencies = {
    runner: { async run() { throw new Error("MCP runner must not run"); }, async openSession() { throw new Error("MCP session must not open"); } },
    platform: createPlatformServices({
      platform: "linux",
      home: value.root,
      env: { PATH: "/tools" },
      isWsl: false,
      fileExists: (path) => path === process.execPath,
    }),
    adapters: [{
      id: "codex",
      async inspect() { calls.push("inspect"); throw new Error("MCP adapter must not inspect"); },
      async configure() { calls.push("configure"); throw new Error("MCP adapter must not configure"); },
      async remove() { calls.push("remove"); throw new Error("MCP adapter must not remove"); },
      async check() { calls.push("check"); throw new Error("MCP adapter must not check"); },
    }],
    confirmation: { async confirm() { return true; } },
    nodePath: process.execPath,
    entryPath: process.execPath,
    // Explicit and empty: the settings target must never follow an ambient CLAUDE_CONFIG_DIR.
    env: {},
  };
  assert.equal(await setup(["--agent-hooks"], dependencies), 0);
  assert.deepEqual(calls, []);
  assert.equal(existsSync(join(value.root, ".claude", "settings.json")), true);
  assert.equal(await setup(["--status"], dependencies), 0);
  assert.equal(await setup(["--uninstall-agent-hooks"], dependencies), 0);
  assert.deepEqual(calls, []);
});

test("agent-hook capability notice precedes consent and remains visible in status", async (t) => {
  const root = realpathSync(mkdtempSync(join(tmpdir(), "rocky-agent-hook-capability-")));
  t.after(() => rmSync(root, { recursive: true, force: true }));
  mkdirSync(join(root, ".claude"), { recursive: true, mode: 0o700 });
  const timeline: string[] = [];
  let output = "";
  const originalStderr = process.stderr.write;
  process.stderr.write = ((chunk: string | Uint8Array) => {
    const text = typeof chunk === "string" ? chunk : Buffer.from(chunk).toString("utf8");
    output += text;
    if (text.includes("Claude Code capture requires hook payload field `prompt_id`")) timeline.push("capability");
    return true;
  }) as typeof process.stderr.write;
  const dependencies: SetupDependencies = {
    runner: { async run() { throw new Error("MCP runner must not run"); }, async openSession() { throw new Error("MCP session must not open"); } },
    platform: createPlatformServices({
      platform: "linux",
      home: root,
      env: { PATH: "/tools" },
      isWsl: false,
      fileExists: (path) => path === process.execPath,
    }),
    adapters: [],
    confirmation: {
      async confirm() {
        timeline.push("consent");
        return true;
      },
    },
    nodePath: process.execPath,
    entryPath: process.execPath,
    // Explicit and empty: the settings target must never follow an ambient CLAUDE_CONFIG_DIR.
    env: {},
  };
  try {
    assert.equal(await setup(["--agent-hooks"], dependencies), 0);
    assert.ok(timeline.includes("capability"));
    assert.ok(timeline.includes("consent"));
    assert.ok(timeline.indexOf("capability") < timeline.indexOf("consent"));

    output = "";
    assert.equal(await setup(["--status"], dependencies), 0);
    assert.match(output, /Claude Code capture requires hook payload field `prompt_id`/);
    assert.match(output, /Setup status scope: host\/MCP registration via rocky setup --check and agent-hook state\/capability; spool and Ollama\/model health are not checked\./);
    assert.match(output, /claude-code agent hooks: installed/);
    assert.match(output, /codex agent hooks: absent/);
  } finally {
    process.stderr.write = originalStderr;
  }
});

test("dedicated --yes agent-hook install still requires explicit consent", async (t) => {
  const value = fixture(t);
  let prompts = 0;
  const originalStderr = process.stderr.write;
  let stderr = "";
  process.stderr.write = ((chunk: string | Uint8Array) => {
    stderr += String(chunk);
    return true;
  }) as typeof process.stderr.write;
  const dependencies: SetupDependencies = {
    runner: { async run() { throw new Error("MCP runner must not run"); }, async openSession() { throw new Error("MCP session must not open"); } },
    platform: createPlatformServices({
      platform: "linux",
      home: value.root,
      env: { PATH: "/tools" },
      isWsl: false,
      fileExists: (path) => path === process.execPath,
    }),
    adapters: [],
    confirmation: {
      async confirm() {
        prompts += 1;
        return false;
      },
    },
    nodePath: process.execPath,
    entryPath: process.execPath,
    // Explicit and empty: the settings target must never follow an ambient CLAUDE_CONFIG_DIR.
    env: {},
  };
  let code: number;
  try {
    code = await setup(["--agent-hooks", "--yes"], dependencies);
  } finally {
    process.stderr.write = originalStderr;
  }
  assert.equal(code, 1);
  assert.equal(prompts, 0);
  assert.match(stderr, /private directory/i);
  assert.match(stderr, /rerun setup/i);
  assert.equal(existsSync(join(value.root, ".claude")), false);
});

test("codexConfigSnippet emits verified notify and lifecycle TOML", () => {
  const command = rockyHookCommand("codex", "/usr/bin/node", "/opt/Rocky CLI/dist/index.js");
  const snippet = codexConfigSnippet(command);
  assert.ok(snippet.includes(
    'notify = ["/usr/bin/node", "/opt/Rocky CLI/dist/index.js", "hook", "agent-event", "codex"]',
  ));
  for (const event of ["UserPromptSubmit", "PostToolUse", "Stop"]) {
    assert.ok(snippet.includes(`[[hooks.${event}]]`));
    assert.ok(snippet.includes(`[[hooks.${event}.hooks]]`));
  }
  assert.ok(snippet.includes('matcher = "^apply_patch$"'));
  assert.ok(snippet.includes(
    `command = '\"/usr/bin/node\" \"/opt/Rocky CLI/dist/index.js\" hook agent-event codex'`,
  ));
  assert.doesNotMatch(snippet, /TODO|TBD|placeholder/i);
  assert.doesNotMatch(snippet, /(?:^|\s)rocky(?:\s|$)/i);
});

test("codexConfigSnippet keeps Windows paths and spaces TOML-safe", () => {
  const command = rockyHookCommand(
    "codex",
    "C:\\Program Files\\node.exe",
    "C:\\Rocky CLI\\dist\\index.js",
  );
  const snippet = codexConfigSnippet(command);
  assert.ok(snippet.includes(
    'notify = ["C:\\\\Program Files\\\\node.exe", "C:\\\\Rocky CLI\\\\dist\\\\index.js", "hook", "agent-event", "codex"]',
  ));
  assert.ok(snippet.includes('command = \'"C:\\Program Files\\node.exe" "C:\\Rocky CLI\\dist\\index.js" hook agent-event codex\''));
});

test("codexConfigSnippet preserves Windows drive and UNC paths exactly", () => {
  const nodePath = "C:\\Program Files\\$cache\\node`bin.exe";
  const scriptPath = "\\\\server\\share\\Rocky CLI\\dist\\index.js\\";
  const command = rockyHookCommand("codex", nodePath, scriptPath);
  const snippet = codexConfigSnippet(command);
  const expectedNotify = `notify = [${JSON.stringify(nodePath)}, ${JSON.stringify(scriptPath)}, "hook", "agent-event", "codex"]`;
  assert.ok(snippet.includes(expectedNotify));
  assert.equal((snippet.match(/command = /g) ?? []).length, 3);
  for (const event of ["UserPromptSubmit", "PostToolUse", "Stop"]) {
    assert.ok(snippet.includes(`[[hooks.${event}]]`));
  }
  assert.ok(snippet.includes(command));
});

test("codexConfigSnippet accepts canonical special paths and preserves notify argv", () => {
  const nodePath = "/opt/Rocky $cache/node`bin\\!\"tool";
  const scriptPath = "/opt/Rocky's CLI/dist/rocky\\!\"index.js";
  const command = rockyHookCommand("codex", nodePath, scriptPath);
  const snippet = codexConfigSnippet(command);
  const expectedNotify = `notify = [${JSON.stringify(nodePath)}, ${JSON.stringify(scriptPath)}, "hook", "agent-event", "codex"]`;
  assert.ok(snippet.includes(expectedNotify));
  assert.equal(snippet.split(`command = ${JSON.stringify(command)}`).length - 1, 3);
});

test("codexConfigSnippet rejects direct noncanonical and unsafe path spellings", () => {
  const directCommands = [
    '"/usr/bin/node" "/opt/$cache/index.js" hook agent-event codex',
    '"/usr/bin/node" "/opt/`cache/index.js" hook agent-event codex',
    '"/usr/bin/node" "/opt/rocky\\!bin/index.js" hook agent-event codex',
    '"C:\\Program Files\\%PATH%\\node.exe" "C:\\Rocky\\dist\\index.js" hook agent-event codex',
    '"C:\\Program Files\\!\\node.exe" "C:\\Rocky\\dist\\index.js" hook agent-event codex',
    '"C:\\Program Files\\\\\"evil\\node.exe" "C:\\Rocky\\dist\\index.js" hook agent-event codex',
  ];
  for (const command of directCommands) assert.throws(() => codexConfigSnippet(command));
});

function captureStderr(run: () => Promise<number>): Promise<{ code: number; stderr: string }> {
  let stderr = "";
  const original = process.stderr.write;
  process.stderr.write = ((chunk: string | Uint8Array) => {
    stderr += String(chunk);
    return true;
  }) as typeof process.stderr.write;
  return run().then((code) => ({ code, stderr })).finally(() => {
    process.stderr.write = original;
  });
}

function setupDependenciesFor(root: string, confirmation = true): SetupDependencies {
  return {
    runner: {
      async run() { throw new Error("MCP runner must not run"); },
      async openSession() { throw new Error("MCP session must not open"); },
    },
    platform: createPlatformServices({
      platform: "linux",
      home: root,
      env: { PATH: "/tools" },
      isWsl: false,
      fileExists: (path) => path === process.execPath,
    }),
    adapters: [],
    confirmation: { async confirm() { return confirmation; } },
    nodePath: process.execPath,
    entryPath: process.execPath,
    // Explicit and empty: the settings target must never follow an ambient CLAUDE_CONFIG_DIR.
    env: {},
  };
}

test("setup offers Claude Code hooks first, then Codex hooks when detected", async (t) => {
  const root = realpathSync(mkdtempSync(join(tmpdir(), "rocky-agent-hooks-codex-")));
  t.after(() => rmSync(root, { recursive: true, force: true }));
  mkdirSync(join(root, ".claude"), { mode: 0o700 });
  const codexHome = join(root, ".codex");
  mkdirSync(codexHome, { mode: 0o700 });
  const configPath = join(codexHome, "config.toml");
  const before = "# user config\nnotify = [\"other\"]\n";
  writeFileSync(configPath, before);

  const prompts: string[] = [];
  const dependencies = setupDependenciesFor(root);
  dependencies.confirmation = { async confirm(message) { prompts.push(message); return true; } };
  const output = await captureStderr(() => setup(["--agent-hooks", "--yes"], dependencies));
  assert.equal(output.code, 0);
  assert.deepEqual(prompts, ["Install agent hooks for Claude Code now?", "Install agent hooks for Codex now?"]);
  assert.equal(output.stderr.split("--yes does not answer the hook install question.").length - 1, 1);
  assert.match(output.stderr, /notify = \[\"/);
  assert.match(output.stderr, /codex agent hooks: written/);
  assert.match(output.stderr, /\/hooks/);
  assert.equal(readFileSync(configPath, "utf8"), before);
  assert.equal(existsSync(join(root, ".claude", "settings.json")), true);
  assert.equal(existsSync(join(codexHome, "hooks.json")), true);
});

test("setup agent-hooks prints Codex guidance but preserves Claude error exit", async (t) => {
  const root = realpathSync(mkdtempSync(join(tmpdir(), "rocky-agent-hooks-codex-error-")));
  t.after(() => rmSync(root, { recursive: true, force: true }));
  const output = await captureStderr(() => setup(["--agent-hooks"], setupDependenciesFor(root, false)));
  assert.equal(output.code, 1);
  assert.match(output.stderr, /notify = \[\"/);
  assert.match(output.stderr, /Codex config is TOML, and rocky does not edit it\. Paste the snippet above into your Codex config yourself\./);
  assert.equal(existsSync(join(root, ".codex", "config.toml")), false);
});

test("setup status reports installed Codex hooks and uninstall removes them", async (t) => {
  const root = realpathSync(mkdtempSync(join(tmpdir(), "rocky-agent-hooks-codex-status-")));
  t.after(() => rmSync(root, { recursive: true, force: true }));
  mkdirSync(join(root, ".claude"), { mode: 0o700 });
  const codexHome = join(root, ".codex");
  mkdirSync(codexHome, { mode: 0o700 });
  const configPath = join(codexHome, "config.toml");
  const before = "notify = [\"keep\"]\n";
  writeFileSync(configPath, before);
  const dependencies = setupDependenciesFor(root);
  assert.equal((await setup(["--agent-hooks"], dependencies)), 0);

  const status = await captureStderr(() => setup(["--status"], dependencies));
  assert.equal(status.code, 0);
  assert.match(status.stderr, /codex agent hooks: current/);

  const uninstall = await captureStderr(() => setup(["--uninstall-agent-hooks"], dependencies));
  assert.equal(uninstall.code, 0);
  assert.match(uninstall.stderr, /codex agent hooks: written/);
  const after = await captureStderr(() => setup(["--status"], dependencies));
  assert.equal(after.code, 0);
  assert.match(after.stderr, /codex agent hooks: absent/);
  assert.equal(readFileSync(configPath, "utf8"), before);
});

test("installClaudeAgentHooks writes five events including SessionStart and tool-result and rerun is unchanged", async (t) => {
  const value = fixture(t);
  mkdirSync(dirname(value.settings), { recursive: true, mode: 0o700 });
  const expectedSessionCommand = rockySessionStartHookCommand(process.execPath, process.execPath);
  const details: string[] = [];
  const options = {
    nodePath: process.execPath,
    entryPath: process.execPath,
    confirmation: { async confirm(): Promise<boolean> { return true; } },
    detail: (message: string) => details.push(message),
  };

  const first = await installClaudeAgentHooks({ settingsPath: value.settings }, options);
  assert.equal(first.status, "written");
  const proposed = JSON.parse(details[0] ?? "null") as Record<string, unknown>;
  assert.deepEqual(Object.keys(proposed), ["SessionStart", "UserPromptSubmit", "PostToolUse", "PostToolUseFailure", "Stop"]);

  const parsed = JSON.parse(readFileSync(value.settings, "utf8")) as {
    hooks: Record<string, Array<{ matcher?: unknown; hooks: Array<Record<string, unknown>> }>>;
  };
  assert.deepEqual(Object.keys(parsed.hooks), ["SessionStart", "UserPromptSubmit", "PostToolUse", "PostToolUseFailure", "Stop"]);
  assert.equal(parsed.hooks.SessionStart.length, 1);
  assert.equal(parsed.hooks.SessionStart[0].matcher, undefined);
  assert.deepEqual(parsed.hooks.SessionStart[0].hooks, [
    { type: "command", command: expectedSessionCommand },
  ]);

  const bytes = readFileSync(value.settings);
  const second = await installClaudeAgentHooks({ settingsPath: value.settings }, options);
  assert.equal(second.status, "unchanged");
  assert.deepEqual(readFileSync(value.settings), bytes);
});

test("uninstallClaudeAgentHooks removes Rocky SessionStart while keeping foreign SessionStart in order", async (t) => {
  const value = fixture(t);
  mkdirSync(dirname(value.settings), { recursive: true, mode: 0o700 });
  const foreignBefore = { matcher: "startup", hooks: [{ type: "command", command: "other-before" }] };
  const foreignAfter = { hooks: [{ type: "command", command: "other-after" }] };
  writeFileSync(
    value.settings,
    `${JSON.stringify({ hooks: { SessionStart: [foreignBefore, foreignAfter] } })}\n`,
  );
  const options = {
    nodePath: process.execPath,
    entryPath: process.execPath,
    confirmation: { async confirm(): Promise<boolean> { return true; } },
    detail: () => undefined,
  };
  const installed = await installClaudeAgentHooks({ settingsPath: value.settings }, options);
  assert.equal(installed.status, "written");
  const afterInstall = JSON.parse(readFileSync(value.settings, "utf8")) as { hooks: { SessionStart: unknown[] } };
  assert.equal(afterInstall.hooks.SessionStart.length, 3);

  const uninstalled = await uninstallClaudeAgentHooks({ settingsPath: value.settings }, options);
  assert.equal(uninstalled.status, "written");
  assert.deepEqual(JSON.parse(readFileSync(value.settings, "utf8")), {
    hooks: { SessionStart: [foreignBefore, foreignAfter] },
  });
});

test("agentHooksStatus is installed with four events and absent for an old three-event install", async (t) => {
  const value = fixture(t);
  mkdirSync(dirname(value.settings), { recursive: true, mode: 0o700 });
  const options = {
    nodePath: process.execPath,
    entryPath: process.execPath,
    confirmation: { async confirm(): Promise<boolean> { return true; } },
    detail: () => undefined,
  };

  const oldThreeEvent = {
    hooks: {
      UserPromptSubmit: [{ hooks: [{ type: "command", command: value.command }] }],
      PostToolUse: [{ matcher: "Edit|Write|MultiEdit|NotebookEdit", hooks: [{ type: "command", command: value.command }] }],
      Stop: [{ hooks: [{ type: "command", command: value.command }] }],
    },
  };
  writeFileSync(value.settings, `${JSON.stringify(oldThreeEvent)}\n`);
  assert.deepEqual(agentHooksStatus({ settingsPath: value.settings }, options), { claudeCode: "absent" });

  const upgraded = await installClaudeAgentHooks({ settingsPath: value.settings }, options);
  assert.equal(upgraded.status, "written");
  assert.deepEqual(agentHooksStatus({ settingsPath: value.settings }, options), { claudeCode: "installed" });
});

test("installClaudeAgentHooks refuses non-canonical sessionCommand overrides before preview or consent and leaves settings byte-identical", async (t) => {
  const value = fixture(t);
  mkdirSync(dirname(value.settings), { recursive: true, mode: 0o700 });
  const beforeBytes = Buffer.from(
    `${JSON.stringify({
      custom: { keep: true },
      hooks: { SessionStart: [{ hooks: [{ type: "command", command: "foreign-session" }] }] },
    }, null, 2)}\n`,
    "utf8",
  );
  writeFileSync(value.settings, beforeBytes);

  const nonCanonicalOverrides = [
    "rocky hook session-start claude-code",
    "foreign-tool --label 'hook session-start claude-code'",
    '"/opt/Rocky\\! CLI/node" "/opt/Rocky\\! CLI/index.js" hook session-start claude-code',
    '"C:\\Program Files\\%PATH%\\node.exe" "C:\\Rocky\\dist\\index.js" hook session-start claude-code',
    `${value.sessionCommand} --extra`,
  ];

  for (const sessionCommand of nonCanonicalOverrides) {
    const details: string[] = [];
    let prompted = false;
    const result = await installClaudeAgentHooks({ settingsPath: value.settings }, {
      command: value.command,
      sessionCommand,
      detail: (message) => details.push(message),
      confirmation: {
        async confirm(): Promise<boolean> {
          prompted = true;
          return true;
        },
      },
    });
    assert.deepEqual(
      result,
      { status: "error", detail: "Claude Code agent hooks update cannot complete" },
      sessionCommand,
    );
    assert.equal(prompted, false, sessionCommand);
    assert.equal(details.length, 0, sessionCommand);
    assert.deepEqual(readFileSync(value.settings), beforeBytes, sessionCommand);
    assert.deepEqual(
      agentHooksStatus({ settingsPath: value.settings }, { command: value.command, sessionCommand }),
      { claudeCode: "unreadable" },
      sessionCommand,
    );
  }
});

test("installClaudeAgentHooks rejects a non-canonical toolResultCommand before any preview", async (t) => {
  const value = fixture(t);
  mkdirSync(dirname(value.settings), { recursive: true, mode: 0o700 });
  const beforeBytes = Buffer.from(
    `${JSON.stringify({
      custom: { keep: true },
      hooks: { PostToolUseFailure: [{ matcher: "Bash", hooks: [{ type: "command", command: "foreign-fail" }] }] },
    }, null, 2)}\n`,
    "utf8",
  );
  writeFileSync(value.settings, beforeBytes);

  const nonCanonicalOverrides = [
    "rocky hook tool-result claude-code",
    "foreign-tool --label 'hook tool-result claude-code'",
    '"/opt/Rocky\\! CLI/node" "/opt/Rocky\\! CLI/index.js" hook tool-result claude-code',
    '"C:\\Program Files\\%PATH%\\node.exe" "C:\\Rocky\\dist\\index.js" hook tool-result claude-code',
    `${value.toolResultCommand} --extra`,
  ];

  for (const toolResultCommand of nonCanonicalOverrides) {
    const details: string[] = [];
    let prompted = false;
    const result = await installClaudeAgentHooks({ settingsPath: value.settings }, {
      command: value.command,
      sessionCommand: value.sessionCommand,
      toolResultCommand,
      detail: (message) => details.push(message),
      confirmation: {
        async confirm(): Promise<boolean> {
          prompted = true;
          return true;
        },
      },
    });
    assert.deepEqual(
      result,
      { status: "error", detail: "Claude Code agent hooks update cannot complete" },
      toolResultCommand,
    );
    assert.equal(prompted, false, toolResultCommand);
    assert.equal(details.length, 0, toolResultCommand);
    assert.deepEqual(readFileSync(value.settings), beforeBytes, toolResultCommand);
    assert.deepEqual(
      agentHooksStatus(
        { settingsPath: value.settings },
        { command: value.command, sessionCommand: value.sessionCommand, toolResultCommand },
      ),
      { claudeCode: "unreadable" },
      toolResultCommand,
    );
  }
});
