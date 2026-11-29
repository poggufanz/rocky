/**
 * Prompt-free MCP targets for the setup engine: JSON harness configs and the
 * Codex TOML block. Every mutation goes through the shared ownership rule and
 * the shared transactional writer; nothing here runs a harness executable or
 * probes a server. A `rocky` entry that is neither current nor in history is
 * foreign and is never touched.
 */
import { readFileSync, statSync } from "node:fs";
import { dirname, join } from "node:path";
import { canonicalPath } from "../../core/memory-read.js";
import type { McpRegistration } from "../clients.js";
import {
  atomicWriteBytesIfUnchanged,
  pathExists,
  recoverFileTransaction,
  type BytesReadResult,
} from "../file-transaction.js";
import { claudeCodeMcpConfigPath, toClaudeEntry } from "../harness-claude-code.js";
import {
  codexRockyBlock,
  resolveCodexHome,
  scanCodexRockyBlock,
  type TomlBlock,
} from "../harness-codex.js";
import { COPILOT_MCP_CONFIG, resolveCopilotConfigPath, toCopilotEntry } from "../harness-copilot-cli.js";
import { antigravityMcpPaths, resolveAntigravityMcpPath } from "../harness-antigravity.js";
import { fromPiEntry, hasPiMcpAdapter, piAgentDir, piMcpPath, toPiEntry } from "../harness-pi.js";
import { resolveGeminiSettingsPath, toGeminiEntry } from "../harness-gemini-cli.js";
import { resolveCursorMcpPath, toCursorEntry } from "../harness-cursor.js";
import {
  fromOpencodeEntry,
  resolveOpencodeConfigPath,
  toOpencodeEntry,
} from "../harness-opencode.js";
import { entryToStoredRegistration, writeRockyMcpEntry } from "../harness-mcp-shared.js";
import { readJsoncObject, recoverJsonTransaction, type JsonReadResult } from "../json-config.js";
import {
  isOwnedRockyRegistration,
  registrationKey,
  type RegistrationOwnership,
} from "../registration.js";
import { validateDefaultParent } from "../config-path.js";
import { validateConfigLocation, type DetectEnv } from "./detect.js";
import type { AutoHarnessId } from "./state.js";
import type { AutoState, AutoTargetReport } from "./types.js";

export interface McpTarget {
  harness: AutoHarnessId;
  path: string;
  format: "json" | "toml";
  legacy?: boolean;
  /** Retain an existing registration here without installing a second copy by default. */
  existingOnly?: boolean;
  /** The environment value or recorded location this path was derived from. */
  source?: string;
  /** A security refusal decided when the target was resolved, before any write. */
  refusal?: string;
}

const LEGACY_MOVED = "moved to .claude.json";
const MANUAL_RECOVERY = "a pending MCP transaction needs manual recovery";

function report(t: McpTarget, state: AutoState, detail?: string): AutoTargetReport {
  return detail === undefined
    ? { harness: t.harness, kind: "mcp", path: t.path, state }
    : { harness: t.harness, kind: "mcp", path: t.path, state, detail };
}

function messageOf(error: unknown): string | undefined {
  return error instanceof Error ? error.message : undefined;
}

/** Keep the exposure Rocky wrote earlier; an unrecognized value keeps the request. */
function withStoredExposure(registration: McpRegistration, stored: string | undefined): McpRegistration {
  if (stored !== "raw" && stored !== "sanitized") return registration;
  return { ...registration, env: { ...registration.env, ROCKY_MCP_EXPOSURE: stored } };
}

/** Reads the exposure line from an owned Codex block; `withStoredExposure` validates it. */
function tomlStoredExposure(blockText: string): string | undefined {
  const line = blockText.split("\n").find((candidate) => /^\s*env_ROCKY_MCP_EXPOSURE\s*=/.test(candidate));
  if (line === undefined) return undefined;
  try {
    const value: unknown = JSON.parse(line.slice(line.indexOf("=") + 1).trim());
    return typeof value === "string" ? value : undefined;
  } catch {
    return undefined;
  }
}

