import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { mkdtempSync, readFileSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";
import { copilotAgentHook } from "../../commands/copilot-agent-hook.js";
import { loadMemory } from "../../core/memory-read.js";
import { TOOL_RESULT_STDIN_CAP_BYTES } from "../../core/tool-result.js";
import { loadHarnessDecoder } from "../../harnesses/index.js";
import { projectToListening } from "../../harnesses/projections/to-listening.js";
import { projectToToolResult } from "../../harnesses/projections/to-tool-result.js";
import { hostEventsPath } from "../../listening/store-paths.js";
import { copilotCliHookCommand, copilotEventCommand } from "../../setup/copilot-hooks.js";

const entry = fileURLToPath(new URL("../../../dist/index.js", import.meta.url));
const sessionId = "copilot-session";
const cwd = process.cwd();
const tool = { sessionId, cwd, toolName: "bash", toolArgs: '{"command":"npm test"}' };
const allow = '{"permissionDecision":"allow"}';
const events = [
  ["sessionStart", "SessionStart"], ["userPromptSubmitted", "UserPromptSubmit"],
  ["preToolUse", "PreToolUse"], ["postToolUse", "PostToolUse"],
  ["postToolUseFailure", "PostToolUseFailure"], ["agentStop", "Stop"], ["sessionEnd", "SessionEnd"],
] as const;

test("Copilot CLI and VS Code share event and outcome decoding with distinct harness IDs", async () => {
  for (const id of ["copilot-cli", "vscode"] as const) {
    const decoder = await loadHarnessDecoder(id);
    assert.ok(decoder);
    for (const [event, canonical] of events) {
      const decoded = decoder.decodeHook({ sessionId, hookEventName: event });
      assert.equal(decoded?.harnessId, id);
      assert.equal(decoded?.eventName, canonical);
      assert.equal(decoded?.sessionId, sessionId);
    }
    const failed = decoder.decodeHook({ ...tool, configuredEvent: "postToolUseFailure", error: "Exit code: 7\nerror: unit test" });
    assert.ok(failed);
    assert.deepEqual(projectToToolResult(failed), {
      kind: "failure", cmd: "npm test", cwd, exitCode: 7, body: "error: unit test",
      agent: { vendor: id, session: sessionId },
    });
    const passed = decoder.decodeHook({
      cwd, session_id: sessionId, hook_event_name: "PostToolUse", tool_name: "Bash",
      tool_input: { command: "npm test" }, tool_result: { exitCode: 0 },
    });
    assert.ok(passed);
    assert.equal(projectToToolResult(passed)?.kind, "pass");
    const unknown = decoder.decodeHook({ ...tool, hookEventName: "postToolUse",
      toolResult: { resultType: "success", textResultForLlm: "Exit code: 7\narbitrary shell output" } });
    assert.ok(unknown);
    assert.deepEqual(projectToToolResult(unknown), { kind: "skip", reason: "no-exit-header" });
  }
});

test("Copilot projects the same native shell failure that Desk replays", async () => {
  const fixturePath = new URL("../../../src/test/fixtures/harnesses/desk-wave2-hook-events.json", import.meta.url);
  const raw = readFileSync(fixturePath, "utf8").replaceAll("<WORKSPACE>", "/work/demo");
  const fixture = JSON.parse(raw) as Record<"copilot-cli", [string, Record<string, unknown>][]>;
  const row = fixture["copilot-cli"].find(([event]) => event === "postToolUse");
  assert.ok(row);
  const [configuredEvent, payload] = row;
  const decoder = await loadHarnessDecoder("copilot-cli");
  const decoded = decoder?.decodeHook({ ...payload, configuredEvent });
  assert.ok(decoded);
  assert.deepEqual(projectToToolResult(decoded), {
    kind: "failure", cmd: "npm test", cwd: "/work/demo", exitCode: 7, body: "error: test failed",
    agent: { vendor: "copilot-cli", session: "copilot-session", toolUseId: "shell-1" },
  });
  const interrupted = decoder?.decodeHook({ ...payload, configuredEvent, is_interrupt: true });
  assert.ok(interrupted);
  assert.equal(interrupted.outcome?.exitCode, undefined);
  assert.equal(interrupted.outcome?.exitCodeSource, "unknown");
  assert.deepEqual(projectToToolResult(interrupted), { kind: "skip", reason: "interrupt" });
});

test("Copilot CLI hook keeps pre-tool permissions open and projects only safe metadata to Listening", async (t) => {
  const home = mkdtempSync(join(tmpdir(), "rocky-copilot-"));
  t.after(() => rmSync(home, { recursive: true, force: true }));
  const env = { ...process.env, ROCKY_HOME: home, ROCKY_LISTEN_HOSTS: "copilot-cli", ROCKY_ATTEMPT_ADVISORY: "off" };
  const invoke = (event: string, input: string) => {
    const result = spawnSync(process.execPath, [entry, "hook", "agent-event", "copilot-cli", event],
      { input, env, encoding: "utf8", timeout: 30_000 });
    assert.ifError(result.error);
    assert.equal(result.status, 0, result.stderr);
    assert.equal(result.stderr, "");
    return result.stdout;
  };
  const privateFields = {
    prompt: "private-prompt", args: ["private-arg"], response: "private-response", thinking: "private-thinking",
    transcript: "private-transcript", transcriptPath: "private-path", targetPaths: ["planned.ts"],
  };
  const pre = { sessionId, cwd, toolName: "edit", toolArgs: { path: "planned.ts" }, ...privateFields };
  const decoder = await loadHarnessDecoder("copilot-cli");
  const decoded = decoder?.decodeHook({ ...pre, hookEventName: "preToolUse" });
  assert.ok(decoded);
  assert.equal(decoded.outcome, undefined);
  assert.doesNotMatch(JSON.stringify(projectToListening(decoded, { hostConsent: true, surface: "cli" })),
    /private-|planned\.ts|wrote_version|direct/u);
  assert.equal(await copilotAgentHook("copilot-cli", Buffer.from(JSON.stringify(pre)), "preToolUse", 0, () => {
    throw new Error("Listening is unavailable");
  }), allow);
  assert.equal(invoke("preToolUse", "invalid"), allow);
  assert.equal(invoke("preToolUse", "x".repeat(TOOL_RESULT_STDIN_CAP_BYTES + 1)), "");
  for (const [event] of events) {
    const payload = event === "preToolUse" ? pre : {
      ...tool, ...privateFields,
      ...(event === "postToolUseFailure" ? { error: "Exit code: 7\nerror: unit test" } : {}),
    };
    assert.equal(invoke(event, JSON.stringify(payload)), event === "preToolUse" ? allow : "");
  }
  const log = readFileSync(hostEventsPath("copilot-cli", home), "utf8");
  const rows = log.trim().split("\n").map((line) => JSON.parse(line));
  assert.equal(rows.length, events.length);
  assert.ok(rows.every((row) => row.nodeId === sessionId));
  assert.doesNotMatch(log, /private-|planned\.ts|wrote_version|direct/u);
  assert.ok(loadMemory(join(home, "memory.jsonl")).some((row) => row.kind === "failure" && row.agent?.vendor === "copilot-cli"));

  for (const [script, stdout] of [[entry, allow], [join(home, "missing.js"), ""]]) {
    const command = copilotEventCommand(copilotCliHookCommand(process.execPath, script), "preToolUse");
    const [shell, ...shellArgs] = process.platform === "win32"
      ? ["powershell.exe", "-NoProfile", "-NonInteractive", "-Command", command]
      : ["bash", "-c", command];
    const result = spawnSync(shell, shellArgs, { input: "invalid", env, encoding: "utf8", timeout: 30_000 });
    assert.ifError(result.error);
    assert.equal(result.status, 0, result.stderr);
    assert.equal(result.stdout.trim(), stdout);
  }
});
