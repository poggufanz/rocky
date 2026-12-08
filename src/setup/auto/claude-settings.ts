import { dirname, join } from "node:path";
import {
  defaultAgentHooksTarget,
  hasOwnedAgentHooks,
  hasOwnedClaudeHooks,
  hasOwnedGateGroup,
  mergeClaudeHooks,
  ownedClaudeHookProjection,
  prepareMutation,
  removeAgentEventHooks,
  removeClaudeHooks,
  rockyGateHookCommand,
  rockyHookCommand,
  rockySessionStartHookCommand,
  rockyToolResultHookCommand,
  writeMutation,
  type AgentHooksOperationResult,
  type CurrentConfig,
} from "../agent-hooks.js";
import {
  DESK_HOOK_ASYNC,
  DESK_MARKER,
  deskHookCommand,
  hasOwnedDeskHooks,
  mergeDeskHooks,
  ownedDeskHookProjection,
  removeDeskHooks,
} from "../desk-hooks.js";
import { readJsonObject, recoverJsonTransaction, type JsonReadResult } from "../json-config.js";
import { pathExists } from "../file-transaction.js";
import { validateConfigLocation, type DetectEnv } from "./detect.js";
import type { AutoHookAdapter, AutoHookContext } from "./hook-adapters.js";
import type { AutoState, AutoTargetReport, AutoKind, LegacyHookReport, Paths } from "./types.js";

const HARNESS = "claude-code";
const MISSING_DESK_BINARY = "desk hooks are installed but the rocky-hook binary is missing";

export interface ApplyClaudeSettingsOptions {
  /** Test seam forwarded to the transactional writer; runs before the write lands. */
  beforeWrite?: () => void;
}

function report(kind: AutoKind, path: string, state: AutoState, detail?: string): AutoTargetReport {
  return detail === undefined
    ? { harness: HARNESS, kind, path, state }
    : { harness: HARNESS, kind, path, state, detail };
}

function refusedReports(path: string, includeDesk: boolean, detail: string | undefined): AutoTargetReport[] {
  const reports = [report("agent-hooks", path, "refused", detail)];
  if (includeDesk) reports.push(report("desk-hooks", path, "refused", detail));
  return reports;
}

function messageOf(error: unknown): string | undefined {
  return error instanceof Error ? error.message : undefined;
}

/** Whether the file still holds the snapshot the failed write compared against. */
function untouched(current: CurrentConfig, after: JsonReadResult): boolean {
  if (after.status !== current.read.status) return false;
  if (after.status !== "valid" || current.read.status !== "valid") return true;
  if (!after.bytes.equals(current.read.bytes)) return false;
  return after.identity !== undefined
    && current.read.identity !== undefined
    && after.identity.dev === current.read.identity.dev
    && after.identity.ino === current.read.identity.ino;
}

function stateOf(
  settingsPath: string,
  current: CurrentConfig,
  result: AgentHooksOperationResult,
): { state: AutoState; detail?: string } {
  if (result.status === "written") return { state: "written", detail: result.detail };
  if (result.status === "unchanged") return { state: "ok" };
  if (!untouched(current, readJsonObject(settingsPath))) return { state: "changed" };
  return { state: "error", detail: result.detail };
}

type DeskResolution =
  | { status: "ready"; command: string }
  | { status: "refused"; detail: string };

function resolveDeskCommand(deskHookBin: string | undefined): DeskResolution | undefined {
  if (deskHookBin === undefined) return undefined;
  try {
    return { status: "ready", command: deskHookCommand(deskHookBin) };
  } catch (error) {
    return { status: "refused", detail: messageOf(error) ?? "desk hook path is unusable" };
  }
}