function jsonHarnessFor(harness: AutoHarnessId): {
  containerKey: string;
  toEntry(registration: McpRegistration, existing?: unknown): Record<string, unknown>;
  fromEntry(entry: unknown): McpRegistration | undefined;
} {
  switch (harness) {
    case "claude-code":
      return { containerKey: "mcpServers", toEntry: toClaudeEntry, fromEntry: entryToStoredRegistration };
    case "copilot-cli":
      return { containerKey: "mcpServers", toEntry: toCopilotEntry, fromEntry: entryToStoredRegistration };
    case "pi":
      return { containerKey: "mcpServers", toEntry: toPiEntry, fromEntry: fromPiEntry };
    case "gemini-cli":
    case "antigravity":
      return { containerKey: "mcpServers", toEntry: toGeminiEntry, fromEntry: entryToStoredRegistration };
    case "cursor":
      return { containerKey: "mcpServers", toEntry: toCursorEntry, fromEntry: entryToStoredRegistration };
    case "opencode":
      return { containerKey: "mcp", toEntry: toOpencodeEntry, fromEntry: fromOpencodeEntry };
    case "codex":
    case "omp":
      throw new Error("harness does not use a JSON MCP config");
  }
}

function defaultTargetPath(harness: Exclude<AutoHarnessId, "omp" | "pi">, d: DetectEnv): string {
  const input = { env: d.env, home: d.home, platform: d.platform, appData: d.appData };
  switch (harness) {
    case "claude-code":
      return claudeCodeMcpConfigPath(d.env, d.home);
    case "codex":
      return join(resolveCodexHome(input), "config.toml");
    case "copilot-cli":
      return resolveCopilotConfigPath(input);
    case "opencode":
      return resolveOpencodeConfigPath(input);
    case "gemini-cli":
      return resolveGeminiSettingsPath(input);
    case "antigravity":
      return resolveAntigravityMcpPath(d.home, d.fileExists);
    case "cursor":
      return resolveCursorMcpPath(d.home);
  }
}

/** The environment value that relocates a default target, when one is set. */
function envConfigLocation(harness: AutoHarnessId, d: DetectEnv): string | undefined {
  if (harness === "cursor" || harness === "antigravity") return undefined;
  const value = harness === "claude-code"
    ? d.env.CLAUDE_CONFIG_DIR
    : harness === "codex"
      ? d.env.CODEX_HOME
      : harness === "copilot-cli"
        ? d.env.COPILOT_HOME
        : harness === "opencode"
          ? d.env.OPENCODE_CONFIG
          : d.env.GEMINI_SETTINGS;
  return typeof value === "string" && value.length > 0 ? value : undefined;
}

/**
 * Env-derived and recorded locations are untrusted input, so they are checked
 * with the same validateConfigLocation rule the `config-dir` action uses. A
 * default target instead gets its own parent checked for real-path identity.
 */
function refusalOf(t: McpTarget, d: DetectEnv): string | undefined {
  if (t.source !== undefined) {
    const checked = validateConfigLocation(t.harness, t.source, d);
    return checked.ok ? undefined : checked.reason;
  }
  return validateDefaultParent(dirname(t.path), d);
}

function locationTargetPath(harness: AutoHarnessId, location: string): string {
  if (harness === "codex") return join(location, "config.toml");
  if (harness === "copilot-cli") return join(location, COPILOT_MCP_CONFIG);
  if (harness === "cursor") return join(location, "mcp.json");
  return location;
}

/**
 * Default path first, then one target per recorded location. Every recorded
 * claude-code location gets its own `.claude.json`, and legacy `claude.json`
 * cleanup comes only from an env or recorded directory that really holds one.
 * Identical paths are reported once.
 */
