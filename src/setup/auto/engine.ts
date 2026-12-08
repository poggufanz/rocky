/**
 * Prompt-free scope, plan, apply, and removal over the consent record.
 * Nothing here asks a question, reads stdin, or runs a harness executable:
 * every write goes through the per-target modules, and only a target whose
 * expected bytes were found after the write is reported as healthy.
 */
import { existsSync, lstatSync, readdirSync, readFileSync, rmdirSync, rmSync, unlinkSync, type Stats } from "node:fs";
import { dirname, join } from "node:path";
import type { McpRegistration } from "../clients.js";
import { pruneSupersededTransactions } from "../file-transaction.js";
import { getHarnessDefinition } from "../harness-registry.js";
import { AUTO_HARNESSES, detectHarnesses, hasAntigravityProfile, type DetectEnv } from "./detect.js";
import {
  AUTO_HOOK_ADAPTERS,
  type AutoHookAdapter,
  type AutoHookContext,
  type ExpectedCandidate,
  type HookApplyState,
  type HookRemovalState,
} from "./hook-adapters.js";
import {
  applyMcp,
  inspectMcp,
  mcpSnippets,
  mcpTargets,
  removeMcp,
  type McpTarget,
} from "./mcp.js";
import type { RepoListEntry } from "./repo-list.js";
import {
  applyShell,
  inspectShell,
  removeShell,
  shellSnippets,
  type ShellHookPort,
} from "./shell.js";
import {
  readExpected,
  withHistory,
  writeConsentRecord,
  writeExpected,
  type ConsentRecord,
  type ConsentState,
  type ExpectedFile,
  type ExpectedRecord,
  type AutoHarnessId,
} from "./state.js";
import type { AutoTargetReport, LegacyHookReport } from "./types.js";

/** A recorded config location that stays absent this long is forgotten. */
export const CONFIG_LOCATION_TTL_MS = 7 * 24 * 60 * 60 * 1000;

export interface AutoContext extends AutoHookContext {
  registration: McpRegistration;
  shell: ShellHookPort;
  now(): number;
}

export interface AutoResult {
  v: 1;
  action: string;
  consent: ConsentState | "none" | "invalid";
  targets: AutoTargetReport[];
  notes: string[];
  cleanup_errors?: number;
  harness_off: string[];
  shell_hook: boolean;
  propose_rule_enabled: boolean;
  propose_rule_env_override?: boolean;
  legacy_hooks: LegacyHookReport[];
  repo?: { key: string; main: string; decision: "allowed" | "declined" | "undecided" };
  repos?: RepoListEntry[];
}

interface Scope {
  harnesses: readonly AutoHarnessId[];
  hooks: readonly { harness: AutoHarnessId; plan: ReturnType<AutoHookAdapter["plan"]> }[];
  mcp: readonly McpTarget[];
  shell: boolean;
}

function locationsOf(record: ConsentRecord | undefined, harness: AutoHarnessId): string[] {
  return (record?.config_dirs[harness] ?? []).map((entry) => entry.location);
}

/**
 * Leave out default MCP targets for uninitialized installs until their folders
 * appear. An initialized Antigravity CLI or IDE can use a separate profile
 * folder, so keep its missing MCP target visible in setup reports.
 */
function readyMcpTargets(harness: AutoHarnessId, d: DetectEnv, locations: readonly string[], removing = false) {
  // Codex MCP registration edits config.toml, which Desk auto-setup keeps read-only.
  if (harness === "codex") return [];
  const targets = mcpTargets(harness, d, locations, removing);
  if (harness === "antigravity" && hasAntigravityProfile(d)) return targets;
  return targets.filter((target) => target.source !== undefined || existsSync(dirname(target.path)));
}

export function harnessAllowsNewTargets(harness: AutoHarnessId, record: ConsentRecord | undefined): boolean {
  return !record?.harness_off.includes(harness) && (getHarnessDefinition(harness).matrix.rockyStatus === "verified"
    || record?.harness_on?.includes(harness) === true);
}

