// Managed by Rocky setup.
import { spawn } from "node:child_process";
import { randomUUID } from "node:crypto";
import { isAbsolute, resolve } from "node:path";
import { setTimeout as delay } from "node:timers/promises";

interface Config {
  id: "pi" | "omp";
  node: string;
  entry: string;
  desk?: string;
  home: string;
}

interface NativeEvent {
  toolName?: unknown;
  toolCallId?: unknown;
  input?: {
    command?: unknown; cwd?: unknown; workdir?: unknown;
    path?: unknown; filePath?: unknown; paths?: unknown;
    async?: boolean; name?: string; notify?: string;
  };
  isError?: boolean;
  details?: { exitCode?: unknown; timedOut?: boolean; async?: { state?: string } };
  structuredContent?: { exit_code?: unknown };
  content?: { type: string; text?: string }[];
  message?: { stopReason?: string };
  outcome?: string;
}

interface ExtensionContext {
  cwd: string;
  sessionManager: { getSessionId(): string };
}

type NativeEventName = "tool_call" | "tool_result" | "turn_start" | "turn_end" | "session_start" | "session_shutdown";
interface ExtensionAPI {
  on(name: NativeEventName, handler: (event: NativeEvent, ctx: ExtensionContext) => void | Promise<void>): void;
}

const config = /* ROCKY_PLUGIN_CONFIG */ null as Config | null;
const shellTools = new Set(["bash", "powershell", "shell"]);
const editTools = new Map([["edit", "Edit"], ["write", "Write"], ["multiedit", "MultiEdit"]]);

function text(value: unknown, max: number): string | undefined {
  return typeof value === "string" && value.length > 0 && value.length <= max ? value : undefined;
}

function launch(rocky: Config, command: string, args: string[], data: object): Promise<boolean> {
  return new Promise((done) => {
    try {
      const child = spawn(command, args, {
        detached: true, windowsHide: true, stdio: ["pipe", "ignore", "ignore"],
        env: { ...process.env, ROCKY_HOME: rocky.home },
      });
      const timer = setTimeout(() => {
        child.kill("SIGKILL");
      }, 4_000);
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
    } catch {
      done(false);
    }
  });
}

