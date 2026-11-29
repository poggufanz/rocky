import { lstatSync, readdirSync } from "node:fs";
import { dirname, join, posix, win32 } from "node:path";
import { COPILOT_HOOK_EVENTS } from "../harnesses/decoders/copilot-cli.js";
import {
  inspectHookDirectories, isRockyCliHookEntry, parseQuotedCommandPath, quotePowerShellOrPosixPath,
  requireSafeAbsolutePath, topologyGuard, validateHooks, type JsonObject,
} from "./agent-hooks.js";
import { deskHookCommandFor } from "./desk-hooks.js";
import { readJsoncObject, type JsoncPathEdit } from "./json-config.js";

const CLI_MARKER = " hook agent-event ";
const COMMAND_KEYS = ["bash", "powershell", "command", "windows", "linux", "osx", "exec"] as const;
const POWERSHELL_WRAPPER = "try { ";
const POWERSHELL_END = " } catch {}; exit 0";
const BASH_END = " || true";
const REPO_HOOK_ARGS = /^(hook agent-event|desk-hook) (?:copilot-cli|vscode)(?: [a-zA-Z]+)?$/u;

export function copilotCliHookCommand(node: string, entry: string): string {
  const prefix = win32.isAbsolute(node) && !posix.isAbsolute(node) ? "& " : "";
  return `${prefix}${quotePowerShellOrPosixPath(requireSafeAbsolutePath(node, "Node"))} `
    + quotePowerShellOrPosixPath(requireSafeAbsolutePath(entry, "Copilot hook")) + CLI_MARKER + "copilot-cli";
}

export function copilotEventCommand(command: string, event: string): string {
  const invocation = `${command} ${event}`;
  if (event !== "preToolUse") return invocation;
  // Copilot denies the tool call if the hook launcher itself fails.
  return command.startsWith("& ") ? POWERSHELL_WRAPPER + invocation + POWERSHELL_END : invocation + BASH_END;
}

function unwrapCommand(command: string): string {
  if (command.startsWith(POWERSHELL_WRAPPER) && command.endsWith(POWERSHELL_END)) {
    return command.slice(POWERSHELL_WRAPPER.length, -POWERSHELL_END.length);
  }
  return command.endsWith(BASH_END) ? command.slice(0, -BASH_END.length) : command;
}