function scopeOf(ctx: AutoContext, record: ConsentRecord | undefined, expected: ExpectedRecord): Scope {
  const harnesses: AutoHarnessId[] = [];
  const mcp: McpTarget[] = [];
  const entrySnippet = JSON.stringify(ctx.registration.args[0]);
  for (const { id } of detectHarnesses(ctx.detect)) {
    const enabled = harnessAllowsNewTargets(id, record);
    if (record?.harness_off.includes(id) || (!enabled && record?.state !== "approved")) continue;
    const targets = readyMcpTargets(id, ctx.detect, locationsOf(record, id)).filter((target) => {
      if (enabled && !target.existingOnly) return true;
      // The Rocky entrypoint identifies the registration independently of the Node launcher.
      if (entrySnippet !== undefined && expected.files.some((file) =>
        file.path === target.path && file.snippets.includes(entrySnippet))) return true;
      const { state } = inspectMcp(target, ctx.registration, expected.history[target.path] ?? []);
      return state === "ok" || state === "stale";
    });
    if (enabled || targets.length > 0) harnesses.push(id);
    mcp.push(...targets);
  }
  return {
    harnesses,
    hooks: AUTO_HOOK_ADAPTERS.map(({ harness, plan }) => ({
      harness,
      plan: plan(ctx, harnesses.includes(harness) && harnessAllowsNewTargets(harness, record)
        ? locationsOf(record, harness) : undefined),
    })),
    mcp,
    shell: record === undefined || record.shell_hook,
  };
}

/** Read-only plan over every in-scope target; writes nothing. */
export function inspectAll(ctx: AutoContext, record: ConsentRecord | undefined): AutoTargetReport[] {
  const expected = readExpected(ctx.rockyHome);
  const scope = scopeOf(ctx, record, expected);
  const { history } = expected;
  const reports: AutoTargetReport[] = [];
  for (const harness of scope.harnesses) {
    const hook = scope.hooks.find((hook) => hook.harness === harness);
    if (hook !== undefined) reports.push(...hook.plan.inspect());
    for (const target of scope.mcp) {
      if (target.harness !== harness) continue;
      reports.push(inspectMcp(target, ctx.registration, history[target.path] ?? []));
    }
  }
  if (scope.shell) reports.push(inspectShell(ctx.shell));
  return reports;
}

/**
 * Present locations are stamped; absent ones are kept until the TTL passes.
 * The refreshed record is written only when it differs from the stored one.
 */
function refreshedConfigDirs(ctx: AutoContext, record: ConsentRecord): ConsentRecord["config_dirs"] {
  const now = ctx.now();
  const updated: ConsentRecord["config_dirs"] = {};
  for (const harness of AUTO_HARNESSES) {
    const locations = record.config_dirs[harness];
    if (locations === undefined) continue;
    const kept: Array<{ location: string; last_seen: number }> = [];
    for (const entry of locations) {
      if (existsSync(entry.location)) kept.push({ location: entry.location, last_seen: now });
      else if (now - entry.last_seen <= CONFIG_LOCATION_TTL_MS) kept.push(entry);
    }
    if (kept.length > 0) updated[harness] = kept;
  }
  return updated;
}

function readText(path: string): string | undefined {
  try {
    return readFileSync(path, "utf8");
  } catch {
    return undefined;
  }
}

/**
 * Verify updated expectations and retain the last known snippets for failed targets.
 */
