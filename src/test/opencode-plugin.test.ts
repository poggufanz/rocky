import test from "node:test";
import assert from "node:assert/strict";
import childProcess, { spawnSync } from "node:child_process";
import { EventEmitter } from "node:events";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { createRequire, syncBuiltinESMExports } from "node:module";
import { tmpdir } from "node:os";
import { join, dirname } from "node:path";
import { setImmediate } from "node:timers/promises";
import { fileURLToPath, pathToFileURL } from "node:url";
import { renderOpencodePlugin } from "../setup/opencode-plugin.js";
import { loadHarnessDecoder } from "../harnesses/index.js";
import { projectToListening } from "../harnesses/projections/to-listening.js";

const here = dirname(fileURLToPath(import.meta.url));
const template = join(here, "..", "shell", "opencode-rocky-plugin.ts");

test("plugin template exposes only shell.env and tool.execute.after, with no blocking hook", () => {
  const text = readFileSync(template, "utf8");
  assert.match(text, /RockyPlugin/);
  assert.match(text, /shell\.env/);
  assert.match(text, /tool\.execute\.after/);
  assert.doesNotMatch(text, /tool\.execute\.before/);
  assert.doesNotMatch(text, /BLOCK_PREFIX/);
  assert.doesNotMatch(text, /ROCKY_GATE_MODE/);
  assert.doesNotMatch(text, /require\(/);
});

test("plugin template header states manual copy and zero dependencies", () => {
  const text = readFileSync(template, "utf8");
  const lines = text.split(/\r?\n/);
  assert.equal(lines[1], "// Copy to ~/.config/opencode/plugins/rocky.ts by hand. Zero dependencies.");
  assert.doesNotMatch(text, /Rocky Policy/);
});

test("plugin template has zero imports besides node:child_process", () => {
  const text = readFileSync(template, "utf8");
  const imports = [...text.matchAll(/from\s+["']([^"']+)["']/gu)].map((m) => m[1]);
  for (const spec of imports) {
    assert.ok(spec === "node:child_process", `unexpected dependency ${spec}`);
  }
});

test("the OpenCode 1.2.0 loader calls the managed export when a local V2 SDK is installed", async (t) => {
  const directory = mkdtempSync(join(tmpdir(), "rocky-opencode-legacy-"));
  t.after(() => rmSync(directory, { recursive: true, force: true }));
  writeFileSync(join(directory, "package.json"), '{"type":"module"}');
  const sdk = join(directory, "node_modules", "@opencode", "plugin");
  mkdirSync(sdk, { recursive: true });
  writeFileSync(join(sdk, "package.json"), '{"type":"module","exports":"./index.js"}');
  writeFileSync(join(sdk, "index.js"), "export const Plugin = { define() {} };");
  const pluginPath = join(directory, "rocky-opencode.js");
  writeFileSync(pluginPath, renderOpencodePlugin({
    rockyHome: directory, paths: { nodePath: process.execPath, entryPath: join(directory, "index.js") },
  }));
  const pluginUrl = pathToFileURL(pluginPath);
  assert.notEqual(createRequire(pluginUrl).resolve("@opencode/plugin"), "@opencode/plugin");

  const bun = Object.getOwnPropertyDescriptor(globalThis, "Bun");
  Object.defineProperty(globalThis, "Bun", { value: {}, configurable: true });
  try {
    const exports = Object.entries(await import(pluginUrl.href));
    assert.equal(exports.length, 1);
    for (const [, initialize] of exports) {
      assert.ok(typeof initialize === "function");
      const hooks = await initialize({ directory });
      for (const name of ["tool.execute.before", "tool.execute.after", "event"]) {
        assert.equal(typeof hooks[name], "function");
      }
    }
  } finally {
    if (bun) Object.defineProperty(globalThis, "Bun", bun);
    else Reflect.deleteProperty(globalThis, "Bun");
  }
});

test("the managed file executes the V1 and V2 hooks and sends bounded observations to Desk or CLI", async (t) => {
  const directory = mkdtempSync(join(tmpdir(), "rocky-opencode-runtime-"));
  t.after(() => rmSync(directory, { recursive: true, force: true }));
  writeFileSync(join(directory, "package.json"), '{"type":"module"}');
  const pluginPath = join(directory, "rocky-opencode.js");
  const entry = join(directory, "index.js");
  const desk = join(directory, "rocky-hook.exe");
  writeFileSync(pluginPath, renderOpencodePlugin({
    rockyHome: directory, paths: { nodePath: process.execPath, entryPath: entry, deskHookBin: desk },
  }));
  const sent: Array<{ command: string; argv: string[]; payload: Record<string, unknown> }> = [];
  let deskAvailable = false;
  let nodeThrows = false;
  let finishPre: (() => void) | undefined;
  const original = childProcess.spawn;
  const previousHosts = process.env.ROCKY_LISTEN_HOSTS;
  t.after(() => {
    childProcess.spawn = original;
    syncBuiltinESMExports();
    if (previousHosts === undefined) delete process.env.ROCKY_LISTEN_HOSTS;
    else process.env.ROCKY_LISTEN_HOSTS = previousHosts;
  });
  process.env.ROCKY_LISTEN_HOSTS = "opencode";
  childProcess.spawn = ((command: string, argv: string[], options: childProcess.SpawnOptions) => {
    assert.equal(options.shell, undefined);
    assert.equal(options.detached, true);
    if (command === process.execPath && nodeThrows) throw new Error("spawn denied");
    const unavailable = command === desk && !deskAvailable;
    const child = Object.assign(new EventEmitter(), {
      stdin: Object.assign(new EventEmitter(), {
        end(bytes: string) {
          const payload = JSON.parse(bytes);
          if (!unavailable) sent.push({ command, argv, payload });
          const finish = () => unavailable ? child.emit("error", new Error("ENOENT")) : child.emit("close", 0);
          if (command === desk && payload.eventName === "PreToolUse" && payload.toolUseId === "call_2") {
            finishPre = finish;
          } else queueMicrotask(finish);
        },
      }),
      unref() {},
    });
    return child;
  }) as unknown as typeof childProcess.spawn;
  syncBuiltinESMExports();

  const pluginUrl = pathToFileURL(pluginPath);
  const v1Module = await import(pluginUrl.href);
  const legacyHooks = [];
  for (const [, initialize] of Object.entries(v1Module)) {
    assert.ok(typeof initialize === "function");
    legacyHooks.push(await initialize({ directory }));
  }
  assert.equal(legacyHooks.length, 1);
  const [v1] = legacyHooks;
  const shell = { sessionID: "ses_V1", tool: "bash", callID: "call_1", args: { command: "pwd", prompt: "secret" } };
  await v1["tool.execute.before"](shell, { args: shell.args });
  assert.equal(sent.length, 0, "hook returns before spawning Rocky");
  await v1["tool.execute.after"](shell, { metadata: { exit: 2 }, output: "Error: failed", response: "secret" });
  await v1["chat.message"]({ sessionID: "ses_V1", prompt: "secret" });
  await v1.event({ event: { type: "session.idle", properties: { sessionID: "ses_V1" } } });
  await setImmediate();
  assert.deepEqual(sent.map(({ argv }) => argv), Array.from({ length: 4 }, () => [entry, "hook", "agent-event", "opencode"]));
  assert.deepEqual(sent.map(({ payload }) => payload.eventName), ["PreToolUse", "PostToolUseFailure", "UserPromptSubmit", "Stop"]);
  assert.equal(sent[0].payload.command, undefined);
  assert.equal(sent[1].payload.command, "pwd");
  assert.equal(sent[1].payload.exitCode, 2);
  assert.equal(sent[1].payload.errorHead, "Error: failed");
  assert.doesNotMatch(JSON.stringify(sent), /secret/);

  sent.length = 0;
  const v1Event = (type: string) => v1.event({ event: { type, properties: { sessionID: shell.sessionID } } });
  await v1["chat.message"](shell);
  await v1Event("session.error");
  await v1Event("session.idle");
  await v1["chat.message"](shell);
  await v1Event("session.idle");
  await setImmediate();
  assert.deepEqual(sent.map(({ payload }) => payload.eventName), ["UserPromptSubmit", "StopFailure", "UserPromptSubmit", "Stop"]);
  assert.equal(sent[1].payload.turnId, sent[0].payload.turnId);
  assert.equal(sent[3].payload.turnId, sent[2].payload.turnId);
  assert.notEqual(sent[0].payload.turnId, sent[2].payload.turnId);

  sent.length = 0;
  deskAvailable = true;
  const hooks = new Map<string, (event: unknown) => void>();
  let subscription: AbortSignal | undefined;
  let subscribedTypes: string[] | undefined;
  pluginUrl.searchParams.set("__opencode_reload", "1");
  const v2Module = await import(pluginUrl.href);
  assert.equal(v2Module.default.id, "rocky.opencode");
  assert.equal(v2Module.default.setup, v2Module.default.server);
  const dispose = await v2Module.default.server({
    location: { directory },
    tool: { async hook(name: string, callback: (event: unknown) => void) { hooks.set(name, callback); } },
    event: { async *subscribe({ signal, types }: { signal: AbortSignal; types: string[] }) {
      subscription = signal;
      subscribedTypes = types;
      for (const type of ["session.created", "session.execution.started", "session.execution.failed", "session.deleted"]) {
        yield { type, id: `evt_${type}`, data: { sessionID: "ses_V2", thinking: "secret" } };
      }
    } },
  });
  const edit = { sessionID: "ses_V2", tool: "edit", id: "call_2", messageID: "msg_2", input: { path: "a.ts", args: "secret" } };
  hooks.get("execute.before")?.(edit);
  hooks.get("execute.after")?.({ ...edit, status: "completed", result: { output: "secret" } });
  hooks.get("execute.before")?.({ ...edit, sessionID: "ses_other", id: "call_other" });
  hooks.get("execute.after")?.({
    tool: "shell", id: "call_3", sessionID: "ses_V2", messageID: "msg_2", input: { command: "exit 7" },
    status: "completed", result: {
      output: { exitCode: 7, output: "Error: synthetic failure", wallTimeSeconds: 0.1 },
      metadata: { status: "completed" },
    },
  });
  await setImmediate();
  assert.ok(finishPre, "the first Desk child is running");
  assert.ok(sent.some(({ payload }) => payload.sessionId === "ses_other"), "an unrelated session can deliver");
  assert.deepEqual(sent.filter(({ payload }) => payload.toolUseId === "call_2").map(({ payload }) => payload.eventName), ["PreToolUse"]);
  finishPre();
  await setImmediate();
  await setImmediate();
  const deskEvents = sent.filter(({ command, payload }) => command === desk && payload.sessionId === "ses_V2");
  assert.deepEqual(deskEvents.map(({ payload }) => payload.eventName).sort(),
    ["PostToolUse", "PostToolUseFailure", "PreToolUse", "SessionEnd", "SessionStart", "StopFailure", "UserPromptSubmit"]);
  assert.ok(deskEvents.every(({ argv, payload }) =>
    argv.join(" ") === "desk-hook opencode" && payload.session_id === "ses_V2" && payload.hook_event_name === payload.eventName));
  assert.equal(deskEvents.find(({ payload }) => payload.eventName === "PreToolUse")?.payload.tool_input, undefined);
  assert.deepEqual(deskEvents.find(({ payload }) => payload.eventName === "PostToolUse")?.payload.tool_input, { file_path: join(directory, "a.ts") });
  assert.deepEqual(subscribedTypes, [
    "session.created", "session.execution.started", "session.execution.succeeded",
    "session.execution.failed", "session.execution.interrupted", "session.deleted",
  ]);
  assert.equal(sent.filter(({ argv, payload }) => argv.includes("listen-event") && payload.sessionId === "ses_V2").length, deskEvents.length);
  assert.doesNotMatch(JSON.stringify(sent), /secret/);
  const decoder = await loadHarnessDecoder("opencode");
  const failure = deskEvents.find(({ payload }) => payload.eventName === "PostToolUseFailure")?.payload;
  assert.ok(failure);
  assert.equal(failure.command, "exit 7");
  assert.equal(failure.exitCode, 7);
  assert.equal(failure.errorHead, "Error: synthetic failure");
  const decoded = decoder?.decodeHook(failure);
  assert.equal(decoded?.sessionId, "ses_V2");
  assert.equal(decoded?.outcome?.command, "exit 7");
  assert.equal(decoded?.outcome?.exitCode, 7);

  sent.length = 0;
  deskAvailable = false;
  hooks.get("execute.after")?.({
    ...edit, tool: "write", id: "call_4", input: { path: "b.ts" }, status: "completed", result: {},
  });
  const shellOutcomes = {
    call_sigterm: { exitCode: null, signal: "SIGTERM", output: "captured before termination" },
    call_no_output: { exitCode: null, signal: "SIGTERM", output: "" },
    call_background: { exitCode: null, shellID: "shell_background", output: "" },
  };
  for (const [id, output] of Object.entries(shellOutcomes)) {
    hooks.get("execute.after")?.({
      tool: "shell", id, sessionID: "ses_V2", messageID: "msg_2", input: { command: "sleep 1" },
      status: "completed", result: { output },
    });
  }
  await setImmediate();
  assert.deepEqual(sent[0]?.argv, [entry, "hook", "agent-event", "opencode"]);
  assert.equal(sent[0]?.payload.filePath, join(directory, "b.ts"));
  const signaled = sent.find(({ payload }) => payload.toolUseId === "call_sigterm")?.payload;
  assert.equal(signaled?.eventName, "PostToolUseFailure");
  assert.equal(signaled?.exitCode, undefined);
  assert.equal(signaled?.errorHead, "captured before termination");
  assert.equal(decoder?.decodeHook(signaled)?.outcome?.exitCodeSource, "unknown");
  const silent = sent.find(({ payload }) => payload.toolUseId === "call_no_output")?.payload;
  assert.equal(silent?.eventName, "PostToolUseFailure");
  assert.equal(silent?.errorHead, "Terminated by SIGTERM");
  const background = sent.find(({ payload }) => payload.toolUseId === "call_background")?.payload;
  assert.equal(background?.eventName, "PostToolUse");
  assert.equal(background?.errorHead, undefined);
  dispose();
  assert.equal(subscription?.aborted, true);

  nodeThrows = true;
  const partial = await v2Module.default.setup({ tool: { hook() { throw new Error("hook unavailable"); } } });
  await v1["tool.execute.before"](shell);
  await setImmediate();
  partial();
});

test("OpenCode rejects unknown events and strips extra fields and file claims before Listening", async () => {
  const decoder = await loadHarnessDecoder("opencode");
  const payload = {
    eventName: "PreToolUse", sessionId: "ses_opencode", toolName: "bash", command: "private",
    prompt: "private", args: { private: true }, response: "private", transcript: "private", thinking: "private",
    repoRoot: process.cwd(), fileRel: "private", episode: "private", summaryRef: "private",
  };
  const decoded = decoder?.decodeHook(payload);
  assert.ok(decoded);
  assert.equal(decoded.outcome, undefined);
  assert.equal(decoder?.decodeHook({ ...payload, eventName: "constructor" }), undefined);
  assert.equal(decoder?.decodeHook({ ...payload, sessionId: "../invalid" }), undefined);
  const listening = projectToListening(decoded, { hostConsent: true, repoConsent: true, surface: "cli" });
  assert.deepEqual(listening?.refs, { session: payload.sessionId });
  assert.doesNotMatch(JSON.stringify(listening), /private|direct|wrote_version/);
});

test("a short-lived OpenCode host drains both tool events within a bounded exit window", (t) => {
  const directory = mkdtempSync(join(tmpdir(), "rocky-opencode-exit-"));
  t.after(() => rmSync(directory, { recursive: true, force: true }));
  writeFileSync(join(directory, "package.json"), '{"type":"module"}');
  const entry = join(directory, "capture.mjs");
  const output = join(directory, "events.txt");
  writeFileSync(entry, `
import { appendFileSync, readFileSync } from "node:fs";
const { eventName } = JSON.parse(readFileSync(0, "utf8"));
appendFileSync(${JSON.stringify(output)}, eventName + "\\n");
if (eventName === "PreToolUse") setTimeout(() => {}, Number(process.env.ROCKY_TEST_DELIVERY_DELAY));
`);
  writeFileSync(join(directory, "rocky-opencode.js"), renderOpencodePlugin({
    rockyHome: directory, paths: { nodePath: process.execPath, entryPath: entry },
  }));
  const host = join(directory, "host.mjs");
  writeFileSync(host, `
import initialize from "./rocky-opencode.js";
const hooks = await initialize({ directory: process.cwd() });
const tool = { sessionID: "ses_exit", tool: "edit", callID: "call_exit" };
await hooks["tool.execute.before"](tool);
await hooks["tool.execute.after"](tool, {});
`);
  const run = (preDelay: string) => {
    const result = spawnSync(process.execPath, [host], {
      cwd: directory, encoding: "utf8", timeout: 5_000,
      env: { ...process.env, ROCKY_TEST_DELIVERY_DELAY: preDelay },
    });
    assert.ifError(result.error);
    assert.equal(result.status, 0, result.stderr);
    return readFileSync(output, "utf8").trim().split("\n");
  };
  assert.deepEqual(run("150"), ["PreToolUse", "PostToolUse"]);
  rmSync(output);
  assert.deepEqual(run("10000"), ["PreToolUse"]);
});

test("the OpenCode CLI lane records only witnessed shell outcomes under the OpenCode agent stamp", (t) => {
  const home = mkdtempSync(join(tmpdir(), "rocky-opencode-agent-"));
  t.after(() => rmSync(home, { recursive: true, force: true }));
  const entry = fileURLToPath(new URL("../index.js", import.meta.url));
  const payload = {
    sessionId: "ses_opencode", toolName: "shell", toolUseId: "call_1", cwd: home,
    command: "rocky-opencode-test", exitCode: 3, errorHead: "Error: synthetic command failure",
  };
  const send = (eventName: string, command = payload.command) => {
    const result = spawnSync(process.execPath, [entry, "hook", "agent-event", "opencode"], {
      cwd: home, env: { ...process.env, ROCKY_HOME: home, ROCKY_LISTEN_HOSTS: "" },
      input: JSON.stringify({ ...payload, command, eventName }), encoding: "utf8",
    });
    assert.equal(result.status, 0, result.stderr);
    assert.equal(result.stdout, "");
  };
  const memory = join(home, "memory.jsonl");
  send("PreToolUse");
  send("PostToolUseFailure", 'rocky run "npm test"');
  assert.equal(existsSync(memory), false);
  send("PostToolUseFailure");
  const [failure] = readFileSync(memory, "utf8").trim().split("\n").map((line) => JSON.parse(line));
  assert.equal(failure.exitCode, 3);
  assert.deepEqual(failure.agent, { vendor: "opencode", session: "ses_opencode", toolUseId: "call_1" });
});
