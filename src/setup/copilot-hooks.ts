import { lstatSync, readdirSync } from "node:fs";
import { dirname, isAbsolute, join, posix, win32 } from "node:path";
import { COPILOT_HOOK_EVENTS } from "../harnesses/decoders/copilot-cli.js";
import {
  inspectHookDirectories, isRockyCliHookEntry, parseQuotedCommandPath, quotePowerShellOrPosixPath,
  requireSafeAbsolutePath, topologyGuard, validateHooks, type JsonObject,
} from "./agent-hooks.js";
import { deskHookCommandFor } from "./desk-hooks.js";
import { readJsonObject, type JsoncPathEdit } from "./json-config.js";

const CLI_MARKER = " hook agent-event ";
const COMMAND_KEYS = ["bash", "powershell", "command", "windows", "linux", "osx", "exec"] as const;
const PLATFORM_COMMAND_KEYS = {
  windows: ["powershell", "windows", "command"],
  linux: ["bash", "linux", "command"],
  osx: ["bash", "osx", "command"],
} as const;
const POWERSHELL_WRAPPER = "try { ";
const POWERSHELL_END = " } catch {}; exit 0";
const BASH_END = " || true";
const PERSONAL_ARG = " --personal";
const REPO_HOOK_ARGS = /^(?:(hook agent-event|desk-hook) (?:copilot-cli|vscode)(?: [a-zA-Z]+)?|(hook listen-event) (copilot-cli|vscode) --surface local)$/u;
type ListenConsent = (harness: string) => boolean;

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

function personalCommand(value: unknown, deskCommands: ReadonlySet<string>): string | undefined {
  if (typeof value !== "string") return undefined;
  const unwrapped = unwrapCommand(value);
  const personal = unwrapped.endsWith(PERSONAL_ARG);
  const invocation = personal ? unwrapped.slice(0, -PERSONAL_ARG.length) : unwrapped;
  const event = invocation.slice(invocation.lastIndexOf(" ") + 1);
  if (!COPILOT_HOOK_EVENTS.includes(event)) return undefined;
  const base = invocation.slice(0, -event.length - 1);
  if (value !== copilotEventCommand(base, event, personal)) return undefined;
  if (deskCommands.has(base)) return copilotEventCommand(base, event);
  const suffix = CLI_MARKER + "copilot-cli";
  if (!base.endsWith(suffix)) return undefined;
  try {
    const paths = cliPaths(base.slice(0, -suffix.length));
    if (paths !== undefined && copilotCliHookCommand(...paths) === base && isRockyCliHookEntry(...paths)) {
      return copilotEventCommand(base, event);
    }
  } catch {
    return undefined;
  }
  return undefined;
}

function commandKeys(platformKey: "powershell" | "bash") {
  return PLATFORM_COMMAND_KEYS[platformKey === "powershell" ? "windows" : process.platform === "darwin" ? "osx" : "linux"];
}

function activeCommandKey(entry: JsonObject, keys: readonly string[], removed: readonly string[] = []) {
  return keys.find((key) => entry[key] !== undefined && entry[key] !== null && !removed.includes(key));
}

