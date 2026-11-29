import { closeSync, constants, fstatSync, lstatSync, openSync, readSync } from "node:fs";
import hostPath from "node:path";
import { isDeepStrictEqual } from "node:util";
import { NO_BLOCK_FLAG, NO_FOLLOW_FLAG, sameFilesystemIdentity } from "../core/fs-safety.js";
import { codexNotifySnippet, detectCodexInlineHooksConflict } from "../harnesses/shared/toml-snippet.js";
import {
  defaultConfirmation,
  inspectCurrent,
  inspectHookDirectories,
  isRockyCodexHookCommand,
  parseCodexHookCommand,
  removeOwnedHooks,
  retainedCopyMatches,
  rockyHookCommand,
  topologyGuard,
  validateHooks,
  withHookArrays,
} from "./agent-hooks.js";
import type { AgentHooksOperationResult, AgentHooksRuntimeOptions, CurrentConfig, JsonObject } from "./agent-hooks.js";
import { isCanonicalAbsoluteDirectory } from "./claude-code.js";
import { atomicWriteJsonIfUnchanged } from "./json-config.js";

const MAX_CODEX_CONFIG_BYTES = 1024 * 1024;
const UPDATE_ERROR = "Unable to update Codex hooks.json.";
const UNSAFE_NUMBER_ERROR = "Unable to update Codex hooks.json without changing an existing JSON number.";
const MISSING_PARENT_PROTECTION = process.platform === "win32" ? "a private ACL" : "mode 0700";
const MISSING_PARENT_ERROR = `Create the Codex home as a private directory with ${MISSING_PARENT_PROTECTION}, then rerun setup.`;

export const CODEX_HOOK_TRUST_NOTICE =
  "Review and trust Rocky's command hooks through Codex /hooks before they run.";

export type CodexHooksStatus = "current" | "outdated" | "absent" | "conflict" | "unreadable";
type CodexHookCommandOptions = Pick<AgentHooksRuntimeOptions, "command" | "nodePath" | "entryPath">;
type CodexHookArrays = Record<string, { matcher?: unknown; hooks: JsonObject[] }[]>;
type CodexHooksConfig = CurrentConfig & { hooks: CodexHookArrays };

export type CodexHooksTarget = { codexHome: string; hooksPath: string; configTomlPath: string };

export type CodexHooksTargetResolution =
  | { status: "resolved"; target: CodexHooksTarget }
  | { status: "refused"; reason: "empty" | "unusable" };

export function defaultCodexHooksTarget(
  home: string,
  env: NodeJS.ProcessEnv = process.env,
  _cwd?: string,
): CodexHooksTargetResolution {
  const configured = env.CODEX_HOME;
  if (configured === "") return { status: "refused", reason: "empty" };
  const usable = configured === undefined
    ? isCanonicalAbsoluteDirectory(home, hostPath)
    : isCanonicalAbsoluteDirectory(configured, hostPath) && configured.normalize("NFC") === configured;
  if (!usable) return { status: "refused", reason: "unusable" };

  const codexHome = configured ?? hostPath.join(home, ".codex");
  return {
    status: "resolved",
    target: {
      codexHome,
      hooksPath: hostPath.join(codexHome, "hooks.json"),
      configTomlPath: hostPath.join(codexHome, "config.toml"),
    },
  };
}

export function buildCodexHookEntries(command: string): Record<string, unknown[]> {
  return {
    UserPromptSubmit: [{ hooks: [{ type: "command", command }] }],
    PostToolUse: [{ matcher: "^apply_patch$", hooks: [{ type: "command", command }] }],
    Stop: [{ hooks: [{ type: "command", command }] }],
  };
}

export function validateCodexHooksRoot(root: JsonObject): CodexHookArrays | undefined {
  for (const key of Object.keys(root)) {
    if (key !== "hooks" && key !== "description") throw new Error("unsupported top-level key in Codex hooks.json");
  }
  if (root.description !== undefined && typeof root.description !== "string") {
    throw new Error("Codex hooks.json description must be a string");
  }
  const hooks = validateHooks(root) as CodexHookArrays | undefined;
  for (const groups of Object.values(hooks ?? {})) {
    for (const group of groups) {
      for (const handler of group.hooks) validateCodexHandler(handler);
    }
  }
  return hooks;
}

