import { existsSync, statSync } from "node:fs";
import { basename, posix, win32 } from "node:path";
import {
  defaultConfirmation,
  hasOwnedAgentHooks,
  hasOwnedHookCommand,
  inspectCurrent,
  isRetirableCodexCliHookCommand,
  mergeJsonHooks,
  operationDetail,
  ownedHookProjection,
  parseQuotedCommandPath,
  prepareMutation,
  quoteGeminiHookPath,
  quotePowerShellOrPosixPath,
  quotePath,
  removeAgentEventHooks,
  requireSafeAbsolutePath,
  removeOwnedHooks,
  resolveTarget,
  writeMutation,
  type AgentHooksOperationResult,
  type AgentHooksRuntimeOptions,
  type AgentHooksTarget,
  type JsonObject,
} from "./agent-hooks.js";
import { matchesCodexHookCommand, mergeCodexHooks, validateCodexHooksRoot } from "./codex-hooks.js";
import { isHarnessId, type HarnessId } from "./harness-registry.js";

/** Ownership marker for the experimental desk hooks; the exact `rocky-hook` suffix. */
export const DESK_MARKER = "desk-hook claude-code";

/** The 12 Claude Code events the desk hook subscribes to. */
export const DESK_EVENTS = [
  "SessionStart",
  "UserPromptSubmit",
  "PreToolUse",
  "PermissionRequest",
  "PostToolUse",
  "PostToolUseFailure",
  "Notification",
  "SubagentStart",
  "SubagentStop",
  "Stop",
  "StopFailure",
  "SessionEnd",
] as const;

/**
 * Whether the desk hook entries carry `"async": true`. The Claude Code 2.1.319
 * capture proved async hooks: a PostToolUse hook sleeping 3 s landed after the
 * turn's Stop. rocky-hook never blocks, so async only removes spawn latency.
 */
export const DESK_HOOK_ASYNC = true;

const DESK_HOOK_CONFIRMATION = "Install desk hooks for Claude Code now?";
const DESK_RETIRE_NOTICE =
  'Desk hooks replace rocky\'s Claude Code agent hooks, so this write also removes the "hook agent-event claude-code" entries. rocky setup --agent-hooks puts them back.';
const GENERIC_ERROR = operationDetail(new Error("desk hooks"), "desk hooks");
/** The two tool events carry a wildcard matcher; the rest carry none. */

/**
 * Build the `rocky-hook` command line for one validated binary path. Reject
 * anything that is not an existing, safe, absolute `rocky-hook` binary.
 */
export function deskHookCommand(hookBin: string, fileExists: (path: string) => boolean = existsSync): string {
  return deskHookCommandFor(hookBin, "claude-code", fileExists);
}

