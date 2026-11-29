import { lstatSync, readdirSync } from "node:fs";
import { dirname, isAbsolute, join, posix, win32 } from "node:path";
import { COPILOT_HOOK_EVENTS } from "../harnesses/decoders/copilot-cli.js";
import {
  inspectHookDirectories, isRockyCliHookEntry, parseQuotedCommandPath, quotePowerShellOrPosixPath,
  requireSafeAbsolutePath, topologyGuard, validateHooks, type JsonObject,
} from "./agent-hooks.js";
import { deskHookCommandFor } from "./desk-hooks.js";
import { readJsoncObject, readJsonObject, type JsoncPathEdit } from "./json-config.js";

const CLI_MARKER = " hook agent-event ";
const COMMAND_KEYS = ["bash", "powershell", "command", "windows", "linux", "osx", "exec"] as const;
const POWERSHELL_WRAPPER = "try { ";
const POWERSHELL_END = " } catch {}; exit 0";
const BASH_END = " || true";
const PERSONAL_ARG = " --personal";
const REPO_HOOK_ARGS = /^(?:(hook agent-event|desk-hook) (?:copilot-cli|vscode)(?: [a-zA-Z]+)?|(hook listen-event) (?:copilot-cli|vscode) --surface local)$/u;

export function copilotCliHookCommand(node: string, entry: string): string {
  const prefix = win32.isAbsolute(node) && !posix.isAbsolute(node) ? "& " : "";
  return `${prefix}${quotePowerShellOrPosixPath(requireSafeAbsolutePath(node, "Node"))} `
    + quotePowerShellOrPosixPath(requireSafeAbsolutePath(entry, "Copilot hook")) + CLI_MARKER + "copilot-cli";
}

export function copilotEventCommand(command: string, event: string, personal = true): string {
  const invocation = `${command} ${event}${personal ? PERSONAL_ARG : ""}`;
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
  const unwrapped = unwrapCommand(value);
  const personal = unwrapped.endsWith(PERSONAL_ARG);
  const invocation = personal ? unwrapped.slice(0, -PERSONAL_ARG.length) : unwrapped;
  const event = invocation.slice(invocation.lastIndexOf(" ") + 1);
  if (!COPILOT_HOOK_EVENTS.includes(event)) return false;
  const base = invocation.slice(0, -event.length - 1);
  if (value !== copilotEventCommand(base, event, personal)) return false;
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
  const disabled = root.disableAllHooks === true;
  if (disabled && command !== undefined) return { edits: [], owned: false, disabled };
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
    const ownership = entries.map((entry) => {
      const present = COMMAND_KEYS.filter((key) => Object.hasOwn(entry, key));
      const managed = entry.type === undefined || entry.type === "command"
        ? present.filter((key) => key !== "exec" && ownsCommand(entry[key], deskCommands)) : [];
      return { present, managed };
    });
    const mixedOverrides = ownership.filter(({ managed, present }) => managed.includes(key) && managed.length !== present.length);
    if (desired !== undefined && mixedOverrides.length > 1) throw new Error("Multiple owned Copilot platform overrides");
    const keep = desired === undefined ? -1 : ownership.findIndex((entry) =>
      mixedOverrides.length === 1 ? entry === mixedOverrides[0] : entry.managed.includes(key));
    let kept = keep !== -1;
    for (let index = entries.length - 1; index >= 0; index--) {
      const entry = entries[index];
      const { present, managed } = ownership[index];
      if (managed.length === 0) continue;
      owned = true;
      if (index === keep) {
        // Keep the override in its entry so a foreign fallback stays shadowed.
        if (entry[key] !== desired) edits.push({ path: [...path, index, key], value: desired });
      } else if (managed.length !== present.length) {
        if (desired === undefined) {
          for (const key of managed) edits.push({ path: [...path, index, key], value: undefined });
        }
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
  return { edits, owned, disabled };
}

function repoLane(args: string): string | undefined {
  const match = REPO_HOOK_ARGS.exec(args);
  return match?.[1] ?? match?.[2];
}

function repoRockyCommand(value: unknown): boolean {
  if (typeof value !== "string") return false;
  const invocation = unwrapCommand(value);
  const match = /^(.*) ((?:hook (?:agent-event|listen-event)|desk-hook) .+)$/u.exec(invocation.trim());
  if (match === null) return false;
  const [, launcher, args] = match;
  const lane = repoLane(args);
  if (lane === undefined) return false;
  const plain = launcher.replace(/^& /u, "");
  const executable = /^"([^"]+)"$|^'((?:[^']|'')+)'$|^(\S+)$/u.exec(plain)?.slice(1).find(Boolean);
  if (executable !== undefined && repoRockyLauncher(executable, lane)) return true;
  if (lane === "desk-hook") return false;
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
  const lane = repoLane(args.join(" "));
  if (lane !== undefined && repoRockyLauncher(exec, lane)) return true;
  const [script, ...rest] = args;
  const scriptLane = repoLane(rest.join(" "));
  return typeof script === "string" && (scriptLane === "hook agent-event" || scriptLane === "hook listen-event")
    && isRockyCliHookEntry(exec, script);
}