function validateCodexHandler(handler: JsonObject): void {
  switch (handler.type) {
    case "command":
      // Codex requires command even when commandWindows supplies the Windows command.
      if (typeof handler.command !== "string" || handler.command.trim().length === 0) {
        throw new Error("Codex command hook must have a command");
      }
      if ((Object.hasOwn(handler, "commandWindows") && Object.hasOwn(handler, "command_windows"))
        || [handler.commandWindows, handler.command_windows].some((value) => value != null && typeof value !== "string")) {
        throw new Error("Invalid Codex Windows command override");
      }
      return;
    case "mcp_tool":
      if (typeof handler.server !== "string" || typeof handler.tool !== "string"
        || (handler.input !== undefined && (handler.input === null
          || typeof handler.input !== "object" || Array.isArray(handler.input)))) {
        throw new Error("Invalid Codex MCP hook");
      }
      return;
    case "prompt":
    case "agent":
      return;
    default:
      throw new Error("Invalid Codex hook type");
  }
}

export function inspectCodexInlineHooksConflict(configTomlPath: string): "clear" | "conflict" | "unreadable" {
  try {
    if (inspectHookDirectories(configTomlPath).missing.length > 0) return "clear";
    const before = lstatSync(configTomlPath, { bigint: true, throwIfNoEntry: false });
    if (before === undefined) return "clear";
    if (!before.isFile() || before.size > MAX_CODEX_CONFIG_BYTES) return "unreadable";

    const descriptor = openSync(configTomlPath, constants.O_RDONLY | NO_FOLLOW_FLAG | NO_BLOCK_FLAG);
    try {
      const opened = fstatSync(descriptor, { bigint: true });
      if (!sameFilesystemIdentity(before, opened) || opened.size > MAX_CODEX_CONFIG_BYTES) return "unreadable";

      const bytes = Buffer.alloc(Number(opened.size));
      let offset = 0;
      while (offset < bytes.length) {
        const count = readSync(descriptor, bytes, offset, bytes.length - offset, offset);
        if (count === 0) return "unreadable";
        offset += count;
      }

      const after = lstatSync(configTomlPath, { bigint: true });
      if (!sameFilesystemIdentity(opened, after)
        || opened.size !== after.size
        || opened.mtimeNs !== after.mtimeNs
        || opened.ctimeNs !== after.ctimeNs) return "unreadable";

      return detectCodexInlineHooksConflict(bytes.toString("utf8")) ? "conflict" : "clear";
    } finally {
      closeSync(descriptor);
    }
  } catch {
    return "unreadable";
  }
}

export function matchesCodexHookCommand(hook: JsonObject, matches: (command: string) => boolean): boolean {
  return hook.type === "command"
    && !Object.hasOwn(hook, "commandWindows") && !Object.hasOwn(hook, "command_windows")
    && typeof hook.command === "string" && matches(hook.command);
}

function isRockyCodexHook(hook: JsonObject): boolean {
  return matchesCodexHookCommand(hook, isRockyCodexHookCommand);
}

function resolveCodexHookCommand(options: CodexHookCommandOptions): string {
  return options.command ?? rockyHookCommand("codex", options.nodePath, options.entryPath);
}

function inlineHooksError(configTomlPath: string): string | undefined {
  switch (inspectCodexInlineHooksConflict(configTomlPath)) {
    case "conflict": return "Codex config.toml contains inline hooks. Resolve the conflict before updating Rocky's agent hooks.";
    case "unreadable": return "Unable to inspect Codex config.toml for inline hooks.";
    case "clear": return undefined;
  }
}

