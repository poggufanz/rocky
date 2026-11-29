import { spawn, spawnSync } from "node:child_process";
import { randomUUID } from "node:crypto";
import { readFileSync } from "node:fs";
import { AGENT_SESSION_ENV, WRAPPED_AGENT_ENV } from "../core/agent-session.js";
import { signalExit } from "../core/exec.js";
import { resolveRockyPaths } from "../core/state-paths.js";
import { resolvePlatformPackage } from "../setup/auto/binaries.js";
import { deskHookBinFor } from "../setup/auto/command.js";
import { detail, say } from "../ui/rocky.js";
import { CliUsageError } from "./cli-args.js";

const USAGE = "rocky wrap [--harness <name>] -- <cmd> [args...]";
const DESK_HOOK_TIMEOUT_MS = 2_000;

function isForegroundControllingTty(): boolean {
  let group: string | undefined;
  let foregroundGroup: string | undefined;
  if (process.platform === "linux") {
    try {
      const stat = readFileSync("/proc/self/stat", "utf8");
      // The parenthesized command name can itself contain spaces and parentheses.
      const commandEnd = stat.lastIndexOf(")");
      if (commandEnd !== -1) {
        const fields = stat.slice(commandEnd + 1).trim().split(/\s+/u);
        group = fields[2];
        foregroundGroup = fields[5];
      }
    } catch {
      // procfs can be unavailable in a restricted environment.
    }
  }
  if (group === undefined || foregroundGroup === undefined) {
    const ps = spawnSync("/bin/ps", ["-o", "pgid=", "-o", "tpgid=", "-p", String(process.pid)], {
      encoding: "utf8",
      stdio: ["ignore", "pipe", "ignore"],
      timeout: 500,
      maxBuffer: 1024,
    });
    if (ps.status === 0) [group, foregroundGroup] = ps.stdout.trim().split(/\s+/u);
  }
  const pgrp = Number(group);
  const tpgid = Number(foregroundGroup);
  if (!Number.isInteger(pgrp) || !Number.isInteger(tpgid)) return process.stdin.isTTY === true;
  return tpgid > 0 && tpgid === pgrp;
}

function parseWrapArgs(argv: readonly string[]) {
  const [first, name] = argv;
  const hasHarness = first === "--harness";
  if (hasHarness && (name === undefined || !/^[a-z0-9][a-z0-9_-]{0,255}$/i.test(name))) {
    throw new CliUsageError("provide a harness name made of letters, digits, hyphens, or underscores", USAGE);
  }
  const [separator, command, ...args] = argv.slice(hasHarness ? 2 : 0);
  if (separator !== "--" || command === undefined || command.trim() === "") {
    throw new CliUsageError("provide an executable after --", USAGE);
  }
  return { harness: hasHarness ? name : "generic", command, args };
}

export async function wrap(argv: readonly string[]): Promise<number> {
  if (argv.length === 1 && (argv[0] === "--help" || argv[0] === "-h")) {
    say("Launch an agent in a Rocky session.");
    detail(`usage: ${USAGE}`);
    detail("Pass an executable and its arguments. The harness defaults to generic.");
    detail("On Windows, pass a script interpreter for agents launched by a script.");
    return 0;
  }
  const { harness, command, args } = parseWrapArgs(argv);
  const sessionId = randomUUID();
  const cwd = process.cwd();
  const { platform, arch } = process;
  const hook = deskHookBinFor(resolveRockyPaths().home, platform)
    ?? resolvePlatformPackage(platform, arch)?.binaries["rocky-hook"];
  const emit = async (hook_event_name: "SessionStart" | "Stop"): Promise<void> => {
    if (hook === undefined) return;
    try {
      const delivery = spawn(hook, ["desk-hook", harness], {
        stdio: ["pipe", "ignore", "ignore"],
        windowsHide: true,
        timeout: DESK_HOOK_TIMEOUT_MS,
        killSignal: "SIGKILL",
      });
      await new Promise<void>((resolve) => {
        delivery.once("close", resolve);
        delivery.on("error", () => {});
        delivery.stdin.on("error", () => {});
        delivery.stdin.end(JSON.stringify({ hook_event_name, session_id: sessionId, cwd }));
      });
    } catch {
      // Desk delivery is best effort.
    }
  };

  let child: ReturnType<typeof spawn> | undefined;
  let cancelled: NodeJS.Signals | undefined;
  // shortcut: foreground Ctrl-C and PID-directed SIGINT look alike in Node, revisit if signal metadata becomes available.
  const onInterrupt = (): void => {
    if (child === undefined) cancelled ??= "SIGINT";
    else if (platform !== "win32" && !isForegroundControllingTty()) child.kill("SIGINT");
  };
  const onTerminate = (): void => {
    if (child === undefined) cancelled ??= "SIGTERM";
    else child.kill("SIGTERM");
  };
  process.on("SIGINT", onInterrupt);
  process.on("SIGTERM", onTerminate);
  try {
    await emit("SessionStart");
    if (cancelled !== undefined) return signalExit(cancelled);
    return await new Promise<number>((resolve) => {
      child = spawn(command, args, {
        stdio: "inherit",
        env: { ...process.env, [AGENT_SESSION_ENV]: sessionId, [WRAPPED_AGENT_ENV]: `${sessionId}:${harness}` },
      });
      child.once("error", (error) => {
        say(`Could not start the wrapped command. ${error.message}`);
        resolve(127);
      });
      child.once("close", (code, signal) => resolve(code ?? signalExit(signal)));
    });
  } finally {
    await emit("Stop");
    process.off("SIGTERM", onTerminate);
    process.off("SIGINT", onInterrupt);
  }
}
