import { lstatSync } from "node:fs";
import { dirname, join } from "node:path";
import { ANTIGRAVITY_RESPONSES, isAntigravityHookEvent } from "../harnesses/antigravity-events.js";
import { asFields } from "../harnesses/shared/field-extract.js";
import {
  inspectHookDirectories, isRockyCliHookEntry, parseQuotedCommandPath, rockyHookCommand, topologyGuard,
  type JsonObject,
} from "./agent-hooks.js";
import { deskHookCommandFor } from "./desk-hooks.js";
import { readJsoncObject, type JsoncPathEdit } from "./json-config.js";

export const ANTIGRAVITY_HOOK_EVENTS = Object.keys(ANTIGRAVITY_RESPONSES);
const CLI_MARKER = " hook agent-event antigravity";
const DESK_MARKER = " desk-hook antigravity";

export function antigravityCliHookCommand(node: string, entry: string): string {
  return rockyHookCommand("antigravity", node, entry);
}

function ownsHook(hook: unknown, deskBins: readonly string[]): hook is JsonObject {
  const entry = asFields(hook);
  const command = entry?.command;
  if (typeof command !== "string" || (entry?.type !== undefined && entry.type !== "command")) return false;
  const event = command.slice(command.lastIndexOf(" ") + 1);
  if (!isAntigravityHookEvent(event)) return false;
  const base = command.slice(0, -(event.length + 1));
  try {
    const { value: executable, next } = parseQuotedCommandPath(base, 0);
    if (base.endsWith(DESK_MARKER)) {
      return deskBins.includes(executable) && deskHookCommandFor(executable, "antigravity", () => true) === base;
    }
    if (!base.endsWith(CLI_MARKER)) return false;
    const { value: script } = parseQuotedCommandPath(base, next + 1);
    return antigravityCliHookCommand(executable, script) === base && isRockyCliHookEntry(executable, script);
  } catch {
    return false;
  }
}

export function antigravityHookEdits(root: JsonObject, command: string | undefined, deskBins: readonly string[]) {
  const edits: JsoncPathEdit[] = [];
  let owned = false;
  const rocky = asFields(root.rocky);
  let disabled = rocky?.enabled === false;
  if (command !== undefined && root.rocky !== undefined && rocky === undefined) {
    throw new Error("Antigravity rocky hook definition must be an object");
  }

  for (const event of ANTIGRAVITY_HOOK_EVENTS) {
    const desired = command === undefined ? undefined : `${command} ${event}`;
    const grouped = event !== "Stop";
    let kept = false;
    let narrowHandler: JsonObject | undefined;
    for (const [name, value] of Object.entries(root)) {
      const definition = asFields(value);
      const entries: unknown = definition?.[event];
      if (!Array.isArray(entries)) continue;
      const path = [name, event];
      const editHandlers = (hooks: unknown[], hookPath: (string | number)[], coversAllTools: boolean) => {
        for (let i = hooks.length - 1; i >= 0; i--) {
          const hook = hooks[i];
          if (!ownsHook(hook, deskBins)) continue;
          owned = true;
          disabled ||= definition?.enabled === false;
          if (desired !== undefined && !kept && coversAllTools) {
            kept = true;
            if (hook.command !== desired) edits.push({ path: [...hookPath, i, "command"], value: desired });
          } else {
            if (!coversAllTools) narrowHandler ??= hook;
            edits.push({ path: [...hookPath, i], value: undefined });
          }
        }
      };
      if (grouped) {
        for (const [i, value] of entries.entries()) {
          const group = asFields(value);
          if (Array.isArray(group?.hooks)) {
            editHandlers(group.hooks, [...path, i, "hooks"], group.matcher === undefined
              || group.matcher === "*" || group.matcher === "");
          }
        }
      } else {
        editHandlers(entries, path, true);
      }
    }

    if (desired !== undefined && !kept) {
      const existing = rocky?.[event];
      const path = ["rocky", event];
      const handler = { ...narrowHandler, type: "command", command: desired };
      const entry = grouped ? { matcher: "*", hooks: [handler] } : handler;
      if (existing === undefined) edits.push({ path, value: [entry], insert: true });
      else if (Array.isArray(existing)) edits.push({ path: [...path, existing.length], value: entry, insert: true });
      else throw new Error("Antigravity hook event must be an array");
    }
  }
  return { edits, owned, disabled };
}

export function antigravityRepoHookConflict(cwd: string, deskBins: readonly string[]): {
  kind: "conflict" | "error"; detail: string;
} | undefined {
  try {
    for (let dir = cwd; ; dir = dirname(dir)) {
      const path = join(dir, ".agents", "hooks.json");
      const topology = inspectHookDirectories(path);
      if (topology.missing.length === 0) {
        const guard = topologyGuard(topology);
        const file = lstatSync(path, { throwIfNoEntry: false });
        if (file !== undefined) {
          if (!file.isFile() || file.size > 1024 * 1024) throw new Error("Unsafe Antigravity hook file");
          const read = readJsoncObject(path);
          if (read.status !== "valid" || !guard.unchanged()) throw new Error("Unreadable Antigravity hook file");
          if (Object.hasOwn(read.value, "rocky") || antigravityHookEdits(read.value, undefined, deskBins).owned) {
            return { kind: "conflict", detail: `Repository Antigravity hooks conflict with Rocky's hook registration: ${path}` };
          }
        }
      }
      if (dirname(dir) === dir || lstatSync(join(dir, ".git"), { throwIfNoEntry: false })) return undefined;
    }
  } catch {
    return { kind: "error", detail: "Unable to check repository Antigravity hooks safely." };
  }
}
