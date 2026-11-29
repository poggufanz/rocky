import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { mkdtempSync, readFileSync, readdirSync, realpathSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";
import { loadMemory } from "../../core/memory-read.js";
import { loadHarnessDecoder } from "../../harnesses/index.js";
import { projectToToolResult, renderSyncResponse } from "../../harnesses/projections/to-tool-result.js";
import { geminiCliHookCommand } from "../../setup/gemini-hooks.js";
import { getHarnessDefinition } from "../../setup/harness-registry.js";

const fixture = new URL("../../../src/test/fixtures/harnesses/gemini-cli/live-hooks.jsonl", import.meta.url);
const entry = fileURLToPath(new URL("../../../dist/index.js", import.meta.url));

test("live Gemini CLI 0.49.0 events replay through the decoder and CLI hook", async (t) => {
  const decoder = await loadHarnessDecoder("gemini-cli");
  assert.ok(decoder);
  const definition = getHarnessDefinition("gemini-cli");
  assert.equal(definition.deskSupported, true);
  assert.equal(definition.matrix.rockyStatus, "verified");
  assert.equal(definition.matrix.verifiedVersion, "0.49.0");
  const home = realpathSync.native(mkdtempSync(join(tmpdir(), "rocky-gemini-cli-")));
  t.after(() => rmSync(home, { recursive: true, force: true }));
  const env = { ...process.env, ROCKY_HOME: home, ROCKY_ATTEMPT_ADVISORY: "off" };
  const invoke = (stdin: unknown): string => {
    const result = spawnSync(process.execPath, [entry, "hook", "agent-event", "gemini-cli"], {
      input: JSON.stringify(stdin), env, encoding: "utf8", timeout: 30_000, windowsHide: true,
    });
    assert.ifError(result.error);
    assert.equal(result.status, 0, result.stderr);
    assert.equal(result.stderr, "");
    return result.stdout.trim();
  };
  const rows = readFileSync(fixture, "utf8").trimEnd().split(/\r?\n/u).map((line) => JSON.parse(line) as {
    stdin: { hook_event_name: string; session_id: string }; stdout: string;
  });
  assert.deepEqual(rows.map(({ stdin }) => decoder.decodeHook(stdin)?.eventName), [
    "SessionStart", "UserPromptSubmit", "PreToolUse", "PostToolUse", "Stop", "SessionEnd",
  ]);
  for (const { stdin, stdout } of rows) {
    const decoded = decoder.decodeHook(stdin);
    assert.equal(decoded?.sessionId, stdin.session_id);
    assert.equal(decoded?.outcome, undefined);
    assert.equal(decoded?.shellTool, false);
    assert.equal(typeof JSON.parse(stdout), "object");
    assert.equal(invoke(stdin), "{}");
  }
  assert.ok(!readdirSync(home).includes("memory.jsonl"));

  const command = geminiCliHookCommand(process.execPath, entry);
  const configured = process.platform === "win32"
    ? spawnSync("powershell.exe", ["-NoProfile", "-NonInteractive", "-Command", command], {
      input: JSON.stringify(rows[0].stdin), env, encoding: "utf8", timeout: 30_000, windowsHide: true,
    })
    : spawnSync("bash", ["-c", command], { input: JSON.stringify(rows[0].stdin), env, encoding: "utf8", timeout: 30_000 });
  assert.ifError(configured.error);
  assert.equal(configured.status, 0, configured.stderr);
  assert.equal(configured.stdout.trim(), "{}");

  const shell = {
    ...rows[3].stdin, cwd: home, tool_name: "run_shell_command",
    tool_input: { command: "npm run build" },
    tool_response: { llmContent: "Output: Error: missing entry\nExit Code: 2\nProcess Group PGID: 42" },
  };
  const decoded = decoder.decodeHook(shell);
  assert.ok(decoded?.shellTool);
  assert.deepEqual(projectToToolResult(decoded), {
    kind: "failure", cmd: "npm run build", cwd: home, exitCode: 2, body: "Error: missing entry",
    agent: { vendor: "gemini-cli", session: shell.session_id },
  });
  assert.equal(invoke(shell), "{}");
  const [record] = loadMemory(join(home, "memory.jsonl"));
  assert.equal(record?.kind, "failure");
  assert.deepEqual(record.agent, { vendor: "gemini-cli", session: shell.session_id });

  assert.deepEqual(JSON.parse(renderSyncResponse(decoder, "A prior attempt failed.")), {
    hookSpecificOutput: { hookEventName: "AfterTool", additionalContext: "A prior attempt failed." },
  });
  assert.equal(renderSyncResponse(decoder, "a".repeat(2048)), "{}");
});

test("Gemini edit outcomes require tool completion and exclude failed writes", async () => {
  const decoder = await loadHarnessDecoder("gemini-cli");
  assert.ok(decoder);
  for (const tool of ["write_file", "replace"]) {
    const edit = { tool_name: tool, tool_input: { file_path: "sample.txt" }, tool_response: { llmContent: "updated" } };
    assert.equal(decoder.decodeHook({ ...edit, hook_event_name: "BeforeTool" })?.outcome, undefined);
    assert.deepEqual(decoder.decodeHook({ ...edit, hook_event_name: "AfterTool" })?.outcome?.edits, [{ path: "sample.txt" }]);
    assert.deepEqual(decoder.decodeHook({ ...edit, hook_event_name: "AfterTool", tool_response: { error: {} } })?.outcome?.edits, []);
  }
});