export function mcpTargets(
  harness: AutoHarnessId,
  d: DetectEnv,
  locations: readonly string[],
  removing = false,
): McpTarget[] {
  if (harness === "omp") return [];
  const format = harness === "codex" ? "toml" as const : "json" as const;
  const targets: McpTarget[] = [];
  const seen = new Set<string>();
  const push = (path: string, extra: Pick<McpTarget, "legacy" | "source" | "existingOnly"> = {}): void => {
    const key = canonicalPath(path, { platform: d.platform });
    if (key.length === 0 || seen.has(key)) return;
    seen.add(key);
    const target: McpTarget = { harness, path, format };
    if (extra.legacy === true) target.legacy = true;
    if (extra.source !== undefined) target.source = extra.source;
    if (extra.existingOnly === true) target.existingOnly = true;
    const refusal = refusalOf(target, d);
    if (refusal !== undefined) target.refusal = refusal;
    targets.push(target);
  };
  if (harness === "pi") {
    for (const location of [undefined, ...locations]) {
      const path = piMcpPath(d, location);
      if (removing || hasPiMcpAdapter(piAgentDir("pi", d, location))) push(path, { source: location });
    }
    return targets;
  }
  push(defaultTargetPath(harness, d), { source: envConfigLocation(harness, d) });
  if (harness === "claude-code") {
    const configured = d.env.CLAUDE_CONFIG_DIR;
    const dirs = typeof configured === "string" && configured.length > 0
      ? [configured, ...locations]
      : locations;
    for (const dir of dirs) push(join(dir, ".claude.json"), { source: dir });
    for (const dir of dirs) {
      const path = join(dir, "claude.json");
      if (d.fileExists(path)) push(path, { legacy: true, source: dir });
    }
    return targets;
  }
  const cursorHome = harness === "cursor" ? d.env.CURSOR_HOME : undefined;
  if (cursorHome) push(locationTargetPath(harness, cursorHome), { source: cursorHome });
  for (const location of locations) push(locationTargetPath(harness, location), { source: location });
  if (harness === "antigravity") {
    for (const path of antigravityMcpPaths(d.home)) push(path, { existingOnly: true });
  }
  return targets;
}

interface Refusal {
  state: "refused" | "error";
  detail: string;
}

/**
 * The security refusal decided at resolution time wins; an existing directory
 * where a config file belongs is an error, and a missing parent is refused.
 */
function pathRefusal(t: McpTarget): Refusal | undefined {
  if (t.refusal !== undefined) return { state: "refused", detail: t.refusal };
  try {
    if (statSync(t.path).isDirectory()) {
      return { state: "error", detail: `MCP config path is a directory: ${t.path}` };
    }
  } catch {
    // An absent target is expected; the writer decides whether to create it.
  }
  if (!pathExists(dirname(t.path))) {
    return { state: "refused", detail: "parent directory is missing" };
  }
  return undefined;
}

type ValidJsonRead = Exclude<JsonReadResult, { status: "invalid" }>;

type JsonTarget =
  | { status: "refused"; detail?: string }
  | { status: "error"; detail: string }
  | { status: "missing"; prior: ValidJsonRead }
  | {
    status: "present";
    prior: ValidJsonRead;
    container: Record<string, unknown>;
  };

function readJsonTarget(t: McpTarget): JsonTarget {
  const refusal = pathRefusal(t);
  if (refusal !== undefined) {
    return refusal.state === "refused"
      ? { status: "refused", detail: refusal.detail }
      : { status: "error", detail: refusal.detail };
  }
  const cfg = jsonHarnessFor(t.harness);
  const prior = readJsoncObject(t.path);
  if (prior.status === "invalid") return { status: "error", detail: `MCP config is unreadable: ${t.path}` };
  if (prior.status === "missing") return { status: "missing", prior };
  const raw = prior.value[cfg.containerKey];
  if (raw !== undefined && (typeof raw !== "object" || raw === null || Array.isArray(raw))) {
    return { status: "error", detail: `MCP container ${cfg.containerKey} is not an object: ${t.path}` };
  }
  return {
    status: "present",
    prior,
    container: raw === undefined ? {} : raw as Record<string, unknown>,
  };
}