export function deskHookCommandFor(
  hookBin: string,
  harness: HarnessId,
  fileExists?: (path: string) => boolean,
): string {
  if (!isHarnessId(harness)) throw new Error("unknown desk hook harness");
  if (harness === "codex") return codexDeskHookCommand(hookBin, fileExists);
  const bin = requireSafeAbsolutePath(hookBin, "desk hook");
  if (/["%!]/.test(bin)) throw new Error("desk hook path is unsafe for command line");
  const exists = fileExists === undefined ? existsSync : fileExists;
  if (!exists(bin)) throw new Error("desk hook path does not exist");
  const name = process.platform === "win32" ? basename(bin).toLowerCase() : basename(bin);
  if (name !== "rocky-hook" && name !== "rocky-hook.exe") {
    throw new Error("desk hook path must be the rocky-hook binary");
  }
  if (harness === "gemini-cli") {
    const prefix = win32.isAbsolute(bin) && !posix.isAbsolute(bin) ? "& " : "";
    return `${prefix}${quoteGeminiHookPath(bin)} desk-hook gemini-cli`;
  }
  if (harness === "cursor" || harness === "copilot-cli") {
    const prefix = win32.isAbsolute(bin) && !posix.isAbsolute(bin) ? "& " : "";
    return `${prefix}${quotePowerShellOrPosixPath(bin)} desk-hook ${harness}`;
  }
  return `${quotePath(bin)} desk-hook ${harness}`;
}

function deskHookCommandBin(command: string): string | undefined {
  if (typeof command !== "string" || command.length === 0) return undefined;
  if (!command.endsWith(` ${DESK_MARKER}`)) return undefined;
  try {
    const parsed = parseQuotedCommandPath(command, 0);
    if (command.slice(parsed.next) !== ` ${DESK_MARKER}`) return undefined;
    return deskHookCommand(parsed.value, () => true) === command ? parsed.value : undefined;
  } catch {
    return undefined;
  }
}

function isRegularFile(path: string): boolean {
  try {
    return statSync(path).isFile();
  } catch {
    return false;
  }
}

function isNetworkPath(path: string): boolean {
  const normalized = path.replaceAll("\\", "/");
  if (normalized.startsWith("//?/") || normalized.startsWith("//./")) {
    return /^\/\/[?.]\/unc(?:\/|$)/i.test(normalized);
  }
  return /^\/\/[^/]/.test(normalized);
}

function isLiveRockyDeskHookCommand(
  command: string,
  fileExists: (path: string) => boolean = isRegularFile,
): boolean {
  const bin = deskHookCommandBin(command);
  return bin !== undefined && !isNetworkPath(bin) && fileExists(bin);
}

/**
 * Recognize the exact desk command shape Rocky writes: one quoted path plus
 * the marker. A marker in an argument or an unrelated command is foreign.
 */
export function isRockyDeskHookCommand(command: string): boolean {
  return deskHookCommandBin(command) !== undefined;
}

function isRockyDeskHook(value: JsonObject): boolean {
  return typeof value.command === "string" && isRockyDeskHookCommand(value.command);
}

/** True when any event holds a desk hook, wherever its binary path points. */
export function hasOwnedDeskHooks(root: Record<string, unknown>): boolean {
  return hasOwnedHookCommand(root, isRockyDeskHookCommand);
}

/** True when `settingsPath` is readable, holds no owned agent-event hook, and holds a local live desk hook; false on any read error. */
export function isAgentHooksRetiredAt(
  settingsPath: string,
  fileExists: (path: string) => boolean = isRegularFile,
): boolean {
  try {
    const current = inspectCurrent(settingsPath);
    return current.read.status === "valid"
      && !hasOwnedAgentHooks(current.read.value)
      && hasOwnedHookCommand(current.read.value, (command) => isLiveRockyDeskHookCommand(command, fileExists));
  } catch {
    return false;
  }
}

/** Projection of the desk family; agent and gate groups are foreign here. */
export function ownedDeskHookProjection(root: Record<string, unknown>): Record<string, unknown> {
  return ownedHookProjection(root, isRockyDeskHook);
}

/** Build the exact Claude Code event entries owned by the desk hook. */
export function buildDeskHookEntries(command: string, asyncHooks: boolean): Record<string, unknown[]> {
  if (typeof command !== "string" || command.length === 0 || !isRockyDeskHookCommand(command)) {
    throw new Error("desk hook command is invalid");
  }
  const entries: Record<string, unknown[]> = {};
  for (const event of DESK_EVENTS) {
    const hook: Record<string, unknown> = { type: "command", command, timeout: 5 };
    if (asyncHooks) hook.async = true;
    const scoped = event === "PreToolUse" || event === "PostToolUse";
    entries[event] = scoped
      ? [{ matcher: "*", hooks: [hook] }]
      : [{ hooks: [hook] }];
  }
  return entries;
}

/**
 * Remove old desk groups and append exactly one current group per event.
 * Foreign root keys, events, groups, and nested hooks retain their order.
 */
export function mergeDeskHooks(existing: Record<string, unknown>, command: string, asyncHooks: boolean): Record<string, unknown> {
  if (typeof existing !== "object" || existing === null || Array.isArray(existing)) {
    throw new Error("Claude settings root must be an object");
  }
  return mergeJsonHooks(existing, buildDeskHookEntries(command, asyncHooks), isRockyDeskHook);
}

/** Remove desk-owned groups while preserving all foreign configuration. */
export function removeDeskHooks(existing: Record<string, unknown>): Record<string, unknown> {
  return removeOwnedHooks(existing, isRockyDeskHook);
}

export interface DeskHooksRuntimeOptions extends AgentHooksRuntimeOptions {
  hookBin?: string;
  fileExists?: (path: string) => boolean;
}

function commandFor(options: DeskHooksRuntimeOptions): string {
  if (options.hookBin === undefined) throw new Error("desk hook path is missing");
  return deskHookCommand(options.hookBin, options.fileExists);
}

function describeFailure(error: unknown): string {
  return operationDetail(error, "desk hooks");
}

/** Consent-gated Claude Code desk hooks update. */
export async function installDeskHooks(
  target: AgentHooksTarget,
  options: DeskHooksRuntimeOptions = {},
): Promise<AgentHooksOperationResult> {
  let resolved: AgentHooksTarget;
  let command: string;
  let retireNoticed = false;
  try {
    resolved = resolveTarget(target, options);
    command = commandFor(options);
    const current = inspectCurrent(resolved.settingsPath, true);
    const emit = options.detail ?? ((message: string) => process.stderr.write(`${message}\n`));
    emit(JSON.stringify(buildDeskHookEntries(command, DESK_HOOK_ASYNC), null, 2));
    retireNoticed = current.read.status === "valid" && hasOwnedAgentHooks(current.read.value);
    if (retireNoticed) {
      emit(DESK_RETIRE_NOTICE);
    }
  } catch (error) {
    return { status: "error", detail: describeFailure(error) };
  }

  const confirmation = options.confirmation ?? defaultConfirmation();
  let allowed = false;
  try {
    allowed = await confirmation.confirm(DESK_HOOK_CONFIRMATION);
  } catch {
    return { status: "error", detail: GENERIC_ERROR };
  }
  if (!allowed) return { status: "declined" };

  try {
    commandFor({ hookBin: options.hookBin, fileExists: isRegularFile });
    const current = prepareMutation(resolved.settingsPath);
    if (!retireNoticed && current.read.status === "valid" && hasOwnedAgentHooks(current.read.value)) {
      return {
        status: "error",
        detail: "Claude Code settings changed while waiting for consent; run rocky setup --desk-hooks again.",
      };
    }
    const merged = mergeDeskHooks(removeAgentEventHooks(current.read.value), command, DESK_HOOK_ASYNC);
    return writeMutation(resolved.settingsPath, current, merged, options, "desk hooks");
  } catch (error) {
    return { status: "error", detail: describeFailure(error) };
  }
}

/** Remove only desk-owned Claude Code groups. */
export async function uninstallDeskHooks(
  target: AgentHooksTarget,
  options: DeskHooksRuntimeOptions = {},
): Promise<Exclude<AgentHooksOperationResult, { status: "declined" }>> {
  try {
    const resolved = resolveTarget(target, options);
    const current = inspectCurrent(resolved.settingsPath);
    if (current.read.status === "missing") return { status: "unchanged" };
    const removed = removeDeskHooks(current.read.value);
    return writeMutation(resolved.settingsPath, current, removed, options, "desk hooks");
  } catch {
    return { status: "error", detail: GENERIC_ERROR };
  }
}

export const CODEX_DESK_MARKER = "desk-hook codex";
const CODEX_DESK_WINDOWS_PREFIX = "& '";

export const CODEX_DESK_EVENTS = [
  "SessionStart",
  "UserPromptSubmit",
  "PreToolUse",
  "PermissionRequest",
  "PostToolUse",
  "SubagentStart",
  "SubagentStop",
  "Stop",
  "Interrupt",
] as const;

function codexDeskHookPathStyle(bin: string): "windows" | "posix" {
  requireSafeAbsolutePath(bin, "Codex desk hook");
  if (/["%!]/.test(bin)) throw new Error("Codex desk hook path is unsafe for command line");
  const windowsPath = win32.isAbsolute(bin) && !posix.isAbsolute(bin);
  if (windowsPath && win32.parse(bin).root === "\\") {
    throw new Error("Codex desk hook path must be absolute with a drive or UNC share");
  }
  const name = windowsPath ? win32.basename(bin).toLowerCase() : posix.basename(bin);
  if (/[\\/]$/.test(bin) || (name !== "rocky-hook" && name !== "rocky-hook.exe")) {
    throw new Error("Codex desk hook path must be the rocky-hook binary");
  }
  return windowsPath ? "windows" : "posix";
}

export function codexDeskHookCommand(bin: string, fileExists: (path: string) => boolean = isRegularFile): string {
  const style = codexDeskHookPathStyle(bin);
  if (!fileExists(bin)) throw new Error("Codex desk hook path does not exist");
  if (style === "windows") {
    // PowerShell invokes a quoted path with &, and treats smart single quotes as delimiters too.
    const literal = bin.replace(/['\u2018-\u201b]/g, "$&$&");
    return CODEX_DESK_WINDOWS_PREFIX + literal + "' " + CODEX_DESK_MARKER;
  }
  return quotePath(bin) + " " + CODEX_DESK_MARKER;
}

export function isRockyCodexDeskHookCommand(command: string): boolean {
  const suffix = " " + CODEX_DESK_MARKER;
  if (typeof command !== "string" || !command.endsWith(suffix)) return false;
  try {
    const windowsSuffix = "'" + suffix;
    if (command.startsWith(CODEX_DESK_WINDOWS_PREFIX) && command.endsWith(windowsSuffix)) {
      const bin = command.slice(CODEX_DESK_WINDOWS_PREFIX.length, -windowsSuffix.length)
        .replace(/(['\u2018-\u201b])\1/g, "$1");
      return codexDeskHookCommand(bin, () => true) === command;
    }
    const parsed = parseQuotedCommandPath(command, 0);
    if (command.slice(parsed.next) !== suffix) return false;
    codexDeskHookPathStyle(parsed.value);
    return quotePath(parsed.value) + suffix === command;
  } catch {
    return false;
  }
}

export function buildCodexDeskHookEntries(command: string): Record<string, unknown> {
  if (!isRockyCodexDeskHookCommand(command)) throw new Error("Codex desk hook command is invalid");
  const entries: Record<string, unknown> = {};
  // Codex CLI 0.172.0 can exit before async PostToolUse and Stop hooks write their spool files.
  for (const event of CODEX_DESK_EVENTS) {
    const hook = { type: "command", command, timeout: event === "Interrupt" ? 3 : 5 };
    entries[event] = [{ hooks: [hook] }];
  }
  return entries;
}

export function mergeCodexDeskHooks(existing: Record<string, unknown>, command: string): Record<string, unknown> {
  // Reuse the ownership decision when the merge looks for the old group's slot.
  const ownership = new Map<string, boolean>();
  function ownsCommand(candidate: string): boolean {
    const known = ownership.get(candidate);
    if (known !== undefined) return known;
    const owned = isRockyCodexDeskHookCommand(candidate) || isRetirableCodexCliHookCommand(candidate);
    ownership.set(candidate, owned);
    return owned;
  }

  return mergeCodexHooks(existing, buildCodexDeskHookEntries(command), (hook) =>
    matchesCodexHookCommand(hook, ownsCommand));
}

export function removeCodexDeskHooks(existing: Record<string, unknown>): Record<string, unknown> {
  validateCodexHooksRoot(existing);
  return removeOwnedHooks(existing, (hook) => matchesCodexHookCommand(hook, isRockyCodexDeskHookCommand));
}
