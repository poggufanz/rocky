import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { existsSync, mkdtempSync, readFileSync, realpathSync, rmSync, unlinkSync, utimesSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";
import { batchKey } from "../../agent/schema.js";
import { appendEvent, listOrphanBatches, ORPHAN_AGE_MS, readBatch } from "../../agent/spool.js";
import { loadMemory } from "../../core/memory-read.js";
import { resolveRockyPaths } from "../../core/state-paths.js";
import { loadHarnessDecoder } from "../../harnesses/index.js";
import { projectToToolResult, renderSyncResponse } from "../../harnesses/projections/to-tool-result.js";
import { loadHostEvents } from "../../listening/event-log-read.js";
import { hostEventsPath } from "../../listening/store-paths.js";
import { geminiCliHookCommand, geminiHookEdits } from "../../setup/gemini-hooks.js";
import { getHarnessDefinition } from "../../setup/harness-registry.js";
import { editJsoncPathsAtomicSync } from "../../setup/json-config.js";

const fixture = new URL("../../../src/test/fixtures/harnesses/gemini-cli/live-hooks.jsonl", import.meta.url);
const shellFixture = new URL("wrapped-shell-failure.json", fixture);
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
  const invoke = (stdin: unknown, extraEnv?: NodeJS.ProcessEnv): string => {
    const result = spawnSync(process.execPath, [entry, "hook", "agent-event", "gemini-cli"], {
      input: JSON.stringify(stdin), env: { ...env, ...extraEnv }, encoding: "utf8", timeout: 30_000, windowsHide: true,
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
  assert.deepEqual(loadMemory(join(home, "memory.jsonl")).map((record) => record.kind === "lifecycle" ? record.phase : record.kind), [
    "SessionStart", "UserPromptSubmit", "PreToolUse", "Stop", "SessionEnd",
  ]);

  const command = geminiCliHookCommand(process.execPath, entry);
  const configured = process.platform === "win32"
    ? spawnSync("powershell.exe", ["-NoProfile", "-NonInteractive", "-Command", command], {
      input: JSON.stringify(rows[0].stdin), env, encoding: "utf8", timeout: 30_000, windowsHide: true,
    })
    : spawnSync("bash", ["-c", command], { input: JSON.stringify(rows[0].stdin), env, encoding: "utf8", timeout: 30_000 });
  assert.ifError(configured.error);
  assert.equal(configured.status, 0, configured.stderr);
  assert.equal(configured.stdout.trim(), "{}");

  const shell = { ...JSON.parse(readFileSync(shellFixture, "utf8")), cwd: home };
  const decoded = decoder.decodeHook(shell);
  assert.ok(decoded?.shellTool);
  assert.deepEqual(projectToToolResult(decoded), {
    kind: "failure", cmd: "npm run build", cwd: home, exitCode: 2, body: "Error: missing entry",
    agent: { vendor: "gemini-cli", session: shell.session_id },
  });
  assert.equal(invoke(shell), "{}");
  const record = loadMemory(join(home, "memory.jsonl")).find((record) => record.kind === "failure");
  assert.equal(record?.kind, "failure");
  assert.equal(record.exitCode, 2);
  assert.deepEqual(record.agent, { vendor: "gemini-cli", session: shell.session_id });

  assert.equal(invoke(shell), "{}");
  const advisory = JSON.parse(invoke(shell, {
    ROCKY_ATTEMPT_ADVISORY: undefined, ROCKY_TEST_SEAMS: "1", ROCKY_ATTEMPT_ARM: "shown",
  }));
  assert.equal(advisory.hookSpecificOutput?.hookEventName, "AfterTool");
  assert.match(advisory.hookSpecificOutput?.additionalContext, /Same error recorded 2 times before/u);

  assert.deepEqual(JSON.parse(renderSyncResponse(decoder, "A prior attempt failed.")), {
    hookSpecificOutput: { hookEventName: "AfterTool", additionalContext: "A prior attempt failed." },
  });
  assert.equal(renderSyncResponse(decoder, "a".repeat(2048)), "{}");
});

test("installed Gemini CLI hook keeps its stdout and records sanitized Listening with consent", (t) => {
  const home = realpathSync.native(mkdtempSync(join(tmpdir(), "rocky-gemini-edit-")));
  t.after(() => rmSync(home, { recursive: true, force: true }));
  const env = { ...process.env, ROCKY_HOME: home, ROCKY_LISTEN_HOSTS: "" };
  const paths = resolveRockyPaths(env);
  const config = join(home, "settings.json");
  const command = geminiCliHookCommand(process.execPath, entry);
  assert.equal(editJsoncPathsAtomicSync(config, geminiHookEdits({}, command).edits).status, "written");
  const settings = JSON.parse(readFileSync(config, "utf8"));
  const sessionId = "gemini-edit-session";
  function invoke(event: string, data = {}, listenHosts = "") {
    const cmd = settings.hooks[event][0].hooks[0].command as string;
    const [shell, ...args] = process.platform === "win32"
      ? ["powershell.exe", "-NoProfile", "-NonInteractive", "-Command", cmd]
      : ["bash", "-c", cmd];
    const result = spawnSync(shell, args, {
      input: JSON.stringify({ hook_event_name: event, session_id: sessionId, cwd: home, ...data }),
      env: { ...env, ROCKY_LISTEN_HOSTS: listenHosts }, encoding: "utf8", timeout: 30_000, windowsHide: true,
    });
    assert.ifError(result.error);
    assert.equal(result.status, 0, result.stderr);
    assert.equal(result.stdout, "{}");
  }
  const edit = {
    tool_name: "write_file", tool_input: { file_path: "sample.txt", content: "private-tool-args" },
    tool_response: { llmContent: "private-tool-response" },
  };
  invoke("SessionStart");
  invoke("BeforeAgent", { prompt: "private-prompt" });
  assert.equal(loadHostEvents("gemini-cli", home).events.length, 0);
  invoke("BeforeTool", {
    ...edit, targetPaths: ["sample.txt"], prompt: "private-prompt",
    transcript: "private-transcript", thinking: "private-thinking",
  }, "gemini-cli");
  const listening = loadHostEvents("gemini-cli", home).events;
  assert.equal(listening.length, 1);
  assert.equal(listening[0].harnessId, "gemini-cli");
  assert.deepEqual(listening[0].refs, { session: sessionId });
  assert.doesNotMatch(readFileSync(hostEventsPath("gemini-cli", home), "utf8"), /private-|sample\.txt/u);
  invoke("AfterTool", { ...edit, tool_response: { error: { message: "write failed" } } });
  assert.ok(loadMemory(paths.memory).every((record) => record.kind === "lifecycle"));

  invoke("AfterTool", edit);
  invoke("AfterAgent", { prompt_response: "private-agent-response" });
  const captured = loadMemory(paths.memory);
  const lifecycle = captured.filter((record) => record.kind === "lifecycle");
  assert.ok(lifecycle.every((record) => record.agent === "gemini-cli" && record.sessionId === sessionId));
  assert.deepEqual(lifecycle.map((event) => event.phase), [
    "SessionStart", "UserPromptSubmit", "PreToolUse", "Stop",
  ]);

  const legacySession = "gemini-legacy-session";
  const legacyKey = batchKey("gemini-cli", legacySession, "lifecycle");
  const aged = new Date(Date.now() - ORPHAN_AGE_MS - 5_000);
  for (const phase of ["SessionStart", "Stop"] as const) {
    assert.equal(appendEvent(legacyKey, {
      v: 1, kind: "lifecycle", agent: "gemini-cli", ts: aged.getTime(), sessionId: legacySession, phase,
    }, paths), true);
  }
  const legacyPath = join(paths.spoolDir, `${legacyKey}.jsonl`);
  utimesSync(legacyPath, aged, aged);
  assert.deepEqual(listOrphanBatches(Date.now(), paths), [legacyKey]);
  const sweep = spawnSync(process.execPath, [entry, "_annotate"], { env, encoding: "utf8", timeout: 30_000, windowsHide: true });
  assert.ifError(sweep.error);
  assert.equal(sweep.status, 0, sweep.stderr);
  assert.equal(existsSync(legacyPath), false);

  const durable = loadMemory(paths.memory);
  const legacy = durable.filter((record) => record.kind === "lifecycle" && record.sessionId === legacySession);
  assert.deepEqual(legacy.map((record) => record.kind === "lifecycle" ? record.phase : record.kind), ["SessionStart", "Stop"]);
  assert.deepEqual(durable.filter((record) => !legacy.includes(record)), captured);
  const [record, extra] = durable.filter((record) => record.kind === "triple");
  assert.equal(extra, undefined);
  assert.equal(record?.kind, "triple");
  assert.equal(record.agent, "gemini-cli");
  assert.deepEqual(record.mechanism.files.map(({ path, provenance }) => [path, provenance]), [["sample.txt", "tool-observed"]]);
  assert.doesNotMatch(readFileSync(paths.memory, "utf8"), /private-/u);
  assert.equal(loadHostEvents("gemini-cli", home).events.length, 1);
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

test("Gemini lifecycle events queued behind the memory lock are flushed by _annotate", (t) => {
  const home = realpathSync.native(mkdtempSync(join(tmpdir(), "rocky-gemini-lock-")));
  t.after(() => rmSync(home, { recursive: true, force: true }));
  const env = { ...process.env, ROCKY_HOME: home };
  const paths = resolveRockyPaths(env);
  const lock = `${paths.memory}.triple.lock`;
  writeFileSync(lock, "", { mode: 0o600 });

  const sessionId = "gemini-locked-session";
  const hook = spawnSync(process.execPath, [entry, "hook", "agent-event", "gemini-cli"], {
    input: JSON.stringify({ hook_event_name: "SessionStart", session_id: sessionId }),
    env, encoding: "utf8", timeout: 30_000, windowsHide: true,
  });
  assert.ifError(hook.error);
  assert.equal(hook.status, 0, hook.stderr);
  assert.equal(hook.stdout.trim(), "{}");
  assert.deepEqual(loadMemory(paths.memory), []);

  const key = batchKey("gemini-cli", sessionId, "lifecycle");
  const [event, extra] = readBatch(key, paths);
  assert.equal(extra, undefined);
  assert.equal(event?.kind, "lifecycle");
  assert.equal(event.sessionId, sessionId);
  assert.equal(event.phase, "SessionStart");
  assert.ok(event.id);

  unlinkSync(lock);
  const sweep = spawnSync(process.execPath, [entry, "_annotate", key], {
    env, encoding: "utf8", timeout: 30_000, windowsHide: true,
  });
  assert.ifError(sweep.error);
  assert.equal(sweep.status, 0, sweep.stderr);
  assert.deepEqual(loadMemory(paths.memory), [event]);
  assert.deepEqual(readBatch(key, paths), []);
});
