import { isDeepStrictEqual } from "node:util";
import { inspectHookDirectories, prepareMutation, retainedCopyMatches, topologyGuard, type CurrentConfig } from "../agent-hooks.js";
import {
  canRewriteCodexNumbers,
  inspectCodexInlineHooksConflict,
  matchesCodexHookCommand,
  validateCodexHooksRoot,
} from "../codex-hooks.js";
import {
  CODEX_DESK_EVENTS,
  codexDeskHookCommand,
  isRockyCodexDeskHookCommand,
  mergeCodexDeskHooks,
  removeCodexDeskHooks,
} from "../desk-hooks.js";
import { atomicWriteJsonIfUnchanged, readJsonObject, recoverJsonTransaction } from "../json-config.js";
import type { AutoState, AutoTargetReport, Paths } from "./types.js";

const UPDATE_ERROR = "Unable to update Codex hooks.json.";

function report(path: string, state: AutoState, detail?: string): AutoTargetReport[] {
  return [{ harness: "codex", kind: "desk-hooks", path, state, ...(detail === undefined ? {} : { detail }) }];
}

function refused(path: string, error: unknown): AutoTargetReport[] {
  return report(path, "refused", error instanceof Error ? error.message : "Unable to inspect Codex hooks.json.");
}

function checkInlineHooks(configTomlPath: string): void {
  switch (inspectCodexInlineHooksConflict(configTomlPath)) {
    case "conflict": throw new Error("Codex config.toml contains inline hooks. Resolve the conflict before installing Desk hooks.");
    case "unreadable": throw new Error("Unable to inspect Codex config.toml for inline hooks.");
    case "clear": return;
  }
}

function hookMutationGuard(topology: Pick<CurrentConfig["topology"], "directories">, configTomlPath?: string) {
  const directories = topologyGuard(topology);
  return {
    unchanged: () => directories.unchanged()
      && (configTomlPath === undefined || inspectCodexInlineHooksConflict(configTomlPath) === "clear"),
  };
}

function recoverHooks(path: string, configTomlPath?: string): void {
  const topology = inspectHookDirectories(path);
  if (topology.missing.length > 0) throw new Error("Codex home is missing.");
  const recovery = recoverJsonTransaction(path, hookMutationGuard(topology, configTomlPath));
  if (recovery.status === "manual") {
    throw new Error(recovery.recoveryPath === undefined
      ? "A pending Codex hooks.json transaction needs manual recovery."
      : `A pending Codex hooks.json transaction needs manual recovery at ${recovery.recoveryPath}`);
  }
}

async function writeHooks(
  path: string,
  current: CurrentConfig,
  value: Record<string, unknown>,
  configTomlPath?: string,
): Promise<AutoTargetReport[]> {
  if (isDeepStrictEqual(current.read.value, value)) return report(path, "ok");
  const directories = topologyGuard(current.topology);
  try {
    if (!await canRewriteCodexNumbers(current.read)) {
      return report(path, "error", "Unable to update Codex hooks.json without changing an existing JSON number.");
    }
    if (!directories.unchanged()) return report(path, "changed");
    if (configTomlPath !== undefined) checkInlineHooks(configTomlPath);
  } catch (error) {
    return refused(path, error);
  }
  try {
    const result = atomicWriteJsonIfUnchanged(path, value, current.read, hookMutationGuard(current.topology, configTomlPath));
    if (result.status === "changed") return report(path, "changed");
    if (result.status !== "written") {
      const detail = result.recoveryPath === undefined ? UPDATE_ERROR : `${UPDATE_ERROR} Manual recovery: ${result.recoveryPath}`;
      return report(path, "error", detail);
    }
    if (!directories.unchanged()) return report(path, "changed");
    const after = readJsonObject(path);
    if (after.status !== "valid" || !isDeepStrictEqual(after.value, value)) {
      return report(path, "changed", "Codex hooks.json changed before the write could be verified.");
    }
    const retained = result.recoveryPath;
    const detail = retained !== undefined && (current.read.status !== "valid" || !retainedCopyMatches(retained, current.read.bytes))
      ? `The previous Codex hooks.json was retained at ${retained}`
      : undefined;
    return report(path, "written", detail);
  } catch {
    return report(path, "error", UPDATE_ERROR);
  }
}

/** Read the Codex hook plan without recovering or writing either configuration file. */
export function inspectCodexHooks(hooksPath: string, configTomlPath: string, paths: Paths): AutoTargetReport[] {
  try {
    const { read } = prepareMutation(hooksPath);
    const hooks = validateCodexHooksRoot(read.value);
    const owned = Object.values(hooks ?? {}).some((groups) => groups.some((group) => group.hooks.some((hook) =>
      matchesCodexHookCommand(hook, isRockyCodexDeskHookCommand))));
    if (paths.deskHookBin === undefined) {
      return owned ? report(hooksPath, "stale", "desk hooks are installed but the rocky-hook binary is missing") : [];
    }
    checkInlineHooks(configTomlPath);
    const merged = mergeCodexDeskHooks(read.value, codexDeskHookCommand(paths.deskHookBin));
    return report(hooksPath, isDeepStrictEqual(read.value, merged) ? "ok" : owned ? "stale" : "missing");
  } catch (error) {
    return refused(hooksPath, error);
  }
}

export async function applyCodexHooks(hooksPath: string, configTomlPath: string, paths: Paths): Promise<AutoTargetReport[]> {
  if (paths.deskHookBin === undefined) return inspectCodexHooks(hooksPath, configTomlPath, paths);
  try {
    const command = codexDeskHookCommand(paths.deskHookBin);
    checkInlineHooks(configTomlPath);
    recoverHooks(hooksPath, configTomlPath);
    const current = prepareMutation(hooksPath);
    const merged = mergeCodexDeskHooks(current.read.value, command);
    return writeHooks(hooksPath, current, merged, configTomlPath);
  } catch (error) {
    return refused(hooksPath, error);
  }
}

export async function removeCodexHooks(hooksPath: string, _paths: Paths): Promise<AutoTargetReport[]> {
  try {
    recoverHooks(hooksPath);
    const current = prepareMutation(hooksPath);
    const removed = removeCodexDeskHooks(current.read.value);
    if (isDeepStrictEqual(current.read.value.hooks ?? {}, removed.hooks ?? {})) return report(hooksPath, "ok");
    return writeHooks(hooksPath, current, removed);
  } catch (error) {
    return refused(hooksPath, error);
  }
}

/** Verify every event on the snapshot used to publish expectations. */
export function readVerifiedCodexHookBytes(hooksPath: string, paths: Paths): string | undefined {
  if (paths.deskHookBin === undefined) return undefined;
  try {
    const command = codexDeskHookCommand(paths.deskHookBin);
    const { read } = prepareMutation(hooksPath);
    if (read.status !== "valid") return undefined;
    const hooks = validateCodexHooksRoot(read.value);
    const complete = CODEX_DESK_EVENTS.every((event) => hooks?.[event]?.some((group) =>
      group.hooks.some((handler) => matchesCodexHookCommand(handler, (candidate) => candidate === command))));
    return complete ? read.bytes.toString("utf8") : undefined;
  } catch {
    return undefined;
  }
}

export function codexHooksSnippets(paths: Paths): string[] {
  if (paths.deskHookBin === undefined) return [];
  try {
    return [JSON.stringify(codexDeskHookCommand(paths.deskHookBin))];
  } catch {
    return [];
  }
}