export default function rockyExtension(api: ExtensionAPI): void {
  if (!config) return;
  const rocky: Config = config;
  const queues = new Map<string, Promise<void>>();
  let pending = 0;
  const turns = new Map<string, string>();

  function observe(name: NativeEventName, event: NativeEvent, ctx: ExtensionContext): Promise<void> | undefined {
    const sessionId = ctx.sessionManager.getSessionId();
    if (!/^[A-Za-z0-9][A-Za-z0-9_-]{0,127}$/u.test(sessionId)) return;
    let cwd = text(ctx.cwd, 4096);
    let eventName: string;
    let toolName: string | undefined;
    let toolUseId: string | undefined;
    let filePath: string | undefined;
    let command: string | undefined;
    let exitCode: number | undefined;
    let errorHead: string | undefined;

    switch (name) {
      case "session_start":
        eventName = "SessionStart";
        turns.delete(sessionId);
        break;
      case "session_shutdown":
        eventName = "SessionEnd";
        break;
      case "turn_start":
        eventName = "UserPromptSubmit";
        turns.set(sessionId, randomUUID());
        break;
      case "turn_end":
        eventName = event.outcome === "failed" || event.outcome === "aborted"
          || event.message?.stopReason === "error" || event.message?.stopReason === "aborted" ? "StopFailure" : "Stop";
        break;
      default: {
        toolName = text(event.toolName, 256)?.toLowerCase();
        if (!toolName) return;
        toolUseId = text(event.toolCallId, 256);
        eventName = "PreToolUse";
        if (name === "tool_call") break;

        let failed = event.isError === true;
        if (shellTools.has(toolName)) {
          const requestedCwd = text(event.input?.cwd ?? event.input?.workdir, 4096);
          if (requestedCwd && !/\p{Cc}/u.test(requestedCwd) && !/^[\w+.-]+:\/\//u.test(requestedCwd)) {
            cwd = isAbsolute(requestedCwd) ? requestedCwd : cwd && resolve(cwd, requestedCwd);
          }
          command = text(event.input?.command, 4096);
          const output = event.content?.find(({ type, text }) => type === "text" && typeof text === "string")?.text;
          let code = event.structuredContent?.exit_code ?? event.details?.exitCode;
          if (code === undefined && failed && output) {
            // Older Pi versions report the shell exit status in the final diagnostic line.
            const match = /(?:^|\n)Command exited with code (-?\d+)\s*$/u.exec(output.slice(-128));
            if (match) code = Number(match[1]);
          }
          const background = event.details?.async?.state === "running"
            || event.input?.async === true || Boolean(event.input?.name?.trim() || event.input?.notify?.trim());
          if (code === undefined && event.isError === false && !event.details?.timedOut && !background) code = 0;
          if (typeof code === "number" && Number.isInteger(code) && code >= -2147483648 && code <= 2147483647) {
            exitCode = code;
            failed ||= code !== 0;
          }
          if (failed) errorHead = output?.slice(0, 2048);
        } else if (!failed && editTools.has(toolName)) {
          const paths = event.input?.paths;
          const target = text(event.input?.path ?? event.input?.filePath
            ?? (Array.isArray(paths) && paths.length === 1 ? paths[0] : undefined), 4096);
          if (target && !/\p{Cc}/u.test(target) && !/^[\w+.-]+:\/\//u.test(target)) {
            filePath = isAbsolute(target) ? target : cwd && resolve(cwd, target);
          }
        }
        eventName = failed ? "PostToolUseFailure" : "PostToolUse";
        break;
      }
    }

    const turnId = turns.get(sessionId);
    if (name === "turn_end" || name === "session_shutdown") turns.delete(sessionId);
    if (pending >= 64) return queues.get(sessionId);
    const nativeId = toolUseId ? [eventName, toolUseId].join(":") : turnId && [eventName, turnId].join(":");
    const listening = { eventName, sessionId, toolName, nativeId, ts: Date.now() };
    const data = { ...listening, turnId, toolUseId, cwd, filePath, command, exitCode, errorHead };
    pending++;
    // Keep lifecycle and tool writes ordered without delaying an extension hook.
    const tail = (queues.get(sessionId) ?? Promise.resolve()).then(async () => {
      const cli = (action: string, payload: object) => launch(rocky, rocky.node,
        [rocky.entry, "hook", action, rocky.id], payload);
      // The snake-case fields also let a previously installed Desk hook read the event.
      const deskData = {
        ...data, hook_event_name: eventName, session_id: sessionId, turn_id: turnId, tool_use_id: toolUseId,
        tool_name: toolName && (editTools.get(toolName) ?? toolName), exit_code: exitCode, error: errorHead,
        tool_input: command || filePath ? { command, file_path: filePath } : undefined,
      };
      if (!rocky.desk || !await launch(rocky, rocky.desk, ["desk-hook", rocky.id], deskData)) {
        await cli("agent-event", data);
      } else if (process.env.ROCKY_LISTEN_HOSTS?.split(",").some((id) => id.trim() === rocky.id)) {
        // Listening also checks its own consent at ingress.
        await cli("listen-event", listening);
      }
    }).catch(() => {}).finally(() => {
      pending--;
      if (queues.get(sessionId) === tail) queues.delete(sessionId);
    });
    queues.set(sessionId, tail);
    return tail;
  }

  for (const name of ["tool_call", "tool_result", "turn_start", "turn_end", "session_start", "session_shutdown"] as const) {
    try {
      api.on(name, (event, ctx) => {
        try {
          const delivery = observe(name, event, ctx);
          if (name === "session_shutdown" && delivery) return Promise.race([delivery, delay(750, undefined, { ref: false })]);
        } catch {
          // Capture must never change a host action or tool result.
        }
      });
    } catch {
      // Older hosts may omit an optional lifecycle event.
    }
  }
}
