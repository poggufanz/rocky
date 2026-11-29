/**
 * Shared MCP adapter helpers: canonical executable resolution (never basename-only),
 * Rocky-owned JSON MCP merge preserving foreign keys/order, atomic write with
 * backup, and verify-with-honesty. No host-specific paths in this module.
 */
import { realpathSync } from "node:fs";
import type { InspectionResult, McpRegistration, SetupClientAdapter } from "./clients.js";
import type { HarnessId, DetectionStatus } from "./harness-registry.js";
import type { ProcessRunner } from "./process.js";
import type { PlatformServices } from "./platform.js";
import { checkMcpRegistration } from "./health.js";
import {
  atomicWriteJsonIfUnchanged,
  backupFile,
  readJsonObject,
  recoverJsonTransaction,
  type JsonReadResult,
} from "./json-config.js";
import { isIdenticalMcpRegistration, isOwnedRockyRegistration, type RegistrationOwnership } from "./registration.js";

export interface CanonicalExecutable {
  path: string;
  realPath: string;
  version: string;
}

export interface HarnessDetection {
  status: DetectionStatus;
  executable?: CanonicalExecutable;
  configPath?: string;
  detail: string;
}

const VERSION_TOKEN = /\d+\.\d+\.\d+(?:[-+][0-9A-Za-z.-]+)?/;

export function parseVersionOutput(output: string): string | undefined {
  const match = VERSION_TOKEN.exec(output);
  return match === null ? undefined : match[0];
}

function executableIsPlausible(realPath: string, names: readonly string[]): boolean {
  const lower = realPath.toLowerCase();
  return names.some((name) => lower.includes(name.toLowerCase()));
}

export async function resolveCanonicalExecutable(options: {
  runner: ProcessRunner;
  platform: PlatformServices;
  names: readonly string[];
  versionArgs: readonly string[];
  timeoutMs: number;
}): Promise<{ executable?: CanonicalExecutable; detail: string }> {
  for (const name of options.names) {
    const candidate = options.platform.resolveExecutable(name);
    if (candidate === undefined) continue;
    let realPath: string;
    try {
      realPath = realpathSync(candidate);
    } catch {
      continue;
    }
    if (!executableIsPlausible(realPath, options.names)) continue;
    let version = "unknown";
    try {
      const probed = await options.runner.run(candidate, options.versionArgs, {
        timeoutMs: options.timeoutMs,
      });
      if (probed.status === 0 && probed.error === undefined) {
        version = parseVersionOutput(`${probed.stdout}\n${probed.stderr}`) ?? "unknown";
      }
    } catch {
      continue;
    }
    return { executable: { path: candidate, realPath, version }, detail: `resolved ${name} at ${realPath}` };
  }
  return { detail: `none of ${options.names.join(", ")} resolved to a versioned executable` };
}

export function notFoundDetection(
  id: HarnessId,
  tried: readonly string[],
  configHint: string,
): HarnessDetection {
  void id;
  return {
    status: "not-found",
    detail: `no ${tried.join(" or ")} executable resolved; looked for ${configHint} but wrote nothing`,
  };
}

export function entryToStoredRegistration(entry: unknown): McpRegistration | undefined {
  return readStdioRegistration(entry, false);
}

function readStdioRegistration(entry: unknown, allowLegacyEnvArray: boolean): McpRegistration | undefined {
  if (typeof entry !== "object" || entry === null || Array.isArray(entry)) return undefined;
  const record = entry as Record<string, unknown>;
  if (typeof record.command !== "string") return undefined;
  if (!Array.isArray(record.args) || !record.args.every((a) => typeof a === "string")) return undefined;
  const env: Record<string, string> = {};
  if (record.env !== undefined) {
    if (typeof record.env !== "object" || record.env === null
      || (!allowLegacyEnvArray && Array.isArray(record.env))) return undefined;
    for (const [k, v] of Object.entries(record.env as Record<string, unknown>)) {
      if (typeof v !== "string") return undefined;
      env[k] = v;
    }
  }
  return { name: "rocky", command: record.command, args: record.args as string[], env };
}

function containerOf(existing: Record<string, unknown>, containerKey: string): Record<string, unknown> {
  const container = existing[containerKey];
  if (container === undefined) return {};
  if (typeof container !== "object" || container === null || Array.isArray(container)) {
    throw new Error(`MCP container ${containerKey} is not an object`);
  }
  return { ...(container as Record<string, unknown>) };
}