function inspectCodexHooks(target: CodexHooksTarget, requireParent = false): CodexHooksConfig {
  const current = inspectCurrent(target.hooksPath, requireParent);
  return { ...current, hooks: validateCodexHooksRoot(current.read.value) ?? {} };
}

function ownedCodexHookGroups(hooks: CodexHookArrays): CodexHookArrays {
  return Object.fromEntries(Object.entries(hooks).flatMap(([event, groups]) => {
    const matches = groups.filter((group) => group.hooks.some(isRockyCodexHook));
    return matches.length > 0 ? [[event, matches]] : [];
  }));
}

function hasCurrentCodexHooks(owned: CodexHookArrays, entries: Record<string, unknown[]>): boolean {
  return isDeepStrictEqual(owned, entries);
}

export function mergeCodexHooks(
  existing: JsonObject,
  entries: Record<string, unknown>,
  isOwned: (hook: JsonObject) => boolean,
): JsonObject {
  const current = validateCodexHooksRoot(existing);
  const foreign = removeOwnedHooks(existing, isOwned);
  return withHookArrays(foreign, (hooks) => {
    for (const [event, groups] of Object.entries(entries)) {
      if (!Array.isArray(groups)) throw new Error("Codex hook event must be an array");
      const existingGroups = (hooks[event] as unknown[] | undefined) ?? [];
      // The first wholly owned group is the first removed slot. Reuse it so
      // subsequent groups keep the indices Codex uses to look up hook trust.
      const ownedIndex = current?.[event]?.findIndex((group) =>
        group.hooks.length > 0 && group.hooks.every(isOwned)) ?? -1;
      const index = ownedIndex === -1 ? existingGroups.length : ownedIndex;
      hooks[event] = [...existingGroups.slice(0, index), ...groups, ...existingGroups.slice(index)];
    }
  });
}

function decimalValue(token: string): string {
  const negative = token.startsWith("-");
  const [mantissa, exponent = "0"] = (negative ? token.slice(1) : token).split(/[eE]/u);
  const [integer, fraction = ""] = mantissa.split(".");
  const digits = (integer + fraction).replace(/^0+/u, "");
  const significant = digits.replace(/0+$/u, "");
  const sign = negative ? "-" : "";
  if (significant.length === 0) return sign + "0";
  const power = Number(exponent) - fraction.length + digits.length - significant.length;
  return sign + significant + "e" + power;
}

export async function canRewriteCodexNumbers(read: CurrentConfig["read"]): Promise<boolean> {
  if (read.status === "missing") return true;
  const { createScanner, SyntaxKind } = await import("jsonc-parser");
  const scanner = createScanner(read.bytes.toString("utf8"), true);
  for (let token = scanner.scan(); token !== SyntaxKind.EOF; token = scanner.scan()) {
    if (token !== SyntaxKind.NumericLiteral) continue;
    const original = scanner.getTokenValue();
    const value = Number(original);
    if (!Number.isFinite(value)) return false;
    const serialized = String(value);
    // Codex distinguishes integers and floats in MCP input and hook trust hashes.
    if (original !== serialized && (/[.eE]/u.test(original) !== /[.eE]/u.test(serialized)
      || decimalValue(original) !== decimalValue(serialized))) return false;
  }
  return true;
}

function writeCodexHooks(
  target: CodexHooksTarget,
  current: CurrentConfig,
  value: JsonObject,
  options: AgentHooksRuntimeOptions,
): AgentHooksOperationResult {
  const directories = topologyGuard(current.topology);
  const guard = {
    unchanged() {
      return directories.unchanged() && inspectCodexInlineHooksConflict(target.configTomlPath) === "clear";
    },
  };
  options.beforeWrite?.();
  const result = atomicWriteJsonIfUnchanged(target.hooksPath, value, current.read, guard);
  const recoveryPath = result.recoveryPath;
  if (result.status !== "written") {
    return {
      status: "error",
      detail: recoveryPath === undefined ? UPDATE_ERROR : `${UPDATE_ERROR} Manual recovery is available at ${recoveryPath}`,
    };
  }
  options.afterWrite?.(recoveryPath);
  if (recoveryPath !== undefined
    && (current.read.status !== "valid" || !retainedCopyMatches(recoveryPath, current.read.bytes))) {
    return { status: "written", detail: `The previous Codex hooks.json was retained at ${recoveryPath}` };
  }
  return { status: "written" };
}