function buildAgentSide(
  value: Record<string, unknown>,
  paths: Paths,
  gateCommand: string | undefined,
  retire: boolean,
): Record<string, unknown> {
  const merged = mergeClaudeHooks(value, {
    agent: rockyHookCommand("claude-code", paths.nodePath, paths.entryPath),
    session: rockySessionStartHookCommand(paths.nodePath, paths.entryPath),
    toolResult: rockyToolResultHookCommand(paths.nodePath, paths.entryPath),
    gate: gateCommand,
  });
  return retire ? removeAgentEventHooks(merged) : merged;
}

/** Read-only plan for the Claude Code settings file; never recovers or writes. */
export function inspectClaudeSettings(settingsPath: string, paths: Paths): AutoTargetReport[] {
  const desk = resolveDeskCommand(paths.deskHookBin);
  const deskCommand = desk?.status === "ready" ? desk.command : undefined;
  const retire = deskCommand !== undefined;
  let value: Record<string, unknown>;
  try {
    value = prepareMutation(settingsPath).read.value;
  } catch (error) {
    return refusedReports(settingsPath, desk !== undefined, messageOf(error));
  }
  try {
    const ownedGate = hasOwnedGateGroup(value);
    const gateCommand = ownedGate ? rockyGateHookCommand(paths.nodePath, paths.entryPath) : undefined;
    const agentMerged = buildAgentSide(value, paths, gateCommand, retire);
    const agentState: AutoState = JSON.stringify(ownedClaudeHookProjection(value))
        === JSON.stringify(ownedClaudeHookProjection(agentMerged))
      ? "ok"
      : hasOwnedClaudeHooks(value) ? "stale" : "missing";
    const reports = [report("agent-hooks", settingsPath, agentState)];
    if (desk?.status === "ready") {
      const deskMerged = mergeDeskHooks(value, desk.command, DESK_HOOK_ASYNC);
      const deskState: AutoState = JSON.stringify(ownedDeskHookProjection(value))
          === JSON.stringify(ownedDeskHookProjection(deskMerged))
        ? "ok"
        : hasOwnedDeskHooks(value) ? "stale" : "missing";
      reports.push(report("desk-hooks", settingsPath, deskState));
    } else if (desk?.status === "refused") {
      reports.push(report("desk-hooks", settingsPath, "refused", desk.detail));
    } else if (hasOwnedDeskHooks(value)) {
      reports.push(report("desk-hooks", settingsPath, "stale", MISSING_DESK_BINARY));
    }
    return reports;
  } catch (error) {
    return refusedReports(settingsPath, desk !== undefined || hasOwnedDeskHooks(value), messageOf(error));
  }
}

/**
 * Write Rocky's agent hooks (or retire them when desk hooks validate), a kept
 * advisory PreToolUse hook, and desk hooks in one transaction. A pending transaction is
 * recovered first, and the existing PreToolUse gate is refreshed only when it
 * is already Rocky's.
 */
export function applyClaudeSettings(
  settingsPath: string,
  paths: Paths,
  options: ApplyClaudeSettingsOptions = {},
): AutoTargetReport[] {
  const desk = resolveDeskCommand(paths.deskHookBin);
  const deskCommand = desk?.status === "ready" ? desk.command : undefined;
  const retire = deskCommand !== undefined;

  let current: CurrentConfig;
  try {
    recoverJsonTransaction(settingsPath);
    current = prepareMutation(settingsPath);
  } catch (error) {
    return refusedReports(settingsPath, desk !== undefined, messageOf(error));
  }

  let state: AutoState;
  let detail: string | undefined;
  try {
    const gateCommand = hasOwnedGateGroup(current.read.value)
      ? rockyGateHookCommand(paths.nodePath, paths.entryPath)
      : undefined;
    const merged = buildAgentSide(current.read.value, paths, gateCommand, retire);
    const withDesk = deskCommand !== undefined ? mergeDeskHooks(merged, deskCommand, DESK_HOOK_ASYNC) : merged;
    ({ state, detail } = stateOf(
      settingsPath,
      current,
      writeMutation(settingsPath, current, withDesk, options, "agent hooks"),
    ));
  } catch (error) {
    state = "refused";
    detail = messageOf(error);
  }

  const reports = [report("agent-hooks", settingsPath, state, detail)];
  if (desk?.status === "refused") reports.push(report("desk-hooks", settingsPath, "refused", desk.detail));
  else if (desk?.status === "ready") reports.push(report("desk-hooks", settingsPath, state, detail));
  else if (hasOwnedDeskHooks(current.read.value)) {
    reports.push(report("desk-hooks", settingsPath, "stale", MISSING_DESK_BINARY));
  }
  return reports;
}