function expectedFilesAfterWrite(
  candidates: readonly ExpectedCandidate[],
  reports: AutoTargetReport[],
  previous: readonly ExpectedFile[] = [],
): ExpectedFile[] {
  const merged = new Map<string, ExpectedCandidate>();
  for (const candidate of candidates) {
    const entry = merged.get(candidate.path) ?? { ...candidate, snippets: [] };
    if (candidate.verification !== undefined) entry.verification = candidate.verification;
    for (const snippet of candidate.snippets) {
      if (snippet.length > 0 && !entry.snippets.includes(snippet)) entry.snippets.push(snippet);
    }
    merged.set(candidate.path, entry);
  }
  const files = new Map<string, ExpectedFile>();
  for (const { path, snippets, verification } of merged.values()) {
    const bytes = verification === undefined ? readText(path) : verification.readBytes();
    const present = bytes === undefined
      ? []
      : snippets.filter((snippet) => bytes.includes(snippet));
    const healthy = (report: AutoTargetReport): boolean =>
      report.path === path && (report.state === "ok" || report.state === "written");
    const verificationFailed = verification !== undefined && (bytes === undefined || snippets.length === 0);
    if ((verificationFailed || present.length !== snippets.length) && reports.some(healthy)) {
      for (const report of reports) {
        if (!healthy(report)) continue;
        report.state = "error";
        report.detail = verificationFailed
          ? verification.failureDetail
          : "expected bytes not found after write";
      }
    }
    if (present.length > 0) files.set(path, { path, snippets: present });
  }
  const failedPaths = new Set(reports.filter(({ state }) => state === "error").map(({ path }) => path));
  for (const { path, snippets } of previous) {
    if (!failedPaths.has(path)) continue;
    const verified = files.get(path)?.snippets ?? [];
    files.set(path, { path, snippets: [...new Set([...snippets, ...verified])] });
  }
  return [...files.values()];
}

/** Apply every in-scope target, then publish the bytes a daemon will check. */
export async function applyAll(ctx: AutoContext, record: ConsentRecord): Promise<AutoTargetReport[]> {
  const configDirs = refreshedConfigDirs(ctx, record);
  if (JSON.stringify(configDirs) !== JSON.stringify(record.config_dirs)) {
    writeConsentRecord(ctx.rockyHome, { ...record, config_dirs: configDirs });
  }
  const run: HookApplyState = { expected: readExpected(ctx.rockyHome), reports: [], candidates: [] };
  const { reports, candidates } = run;
  const scope = scopeOf(ctx, { ...record, config_dirs: configDirs }, run.expected);
  const hooks = scope.hooks.map(({ harness, plan }) => ({
    harness,
    ...plan.prepareApply(run, locationsOf(record, harness)),
  }));

  for (const harness of scope.harnesses) {
    const applying = hooks.find((hook) => hook.harness === harness)?.apply();
    if (applying !== undefined) await applying;
    for (const target of scope.mcp) {
      if (target.harness !== harness) continue;
      const outcome = applyMcp(target, ctx.registration, run.expected.history[target.path] ?? []);
      reports.push(outcome.report);
      if (outcome.wroteKey !== undefined) {
        run.expected = withHistory(run.expected, target.path, outcome.wroteKey);
      }
      // A failed registration must not interfere with verification of a successful hook in the same file.
      if (target.legacy !== true && (outcome.report.state === "ok" || outcome.report.state === "written")) {
        candidates.push({ path: target.path, snippets: mcpSnippets(target, ctx.registration) });
      }
    }
  }
  if (scope.shell) {
    reports.push(applyShell(ctx.shell));
    candidates.push(...shellSnippets(ctx.shell));
  }
  for (const hook of hooks) hook.finish?.();
  writeExpected(ctx.rockyHome, {
    ...run.expected, files: expectedFilesAfterWrite(candidates, reports, run.expected.files),
  });
  return reports;
}

/**
 * Remove every default and recorded target in any consent state. Retained
 * recovery copies are pruned so a completed removal leaves nothing behind.
 */