function entryOwnership(
  entry: unknown,
  harness: AutoHarnessId,
  registration: McpRegistration,
  ownership: RegistrationOwnership,
): { owned: boolean; identical: boolean; stored?: McpRegistration } {
  const cfg = jsonHarnessFor(harness);
  const stored = cfg.fromEntry(entry);
  if (stored === undefined || !isOwnedRockyRegistration(stored, registration, ownership)) {
    return { owned: false, identical: false };
  }
  return {
    owned: true,
    identical: JSON.stringify(entry) === JSON.stringify(cfg.toEntry(registration, entry)),
    stored,
  };
}

interface JsonInspection {
  report: AutoTargetReport;
  read?: JsonTarget;
  stored?: McpRegistration;
}

function inspectJsonTarget(
  t: McpTarget,
  registration: McpRegistration,
  ownership: RegistrationOwnership,
): JsonInspection {
  const read = readJsonTarget(t);
  if (read.status === "refused") return { report: report(t, "refused", read.detail) };
  if (read.status === "error") return { report: report(t, "error", read.detail) };
  const entry = read.status === "present" ? read.container.rocky : undefined;
  if (entry === undefined) {
    return { report: report(t, t.legacy === true ? "ok" : "missing"), read };
  }
  const ownershipOf = entryOwnership(entry, t.harness, registration, ownership);
  if (!ownershipOf.owned) return { report: report(t, "foreign"), read };
  if (t.legacy === true) return { report: report(t, "stale", LEGACY_MOVED), read, stored: ownershipOf.stored };
  if (ownershipOf.identical) return { report: report(t, "ok"), read, stored: ownershipOf.stored };
  return { report: report(t, "stale"), read, stored: ownershipOf.stored };
}

/** Install only an owned or absent entry; a foreign entry is never replaced. */
export function applyMcp(
  t: McpTarget,
  reg: McpRegistration,
  history: readonly string[],
): { report: AutoTargetReport; wroteKey?: string } {
  const ownership: RegistrationOwnership = { mode: "history", history };
  if (t.format === "toml") return applyToml(t, reg, ownership);
  const refusal = pathRefusal(t);
  if (refusal !== undefined) return { report: report(t, refusal.state, refusal.detail) };
  // An interrupted write must be settled before the target is interpreted.
  if (recoverJsonTransaction(t.path).status === "manual") {
    return { report: report(t, "error", MANUAL_RECOVERY) };
  }
  const inspected = inspectJsonTarget(t, reg, ownership);
  const read = inspected.read;
  if (read === undefined || (read.status !== "missing" && read.status !== "present")) {
    return { report: inspected.report };
  }
  if (inspected.report.state !== "missing" && inspected.report.state !== "stale") {
    return { report: inspected.report };
  }
  if (t.legacy === true) {
    return { report: removeJsonEntry(t, read, reg, ownership, LEGACY_MOVED) };
  }
  const registration = inspected.report.state === "stale"
    ? withStoredExposure(reg, inspected.stored?.env.ROCKY_MCP_EXPOSURE)
    : reg;
  try {
    const { containerKey, toEntry } = jsonHarnessFor(t.harness);
    const existing = read.status === "present" ? read.container.rocky : undefined;
    const entry = toEntry(registration, existing);
    if (read.status === "present" && JSON.stringify(existing) === JSON.stringify(entry)) {
      return { report: report(t, "ok") };
    }
    const outcome = writeRockyMcpEntry(t.path, containerKey, entry, read.prior, false);
    if (outcome.status === "written") {
      return { report: report(t, "written"), wroteKey: registrationKey(registration) };
    }
    if (outcome.status === "changed") return { report: report(t, "changed") };
    return { report: report(t, "error", MANUAL_RECOVERY) };
  } catch (error) {
    return { report: report(t, "error", messageOf(error)) };
  }
}