/** Remove every Rocky-owned hook group from both families in one write. */
export function removeClaudeSettings(settingsPath: string): AutoTargetReport[] {
  // Nothing to remove is a success for removal; an unsafe topology still
  // refuses through prepareMutation below.
  if (!pathExists(dirname(settingsPath))) {
    return [report("agent-hooks", settingsPath, "ok"), report("desk-hooks", settingsPath, "ok")];
  }
  let current: CurrentConfig;
  try {
    // Removal must work after an interrupted write, so settle the target's
    // transaction before the pending check inside prepareMutation runs.
    recoverJsonTransaction(settingsPath);
    current = prepareMutation(settingsPath);
  } catch (error) {
    return refusedReports(settingsPath, true, messageOf(error));
  }
  if (current.read.status === "missing") {
    return [report("agent-hooks", settingsPath, "ok"), report("desk-hooks", settingsPath, "ok")];
  }
  let result: AgentHooksOperationResult;
  try {
    result = writeMutation(settingsPath, current, removeDeskHooks(removeClaudeHooks(current.read.value)), {}, "agent hooks");
  } catch (error) {
    return refusedReports(settingsPath, true, messageOf(error));
  }
  const { state, detail } = stateOf(settingsPath, current, result);
  return [report("agent-hooks", settingsPath, state, detail), report("desk-hooks", settingsPath, state, detail)];
}

/** Paste-ready settings values for the manual setup path. */
export function claudeSettingsSnippets(paths: Paths, keptGate: boolean): string[] {
  const desk = resolveDeskCommand(paths.deskHookBin);
  const deskCommand = desk?.status === "ready" ? desk.command : undefined;
  const snippets: string[] = [];
  if (deskCommand === undefined) {
    snippets.push(JSON.stringify(rockyHookCommand("claude-code", paths.nodePath, paths.entryPath)));
  }
  snippets.push(JSON.stringify(rockySessionStartHookCommand(paths.nodePath, paths.entryPath)));
  snippets.push(JSON.stringify(rockyToolResultHookCommand(paths.nodePath, paths.entryPath)));
  if (keptGate) snippets.push(JSON.stringify(rockyGateHookCommand(paths.nodePath, paths.entryPath)));
  if (deskCommand !== undefined) snippets.push(JSON.stringify(deskCommand));
  return snippets;
}

interface SettingsTarget {
  path: string;
  /** The security refusal decided before any read or write of this target. */
  refusal?: string;
}

/** A refused default still names where its hooks would have gone. */
function refusedSettingsPath(d: DetectEnv): string {
  const configured = d.env.CLAUDE_CONFIG_DIR;
  if (typeof configured === "string" && configured.length > 0) return join(configured, "settings.json");
  return join(d.home, ".claude", "settings.json");
}

function refusedSettingsReport(target: SettingsTarget): AutoTargetReport {
  return {
    harness: "claude-code",
    kind: "agent-hooks",
    path: target.path,
    state: "refused",
    ...(target.refusal === undefined ? {} : { detail: target.refusal }),
  };
}

function settingsRefusal(ctx: AutoHookContext, location: string): string | undefined {
  const checked = validateConfigLocation("claude-code", location, ctx.detect);
  return checked.ok ? undefined : checked.reason;
}

/**
 * The settings file Claude sessions load, plus one per recorded location.
 * Every location is revalidated here, on each inspect, apply, and remove, so a
 * directory replaced by a symlink cannot redirect a later write.
 */
