/**
 * Prompt-free scope, plan, apply, and removal over the consent record.
 * Nothing here asks a question, reads stdin, or runs a harness executable:
 * every write goes through the per-target modules, and only a target whose
 * expected bytes were found after the write is reported as healthy.
 */
import { existsSync, lstatSync, readdirSync, readFileSync, rmdirSync, rmSync, unlinkSync, type Stats } from "node:fs";
import { basename, dirname, join, normalize } from "node:path";
import { canonicalPath } from "../../core/memory-read.js";
import { defaultAgentHooksTarget, hasOwnedGateGroup } from "../agent-hooks.js";
import type { McpRegistration } from "../clients.js";
import { defaultCodexHooksTarget, type CodexHooksTarget } from "../codex-hooks.js";
import type { RepoListEntry } from "./repo-list.js";
import { DESK_MARKER, isRockyCodexDeskHookCommand } from "../desk-hooks.js";
import { pruneSupersededTransactions } from "../file-transaction.js";
import { scanCodexRockyBlock } from "../harness-codex.js";
import { readJsonObject } from "../json-config.js";
import {
  applyClaudeSettings,
  claudeSettingsSnippets,
  inspectClaudeSettings,
  removeClaudeSettings,
} from "./claude-settings.js";
import {
  applyCodexHooks,
  codexHooksSnippets,
  inspectCodexHooks,
  readVerifiedCodexHookBytes,
  removeCodexHooks,
} from "./codex-hooks.js";
import {
  detectHarnesses,
  inspectCodexHome,
  knownCodexRuntimeHomes,
  validateCodexConfigLocation,
  validateConfigLocation,
  type DetectEnv,
} from "./detect.js";
import {
  applyMcp,
  inspectMcp,
  mcpSnippets,
  mcpTargets,
  removeMcp,
  type McpTarget,
} from "./mcp.js";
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
  type McpHarnessId,
} from "./state.js";
import type { AutoTargetReport, Paths } from "./types.js";

/** A recorded config location that stays absent this long is forgotten. */
export const CONFIG_LOCATION_TTL_MS = 7 * 24 * 60 * 60 * 1000;

/** The five harnesses with an MCP adapter, in detection order. */
export const AUTO_MCP_HARNESSES: readonly McpHarnessId[] = [
  "claude-code",
  "codex",
  "opencode",
  "gemini-cli",
  "copilot-cli",
];

export interface AutoContext {
  rockyHome: string;
  detect: DetectEnv;
  paths: Paths;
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
  repo?: { key: string; main: string; decision: "allowed" | "declined" | "undecided" };
  repos?: RepoListEntry[];
}

interface Scope {
  harnesses: readonly McpHarnessId[];
  claudeSettings: readonly SettingsTarget[];
  codexHooks: readonly CodexTarget[];
  mcp: readonly McpTarget[];
  shell: boolean;
}