export function copilotHookEdits(
  root: JsonObject, command: string | undefined, deskBins: readonly string[], migrateOnly = false,
) {
  const disabled = root.disableAllHooks === true;
  if (disabled && (command !== undefined || migrateOnly)) return { edits: [], owned: false, disabled };
  if (root.version !== undefined && root.version !== 1) throw new Error("Unsupported Copilot hooks version");
  const hooks = validateHooks(root, "flat") ?? {};
  const deskCommands = new Set(deskBins.map((bin) => deskHookCommandFor(bin, "copilot-cli", () => true)));
  const edits: JsoncPathEdit[] = [];
  const snippets: string[] = [];
  if (command !== undefined && root.version === undefined) edits.push({ path: ["version"], value: 1 });
  const windows = command === undefined ? process.platform === "win32" : command.startsWith("& ");
  const key = windows ? "powershell" : "bash";
  const effectiveKeys = commandKeys(key);
  let owned = false;
  for (const event of new Set([...Object.keys(hooks), ...COPILOT_HOOK_EVENTS])) {
    const path = ["hooks", event];
    const existing = Object.getOwnPropertyDescriptor(hooks, event)?.value as JsonObject[] | undefined;
    const entries = existing ?? [];
    const desired = command === undefined || !COPILOT_HOOK_EVENTS.includes(event)
      ? undefined : copilotEventCommand(command, event);
    const ownership = entries.map((entry) => {
      const present = COMMAND_KEYS.filter((key) => Object.hasOwn(entry, key));
      const managed = new Map<string, string>();
      if (entry.type === undefined || entry.type === "command") {
        for (const key of present) {
          if (key === "exec") continue;
          const upgraded = personalCommand(entry[key], deskCommands);
          if (upgraded !== undefined) managed.set(key, upgraded);
        }
      }
      const active = activeCommandKey(entry, effectiveKeys);
      return { present, managed, active: active !== undefined && managed.has(active) ? active : undefined };
    });
    const mixedOverrides = ownership.filter(({ active, managed, present }) => active !== undefined && managed.size !== present.length);
    if ((migrateOnly || desired !== undefined) && mixedOverrides.length > 1) throw new Error("Multiple owned Copilot platform overrides");
    const preferred = mixedOverrides[0] ?? (migrateOnly
      ? ownership.find(({ active, managed }) => active !== undefined && managed.has("command"))
        ?? ownership.find(({ active }) => active === "bash")
      : undefined);
    const keep = desired === undefined && !migrateOnly ? -1 : ownership.findIndex((entry) =>
      preferred === undefined ? entry.active !== undefined : entry === preferred);
    const updating = migrateOnly || desired !== undefined;
    const redundantKeys = ownership.map(({ active, managed }, index) =>
      updating && index !== keep && active !== undefined ? effectiveKeys.filter((key) => managed.has(key)) : []);
    if (updating) {
      // A mixed entry can take precedence over a broader owned entry on this platform.
      for (const keys of Object.values(PLATFORM_COMMAND_KEYS)) {
        const hasOwnedHook = (removeDuplicates: boolean) => entries.some((entry, index) => {
          const key = activeCommandKey(entry, keys, removeDuplicates ? redundantKeys[index] : undefined);
          return key !== undefined && ownership[index].managed.has(key);
        });
        if (hasOwnedHook(false) && !hasOwnedHook(true)) throw new Error("Copilot hook migration would remove platform coverage");
      }
    }
    if (migrateOnly) {
      for (let index = entries.length - 1; index >= 0; index--) {
        const { managed, present } = ownership[index];
        const redundant = redundantKeys[index];
        if (redundant.length > 0) {
          if (redundant.length === present.length) {
            edits.push({ path: [...path, index], value: undefined });
            continue;
          }
          for (const key of redundant) {
            edits.push({ path: [...path, index, key], value: undefined });
            managed.delete(key);
          }
        }
        for (const [key, upgraded] of managed) {
          snippets.push(JSON.stringify(upgraded));
          if (entries[index][key] !== upgraded) edits.push({ path: [...path, index, key], value: upgraded });
        }
      }
      continue;
    }
    for (let index = entries.length - 1; index >= 0; index--) {
      const entry = entries[index];
      const { present, managed, active } = ownership[index];
      if (managed.size === 0) continue;
      owned = true;
      if (index === keep && active !== undefined) {
        // Keep shared POSIX launchers used by either POSIX platform.
        const sharedPosix = windows && active === "command" && !unwrapCommand(managed.get(active)!).startsWith("& ")
          && [PLATFORM_COMMAND_KEYS.linux, PLATFORM_COMMAND_KEYS.osx]
            .some((keys) => activeCommandKey(entry, keys) === "command");
        const updateKey = sharedPosix ? key : active;
        if (entry[updateKey] !== desired) edits.push({ path: [...path, index, updateKey], value: desired });
      } else {
        const remove = desired === undefined ? [...managed.keys()] : redundantKeys[index];
        if (remove.length === present.length) {
          edits.push({ path: [...path, index], value: undefined });
        } else {
          for (const key of remove) edits.push({ path: [...path, index, key], value: undefined });
        }
      }
    }
    if (desired !== undefined && keep === -1) {
      const hook = { type: "command", [key]: desired };
      edits.push(existing === undefined
        ? { path, value: [hook], insert: true }
        : { path: [...path, entries.length], value: hook, insert: true });
    }
  }
  return { edits, owned: owned || snippets.length > 0, disabled, snippets };
}

function repoLane(args: string, listenConsent?: ListenConsent): string | undefined {
  const match = REPO_HOOK_ARGS.exec(args);
  if (match?.[3] !== undefined && listenConsent?.(match[3]) === false) return undefined;
  return match?.[1] ?? match?.[2];
}

