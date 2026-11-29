// Managed by Rocky setup.
import { spawn } from "node:child_process";
import { createRequire } from "node:module";
import { isAbsolute, resolve } from "node:path";

const rocky = /* ROCKY_PLUGIN_CONFIG */ null;
const shellTools = new Set(["bash", "powershell", "shell"]);
const deskEdits = new Map([["edit", "Edit"], ["write", "Write"], ["multiedit", "MultiEdit"]]);

function text(value, max) {
  return typeof value === "string" && value.length > 0 && value.length <= max ? value : undefined;
}

function launch(command, args, data, onError = () => {}, onSpawn) {
  let child;
  try {
    child = spawn(command, args, {
      detached: true, windowsHide: true, stdio: ["pipe", "ignore", "ignore"],
      env: { ...process.env, ROCKY_HOME: rocky.home },
    });
  } catch {
    onError();
    return;
  }
  child.once("error", onError);
  if (onSpawn) child.once("spawn", onSpawn);
  try {
    child.stdin.on("error", () => {});
    child.stdin.end(JSON.stringify(data));
    child.unref();
  } catch {
    // OpenCode never waits for the child or observes its errors.
  }
}

function emit(eventName, session, directory, tool) {
  const sessionId = text(session, 128);
  if (!rocky || !sessionId || !/^[A-Za-z0-9][A-Za-z0-9_-]*$/u.test(sessionId)) return;
  const cwd = text(directory, 4096);
  const data = { eventName, sessionId, cwd, ts: Date.now(), ...tool };
  setImmediate(() => {
    const cli = (action, args = [], payload = data) => {
      launch(rocky.node, [rocky.entry, "hook", action, "opencode", ...args], payload);
    };
    const fallback = () => cli("agent-event");
    if (!rocky.desk) return fallback();
    const { toolName, toolUseId, turnId, command, filePath, exitCode, errorHead } = data;
    // Existing Desk binaries also accept the original snake-case event fields.
    launch(rocky.desk, ["desk-hook", "opencode"], {
      ...data, hook_event_name: eventName, session_id: sessionId, tool_name: deskEdits.get(toolName) ?? toolName,
      tool_use_id: toolUseId, turn_id: turnId, exit_code: exitCode, error: errorHead,
      tool_input: command || filePath ? { command, file_path: filePath } : undefined,
    }, fallback, () => {
      if (process.env.ROCKY_LISTEN_HOSTS?.split(",").some((host) => host.trim() === "opencode")) {
        cli("listen-event", ["--surface", "cli"], { eventName, sessionId, toolName, nativeId: data.nativeId, ts: data.ts });
      }
    });
  });
}

function observeTool(directory, after, input, output, version) {
  try {
    const toolName = text(input.tool, 256);
    if (!toolName) return;
    const toolUseId = text(input.callID ?? input.id, 256);
    const turnId = text(input.messageID, 256);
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
        tool.filePath = text(args?.path ?? args?.filePath ?? args?.file_path, 4096);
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
  ["session.idle", "Stop"],
  ["session.deleted", "SessionEnd"],
]);
const v2Events = new Map([
  ["session.created", "SessionStart"],
  ["session.execution.started", "UserPromptSubmit"],
  ["session.execution.succeeded", "Stop"],
  ["session.execution.failed", "Stop"],
  ["session.execution.interrupted", "Stop"],
  ["session.deleted", "SessionEnd"],
]);

async function legacyPlugin(ctx) {
  const directory = ctx?.directory;
  return {
    "tool.execute.before": async (input) => observeTool(directory, false, input),
    "tool.execute.after": async (input, output) => observeTool(directory, true, input, output, 1),
    "chat.message": async (input) => emit("UserPromptSubmit", input?.sessionID, directory),
    event: async (input) => {
      const event = input?.event;
      const phase = v1Events.get(event?.type);
      const info = event?.properties?.info;
      if (phase) emit(phase, info?.id ?? event?.properties?.sessionID, info?.directory ?? directory);
    },
  };
}

async function setup(ctx) {
  const directory = ctx?.location?.directory;
  for (const [name, after] of [["execute.before", false], ["execute.after", true]]) {
    try {
      await ctx?.tool?.hook(name, (event) => observeTool(directory, after, event));
    } catch {
      // Keep any other hooks this OpenCode version supports.
    }
  }
  const controller = new AbortController();
  void (async () => {
    try {
      for await (const event of ctx?.event?.subscribe({ types: [...v2Events.keys()], signal: controller.signal })) {
        const phase = v2Events.get(event.type);
        if (phase) emit(phase, event.data?.sessionID, directory, { nativeId: text(event.id, 256) });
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