export async function removeAll(ctx: AutoContext, record: ConsentRecord | undefined): Promise<AutoTargetReport[]> {
  const run: HookRemovalState = { expected: readExpected(ctx.rockyHome), reports: [], touched: new Set() };
  const { reports, touched } = run;
  const removals = AUTO_HOOK_ADAPTERS.map((adapter) =>
    adapter.prepareRemoval(ctx, locationsOf(record, adapter.harness), run, "all"));
  for (const remove of removals) {
    const removing = remove();
    if (removing !== undefined) await removing;
  }
  for (const harness of AUTO_HARNESSES) {
    for (const target of readyMcpTargets(harness, ctx.detect, locationsOf(record, harness), true)) {
      const report = removeMcp(target, ctx.registration, run.expected.history[target.path] ?? []);
      reports.push(report);
      if (report.state !== "refused") touched.add(target.path);
    }
  }
  const shellReport = removeShell(ctx.shell);
  reports.push(shellReport);
  if (shellReport.state !== "refused") {
    touched.add(ctx.shell.bashrcPath());
    // The installer retains a recovery copy beside every profile it edits too.
    for (const profile of ctx.shell.powerShellProfiles()) touched.add(profile);
  }
  for (const path of touched) pruneSupersededTransactions(path);
  writeExpected(ctx.rockyHome, { ...run.expected, files: [] });
  return reports;
}

/** Remove one harness's defaults and recorded locations, then its expectations. */
export async function removeHarness(
  ctx: AutoContext,
  record: ConsentRecord | undefined,
  harness: AutoHarnessId,
): Promise<AutoTargetReport[]> {
  const run: HookRemovalState = { expected: readExpected(ctx.rockyHome), reports: [], touched: new Set() };
  const { reports, touched } = run;
  const adapter = AUTO_HOOK_ADAPTERS.find((entry) => entry.harness === harness);
  const removing = adapter?.prepareRemoval(ctx, locationsOf(record, harness), run, "harness")();
  if (removing !== undefined) await removing;

  for (const target of readyMcpTargets(harness, ctx.detect, locationsOf(record, harness), true)) {
    const report = removeMcp(target, ctx.registration, run.expected.history[target.path] ?? []);
    reports.push(report);
    if (report.state !== "refused") touched.add(target.path);
  }
  for (const path of touched) pruneSupersededTransactions(path);
  writeExpected(ctx.rockyHome, {
    ...run.expected,
    files: run.expected.files.filter((file) => !touched.has(file.path)),
  });
  return reports;
}

/** A copy for callers that report the same targets without writing them. */
export function refusalReports(targets: readonly AutoTargetReport[]): AutoTargetReport[] {
  return targets.map(({ harness, kind, path }) => ({ harness, kind, path, state: "not_consented" }));
}

/** Install only the shell block, and expect exactly what it wrote. */
export function applyShellOnly(ctx: AutoContext): AutoTargetReport[] {
  const expected = readExpected(ctx.rockyHome);
  const report = applyShell(ctx.shell);
  const snippets = shellSnippets(ctx.shell);
  const kept = expected.files.filter((file) => !snippets.some((entry) => entry.path === file.path));
  writeExpected(ctx.rockyHome, {
    ...expected,
    files: report.state === "error" ? kept : [...kept, ...expectedFilesAfterWrite(snippets, [report])],
  });
  return [report];
}

/** Remove only the shell block, in any consent state, and drop its expectations. */
export function removeShellOnly(ctx: AutoContext): AutoTargetReport[] {
  const expected = readExpected(ctx.rockyHome);
  const report = removeShell(ctx.shell);
  const paths = new Set(shellSnippets(ctx.shell).map((entry) => entry.path));
  const touched = new Set<string>([ctx.shell.bashrcPath(), ...ctx.shell.powerShellProfiles()]);
  const pruned = (report.state === "refused" ? [] : [...touched]);
  for (const path of pruned) pruneSupersededTransactions(path);
  writeExpected(ctx.rockyHome, {
    ...expected,
    files: expected.files.filter((file) => !paths.has(file.path)),
  });
  return [report];
}

type LstatOutcome =
  | { status: "missing" }
  | { status: "error" }
  | { status: "ok"; stats: Stats };