/** Remove exactly the owned entry; the file itself is never deleted. */
export function removeMcp(
  t: McpTarget,
  reg: McpRegistration,
  history: readonly string[],
): AutoTargetReport {
  const ownership: RegistrationOwnership = { mode: "history", history };
  if (t.format === "toml") return removeToml(t, reg, ownership);
  if (t.refusal !== undefined) return report(t, "refused", t.refusal);
  if (!pathExists(dirname(t.path))) return report(t, "ok");
  const refusal = pathRefusal(t);
  if (refusal !== undefined) return report(t, refusal.state, refusal.detail);
  // An interrupted write may have displaced the target; settle it before
  // deciding the file is absent.
  if (recoverJsonTransaction(t.path).status === "manual") {
    return report(t, "error", MANUAL_RECOVERY);
  }
  if (!pathExists(t.path)) return report(t, "ok");
  return removeJsonEntry(t, readJsonTarget(t), reg, ownership, t.legacy === true ? LEGACY_MOVED : undefined);
}

function removeJsonEntry(
  t: McpTarget,
  read: JsonTarget,
  registration: McpRegistration,
  ownership: RegistrationOwnership,
  detail: string | undefined,
): AutoTargetReport {
  if (read.status === "missing") return report(t, "ok");
  if (read.status !== "present") {
    return report(t, read.status === "refused" ? "refused" : "error", read.detail);
  }
  if (read.container.rocky === undefined) return report(t, "ok");
  try {
    if (!entryOwnership(read.container.rocky, t.harness, registration, ownership).owned) {
      return report(t, "foreign");
    }
    const { containerKey } = jsonHarnessFor(t.harness);
    const outcome = writeRockyMcpEntry(t.path, containerKey, undefined, read.prior, false);
    if (outcome.status === "written") return report(t, "written", detail);
    if (outcome.status === "changed") return report(t, "changed", detail);
    return report(t, "error", MANUAL_RECOVERY);
  } catch (error) {
    return report(t, "error", messageOf(error));
  }
}

const ABSENT_BLOCK: TomlBlock = { status: "absent", start: -1, end: -1 };

type TomlTarget =
  | { status: "refused"; detail: string }
  | { status: "error"; detail: string }
  | { status: "missing" }
  | {
    status: "present";
    text: string;
    prior: BytesReadResult;
    block: TomlBlock;
    blockText: string;
  };

function readTomlTarget(t: McpTarget): TomlTarget {
  const refusal = pathRefusal(t);
  if (refusal !== undefined) {
    return refusal.state === "refused"
      ? { status: "refused", detail: refusal.detail }
      : { status: "error", detail: refusal.detail };
  }
  if (!pathExists(t.path)) return { status: "missing" };
  let bytes: Buffer;
  try {
    bytes = readFileSync(t.path);
  } catch {
    return { status: "error", detail: `MCP config is unreadable: ${t.path}` };
  }
  const text = bytes.toString("utf8");
  const lines = text === "" ? [] : text.split("\n");
  const block = scanCodexRockyBlock(lines);
  return {
    status: "present",
    text,
    prior: { status: "valid", bytes },
    block,
    blockText: lines.slice(block.start, block.end).join("\n").trimEnd(),
  };
}

interface TomlInspection {
  report: AutoTargetReport;
  read?: TomlTarget;
}

function inspectToml(
  t: McpTarget,
  registration: McpRegistration,
  ownership: RegistrationOwnership,
): TomlInspection {
  const read = readTomlTarget(t);
  if (read.status === "refused") return { report: report(t, "refused", read.detail), read };
  if (read.status === "error") return { report: report(t, "error", read.detail), read };
  if (read.status === "missing") return { report: report(t, "missing"), read };
  if (read.block.status === "absent") return { report: report(t, "missing"), read };
  if (read.block.status === "malformed") {
    return { report: report(t, "error", `Codex config is unreadable: ${t.path}`), read };
  }
  if (read.blockText === codexRockyBlock(registration).join("\n")) {
    return { report: report(t, "ok"), read };
  }
  const ownedEarlier = read.blockText.length > 0
    && ownership.mode === "history"
    && ownership.history.includes(read.blockText);
  return { report: report(t, ownedEarlier ? "stale" : "foreign"), read };
}

