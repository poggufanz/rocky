import { posix, win32 } from "node:path";
import {
  isRockyCliHookEntry, parseQuotedCommandPath, quotePowerShellOrPosixPath, requireSafeAbsolutePath, validateHooks,
  type JsonObject,
} from "./agent-hooks.js";
import { deskHookCommandFor } from "./desk-hooks.js";
import type { JsoncPathEdit } from "./json-config.js";

const EVENTS = ["beforeSubmitPrompt", "preToolUse", "afterShellExecution", "postToolUse", "postToolUseFailure", "stop"];
const CLI_MARKER = " hook agent-event cursor";
const DESK_MARKER = " desk-hook cursor";
const ALLOW_EVENT_ARG = / (?:beforeSubmitPrompt|preToolUse)$/u;

export function cursorCliHookCommand(node: string, entry: string): string {
  const prefix = win32.isAbsolute(node) && !posix.isAbsolute(node) ? "& " : "";
  return `${prefix}${quotePowerShellOrPosixPath(requireSafeAbsolutePath(node, "Node"))} `
    + quotePowerShellOrPosixPath(requireSafeAbsolutePath(entry, "Cursor hook")) + CLI_MARKER;
}

function ownsHook({ command, type }: JsonObject): boolean {
  if ((type !== undefined && type !== "command") || typeof command !== "string") return false;
  const base = command.replace(ALLOW_EVENT_ARG, "");
  const cli = base.endsWith(CLI_MARKER);
  if (!cli && !base.endsWith(DESK_MARKER)) return false;
  try {
    let first: string;
    let second: string | undefined;
    if (base.startsWith("& ")) {
      const match = /^& '((?:[^']|'')+)'(?: '((?:[^']|'')+)')? /u.exec(base);
      if (match === null) return false;
      const unquote = (path: string) => path.replace(/(['\u2018-\u201b])\1/gu, "$1");
      first = unquote(match[1]);
      second = match[2] === undefined ? undefined : unquote(match[2]);
    } else {
      const parsed = parseQuotedCommandPath(base, 0);
      first = parsed.value;
      if (cli) second = parseQuotedCommandPath(base, parsed.next + 1).value;
    }
    return cli ? second !== undefined && cursorCliHookCommand(first, second) === base && isRockyCliHookEntry(first, second)
      : deskHookCommandFor(first, "cursor", () => true) === base;
  } catch {
    return false;
  }
}

export function cursorHookEdits(root: JsonObject, command?: string) {
  if (root.version !== undefined && root.version !== 1) throw new Error("Unsupported Cursor hooks version");
  const hooks = validateHooks(root, "flat") ?? {};
  const edits: JsoncPathEdit[] = [];
  if (command !== undefined && root.version === undefined) edits.push({ path: ["version"], value: 1 });
  let owned = false;
  for (const event of new Set([...Object.keys(hooks), ...EVENTS])) {
    const path = ["hooks", event];
    const existing = Object.getOwnPropertyDescriptor(hooks, event)?.value as JsonObject[] | undefined;
    const entries = existing ?? [];
    const desired = command === undefined || !EVENTS.includes(event) ? undefined
      : event === "beforeSubmitPrompt" || event === "preToolUse" ? `${command} ${event}` : command;
    const keep = desired === undefined ? -1 : entries.findIndex(ownsHook);
    for (let index = entries.length - 1; index >= 0; index--) {
      if (!ownsHook(entries[index])) continue;
      owned = true;
      if (index !== keep) edits.push({ path: [...path, index], value: undefined });
      else if (entries[index].command !== desired) edits.push({ path: [...path, index, "command"], value: desired });
    }
    if (desired !== undefined && keep === -1) {
      const hook = { command: desired };
      edits.push(existing === undefined
        ? { path, value: [hook], insert: true }
        : { path: [...path, entries.length], value: hook, insert: true });
    }
  }
  return { edits, owned, disabled: false };
}
