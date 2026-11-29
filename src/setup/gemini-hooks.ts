import { isAbsolute, posix, win32 } from "node:path";
import { isRockyCliHookEntry, parseQuotedCommandPath, quoteGeminiHookPath, validateHooks, type JsonObject } from "./agent-hooks.js";
import { deskHookCommandFor } from "./desk-hooks.js";
import type { JsoncPathEdit } from "./json-config.js";

const EVENTS = ["BeforeTool", "AfterTool", "BeforeAgent", "AfterAgent", "SessionStart"] as const;
const CLI_MARKER = "hook agent-event gemini-cli";
const DESK_MARKER = "desk-hook gemini-cli";

export function geminiCliHookCommand(node: string, entry: string): string {
  const prefix = win32.isAbsolute(node) && !posix.isAbsolute(node) ? "& " : "";
  return `${prefix}${quoteGeminiHookPath(node)} ${quoteGeminiHookPath(entry)} ${CLI_MARKER}`;
}

function ownsHook({ type, command }: JsonObject): boolean {
  if (type !== "command" || typeof command !== "string") return false;
  const argumentCount = command.endsWith(` ${CLI_MARKER}`) ? 2 : command.endsWith(` ${DESK_MARKER}`) ? 1 : 0;
  if (argumentCount === 0) return false;

  try {
    let first: string;
    let second: string | undefined;
    if (command.startsWith("& ")) {
      const match = /^& '((?:[^']|'')+)'(?: '((?:[^']|'')+)')? /u.exec(command);
      if (!match) return false;
      const unquote = (path: string): string => path.replace(/(['\u2018-\u201b])\1/gu, "$1");
      first = unquote(match[1]);
      second = match[2] === undefined ? undefined : unquote(match[2]);
    } else {
      const parsed = parseQuotedCommandPath(command, 0);
      first = parsed.value;
      if (argumentCount === 2) second = parseQuotedCommandPath(command, parsed.next + 1).value;
    }
    if (argumentCount === 2) {
      return second !== undefined && geminiCliHookCommand(first, second) === command && isRockyCliHookEntry(first, second);
    }
    // A stale command may point to a binary that is gone.
    return isAbsolute(first) && deskHookCommandFor(first, "gemini-cli", () => true) === command;
  } catch {
    return false;
  }
}

export function geminiHookEdits(root: JsonObject, command?: string) {
  const hooks = validateHooks(root) ?? {};
  const events = new Set([...Object.keys(hooks), ...(command === undefined ? [] : EVENTS)]);
  const config = root.hooksConfig as { enabled?: unknown; disabled?: unknown } | undefined;
  const disabledHooks = Array.isArray(config?.disabled) ? new Set<unknown>(config.disabled) : new Set<unknown>();
  const edits: JsoncPathEdit[] = [];
  let disabled = config?.enabled === false || (command !== undefined && disabledHooks.has(command));
  let owned = false;

  for (const event of events) {
    const path = ["hooks", event];
    const existing = Object.getOwnPropertyDescriptor(hooks, event)?.value as (JsonObject & { hooks: JsonObject[] })[] | undefined;
    const groups = existing ?? [];
    const desired = command !== undefined && EVENTS.some((name) => name === event)
      ? { matcher: "*", hooks: [{ type: "command", command, timeout: 5000 }] }
      : undefined;
    let kept = false;
    // Descending indexes keep staged deletions valid without rewriting siblings.
    for (let index = groups.length - 1; index >= 0; index--) {
      const group = groups[index];
      const managed = group.hooks.map((hook, hookIndex) => ownsHook(hook) ? hookIndex : -1).filter((i) => i >= 0);
      if (managed.length === 0) continue;
      owned = true;
      disabled ||= managed.some((i) => disabledHooks.has(group.hooks[i].command)
        || (typeof group.hooks[i].name === "string" && disabledHooks.has(group.hooks[i].name)));
      if (!kept && desired !== undefined && group.matcher === "*" && group.hooks.length === 1) {
        const [hook] = group.hooks;
        const hookPath = [...path, index, "hooks", 0];
        if (hook.command !== command) edits.push({ path: [...hookPath, "command"], value: command });
        if (hook.timeout !== 5000) edits.push({ path: [...hookPath, "timeout"], value: 5000 });
        kept = true;
      } else if (managed.length === group.hooks.length) {
        edits.push({ path: [...path, index], value: undefined });
      } else {
        for (const hookIndex of managed.reverse()) {
          edits.push({ path: [...path, index, "hooks", hookIndex], value: undefined });
        }
      }
    }
    if (desired !== undefined && !kept) {
      edits.push(existing === undefined
        ? { path, value: [desired], insert: true }
        : { path: [...path, 0], value: desired, insert: true });
    }
  }
  return { owned, disabled, edits };
}