export function mergeRockyMcpServer(
  existing: Record<string, unknown>,
  containerKey: string,
  registration: McpRegistration,
  toEntry: (r: McpRegistration) => Record<string, unknown>,
  ownership: RegistrationOwnership,
): { value: Record<string, unknown>; changed: boolean } {
  const container = containerOf(existing, containerKey);
  const stored = container.rocky === undefined
    ? undefined
    : entryToStoredRegistration(container.rocky);
  if (stored !== undefined && isOwnedRockyRegistration(stored, registration, ownership)
    && JSON.stringify(container.rocky) === JSON.stringify(toEntry(registration))) {
    return { value: { ...existing, [containerKey]: container }, changed: false };
  }
  return { value: { ...existing, [containerKey]: { ...container, rocky: toEntry(registration) } }, changed: true };
}

export function removeRockyMcpServer(
  existing: Record<string, unknown>,
  containerKey: string,
  registration: McpRegistration,
  ownership: RegistrationOwnership,
  ownsEntry = (entry: unknown) => {
    const stored = entryToStoredRegistration(entry);
    return stored !== undefined && isOwnedRockyRegistration(stored, registration, ownership);
  },
): { value: Record<string, unknown>; changed: boolean; owned: boolean } {
  const container = containerOf(existing, containerKey);
  if (container.rocky === undefined) {
    return { value: { ...existing, [containerKey]: container }, changed: false, owned: false };
  }
  if (!ownsEntry(container.rocky)) {
    return { value: { ...existing, [containerKey]: container }, changed: false, owned: false };
  }
  const { rocky: _removed, ...rest } = container;
  void _removed;
  return { value: { ...existing, [containerKey]: rest }, changed: true, owned: true };
}

interface JsonMcpAdapterConfig {
  id: HarnessId;
  label: string;
  executableNames: readonly string[];
  target: string | { inspectDetail: string; mutationDetail: string };
  configNoun?: "settings";
  containerKey: string;
  containerLabel?: string;
  throwOnMalformedContainerRemoval?: boolean;
  toEntry(registration: McpRegistration): Record<string, unknown>;
  entryPolicy?: {
    fromEntry(entry: unknown): McpRegistration | undefined;
    identical(stored: McpRegistration, expected: McpRegistration): boolean;
    owned(stored: McpRegistration, expected: McpRegistration): boolean;
  };
  listArgs?: readonly string[];
}