export async function installCodexAgentHooks(
  target: CodexHooksTarget,
  options: AgentHooksRuntimeOptions,
): Promise<AgentHooksOperationResult> {
  try {
    const inlineError = inlineHooksError(target.configTomlPath);
    if (inlineError !== undefined) return { status: "error", detail: inlineError };
    const initial = inspectCodexHooks(target);
    if (initial.topology.missing.length > 0) return { status: "error", detail: MISSING_PARENT_ERROR };

    const command = resolveCodexHookCommand(options);
    const { executable, script } = parseCodexHookCommand(command);
    const entries = buildCodexHookEntries(command);
    if (hasCurrentCodexHooks(ownedCodexHookGroups(initial.hooks), entries)) {
      return { status: "unchanged" };
    }
    if (!await canRewriteCodexNumbers(initial.read)) return { status: "error", detail: UNSAFE_NUMBER_ERROR };

    const confirmation = options.confirmation ?? defaultConfirmation();
    if (!await confirmation.confirm("Install agent hooks for Codex now?")) return { status: "declined" };

    // Consent can outlive either file's initial snapshot.
    const latestInlineError = inlineHooksError(target.configTomlPath);
    if (latestInlineError !== undefined) return { status: "error", detail: latestInlineError };
    const current = inspectCodexHooks(target, true);
    if (hasCurrentCodexHooks(ownedCodexHookGroups(current.hooks), entries)) return { status: "unchanged" };
    if (!await canRewriteCodexNumbers(current.read)) return { status: "error", detail: UNSAFE_NUMBER_ERROR };
    const merged = mergeCodexHooks(current.read.value, entries, isRockyCodexHook);
    const result = writeCodexHooks(target, current, merged, options);
    if (result.status === "written") {
      options.detail?.(CODEX_HOOK_TRUST_NOTICE);
      options.detail?.("Add the following notify entry to Codex config.toml manually.");
      options.detail?.(codexNotifySnippet([executable, script, "hook", "agent-event", "codex"]));
    }
    return result;
  } catch {
    return { status: "error", detail: UPDATE_ERROR };
  }
}

export async function uninstallCodexAgentHooks(
  target: CodexHooksTarget,
  options: AgentHooksRuntimeOptions,
): Promise<AgentHooksOperationResult> {
  try {
    const inlineError = inlineHooksError(target.configTomlPath);
    if (inlineError !== undefined) return { status: "error", detail: inlineError };
    const current = inspectCodexHooks(target);
    if (current.read.status === "missing") return { status: "unchanged" };
    const removed = removeOwnedHooks(current.read.value, isRockyCodexHook);
    if (isDeepStrictEqual(current.read.value.hooks ?? {}, removed.hooks ?? {})) return { status: "unchanged" };
    if (!await canRewriteCodexNumbers(current.read)) return { status: "error", detail: UNSAFE_NUMBER_ERROR };
    return writeCodexHooks(target, current, removed, options);
  } catch {
    return { status: "error", detail: UPDATE_ERROR };
  }
}

export function codexAgentHooksStatus(
  target: CodexHooksTarget,
  options: CodexHookCommandOptions = {},
): CodexHooksStatus {
  try {
    const inline = inspectCodexInlineHooksConflict(target.configTomlPath);
    if (inline !== "clear") return inline;
    const { hooks } = inspectCodexHooks(target);
    const owned = ownedCodexHookGroups(hooks);
    if (Object.keys(owned).length === 0) return "absent";
    const command = resolveCodexHookCommand(options);
    return hasCurrentCodexHooks(owned, buildCodexHookEntries(command)) ? "current" : "outdated";
  } catch {
    return "unreadable";
  }
}
