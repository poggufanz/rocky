import { basename, dirname, join, normalize } from "node:path";
import { isDeepStrictEqual } from "node:util";
import { canonicalPath } from "../../core/memory-read.js";
import { inspectHookDirectories, prepareMutation, retainedCopyMatches, topologyGuard, type CurrentConfig } from "../agent-hooks.js";
import {
  canRewriteCodexNumbers,
  defaultCodexHooksTarget,
  inspectCodexInlineHooksConflict,
  matchesCodexHookCommand,
  validateCodexHooksRoot,
  type CodexHooksTarget,
} from "../codex-hooks.js";
import {
  CODEX_DESK_EVENTS,
  codexDeskHookCommand,
  isRockyCodexDeskHookCommand,
  mergeCodexDeskHooks,
  removeCodexDeskHooks,
} from "../desk-hooks.js";
import { pathExists, pruneSupersededTransactions } from "../file-transaction.js";
import { scanCodexRockyBlock } from "../harness-codex.js";
import { atomicWriteJsonIfUnchanged, readJsonObject, recoverJsonTransaction } from "../json-config.js";
import { hasCodexHomeMarker, inspectCodexHome, knownCodexRuntimeHomes, validateCodexConfigLocation, type DetectEnv } from "./detect.js";
import type { AutoHookAdapter, AutoHookContext } from "./hook-adapters.js";
import { readExpected, writeExpected, type ConsentRecord, type ExpectedFile, type ExpectedRecord } from "./state.js";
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

interface HookMutationScope {
  homeUnchanged(): boolean;
  configTomlPath?: string;
  markerHome?: string;
}

function checkHookMutation({ homeUnchanged, configTomlPath, markerHome }: HookMutationScope): void {
  if (!homeUnchanged()) throw new Error("Codex home changed before hooks.json could be updated.");
  if (configTomlPath !== undefined) checkInlineHooks(configTomlPath);
  if (markerHome !== undefined && !hasCodexHomeMarker(markerHome)) {
    throw new Error("Orca Codex home no longer has a regular config.toml or hooks.json.");
  }
}

function hookMutationGuard(topology: Pick<CurrentConfig["topology"], "directories">, scope: HookMutationScope) {
  const directories = topologyGuard(topology);
  return {
    unchanged() {
      if (!directories.unchanged()) return false;
      checkHookMutation(scope);
      return true;
    },
  };
}

