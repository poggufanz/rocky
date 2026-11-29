import assert from "node:assert/strict";
import test from "node:test";
import { projectToListening } from "../../harnesses/projections/to-listening.js";
import { createClaudeJsonDecoder } from "../../harnesses/shared/claude-json-decoder.js";
import { createFlatJsonDecoder } from "../../harnesses/shared/flat-json-decoder.js";
import { createGeminiJsonDecoder } from "../../harnesses/shared/gemini-json-decoder.js";
import { createPluginEventDecoder } from "../../harnesses/shared/plugin-event-decoder.js";

test("Claude JSON builder reads native aliases and caps synchronous stdout by bytes", () => {
  const decoder = createClaudeJsonDecoder({
    id: "claude-code",
    renderSyncResponse: (note) => JSON.stringify({ additionalContext: note }),
  });
  const hook = decoder.decodeHook({
    session_id: "native", sessionId: "metadata", hookEventName: "PostToolUse", toolName: "PowerShell",
  });
  assert.equal(hook?.eventName, "PostToolUse");
  assert.equal(hook?.shellTool, true);
  assert.equal(hook?.sessionId, "native");
  assert.equal(hook?.listening.sessionId, "metadata");
  assert.equal(decoder.renderSyncResponse?.("a note"), '{"additionalContext":"a note"}');
  assert.equal(decoder.renderSyncResponse?.("é".repeat(1024)), "{}");
});

test("Gemini JSON builder maps lifecycle events and supports a shell tool override", () => {
  const decoder = createGeminiJsonDecoder({ id: "gemini-cli" });
  for (const [native, canonical] of [
    ["BeforeTool", "PreToolUse"], ["AfterTool", "PostToolUse"],
    ["BeforeAgent", "UserPromptSubmit"], ["AfterAgent", "Stop"], ["SessionStart", "SessionStart"],
  ]) {
    assert.equal(decoder.decodeHook({ hook_event_name: native })?.eventName, canonical);
  }
  assert.equal(decoder.decodeHook({ tool_name: "run_shell_command" })?.shellTool, true);
  const custom = createGeminiJsonDecoder({ id: "antigravity", shellTools: ["bash"] });
  assert.equal(custom.decodeHook({ tool_name: "bash" })?.shellTool, true);
  assert.equal(custom.decodeHook({ tool_name: "run_shell_command" })?.shellTool, false);
});

test("flat JSON builder maps vendor fields and rejects invalid input", () => {
  const decoder = createFlatJsonDecoder({
    id: "cursor",
    fields: { event: ["hook"] },
    eventNames: { afterShellExecution: "PostToolUse", beforeSubmitPrompt: "UserPromptSubmit" },
    shellTools: ["shell"],
  });
  const hook = decoder.decodeHook({ hook: "afterShellExecution", tool: "shell", sessionId: "session" });
  assert.equal(hook?.eventName, "PostToolUse");
  assert.equal(hook?.shellTool, true);
  assert.equal(hook?.sessionId, "session");
  assert.equal(decoder.decodeHook({ hook: "constructor" })?.eventName, "constructor");
  assert.equal(decoder.decodeHook({ hook: "a".repeat(257) })?.eventName, undefined);
  assert.equal(decoder.decodeHook([]), undefined);
  assert.equal(decoder.decodeHook(Object.create({ hook: "afterShellExecution" })), undefined);
});

test("plugin builder projects only Listening metadata and evaluates outcomes on demand after a tool", () => {
  let reads = 0;
  const decoder = createPluginEventDecoder({
    id: "opencode",
    readAgent: () => { throw new Error("unexpected agent read"); },
    readOutcome: () => {
      reads++;
      return { exitCodeSource: "unknown", edits: [] };
    },
  });
  const raw = {
    eventName: "PreToolUse", sessionId: "session", toolName: "edit",
    prompt: "private", args: "private", response: "private", transcript: "private", thinking: "private",
    targetPaths: ["private"],
  };
  const preTool = decoder.decodeHook(raw);
  assert.ok(preTool);
  const listening = projectToListening(preTool, { hostConsent: true, surface: "cli", eventId: "event", now: 1 });
  assert.deepEqual(listening?.refs, { session: "session" });
  assert.doesNotMatch(JSON.stringify(listening), /private|targetPaths|wrote_version|direct/);
  assert.equal(preTool.outcome, undefined);
  const postTool = decoder.decodeHook({ ...raw, eventName: "PostToolUse" });
  assert.equal(postTool?.listening.toolName, "edit");
  assert.equal(reads, 0);
  assert.deepEqual(postTool?.outcome, { exitCodeSource: "unknown", edits: [] });
  assert.equal(reads, 1);
});