function applyToml(
  t: McpTarget,
  registration: McpRegistration,
  ownership: RegistrationOwnership,
): { report: AutoTargetReport; wroteKey?: string } {
  const refusal = pathRefusal(t);
  if (refusal !== undefined) return { report: report(t, refusal.state, refusal.detail) };
  if (recoverFileTransaction(t.path).status === "manual") {
    return { report: report(t, "error", MANUAL_RECOVERY) };
  }
  const inspected = inspectToml(t, registration, ownership);
  const read = inspected.read;
  if (read === undefined) return { report: inspected.report };
  if (inspected.report.state !== "missing" && inspected.report.state !== "stale") {
    return { report: inspected.report };
  }
  const lines = read.status === "present" ? read.text.split("\n") : [];
  const block = read.status === "present" ? read.block : ABSENT_BLOCK;
  const replacement = codexRockyBlock(
    inspected.report.state === "stale" && read.status === "present"
      ? withStoredExposure(registration, tomlStoredExposure(read.blockText))
      : registration,
  );
  const next = block.status === "absent"
    ? [...lines, ...(lines.length > 0 && lines[lines.length - 1] !== "" ? [""] : []), ...replacement]
    : [...lines.slice(0, block.start), ...replacement, ...lines.slice(block.end)];
  try {
    const prior: BytesReadResult = read.status === "present" ? read.prior : { status: "missing" };
    const outcome = atomicWriteBytesIfUnchanged(
      t.path,
      Buffer.from(`${next.join("\n")}\n`, "utf8"),
      prior,
    );
    if (outcome.status === "written") {
      return { report: report(t, "written"), wroteKey: replacement.join("\n") };
    }
    if (outcome.status === "changed") return { report: report(t, "changed") };
    return { report: report(t, "error", MANUAL_RECOVERY) };
  } catch (error) {
    return { report: report(t, "error", messageOf(error)) };
  }
}

function removeToml(
  t: McpTarget,
  registration: McpRegistration,
  ownership: RegistrationOwnership,
): AutoTargetReport {
  if (t.refusal !== undefined) return report(t, "refused", t.refusal);
  if (!pathExists(dirname(t.path))) return report(t, "ok");
  const refusal = pathRefusal(t);
  if (refusal !== undefined) return report(t, refusal.state, refusal.detail);
  if (recoverFileTransaction(t.path).status === "manual") {
    return report(t, "error", MANUAL_RECOVERY);
  }
  if (!pathExists(t.path)) return report(t, "ok");
  const inspected = inspectToml(t, registration, ownership);
  const read = inspected.read;
  if (read === undefined || read.status !== "present") return inspected.report;
  if (inspected.report.state === "missing") return report(t, "ok");
  if (inspected.report.state !== "ok" && inspected.report.state !== "stale") return inspected.report;
  const lines = read.text.split("\n");
  const next = [...lines.slice(0, read.block.start), ...lines.slice(read.block.end)];
  try {
    const outcome = atomicWriteBytesIfUnchanged(
      t.path,
      Buffer.from(`${next.join("\n")}\n`, "utf8"),
      read.prior,
    );
    if (outcome.status === "written") return report(t, "written");
    if (outcome.status === "changed") return report(t, "changed");
    return report(t, "error", MANUAL_RECOVERY);
  } catch (error) {
    return report(t, "error", messageOf(error));
  }
}

/** Read-only plan for one MCP target; never recovers, writes, or probes. */
export function inspectMcp(
  t: McpTarget,
  reg: McpRegistration,
  history: readonly string[],
): AutoTargetReport {
  const ownership: RegistrationOwnership = { mode: "history", history };
  return t.format === "toml"
    ? inspectToml(t, reg, ownership).report
    : inspectJsonTarget(t, reg, ownership).report;
}

/** Paste-ready values for the manual setup path. */
export function mcpSnippets(t: McpTarget, reg: McpRegistration): string[] {
  if (t.format === "toml") {
    const line = codexRockyBlock(reg).find((candidate) => candidate.startsWith("command ="));
    return line === undefined ? [] : [line];
  }
  return [JSON.stringify(reg.command), JSON.stringify(reg.args[0]) ?? ""];
}