export function createJsonMcpAdapter(
  deps: { runner: ProcessRunner; platform: PlatformServices },
  config: JsonMcpAdapterConfig,
): SetupClientAdapter {
  const { id: client, label, target, containerKey, entryPolicy } = config;
  const ownership = { mode: "exact" } as const;
  const missing = `${label} CLI is not installed`;
  const conflict = `${label} already has a different rocky registration`;
  const unreadable = `${label} ${config.configNoun === "settings" ? "settings are" : "config is"} unreadable: ${target}`;

  async function executablePath(): Promise<string | undefined> {
    const { executable } = await resolveCanonicalExecutable({
      runner: deps.runner,
      platform: deps.platform,
      names: config.executableNames,
      versionArgs: ["--version"],
      timeoutMs: 5_000,
    });
    return executable?.path;
  }

  function storedEntry(entry: unknown): McpRegistration | undefined {
    // Keep legacy inspect/replace behavior for string-valued env arrays.
    return entryPolicy === undefined ? readStdioRegistration(entry, true) : entryPolicy.fromEntry(entry);
  }

  function ownsEntry(entry: unknown, registration: McpRegistration): boolean {
    const stored = storedEntry(entry);
    return stored !== undefined && (entryPolicy?.owned(stored, registration)
      ?? isOwnedRockyRegistration(stored, registration, ownership));
  }

  function inspectConfig(read: JsonReadResult, registration: McpRegistration): InspectionResult {
    if (read.status === "missing") return { state: "absent" };
    if (read.status === "invalid") return { state: "unreadable", detail: unreadable };
    const container = read.value[containerKey];
    if (container !== undefined && (typeof container !== "object" || container === null || Array.isArray(container))) {
      return { state: "unreadable", detail: `${label} ${config.containerLabel ?? containerKey} is not an object: ${target}` };
    }
    const entry = (container as Record<string, unknown> | undefined)?.rocky;
    if (entry === undefined) return { state: "absent" };
    const stored = storedEntry(entry);
    if (stored !== undefined && (entryPolicy?.identical(stored, registration) ?? isIdenticalMcpRegistration(stored, registration))) {
      return { state: "identical" };
    }
    return { state: "conflict", detail: conflict };
  }

  return {
    id: client,
    async inspect(registration) {
      if (await executablePath() === undefined) return { state: "blocked", detail: missing };
      if (typeof target !== "string") return { state: "unreadable", detail: target.inspectDetail };
      return inspectConfig(readJsonObject(target), registration);
    },
    async configure(registration, replace) {
      const exe = await executablePath();
      if (exe === undefined) return { client, status: "skipped", detail: missing };
      if (typeof target !== "string") return { client, status: "failed", detail: target.inspectDetail };
      const prior = readJsonObject(target);
      const inspection = inspectConfig(prior, registration);
      if (prior.status === "invalid" || inspection.state === "unreadable") {
        return { client, status: "failed", detail: inspection.detail };
      }
      if (inspection.state === "identical") return { client, status: "already-configured" };
      if (inspection.state === "conflict") {
        if (!replace) return { client, status: "requires-confirmation", detail: conflict, manualRegistration: registration };
        const entry = (prior.value[containerKey] as Record<string, unknown>).rocky;
        if (!ownsEntry(entry, registration)) {
          return { client, status: "failed", detail: "refusing to replace a rocky entry not owned by Rocky; resolve manually" };
        }
      }
      const merged = mergeRockyMcpServer(prior.value, containerKey, registration, config.toEntry, ownership);
      if (!merged.changed) return { client, status: "already-configured" };
      const written = writeMergedJsonConfig(target, merged.value, prior);
      if (written.status !== "written") {
        return { client, status: "failed", detail: `${label} write stopped before mutation (${written.status}); target unchanged` };
      }
      const verified = await verifyMcpAfterWrite({
        runner: deps.runner,
        registration,
        listCommand: config.listArgs === undefined ? undefined : { command: exe, args: config.listArgs, timeoutMs: 10_000 },
        mustContain: "rocky",
      });
      return verified.verified
        ? { client, status: "configured" }
        : { client, status: "failed", detail: `configured; MCP unverified: ${verified.detail}` };
    },
    async remove(registration) {
      if (await executablePath() === undefined) return { client, status: "skipped", detail: missing };
      if (typeof target !== "string") return { client, status: "failed", detail: target.mutationDetail };
      const prior = readJsonObject(target);
      const inspection = inspectConfig(prior, registration);
      if (prior.status === "invalid"
        || (inspection.state === "unreadable" && !config.throwOnMalformedContainerRemoval)) {
        return { client, status: "failed", detail: inspection.detail };
      }
      if (inspection.state === "absent") return { client, status: "not-configured" };
      const removed = removeRockyMcpServer(prior.value, containerKey, registration, ownership,
        entryPolicy === undefined ? undefined : (entry) => ownsEntry(entry, registration));
      if (!removed.changed) return { client, status: "failed", detail: "refusing to remove a rocky entry not owned by Rocky" };
      const written = writeMergedJsonConfig(target, removed.value, prior);
      return written.status === "written"
        ? { client, status: "removed" }
        : { client, status: "failed", detail: `${label} removal stopped before mutation (${written.status}); target unchanged` };
    },
    async check(registration) {
      if (await executablePath() === undefined) return { client, status: "skipped", detail: missing };
      if (typeof target !== "string") return { client, status: "failed", detail: target.inspectDetail };
      const inspection = inspectConfig(readJsonObject(target), registration);
      if (inspection.state === "identical") return { client, status: "healthy", healthRegistration: registration };
      if (inspection.state === "absent") return { client, status: "not-configured" };
      return { client, status: "failed", detail: inspection.detail };
    },
  };
}

export function writeMergedJsonConfig(
  path: string,
  value: Record<string, unknown>,
  prior: JsonReadResult,
  options: { backup?: boolean } = {},
): { status: "written" | "changed" | "recovery-required"; backupPath?: string } {
  const recovery = recoverJsonTransaction(path);
  if (recovery.status === "manual") {
    return { status: "recovery-required" };
  }
  let backupPath: string | undefined;
  if (options.backup !== false && prior.status === "valid") {
    backupPath = backupFile(path);
  }
  const outcome = atomicWriteJsonIfUnchanged(path, value, prior);
  if (outcome.status === "written") return { status: "written", backupPath };
  return { status: outcome.status };
}

export async function verifyMcpAfterWrite(options: {
  runner: ProcessRunner;
  registration: McpRegistration;
  listCommand?: { command: string; args: readonly string[]; timeoutMs: number };
  mustContain?: string;
}): Promise<{ verified: boolean; detail: string }> {
  if (options.listCommand !== undefined) {
    let observed: string;
    try {
      const result = await options.runner.run(
        options.listCommand.command,
        options.listCommand.args,
        { timeoutMs: options.listCommand.timeoutMs },
      );
      if (result.status !== 0 || result.error !== undefined) {
        return { verified: false, detail: `MCP list probe failed (exit ${String(result.status)})` };
      }
      observed = `${result.stdout}\n${result.stderr}`;
    } catch {
      return { verified: false, detail: "MCP list probe errored before producing output" };
    }
    if (options.mustContain !== undefined && !observed.includes(options.mustContain)) {
      return { verified: false, detail: `MCP list probe does not show ${options.mustContain}` };
    }
  }
  const health = await checkMcpRegistration(options.registration, options.runner);
  return health.healthy
    ? { verified: true, detail: health.detail }
    : { verified: false, detail: `protocol health failed: ${health.detail}` };
}
