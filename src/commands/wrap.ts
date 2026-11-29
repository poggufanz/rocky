import { spawn, spawnSync } from "node:child_process";
import { randomUUID } from "node:crypto";
import { AGENT_SESSION_ENV, WRAPPED_AGENT_ENV } from "../core/agent-session.js";
import { signalExit } from "../core/exec.js";
import { resolveRockyPaths } from "../core/state-paths.js";
import { resolvePlatformPackage } from "../setup/auto/binaries.js";
import { deskHookBinFor } from "../setup/auto/command.js";
import { detail, say } from "../ui/rocky.js";
import { CliUsageError } from "./cli-args.js";

const USAGE = "rocky wrap [--harness <name>] -- <cmd> [args...]";
const DESK_HOOK_TIMEOUT_MS = 2_000;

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
  const emit = (hook_event_name: "SessionStart" | "Stop"): void => {
    if (hook === undefined) return;
    try {
      spawnSync(hook, ["desk-hook", harness], {
        input: JSON.stringify({ hook_event_name, session_id: sessionId, cwd }),
        stdio: ["pipe", "ignore", "ignore"],
        windowsHide: true,
        timeout: DESK_HOOK_TIMEOUT_MS,
        killSignal: "SIGKILL",
      });
    } catch {
      // Desk delivery is best effort.
    }
  };

  let child: ReturnType<typeof spawn> | undefined;
  // The foreground process group already receives Ctrl-C. Windows delivers its own console event.
  const onInterrupt = (): void => {
    if (platform !== "win32" && !process.stdin.isTTY) child?.kill("SIGINT");
  };
  const onTerminate = (): void => { child?.kill("SIGTERM"); };
  process.on("SIGINT", onInterrupt);
  process.on("SIGTERM", onTerminate);
  try {
    emit("SessionStart");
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
    emit("Stop");
    process.off("SIGTERM", onTerminate);
    process.off("SIGINT", onInterrupt);
  }
}