function hasRepoRockyHook(value: unknown, depth = 0): boolean {
  if (depth === 16) return false;
  if (Array.isArray(value)) return value.some((entry) => hasRepoRockyHook(entry, depth + 1));
  if (value === null || typeof value !== "object") return false;
  const entry = value as JsonObject;
  if (entry.type !== undefined && entry.type !== "command") return false;
  const command = (process.platform === "win32" ? entry.powershell ?? entry.windows
    : entry.bash ?? (process.platform === "darwin" ? entry.osx : entry.linux)) ?? entry.command;
  return repoRockyCommand(command) || (command === undefined && repoRockyExec(entry)) || hasRepoRockyHook(entry.hooks, depth + 1);
}

function eventKey(name: string): string {
  const key = name.toLowerCase();
  return key === "userpromptsubmitted" ? "userpromptsubmit" : key;
}

function copilotRepoHookFile(cwd: string, event?: string): string | undefined {
  if (!isAbsolute(cwd) || /^[\\/]{2}/u.test(cwd) || /\p{Cc}/u.test(cwd) || cwd.split(/[\\/]/u).includes("..")) return undefined;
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
  let unsafe = false;
  for (const name of files) {
    const path = join(folder, name);
    const metadata = lstatSync(path, { throwIfNoEntry: false });
    if (metadata === undefined || metadata.isDirectory()) continue;
    if (!metadata.isFile() || metadata.size > 1024 * 1024) {
      unsafe = true;
      continue;
    }
    const file = event === undefined ? readJsoncObject(path) : readJsonObject(path);
    if (!guard.unchanged()) throw new Error("Hook directories changed");
    if (file.status !== "valid" || (file.value.version !== undefined && file.value.version !== 1)) continue;
    if (file.value.disableAllHooks === true) continue;
    const hooks = file.value.hooks;
    if (hooks === null || typeof hooks !== "object" || Array.isArray(hooks)) continue;
    if (Object.entries(hooks).some(([name, entries]) =>
      (event === undefined || eventKey(name) === eventKey(event)) && hasRepoRockyHook(entries))) return path;
  }
  if (!guard.unchanged() || unsafe) throw new Error("Unable to inspect hook files safely");
  return undefined;
}

/** Check the current workspace's shared hook files without editing or running them. */
export function copilotRepoHookConflict(cwd: string): string | undefined {
  try {
    const path = copilotRepoHookFile(cwd);
    return path === undefined ? undefined : `Repository hook file already registers Rocky for Copilot or VS Code: ${path}`;
  } catch {
    return "Unable to check repository Copilot and VS Code hook files safely.";
  }
}

export function copilotRepoOwnsEvent(cwd: string, event: string): boolean {
  try {
    return copilotRepoHookFile(cwd, event) !== undefined;
  } catch {
    return false;
  }
}
