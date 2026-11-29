// Managed by Rocky setup.
import { spawn } from "node:child_process";
import { randomUUID } from "node:crypto";
import { createRequire } from "node:module";
import { isAbsolute, resolve } from "node:path";
import { setImmediate as nextTurn } from "node:timers/promises";

const rocky = /* ROCKY_PLUGIN_CONFIG */ null;
const shellTools = new Set(["bash", "powershell", "shell"]);
const deskEdits = new Map([["edit", "Edit"], ["write", "Write"], ["multiedit", "MultiEdit"]]);
const queues = new Map();
let pending = 0;
let drain = new AbortController();
let drainTimer;

function drainBeforeExit() {
  // One referenced timer keeps the whole queue alive when the host would otherwise exit.
  drainTimer = setTimeout(() => drain.abort(), 2_000);
}

function text(value, max) {
  return typeof value === "string" && value.length > 0 && value.length <= max ? value : undefined;
}

function launch(command, args, data) {
  if (drain.signal.aborted) return Promise.resolve(false);
  return new Promise((done) => {
    const child = spawn(command, args, {
      detached: true, windowsHide: true, stdio: ["pipe", "ignore", "ignore"],
      signal: drain.signal, killSignal: "SIGKILL",
      env: { ...process.env, ROCKY_HOME: rocky.home },
    });
    const timer = setTimeout(() => child.kill("SIGKILL"), 4_000);
    timer.unref();
    child.once("error", () => {
      clearTimeout(timer);
      done(false);
    });
    child.once("close", (code) => {
      clearTimeout(timer);
      done(code === 0);
    });
    child.stdin.on("error", () => {});
    child.stdin.end(JSON.stringify(data));
    child.unref();
  }).catch(() => false);
}

function emit(eventName, session, directory, tool) {
  const sessionId = text(session, 128);
  if (!rocky || !sessionId || !/^[A-Za-z0-9][A-Za-z0-9_-]*$/u.test(sessionId) || pending >= 64) return;
  const cwd = text(directory, 4096);
  const data = { eventName, sessionId, cwd, ts: Date.now(), ...tool };
  if (pending++ === 0) process.once("beforeExit", drainBeforeExit);
  // Wait for each delivery before spawning the next child for this session.
  const tail = (queues.get(sessionId) ?? nextTurn()).then(async () => {
    const cli = (action, args = [], payload = data) =>
      launch(rocky.node, [rocky.entry, "hook", action, "opencode", ...args], payload);
    const { toolName, toolUseId, turnId, command, filePath, exitCode, errorHead } = data;
    // Existing Desk binaries also accept the original snake-case event fields.
    const delivered = rocky.desk && await launch(rocky.desk, ["desk-hook", "opencode"], {
      ...data, hook_event_name: eventName, session_id: sessionId, tool_name: deskEdits.get(toolName) ?? toolName,
      tool_use_id: toolUseId, turn_id: turnId, exit_code: exitCode, error: errorHead,
      tool_input: command || filePath ? { command, file_path: filePath } : undefined,
    });
    if (!delivered) await cli("agent-event");
    else if (process.env.ROCKY_LISTEN_HOSTS?.split(",").some((host) => host.trim() === "opencode")) {
      await cli("listen-event", ["--surface", "cli"], { eventName, sessionId, toolName, nativeId: data.nativeId, ts: data.ts });
    }
  }).catch(() => {}).finally(() => {
    if (queues.get(sessionId) === tail) queues.delete(sessionId);
    if (--pending === 0) {
      clearTimeout(drainTimer);
      process.removeListener("beforeExit", drainBeforeExit);
      if (drain.signal.aborted) drain = new AbortController();
    }
  });
  queues.set(sessionId, tail);
}

function observeLifecycle(turns, phase, session, directory, nativeId) {
  if (phase === "UserPromptSubmit") turns.set(session, randomUUID());
  const turnId = turns.get(session);
  if (phase === "Stop" || phase === "StopFailure" || phase === "SessionEnd") turns.delete(session);
  emit(phase, session, directory, { turnId, nativeId });
}