function claudeSettingsTargets(ctx: AutoHookContext, locations: readonly string[]): SettingsTarget[] {
  const targets: SettingsTarget[] = [];
  const seen = new Set<string>();
  const push = (target: SettingsTarget): void => {
    if (seen.has(target.path)) return;
    seen.add(target.path);
    targets.push(target);
  };
  const resolved = defaultAgentHooksTarget(ctx.detect.home, ctx.detect.env, process.cwd());
  if (resolved.status === "resolved") {
    const configured = ctx.detect.env.CLAUDE_CONFIG_DIR;
    push({
      path: resolved.target.settingsPath,
      refusal: typeof configured === "string" && configured.length > 0
        ? settingsRefusal(ctx, configured)
        : undefined,
    });
  } else {
    push({ path: refusedSettingsPath(ctx.detect), refusal: resolved.reason });
  }
  // `~/.claude` stays guarded when CLAUDE_CONFIG_DIR points elsewhere: some
  // terminal hosts copy it over the profile on every new terminal, so entries
  // written only to the profile are lost before the session reads them. It is
  // added only when it validates as a Claude Code config directory.
  const configured = ctx.detect.env.CLAUDE_CONFIG_DIR;
  if (typeof configured === "string" && configured.length > 0) {
    const homeDir = join(ctx.detect.home, ".claude");
    if (settingsRefusal(ctx, homeDir) === undefined) push({ path: join(homeDir, "settings.json"), refusal: undefined });
  }
  for (const location of locations) {
    push({ path: join(location, "settings.json"), refusal: settingsRefusal(ctx, location) });
  }
  return targets;
}

/**
 * Inspect the Claude Code settings files covered by auto-setup and report any
 * remaining legacy `hook agent-event claude-code` entries (canonical or bare).
 */
export function detectClaudeLegacyHooks(
  ctx: AutoHookContext,
  locations: readonly string[],
): LegacyHookReport[] {
  const found: LegacyHookReport[] = [];
  for (const target of claudeSettingsTargets(ctx, locations)) {
    if (target.refusal !== undefined) continue;
    const read = readJsonObject(target.path);
    if (read.status === "valid" && hasOwnedAgentHooks(read.value)) {
      found.push({ kind: "claude_code_agent_event", path: target.path });
    }
  }
  return found;
}

export const claudeHookAdapter: AutoHookAdapter = {
  harness: HARNESS,
  plan(ctx, locations) {
    const targets = locations === undefined ? [] : claudeSettingsTargets(ctx, locations);
    return {
      inspect: () => targets.flatMap((target) => target.refusal === undefined
        ? inspectClaudeSettings(target.path, ctx.paths)
        : [refusedSettingsReport(target)]),
      prepareApply: (run) => ({
        apply() {
          for (const target of targets) {
            if (target.refusal !== undefined) {
              run.reports.push(refusedSettingsReport(target));
              continue;
            }
            const settingsReports = applyClaudeSettings(target.path, ctx.paths);
            run.reports.push(...settingsReports);
            const after = readJsonObject(target.path);
            const keptGate = after.status !== "invalid" && hasOwnedGateGroup(after.value);
            const deskHealthy = settingsReports.some((report) => report.kind === "desk-hooks"
              && (report.state === "ok" || report.state === "written"));
            run.candidates.push({
              path: target.path,
              snippets: claudeSettingsSnippets(ctx.paths, keptGate)
                .filter((snippet) => deskHealthy || !snippet.includes(DESK_MARKER)),
            });
          }
        },
      }),
    };
  },
  prepareRemoval(ctx, locations, run) {
    return () => {
      for (const target of claudeSettingsTargets(ctx, locations)) {
        if (target.refusal !== undefined) {
          run.reports.push(refusedSettingsReport(target));
          continue;
        }
        const removed = removeClaudeSettings(target.path);
        run.reports.push(...removed);
        if (!removed.some((entry) => entry.state === "refused")) run.touched.add(target.path);
      }
    };
  },
};
