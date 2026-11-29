import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { mkdtempSync, readFileSync, realpathSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";
import { cursorAgentHook } from "../../commands/cursor-agent-hook.js";
import { TOOL_RESULT_STDIN_CAP_BYTES } from "../../core/tool-result.js";
import { loadHarnessDecoder } from "../../harnesses/index.js";
import { projectToListening } from "../../harnesses/projections/to-listening.js";
import { projectToToolResult, renderSyncResponse } from "../../harnesses/projections/to-tool-result.js";
import type { ListeningHookFields } from "../../harnesses/types.js";
import { hostEventsPath } from "../../listening/store-paths.js";
import { cursorCliHookCommand } from "../../setup/cursor-hooks.js";

const entry = fileURLToPath(new URL("../../../dist/index.js", import.meta.url));
const session = "cursor-conversation";
const base = { conversation_id: session, generation_id: "cursor-generation", cwd: process.cwd() };

test("Cursor decodes native events and only uses observed shell exit codes", async () => {
  const decoder = await loadHarnessDecoder("cursor");
  assert.ok(decoder);
  for (const [native, canonical] of [
    ["beforeSubmitPrompt", "UserPromptSubmit"],
    ["afterShellExecution", "PostToolUse"],
    ["postToolUse", "PostToolUse"],
    ["postToolUseFailure", "PostToolUseFailure"],
    ["stop", "Stop"],
  ]) {
    const event = decoder.decodeHook(JSON.parse(JSON.stringify({ ...base, hook_event_name: native })));
    assert.equal(event?.eventName, canonical);
    assert.equal(event?.sessionId, session);
  }

  for (const output of ["plain output", '{"exitCode":7}']) {
    const shell = decoder.decodeHook({
      ...base, hook_event_name: "afterShellExecution", command: "npm test", output,
    });
    assert.ok(shell);
    assert.equal(shell.shellTool, true);
    assert.equal(shell.outcome?.output, output);
    assert.equal(shell.outcome?.exitCode, undefined);
    assert.deepEqual(projectToToolResult(shell), { kind: "skip", reason: "no-exit-header" });
  }

  const tool = {
    ...base, hook_event_name: "postToolUseFailure", tool_name: "Shell", tool_use_id: "t1",
    tool_input: { command: "npm test" }, tool_output: JSON.stringify({ exitCode: 9, stderr: "error: failed" }),
  };
  const failure = decoder.decodeHook(tool);
  assert.ok(failure);
  assert.deepEqual(projectToToolResult(failure), {
    kind: "failure", cmd: "npm test", cwd: process.cwd(), exitCode: 9, body: "error: failed",
    agent: { vendor: "cursor", session, toolUseId: "t1" },
  });
  const structured = decoder.decodeHook({
    ...tool, tool_output: undefined, output: { exitCode: 7, stderr: "test failed" },
  });
  assert.ok(structured);
  assert.equal(structured.outcome?.exitCode, 7);
  assert.equal(structured.outcome?.output, "test failed");
  const success = decoder.decodeHook({
    ...tool, hook_event_name: "postToolUse", tool_output: undefined, output: { exitCode: 0 },
  });
  assert.ok(success);
  assert.equal(projectToToolResult(success)?.kind, "pass");
  const interrupted = decoder.decodeHook({ ...tool, is_interrupt: true });
  assert.ok(interrupted);
  assert.deepEqual(projectToToolResult(interrupted), { kind: "skip", reason: "interrupt" });
  assert.equal(renderSyncResponse(decoder, "Local context"), '{"additional_context":"Local context"}');
  assert.equal(renderSyncResponse(decoder, "💬".repeat(512)), "{}");
});

test("Cursor prompt stdout stays fail-open, and Listening writes only projected metadata", async (t) => {
  const home = realpathSync.native(mkdtempSync(join(tmpdir(), "rocky-cursor-")));
  t.after(() => rmSync(home, { recursive: true, force: true }));
  const decoder = await loadHarnessDecoder("cursor");
  assert.ok(decoder);
  const privateFields = {
    ...base, prompt: "private-prompt", args: ["private-arg"], response: "private-response",
    transcript: "private-transcript", thinking: "private-thinking", transcript_path: "private-path",
    targetPaths: ["planned.ts"], tool_input: { file_path: "planned.ts" },
  };
  const preTool = { ...privateFields, hook_event_name: "preToolUse", tool_name: "Write" };
  const received: ListeningHookFields[] = [];
  await cursorAgentHook(Buffer.from(JSON.stringify(preTool)), false, performance.now(), (fields) => {
    received.push(fields);
  });
  assert.deepEqual(received, [{
    nativeId: undefined, sessionId: session, toolName: "Write", episode: undefined,
    fileRel: undefined, summaryRef: undefined, repoRoot: undefined, ts: undefined,
  }]);
  const pre = decoder.decodeHook(preTool);
  assert.ok(pre);
  assert.equal(pre.outcome, undefined);
  const projected = projectToListening(pre, { hostConsent: true, repoConsent: true, surface: "ide" });
  assert.ok(projected);
  assert.equal(projected.nodeId, session);
  assert.doesNotMatch(JSON.stringify(projected), /private-|planned\.ts|wrote_version|direct/u);

  const args = [entry, "hook", "agent-event", "cursor"];
  const env = { ...process.env, ROCKY_HOME: home, ROCKY_LISTEN_HOSTS: "cursor" };
  for (const [flags, input] of [
    [[], JSON.stringify({ ...privateFields, hook_event_name: "beforeSubmitPrompt" })],
    [["beforeSubmitPrompt"], "invalid"],
    [["beforeSubmitPrompt"], "x".repeat(TOOL_RESULT_STDIN_CAP_BYTES + 1)],
  ] as const) {
    const result = spawnSync(process.execPath, [...args, ...flags], { input, env, encoding: "utf8", timeout: 30_000 });
    assert.ifError(result.error);
    assert.equal(result.status, 0, result.stderr);
    assert.equal(result.stderr, "");
    assert.equal(result.stdout.trim(), '{"continue":true}');
  }
  const log = readFileSync(hostEventsPath("cursor", home), "utf8");
  assert.equal(JSON.parse(log).nodeId, session);
  assert.doesNotMatch(log, /private-|planned\.ts|wrote_version|direct/u);

  const command = `${cursorCliHookCommand(process.execPath, entry)} beforeSubmitPrompt`;
  const [shell, ...shellArgs] = process.platform === "win32"
    ? ["powershell.exe", "-NoProfile", "-NonInteractive", "-Command", command]
    : ["bash", "-c", command];
  const configured = spawnSync(shell, shellArgs, { input: "invalid", env, encoding: "utf8", timeout: 30_000 });
  assert.ifError(configured.error);
  assert.equal(configured.status, 0, configured.stderr);
  assert.equal(configured.stdout.trim(), '{"continue":true}');
});