function repoRockyCommand(value: unknown, listenConsent?: ListenConsent): boolean {
  if (typeof value !== "string") return false;
  const command = value.trim();
  if (/[\r\n]/u.test(command)) return false;
  const invocation = unwrapCommand(command.replace(/"(?:\\.|[^"\\])*"|'(?:''|[^'])*'|[ \t]+/gu,
    (token) => token.startsWith(" ") || token.startsWith("\t") ? " " : token));
  const match = /^(.*) ((?:hook (?:agent-event|listen-event)|desk-hook) .+)$/u.exec(invocation.trim());
  if (match === null) return false;
  const [, launcher, args] = match;
  const lane = repoLane(args, listenConsent);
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

function repoRockyExec({ exec, args }: JsonObject, listenConsent?: ListenConsent): boolean {
  if (typeof exec !== "string" || !Array.isArray(args) || args.some((arg) => typeof arg !== "string")) return false;
  const lane = repoLane(args.join(" "), listenConsent);
  if (lane !== undefined && repoRockyLauncher(exec, lane)) return true;
  const [script, ...rest] = args;
  const scriptLane = repoLane(rest.join(" "), listenConsent);
  return typeof script === "string" && (scriptLane === "hook agent-event" || scriptLane === "hook listen-event")
    && isRockyCliHookEntry(exec, script);
}

function hasRepoRockyHook(value: unknown, matches: (matcher: unknown) => boolean, listenConsent?: ListenConsent, depth = 0): boolean {
  if (depth === 16) return false;
  if (Array.isArray(value)) return value.some((entry) => hasRepoRockyHook(entry, matches, listenConsent, depth + 1));
  if (value === null || typeof value !== "object") return false;
  const entry = value as JsonObject;
  if ((entry.type !== undefined && entry.type !== "command") || !matches(entry.matcher)) return false;
  const key = activeCommandKey(entry, commandKeys(process.platform === "win32" ? "powershell" : "bash"));
  return (key === undefined ? repoRockyExec(entry, listenConsent) : repoRockyCommand(entry[key], listenConsent))
    || hasRepoRockyHook(entry.hooks, matches, listenConsent, depth + 1);
}

function eventKey(name: string): string {
  const key = name.toLowerCase();
  if (key === "agentstop") return "stop";
  return key === "userpromptsubmitted" ? "userpromptsubmit" : key;
}

function copilotRepoHookFile(cwd: string, event?: string, toolName?: string, listenConsent?: ListenConsent): string | undefined {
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
  let conflict: string | undefined;
  // Only deduplicate when the repository matcher proves coverage.
  const matches = (matcher: unknown) => event === undefined || matcher === undefined || matcher === "*"
    || (toolName !== undefined && typeof matcher === "string" && matcher.split("|").includes(toolName));
  for (const name of files) {
    const path = join(folder, name);
    const metadata = lstatSync(path, { throwIfNoEntry: false });
    if (metadata === undefined || metadata.isDirectory()) continue;
    if (!metadata.isFile() || metadata.size > 1024 * 1024) {
      unsafe = true;
      continue;
    }
    const file = readJsonObject(path);
    if (!guard.unchanged()) throw new Error("Hook directories changed");
    if (file.status === "missing" || (file.status === "invalid" && file.reason === "read")) {
      unsafe = true;
      continue;
    }
    if (file.status !== "valid" || (file.value.version !== undefined && file.value.version !== 1)) continue;
    if (file.value.disableAllHooks === true) continue;
    const hooks = file.value.hooks;
    if (hooks === null || typeof hooks !== "object" || Array.isArray(hooks)) continue;
    if (Object.entries(hooks).some(([name, entries]) =>
      (event === undefined || eventKey(name) === eventKey(event)) && hasRepoRockyHook(entries, matches, listenConsent))) {
      if (event !== undefined) return path;
      conflict ??= path;
    }
  }
  if (!guard.unchanged() || unsafe) throw new Error("Unable to inspect hook files safely");
  return conflict;
}

/** Check the current workspace's shared hook files without editing or running them. */
export function copilotRepoHookConflict(cwd: string): { kind: "conflict" | "error"; detail: string } | undefined {
  try {
    const path = copilotRepoHookFile(cwd);
    return path === undefined ? undefined : {
      kind: "conflict", detail: `Repository hook file already registers Rocky for Copilot or VS Code: ${path}`,
    };
  } catch {
    return { kind: "error", detail: "Unable to check repository Copilot and VS Code hook files safely." };
  }
}

export function copilotRepoOwnsEvent(cwd: string, event: string, toolName?: string, listenConsent?: ListenConsent): boolean {
  try {
    return copilotRepoHookFile(cwd, event, toolName, listenConsent) !== undefined;
  } catch {
    return false;
  }
}