function cliPaths(launcher: string): [string, string] | undefined {
  if (launcher.startsWith("& ")) {
    const match = /^& '((?:[^']|'')+)' '((?:[^']|'')+)'$/u.exec(launcher);
    if (match === null) return undefined;
    const unquote = (path: string) => path.replace(/(['\u2018-\u201b])\1/gu, "$1");
    return [unquote(match[1]), unquote(match[2])];
  }
  const node = parseQuotedCommandPath(launcher, 0);
  const entry = parseQuotedCommandPath(launcher, node.next + 1);
  return entry.next === launcher.length ? [node.value, entry.value] : undefined;
}

function ownsCommand(value: unknown, deskCommands: ReadonlySet<string>): boolean {
  if (typeof value !== "string") return false;
  const invocation = unwrapCommand(value);
  const event = invocation.slice(invocation.lastIndexOf(" ") + 1);
  if (!COPILOT_HOOK_EVENTS.includes(event)) return false;
  const base = invocation.slice(0, -event.length - 1);
  if (value !== copilotEventCommand(base, event)) return false;
  if (deskCommands.has(base)) return true;
  const suffix = CLI_MARKER + "copilot-cli";
  if (!base.endsWith(suffix)) return false;
  try {
    const paths = cliPaths(base.slice(0, -suffix.length));
    return paths !== undefined && copilotCliHookCommand(...paths) === base && isRockyCliHookEntry(...paths);
  } catch {
    return false;
  }
}

export function copilotHookEdits(root: JsonObject, command: string | undefined, deskBins: readonly string[]) {
  if (root.version !== undefined && root.version !== 1) throw new Error("Unsupported Copilot hooks version");
  const hooks = validateHooks(root, "flat") ?? {};
  const deskCommands = new Set(deskBins.map((bin) => deskHookCommandFor(bin, "copilot-cli", () => true)));
  const edits: JsoncPathEdit[] = [];
  if (command !== undefined && root.version === undefined) edits.push({ path: ["version"], value: 1 });
  const key = command?.startsWith("& ") ? "powershell" : "bash";
  let owned = false;
  for (const event of new Set([...Object.keys(hooks), ...COPILOT_HOOK_EVENTS])) {
    const path = ["hooks", event];
    const existing = Object.getOwnPropertyDescriptor(hooks, event)?.value as JsonObject[] | undefined;
    const entries = existing ?? [];
    const desired = command === undefined || !COPILOT_HOOK_EVENTS.includes(event)
      ? undefined : copilotEventCommand(command, event);
    let kept = false;
    for (let index = entries.length - 1; index >= 0; index--) {
      const entry = entries[index];
      if (entry.type !== undefined && entry.type !== "command") continue;
      const present = COMMAND_KEYS.filter((key) => Object.hasOwn(entry, key));
      const managed = present.filter((key) => key !== "exec" && ownsCommand(entry[key], deskCommands));
      if (managed.length === 0) continue;
      owned = true;
      if (managed.length !== present.length) {
        for (const key of managed) edits.push({ path: [...path, index, key], value: undefined });
      } else if (desired === undefined || kept) {
        edits.push({ path: [...path, index], value: undefined });
      } else {
        kept = true;
        for (const old of managed) {
          if (old !== key) edits.push({ path: [...path, index, old], value: undefined });
        }
        if (entry[key] !== desired) edits.push({ path: [...path, index, key], value: desired });
      }
    }
    if (desired !== undefined && !kept) {
      const hook = { type: "command", [key]: desired };
      edits.push(existing === undefined
        ? { path, value: [hook], insert: true }
        : { path: [...path, entries.length], value: hook, insert: true });
    }
  }
  return { edits, owned, disabled: false };
}

function repoRockyCommand(value: unknown): boolean {
  if (typeof value !== "string") return false;
  const invocation = unwrapCommand(value);
  const split = invocation.search(/ (?:hook agent-event|desk-hook) /u);
  if (split < 0) return false;
  const args = REPO_HOOK_ARGS.exec(invocation.slice(split + 1));
  if (args === null) return false;
  const launcher = invocation.slice(0, split);
  const plain = launcher.replace(/^& /u, "");
  const executable = /^"([^"]+)"$|^'([^']+)'$|^(\S+)$/u.exec(plain)?.slice(1).find(Boolean);
  if (executable !== undefined && repoRockyLauncher(executable, args[1])) return true;
  if (args[1] !== "hook agent-event") return false;
  try {
    const paths = cliPaths(launcher);
    return paths !== undefined && isRockyCliHookEntry(...paths);
  } catch {
    return false;
  }
}

function repoRockyLauncher(executable: string, lane: string): boolean {
  const name = win32.basename(executable);
  return lane === "desk-hook" ? /^rocky-hook(?:\.exe)?$/u.test(name) : /^rocky(?:\.cmd|\.exe)?$/u.test(name);
}

function repoRockyExec({ exec, args }: JsonObject): boolean {
  if (typeof exec !== "string" || !Array.isArray(args) || args.some((arg) => typeof arg !== "string")) return false;
  const lane = REPO_HOOK_ARGS.exec(args.join(" "))?.[1];
  if (lane !== undefined && repoRockyLauncher(exec, lane)) return true;
  const [script, ...rest] = args;
  return typeof script === "string" && REPO_HOOK_ARGS.exec(rest.join(" "))?.[1] === "hook agent-event"
    && isRockyCliHookEntry(exec, script);
}

/** Check the current workspace's shared hook files without editing or running them. */
export function copilotRepoHookConflict(cwd: string): string | undefined {
  try {
    let root = cwd;
    while (!lstatSync(join(root, ".git"), { throwIfNoEntry: false })) {
      const parent = dirname(root);
      if (parent === root) {
        root = cwd;
        break;
      }
      root = parent;
    }
    const folder = join(root, ".github", "hooks");
    const topology = inspectHookDirectories(join(folder, "rocky.json"));
    if (topology.missing.length > 0) return undefined;
    const guard = topologyGuard(topology);
    const files = readdirSync(folder).filter((name) => name.endsWith(".json"));
    if (files.length > 128) throw new Error("Too many hook files");
    for (const name of files) {
      const path = join(folder, name);
      const metadata = lstatSync(path);
      if (metadata.isDirectory()) continue;
      if (!metadata.isFile() || metadata.size > 1024 * 1024) throw new Error("Unsafe hook file");
      const file = readJsoncObject(path);
      if (!guard.unchanged()) throw new Error("Hook directories changed");
      if (file.status !== "valid" || (file.value.version !== undefined && file.value.version !== 1)) continue;
      const hooks = validateHooks(file.value, "flat") ?? {};
      for (const entries of Object.values(hooks) as JsonObject[][]) {
        for (const entry of entries) {
          if (entry.type !== undefined && entry.type !== "command") continue;
          if (COMMAND_KEYS.some((key) => key !== "exec" && repoRockyCommand(entry[key])) || repoRockyExec(entry)) {
            return `Repository hook file already registers Rocky for Copilot or VS Code: ${path}`;
          }
        }
      }
    }
    if (!guard.unchanged()) throw new Error("Hook directories changed");
    return undefined;
  } catch {
    return "Unable to check repository Copilot and VS Code hook files safely.";
  }
}