function recoverHooks(path: string, scope: HookMutationScope): void {
  checkHookMutation(scope);
  const topology = inspectHookDirectories(path);
  if (topology.missing.length > 0) throw new Error("Codex home is missing.");
  const recovery = recoverJsonTransaction(path, hookMutationGuard(topology, scope));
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
  scope: HookMutationScope,
): Promise<AutoTargetReport[]> {
  if (isDeepStrictEqual(current.read.value, value)) return report(path, "ok");
  const directories = topologyGuard(current.topology);
  try {
    if (!await canRewriteCodexNumbers(current.read)) {
      return report(path, "error", "Unable to update Codex hooks.json without changing an existing JSON number.");
    }
    if (!directories.unchanged()) return report(path, "changed");
    checkHookMutation(scope);
  } catch (error) {
    return refused(path, error);
  }
  try {
    // A replacement checks the identity of the existing marker before displacing it.
    const publishScope = current.read.status === "valid" ? { ...scope, markerHome: undefined } : scope;
    const result = atomicWriteJsonIfUnchanged(path, value, current.read, hookMutationGuard(current.topology, publishScope));
    if (result.status === "changed") return report(path, "changed");
    if (result.status !== "written") {
      const detail = result.recoveryPath === undefined ? UPDATE_ERROR : `${UPDATE_ERROR} Manual recovery: ${result.recoveryPath}`;
      return report(path, "error", detail);
    }
    if (!directories.unchanged() || !scope.homeUnchanged()) return report(path, "changed");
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

export async function applyCodexHooks(
  { codexHome, hooksPath, configTomlPath }: CodexHooksTarget,
  paths: Paths,
  { homeUnchanged, requireMarker }: { homeUnchanged(): boolean; requireMarker: boolean },
): Promise<AutoTargetReport[]> {
  if (paths.deskHookBin === undefined) return inspectCodexHooks(hooksPath, configTomlPath, paths);
  try {
    const command = codexDeskHookCommand(paths.deskHookBin);
    const scope = { homeUnchanged, configTomlPath, markerHome: requireMarker ? codexHome : undefined };
    recoverHooks(hooksPath, scope);
    const current = prepareMutation(hooksPath);
    const merged = mergeCodexDeskHooks(current.read.value, command);
    return writeHooks(hooksPath, current, merged, scope);
  } catch (error) {
    return refused(hooksPath, error);
  }
}

export async function removeCodexHooks(hooksPath: string, homeUnchanged: () => boolean): Promise<AutoTargetReport[]> {
  try {
    const scope = { homeUnchanged };
    recoverHooks(hooksPath, scope);
    const current = prepareMutation(hooksPath);
    const removed = removeCodexDeskHooks(current.read.value);
    if (isDeepStrictEqual(current.read.value.hooks ?? {}, removed.hooks ?? {})) return report(hooksPath, "ok");
    return writeHooks(hooksPath, current, removed, scope);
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
      group.matcher === undefined && group.hooks.some((handler) =>
        handler.async === undefined && matchesCodexHookCommand(handler, (candidate) => candidate === command))));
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

type CodexTarget = CodexHooksTarget & { refusal?: string };

function codexHomeKey(home: string, d: DetectEnv): string {
  const checked = inspectCodexHome(home, d);
  return checked.ok ? `directory:${checked.identity}` : `path:${normalize(home)}`;
}

function codexHooksTargets(
  d: DetectEnv,
  locations: readonly string[],
  { includeMissingDefault = false }: { includeMissingDefault?: boolean } = {},
): CodexTarget[] {
  const targets = new Map<string, CodexTarget | undefined>();
  function add(target: CodexTarget, skip = false): void {
    // The directory identifies its fixed hooks.json leaf even before that file exists.
    const key = codexHomeKey(target.codexHome, d);
    if (!targets.has(key)) targets.set(key, skip ? undefined : target);
  }

  const resolved = defaultCodexHooksTarget(d.home, d.env);
  if (resolved.status === "resolved") {
    // Reserve an absent default so a retained consent entry cannot add it back.
    const skip = !includeMissingDefault && !pathExists(resolved.target.codexHome);
    add(resolved.target, skip);
  } else {
    const codexHome = d.env.CODEX_HOME || join(d.home, ".codex");
    add({ codexHome, hooksPath: join(codexHome, "hooks.json"), configTomlPath: join(codexHome, "config.toml"), refusal: resolved.reason });
  }
  for (const codexHome of [...locations, ...knownCodexRuntimeHomes(d)]) {
    add({ codexHome, hooksPath: join(codexHome, "hooks.json"), configTomlPath: join(codexHome, "config.toml") });
  }
  return [...targets.values()].filter((target) => target !== undefined);
}

/** Recheck each location just before its operation, including between awaited writes. */
function checkCodexHooksTarget(target: CodexTarget, d: DetectEnv) {
  const checked = target.refusal === undefined
    ? validateCodexConfigLocation(target.codexHome, d)
    : { ok: false as const, reason: target.refusal };
  if (checked.ok) {
    return {
      ...checked,
      homeUnchanged: () => {
        const current = inspectCodexHome(target.codexHome, d);
        return current.ok && current.identity === checked.identity;
      },
    };
  }
  return {
    ok: false as const,
    report: {
      harness: "codex", kind: "desk-hooks", path: target.hooksPath, state: "refused", detail: checked.reason,
    } satisfies AutoTargetReport,
  };
}

function isCodexDeskExpectation(file: ExpectedFile): boolean {
  return basename(file.path) === "hooks.json" && file.snippets.some((snippet) => {
    try {
      return isRockyCodexDeskHookCommand(JSON.parse(snippet));
    } catch {
      return false;
    }
  });
}

function managedCodexHomes(expected: ExpectedRecord, d: DetectEnv): Map<string, string> {
  const homes = [
    ...(expected.managed_codex_homes ?? []),
    // Older installs only recorded their hook files in the drift check.
    ...expected.files.filter(isCodexDeskExpectation).map((file) => dirname(file.path)),
  ];
  return new Map(homes.map((home) => [codexHomeKey(home, d), home]));
}

function legacyCodexMcpPaths(ctx: AutoHookContext, locations: readonly string[], expected: ExpectedRecord): string[] {
  const keyOf = (path: string) => canonicalPath(path, { platform: ctx.detect.platform });
  const scopedPaths = new Set(codexHooksTargets(ctx.detect, locations, { includeMissingDefault: true })
    .map((target) => keyOf(target.configTomlPath)));
  const paths = new Map((expected.legacy_codex_mcp_paths ?? []).map((path) => [keyOf(path), path]));
  for (const { path, snippets } of expected.files) {
    const key = keyOf(path);
    // Codex MCP expectations store a TOML command line. Older homes can
    // contain a different executable and may only appear in this list.
    const codexMcpExpectation = key.endsWith("/config.toml")
      && snippets.some((snippet) => /^command = ".*"$/.test(snippet));
    if (codexMcpExpectation || (scopedPaths.has(key) && snippets.length > 0)) paths.set(key, path);
  }
  for (const [path, blocks] of Object.entries(expected.history)) {
    const key = keyOf(path);
    if (key.endsWith("/config.toml") && blocks.some((block) => scanCodexRockyBlock(block.split("\n")).start === 0)) {
      paths.set(key, path);
    }
  }
  return [...paths.values()];
}

/** Find prior Codex MCP targets from Rocky's records without opening their TOML files. */
export function legacyCodexMcpRemovalNotes(ctx: AutoHookContext, record: ConsentRecord | undefined): string[] {
  const locations = (record?.config_dirs.codex ?? []).map(({ location }) => location);
  return legacyCodexMcpPaths(ctx, locations, readExpected(ctx.rockyHome))
    .map((path) => `A Rocky MCP registration may still need explicit removal from Codex config at ${path}.`);
}

async function removeCodexTargets(
  ctx: AutoHookContext, locations: readonly string[], managedHomes: Map<string, string>,
): Promise<AutoTargetReport[]> {
  const reports: AutoTargetReport[] = [];
  const homes = [...locations, ...managedHomes.values()];
  for (const target of codexHooksTargets(ctx.detect, homes, { includeMissingDefault: true })) {
    const key = codexHomeKey(target.codexHome, ctx.detect);
    const checked = checkCodexHooksTarget(target, ctx.detect);
    if (!checked.ok) {
      // Validation also reports unreadable locations as missing. Only ENOENT
      // means that deletion has already taken care of this home.
      if (checked.report.detail === "missing" && !pathExists(target.codexHome)) {
        managedHomes.delete(key);
      } else {
        reports.push(checked.report);
      }
      continue;
    }
    const removed = await removeCodexHooks(target.hooksPath, checked.homeUnchanged);
    reports.push(...removed);
    if (!removed.some((report) => report.state === "ok" || report.state === "written")) continue;
    const after = validateCodexConfigLocation(target.codexHome, ctx.detect);
    if (!after.ok || after.identity !== checked.identity) continue;
    pruneSupersededTransactions(target.hooksPath);
    managedHomes.delete(key);
  }
  return reports;
}

export const codexHookAdapter: AutoHookAdapter = {
  harness: "codex",
  plan(ctx, locations) {
    const targets = locations === undefined ? [] : codexHooksTargets(ctx.detect, locations);
    return {
      inspect: () => targets.flatMap((target) => {
        const checked = checkCodexHooksTarget(target, ctx.detect);
        return checked.ok ? inspectCodexHooks(target.hooksPath, target.configTomlPath, ctx.paths) : [checked.report];
      }),
      prepareApply(run, recordedLocations) {
        const managedHomes = managedCodexHomes(run.expected, ctx.detect);
        const legacyPaths = legacyCodexMcpPaths(ctx, recordedLocations, run.expected);
        return {
          async apply() {
            for (const target of targets) {
              const checked = checkCodexHooksTarget(target, ctx.detect);
              if (!checked.ok) {
                run.reports.push(checked.report);
                continue;
              }
              const snippets = codexHooksSnippets(ctx.paths);
              const hookReports = await applyCodexHooks(target, ctx.paths, checked);
              run.reports.push(...hookReports);
              if (!hookReports.some((report) => report.state === "ok" || report.state === "written")) continue;
              const key = codexHomeKey(target.codexHome, ctx.detect);
              if (!managedHomes.has(key)) {
                managedHomes.set(key, target.codexHome);
                // Keep ownership even if a later target or the final verification fails.
                run.expected = { ...run.expected, managed_codex_homes: [...managedHomes.values()] };
                writeExpected(ctx.rockyHome, run.expected);
              }
              run.candidates.push({
                path: target.hooksPath,
                snippets,
                verification: {
                  readBytes: () => checked.homeUnchanged()
                    ? readVerifiedCodexHookBytes(target.hooksPath, ctx.paths)
                    : undefined,
                  failureDetail: "unable to verify all Codex Desk hook events after apply",
                },
              });
            }
          },
          finish() {
            run.expected = {
              ...run.expected,
              ...(managedHomes.size === 0 ? {} : { managed_codex_homes: [...managedHomes.values()] }),
              ...(legacyPaths.length === 0 ? {} : { legacy_codex_mcp_paths: legacyPaths }),
            };
          },
        };
      },
    };
  },
  prepareRemoval(ctx, locations, run, mode) {
    const managedHomes = managedCodexHomes(run.expected, ctx.detect);
    const legacyPaths = legacyCodexMcpPaths(ctx, locations, run.expected);
    const legacyKeys = mode === "harness"
      ? new Set(legacyPaths.map((path) => canonicalPath(path, { platform: ctx.detect.platform })))
      : undefined;
    return async () => {
      run.reports.push(...await removeCodexTargets(ctx, locations, managedHomes));
      run.expected = {
        ...run.expected,
        files: legacyKeys === undefined
          ? run.expected.files
          : run.expected.files.filter((file) => !isCodexDeskExpectation(file)
            && !legacyKeys.has(canonicalPath(file.path, { platform: ctx.detect.platform }))),
        managed_codex_homes: [...managedHomes.values()],
        legacy_codex_mcp_paths: legacyPaths,
      };
    };
  },
};