function locationsOf(record: ConsentRecord | undefined, harness: McpHarnessId): string[] {
  return (record?.config_dirs[harness] ?? []).map((entry) => entry.location);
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

/**
 * A default MCP target whose config folder does not exist yet belongs to a
 * harness that was installed but never run. Rocky never creates that folder,
 * so the target is left out until the folder appears and the hourly detection
 * picks it up, instead of showing a refusal for something nothing went wrong in.
 */
function readyMcpTargets(harness: McpHarnessId, d: DetectEnv, locations: readonly string[]) {
  // Codex MCP registration edits config.toml, which Desk auto-setup keeps read-only.
  if (harness === "codex") return [];
  return mcpTargets(harness, d, locations)
    .filter((target) => target.source !== undefined || existsSync(dirname(target.path)));
}

function settingsRefusal(ctx: AutoContext, location: string): string | undefined {
  const checked = validateConfigLocation("claude-code", location, ctx.detect);
  return checked.ok ? undefined : checked.reason;
}

/**
 * The settings file Claude sessions load, plus one per recorded location.
 * Every location is revalidated here, on each inspect, apply, and remove, so a
 * directory replaced by a symlink cannot redirect a later write.
 */
function claudeSettingsTargets(ctx: AutoContext, locations: readonly string[]): SettingsTarget[] {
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
    const skip = !includeMissingDefault && safeLstat(resolved.target.codexHome).status === "missing";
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

function scopeOf(ctx: AutoContext, record: ConsentRecord | undefined): Scope {
  const off = record?.harness_off ?? [];
  const harnesses = detectHarnesses(ctx.detect)
    .map((harness) => harness.id)
    .filter((harness) => !off.includes(harness));
  const claudeSettings = harnesses.includes("claude-code")
    ? claudeSettingsTargets(ctx, locationsOf(record, "claude-code"))
    : [];
  return {
    harnesses,
    claudeSettings,
    codexHooks: harnesses.includes("codex")
      ? codexHooksTargets(ctx.detect, locationsOf(record, "codex"))
      : [],
    mcp: harnesses.flatMap((harness) => readyMcpTargets(harness, ctx.detect, locationsOf(record, harness))),
    shell: record === undefined || record.shell_hook,
  };
}

/** Read-only plan over every in-scope target; writes nothing. */
export function inspectAll(ctx: AutoContext, record: ConsentRecord | undefined): AutoTargetReport[] {
  const scope = scopeOf(ctx, record);
  const { history } = readExpected(ctx.rockyHome);
  const reports: AutoTargetReport[] = [];
  for (const harness of scope.harnesses) {
    if (harness === "claude-code") {
      for (const target of scope.claudeSettings) {
        reports.push(...(target.refusal === undefined
          ? inspectClaudeSettings(target.path, ctx.paths)
          : [refusedSettingsReport(target)]));
      }
    } else if (harness === "codex") {
      for (const target of scope.codexHooks) {
        const checked = checkCodexHooksTarget(target, ctx.detect);
        reports.push(...(checked.ok
          ? inspectCodexHooks(target.hooksPath, target.configTomlPath, ctx.paths)
          : [checked.report]));
      }
    }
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
  for (const harness of AUTO_MCP_HARNESSES) {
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

type ExpectedCandidate = ExpectedFile & { readVerifiedBytes?: () => string | undefined };

/**
 * Keeps only snippets actually present in the file now, and turns a target
 * whose own bytes are incomplete into an error instead of a false success.
 */
function expectedFilesAfterWrite(
  candidates: readonly ExpectedCandidate[],
  reports: AutoTargetReport[],
): ExpectedFile[] {
  const merged = new Map<string, ExpectedCandidate>();
  for (const candidate of candidates) {
    const entry = merged.get(candidate.path) ?? { ...candidate, snippets: [] };
    if (candidate.readVerifiedBytes !== undefined) entry.readVerifiedBytes = candidate.readVerifiedBytes;
    for (const snippet of candidate.snippets) {
      if (snippet.length > 0 && !entry.snippets.includes(snippet)) entry.snippets.push(snippet);
    }
    merged.set(candidate.path, entry);
  }
  const files: ExpectedFile[] = [];
  for (const { path, snippets, readVerifiedBytes } of merged.values()) {
    const bytes = readVerifiedBytes === undefined ? readText(path) : readVerifiedBytes();
    const present = bytes === undefined
      ? []
      : snippets.filter((snippet) => bytes.includes(snippet));
    const healthy = (report: AutoTargetReport): boolean =>
      report.path === path && (report.state === "ok" || report.state === "written");
    const verificationFailed = readVerifiedBytes !== undefined && (bytes === undefined || snippets.length === 0);
    if ((verificationFailed || present.length !== snippets.length) && reports.some(healthy)) {
      for (const report of reports) {
        if (!healthy(report)) continue;
        report.state = "error";
        report.detail = verificationFailed
          ? "unable to verify all Codex Desk hook events after apply"
          : "expected bytes not found after write";
      }
    }
    if (present.length > 0) files.push({ path, snippets: present });
  }
  return files;
}

/** Apply every in-scope target, then publish the bytes a daemon will check. */
export async function applyAll(ctx: AutoContext, record: ConsentRecord): Promise<AutoTargetReport[]> {
  const configDirs = refreshedConfigDirs(ctx, record);
  if (JSON.stringify(configDirs) !== JSON.stringify(record.config_dirs)) {
    writeConsentRecord(ctx.rockyHome, { ...record, config_dirs: configDirs });
  }
  let expected: ExpectedRecord = readExpected(ctx.rockyHome);
  const scope = scopeOf(ctx, { ...record, config_dirs: configDirs });
  const managedHomes = managedCodexHomes(expected, ctx.detect);
  const legacyPaths = legacyCodexMcpPaths(ctx, record, expected);
  const reports: AutoTargetReport[] = [];
  const candidates: ExpectedCandidate[] = [];

  for (const harness of scope.harnesses) {
    if (harness === "claude-code") {
      for (const target of scope.claudeSettings) {
        if (target.refusal !== undefined) {
          reports.push(refusedSettingsReport(target));
          continue;
        }
        const settingsReports = applyClaudeSettings(target.path, ctx.paths);
        reports.push(...settingsReports);
        const after = readJsonObject(target.path);
        const keptGate = after.status !== "invalid" && hasOwnedGateGroup(after.value);
        const deskHealthy = settingsReports.some((report) => report.kind === "desk-hooks"
          && (report.state === "ok" || report.state === "written"));
        candidates.push({
          path: target.path,
          snippets: claudeSettingsSnippets(ctx.paths, keptGate)
            .filter((snippet) => deskHealthy || !snippet.includes(DESK_MARKER)),
        });
      }
    } else if (harness === "codex") {
      for (const target of scope.codexHooks) {
        const checked = checkCodexHooksTarget(target, ctx.detect);
        if (!checked.ok) {
          reports.push(checked.report);
          continue;
        }
        const snippets = codexHooksSnippets(ctx.paths);
        const hookReports = await applyCodexHooks(target, ctx.paths, checked);
        reports.push(...hookReports);
        if (hookReports.some((report) => report.state === "ok" || report.state === "written")) {
          const key = codexHomeKey(target.codexHome, ctx.detect);
          if (!managedHomes.has(key)) {
            managedHomes.set(key, target.codexHome);
            // Keep ownership even if a later target or the final verification fails.
            expected = { ...expected, managed_codex_homes: [...managedHomes.values()] };
            writeExpected(ctx.rockyHome, expected);
          }
          candidates.push({
            path: target.hooksPath,
            snippets,
            readVerifiedBytes: () => checked.homeUnchanged()
              ? readVerifiedCodexHookBytes(target.hooksPath, ctx.paths)
              : undefined,
          });
        }
      }
    }
    for (const target of scope.mcp) {
      if (target.harness !== harness) continue;
      const outcome = applyMcp(target, ctx.registration, expected.history[target.path] ?? []);
      reports.push(outcome.report);
      if (outcome.wroteKey !== undefined) {
        expected = withHistory(expected, target.path, outcome.wroteKey);
      }
      // A legacy claude.json is only ever cleared, never kept; no bytes there are expected.
      if (target.legacy !== true) {
        candidates.push({ path: target.path, snippets: mcpSnippets(target, ctx.registration) });
      }
    }
  }
  if (scope.shell) {
    reports.push(applyShell(ctx.shell));
    candidates.push(...shellSnippets(ctx.shell));
  }
  writeExpected(ctx.rockyHome, {
    ...expected,
    files: expectedFilesAfterWrite(candidates, reports),
    ...(managedHomes.size === 0 ? {} : { managed_codex_homes: [...managedHomes.values()] }),
    ...(legacyPaths.length === 0 ? {} : { legacy_codex_mcp_paths: legacyPaths }),
  });
  return reports;
}

function legacyCodexMcpPaths(ctx: AutoContext, record: ConsentRecord | undefined, expected: ExpectedRecord): string[] {
  const keyOf = (path: string) => canonicalPath(path, { platform: ctx.detect.platform });
  const scopedPaths = new Set(codexHooksTargets(ctx.detect, locationsOf(record, "codex"), { includeMissingDefault: true })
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
export function legacyCodexMcpRemovalNotes(ctx: AutoContext, record: ConsentRecord | undefined): string[] {
  return legacyCodexMcpPaths(ctx, record, readExpected(ctx.rockyHome))
    .map((path) => `A Rocky MCP registration may still need explicit removal from Codex config at ${path}.`);
}

/**
 * Remove every default and recorded target in any consent state. Retained
 * recovery copies are pruned so a completed removal leaves nothing behind.
 */
export async function removeAll(ctx: AutoContext, record: ConsentRecord | undefined): Promise<AutoTargetReport[]> {
  const expected = readExpected(ctx.rockyHome);
  const managedHomes = managedCodexHomes(expected, ctx.detect);
  const legacyPaths = legacyCodexMcpPaths(ctx, record, expected);
  const reports: AutoTargetReport[] = [];
  const touched = new Set<string>();

  for (const target of claudeSettingsTargets(ctx, locationsOf(record, "claude-code"))) {
    if (target.refusal !== undefined) {
      reports.push(refusedSettingsReport(target));
      continue;
    }
    const removedReports = removeClaudeSettings(target.path);
    reports.push(...removedReports);
    if (!removedReports.some((entry) => entry.state === "refused")) touched.add(target.path);
  }
  reports.push(...await removeCodexTargets(ctx, record, managedHomes));
  for (const harness of AUTO_MCP_HARNESSES) {
    for (const target of readyMcpTargets(harness, ctx.detect, locationsOf(record, harness))) {
      const report = removeMcp(target, ctx.registration, expected.history[target.path] ?? []);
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
  writeExpected(ctx.rockyHome, {
    ...expected, files: [], managed_codex_homes: [...managedHomes.values()], legacy_codex_mcp_paths: legacyPaths,
  });
  return reports;
}

async function removeCodexTargets(
  ctx: AutoContext, record: ConsentRecord | undefined, managedHomes: Map<string, string>,
): Promise<AutoTargetReport[]> {
  const reports: AutoTargetReport[] = [];
  const locations = [...locationsOf(record, "codex"), ...managedHomes.values()];
  for (const target of codexHooksTargets(ctx.detect, locations, { includeMissingDefault: true })) {
    const key = codexHomeKey(target.codexHome, ctx.detect);
    const checked = checkCodexHooksTarget(target, ctx.detect);
    if (!checked.ok) {
      // Validation also reports unreadable locations as missing. Only ENOENT
      // means that deletion has already taken care of this home.
      if (checked.report.detail === "missing" && safeLstat(target.codexHome).status === "missing") {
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

/** Remove one harness's defaults and recorded locations, then its expectations. */
export async function removeHarness(
  ctx: AutoContext,
  record: ConsentRecord | undefined,
  harness: McpHarnessId,
): Promise<AutoTargetReport[]> {
  const expected = readExpected(ctx.rockyHome);
  const reports: AutoTargetReport[] = [];
  const removed = new Set<string>();
  let kept = expected;

  if (harness === "claude-code") {
    for (const target of claudeSettingsTargets(ctx, locationsOf(record, "claude-code"))) {
      if (target.refusal !== undefined) {
        reports.push(refusedSettingsReport(target));
        continue;
      }
      const removedReports = removeClaudeSettings(target.path);
      reports.push(...removedReports);
      if (!removedReports.some((entry) => entry.state === "refused")) removed.add(target.path);
    }
  } else if (harness === "codex") {
    const managedHomes = managedCodexHomes(expected, ctx.detect);
    const legacyPaths = legacyCodexMcpPaths(ctx, record, expected);
    const legacyKeys = new Set(legacyPaths.map((path) => canonicalPath(path, { platform: ctx.detect.platform })));
    reports.push(...await removeCodexTargets(ctx, record, managedHomes));
    kept = {
      ...expected,
      files: expected.files.filter((file) => !isCodexDeskExpectation(file)
        && !legacyKeys.has(canonicalPath(file.path, { platform: ctx.detect.platform }))),
      managed_codex_homes: [...managedHomes.values()],
      legacy_codex_mcp_paths: legacyPaths,
    };
  }
  for (const target of readyMcpTargets(harness, ctx.detect, locationsOf(record, harness))) {
    const report = removeMcp(target, ctx.registration, expected.history[target.path] ?? []);
    reports.push(report);
    if (report.state !== "refused") removed.add(target.path);
  }
  for (const path of removed) pruneSupersededTransactions(path);
  writeExpected(ctx.rockyHome, {
    ...kept,
    files: kept.files.filter((file) => !removed.has(file.path)),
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