function observeTool(turns, directory, after, input, output, version) {
  try {
    const toolName = text(input.tool, 256);
    if (!toolName) return;
    const toolUseId = text(input.callID ?? input.id, 256);
    const turnId = turns.get(input.sessionID);
    const tool = { toolName, toolUseId, turnId };
    let cwd = directory;
    let failed = false;
    if (after) {
      const args = version === 1 ? input.args : input.input;
      const result = version === 1 ? output : input.result;
      failed = input.status === "error";
      if (shellTools.has(toolName)) {
        const workdir = text(args?.workdir, 4096);
        if (workdir && !/\p{Cc}/u.test(workdir)) {
          cwd = isAbsolute(workdir) ? workdir : directory && resolve(directory, workdir);
        }
        const structured = result?.output;
        const exitCode = structured?.exitCode !== undefined
          ? structured.exitCode : result?.metadata?.exitCode ?? result?.metadata?.exit;
        const signal = input.status === "completed" && exitCode === null
          ? text(structured?.signal, 64)?.trim() : undefined;
        failed ||= Boolean(signal);
        if (Number.isInteger(exitCode) && exitCode >= -2147483648 && exitCode <= 2147483647) {
          tool.exitCode = exitCode;
          failed ||= exitCode !== 0;
        }
        tool.command = text(args?.command, 4096);
        if (failed) {
          const outputText = structured?.output ?? result?.metadata?.output
            ?? (typeof structured === "string" ? structured : input.error?.message);
          if (typeof outputText === "string" && outputText.length > 0) tool.errorHead = outputText.slice(0, 2048);
          else if (signal) tool.errorHead = `Terminated by ${signal}`;
        }
      } else if (!failed && deskEdits.has(toolName)) {
        const path = text(args?.path ?? args?.filePath ?? args?.file_path, 4096);
        if (path && !/\p{Cc}/u.test(path) && !/^[\w+.-]+:\/\//u.test(path)) {
          tool.filePath = isAbsolute(path) ? path : directory && resolve(directory, path);
        }
      }
    }
    const event = after ? failed ? "PostToolUseFailure" : "PostToolUse" : "PreToolUse";
    emit(event, input.sessionID, cwd, { ...tool, nativeId: toolUseId && `${event}:${toolUseId}` });
  } catch {
    // Hook payload and capture failures are observational.
  }
}

const v1Events = new Map([
  ["session.created", "SessionStart"],
  ["session.error", "StopFailure"],
  ["session.idle", "Stop"],
  ["session.deleted", "SessionEnd"],
]);
const v2Events = new Map([
  ["session.created", "SessionStart"],
  ["session.execution.started", "UserPromptSubmit"],
  ["session.execution.succeeded", "Stop"],
  ["session.execution.failed", "StopFailure"],
  ["session.execution.interrupted", "StopFailure"],
  ["session.deleted", "SessionEnd"],
]);

async function legacyPlugin(ctx) {
  const directory = ctx?.directory;
  const turns = new Map();
  const failedSessions = new Set();
  return {
    "tool.execute.before": async (input) => observeTool(turns, directory, false, input),
    "tool.execute.after": async (input, output) => observeTool(turns, directory, true, input, output, 1),
    "chat.message": async (input) => {
      failedSessions.delete(input?.sessionID);
      observeLifecycle(turns, "UserPromptSubmit", input?.sessionID, directory);
    },
    event: async (input) => {
      const event = input?.event;
      const phase = v1Events.get(event?.type);
      const info = event?.properties?.info;
      const sessionId = info?.id ?? event?.properties?.sessionID;
      if (!phase || !sessionId) return;
      if (phase === "Stop" && failedSessions.has(sessionId)) return;
      if (phase === "StopFailure") failedSessions.add(sessionId);
      if (phase === "SessionStart" || phase === "SessionEnd") failedSessions.delete(sessionId);
      observeLifecycle(turns, phase, sessionId, info?.directory ?? directory);
    },
  };
}

async function setup(ctx) {
  const directory = ctx?.location?.directory;
  const turns = new Map();
  for (const [name, after] of [["execute.before", false], ["execute.after", true]]) {
    try {
      await ctx?.tool?.hook(name, (event) => observeTool(turns, directory, after, event));
    } catch {
      // Keep any other hooks this OpenCode version supports.
    }
  }
  const controller = new AbortController();
  void (async () => {
    try {
      for await (const event of ctx?.event?.subscribe({ types: [...v2Events.keys()], signal: controller.signal })) {
        const phase = v2Events.get(event.type);
        if (phase) observeLifecycle(turns, phase, event.data?.sessionID, directory, text(event.id, 256));
      }
    } catch {
      // Older hosts or a closed stream can omit lifecycle capture.
    }
  })();
  return () => controller.abort();
}

function hasVirtualOpenCodeSdk() {
  if (typeof globalThis.Bun === "undefined") return false;
  const sdk = "@opencode/plugin";
  try {
    // Bun resolves a host-registered virtual module to its bare name.
    return createRequire(import.meta.url).resolve(sdk) === sdk;
  } catch {
    return false;
  }
}

// V2's Node loader tags local imports for reloads.
const v2 = new URL(import.meta.url).searchParams.has("__opencode_reload") || hasVirtualOpenCodeSdk();
export default v2 ? { id: "rocky.opencode", setup, server: setup } : legacyPlugin;