function safeLstat(path: string): LstatOutcome {
  try {
    return { status: "ok", stats: lstatSync(path) };
  } catch (error) {
    return (error as NodeJS.ErrnoException).code === "ENOENT"
      ? { status: "missing" }
      : { status: "error" };
  }
}

function removeTree(target: string): { removed: number; errors: number } {
  const entry = safeLstat(target);
  if (entry.status === "missing") return { removed: 0, errors: 0 };
  if (entry.status === "error") return { removed: 0, errors: 1 };

  if (entry.stats.isSymbolicLink()) {
    try {
      // Unlink the link itself (including Windows junctions) without following into its target.
      rmSync(target, { recursive: true, force: true });
      return { removed: 1, errors: 0 };
    } catch {
      return { removed: 0, errors: 1 };
    }
  }
  if (!entry.stats.isDirectory()) {
    try {
      unlinkSync(target);
      return { removed: 1, errors: 0 };
    } catch (error) {
      return (error as NodeJS.ErrnoException).code === "ENOENT"
        ? { removed: 0, errors: 0 }
        : { removed: 0, errors: 1 };
    }
  }

  let names: string[];
  try {
    names = readdirSync(target);
  } catch (error) {
    return (error as NodeJS.ErrnoException).code === "ENOENT"
      ? { removed: 0, errors: 0 }
      : { removed: 0, errors: 1 };
  }
  let removed = 0;
  let errors = 0;
  for (const name of names) {
    const child = removeTree(join(target, name));
    removed += child.removed;
    errors += child.errors;
  }
  if (errors === 0) {
    try {
      rmdirSync(target);
      removed += 1;
    } catch (error) {
      if ((error as NodeJS.ErrnoException).code !== "ENOENT") errors += 1;
    }
  }
  return { removed, errors };
}

function removeSpoolData(spoolDir: string): { removed: number; errors: number } {
  const dir = safeLstat(spoolDir);
  if (dir.status === "missing") return { removed: 0, errors: 0 };
  if (dir.status === "error" || dir.stats.isSymbolicLink() || !dir.stats.isDirectory()) {
    return { removed: 0, errors: 1 };
  }
  let names: string[];
  try {
    names = readdirSync(spoolDir);
  } catch (error) {
    return (error as NodeJS.ErrnoException).code === "ENOENT"
      ? { removed: 0, errors: 0 }
      : { removed: 0, errors: 1 };
  }

  let removed = 0;
  let errors = 0;
  for (const name of names) {
    if (!name.endsWith(".json")) continue;
    const entryPath = join(spoolDir, name);
    const entry = safeLstat(entryPath);
    if (entry.status === "missing") continue;
    if (entry.status === "error" || entry.stats.isDirectory()) {
      errors += 1;
      continue;
    }
    try {
      unlinkSync(entryPath);
      removed += 1;
    } catch (error) {
      if ((error as NodeJS.ErrnoException).code !== "ENOENT") errors += 1;
    }
  }

  const bad = removeTree(join(spoolDir, "bad"));
  return { removed: removed + bad.removed, errors: errors + bad.errors };
}

/**
 * Delete all change cards, top-level spool JSON files, and quarantined spool
 * files under `desk/` while leaving settings, logs, history, and markers in place.
 */
export function removeCardData(rockyHome: string): { removed: number; errors: number } {
  const deskDir = join(rockyHome, "desk");
  const desk = safeLstat(deskDir);
  if (desk.status === "missing") return { removed: 0, errors: 0 };
  if (desk.status === "error" || desk.stats.isSymbolicLink() || !desk.stats.isDirectory()) {
    return { removed: 0, errors: 1 };
  }
  const cards = removeTree(join(deskDir, "cards"));
  const spool = removeSpoolData(join(deskDir, "spool"));
  return {
    removed: cards.removed + spool.removed,
    errors: cards.errors + spool.errors,
  };
}
