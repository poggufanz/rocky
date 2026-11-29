import test from "node:test";
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { mkdtempSync, readFileSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { loadHarnessDecoder } from "../../harnesses/index.js";
import { hostEventsPath } from "../../listening/store-paths.js";
import { antigravityCliHookCommand } from "../../setup/antigravity-hooks.js";

const entry = fileURLToPath(new URL("../../../dist/index.js", import.meta.url));
const payload = {
  conversationId: "antigravity-session",
  workspacePaths: [process.cwd()],
  toolCall: { name: "run_command", args: { CommandLine: "private-command" } },
  prompt: "private-prompt",
  args: "private-args",
  response: "private-response",
  transcript: "private-transcript",
  thinking: "private-thinking",
  lastUserInput: "private-last-input",
  transcriptPath: "private-transcript-path",
  targetPaths: ["planned.ts"],
};

test("Antigravity decodes native metadata and keeps tool contents outside Listening", async (t) => {
  const decoder = await loadHarnessDecoder("antigravity");
  const decoded = decoder?.decodeHook({ ...payload, hookEventName: "BeforeTool" });
  assert.equal(decoded?.eventName, "PreToolUse");
  assert.equal(decoded?.shellTool, true);
  assert.equal(decoded?.listening.sessionId, payload.conversationId);
  assert.equal(decoded?.listening.toolName, "run_command");
  assert.equal(decoded?.listening.repoRoot, process.cwd());
  assert.equal(decoded?.outcome, undefined);
  assert.doesNotMatch(JSON.stringify(decoded?.listening), /private-|planned\.ts/u);

  const home = mkdtempSync(join(tmpdir(), "rocky-antigravity-hook-"));
  t.after(() => rmSync(home, { recursive: true, force: true }));
  const env = { ...process.env, ROCKY_HOME: home, ROCKY_LISTEN_HOSTS: "antigravity" };
  for (const [event, response] of Object.entries({ PreToolUse: "", Stop: '{"decision":""}', PostToolUse: "{}" })) {
    for (const input of [JSON.stringify(payload), "{", " ".repeat(64 * 1024 + 1)]) {
      const result = spawnSync(process.execPath, [entry, "hook", "agent-event", "antigravity", event], {
        input, encoding: "utf8", env, timeout: 5_000,
      });
      assert.equal(result.status, 0, result.stderr);
      assert.equal(result.stderr, "");
      assert.equal(result.stdout, response, event);
    }
  }
  const configured = spawnSync(`${antigravityCliHookCommand(process.execPath, entry)} Stop`, {
    shell: true, input: "malformed", encoding: "utf8", env, timeout: 5_000,
  });
  assert.equal(configured.status, 0, configured.stderr);
  assert.equal(configured.stdout, '{"decision":""}');
  const logged = readFileSync(hostEventsPath("antigravity", home), "utf8");
  assert.equal(logged.trim().split("\n").length, 3);
  assert.match(logged, /"session":"antigravity-session"/u);
  assert.match(logged, /"surface":"local"/u);
  assert.doesNotMatch(logged, /private-|planned\.ts|wrote_version|direct/u);
});
