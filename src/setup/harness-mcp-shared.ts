/**
 * Shared MCP adapter helpers: canonical executable resolution (never basename-only),
 * Rocky-owned JSON MCP merge preserving foreign keys/order, atomic write with
 * backup, and verify-with-honesty. No host-specific paths in this module.
 */
import { realpathSync } from "node:fs";
import type { InspectionResult, McpRegistration, SetupClientAdapter, SetupResult } from "./clients.js";
import type { HarnessId, DetectionStatus } from "./harness-registry.js";
import type { ProcessRunner } from "./process.js";
import type { PlatformServices } from "./platform.js";
import { checkMcpRegistration } from "./health.js";
import {
  editJsoncPathAtomicSync,
  readJsoncObject,
  type JsonReadResult,
} from "./json-config.js";
import { isIdenticalMcpRegistration, isOwnedRockyRegistration } from "./registration.js";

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
  acceptPath?: (name: string, realPath: string) => boolean;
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
    if (!executableIsPlausible(realPath, options.names) || options.acceptPath?.(name, realPath) === false) continue;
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

interface JsonMcpAdapterConfig {
  id: HarnessId;
  label: string;
  executableNames: readonly string[];
  available?(mode: "configure" | "check" | "remove"): boolean;
  missingDetail?: string;
  acceptExecutablePath?: (name: string, realPath: string) => boolean;
  target: string | { inspectDetail: string; mutationDetail: string };
  alternateTargets?: readonly string[];
  configNoun?: "settings";
  containerKey: string;
  containerLabel?: string;
  throwOnMalformedContainerRemoval?: boolean;
  toEntry(registration: McpRegistration, existing?: unknown): Record<string, unknown>;
  fromEntry?(entry: unknown): McpRegistration | undefined;
  listArgs?: readonly string[];
}

export function createJsonMcpAdapter(
  deps: { runner: ProcessRunner; platform: PlatformServices },
  config: JsonMcpAdapterConfig,
): SetupClientAdapter {
  const { id: client, label, containerKey, fromEntry } = config;
  const ownership = { mode: "exact" } as const;
  const missing = config.missingDetail ?? `${label} CLI is not installed`;
  const conflict = `${label} already has a different rocky registration`;

  async function findHost(mode: "configure" | "check" | "remove"): Promise<string | boolean> {
    if (config.available !== undefined) return config.available(mode);
    const { executable } = await resolveCanonicalExecutable({
      runner: deps.runner,
      platform: deps.platform,
      names: config.executableNames,
      acceptPath: config.acceptExecutablePath,
      versionArgs: ["--version"],
      timeoutMs: 5_000,
    });
    return executable?.path ?? false;
  }

  function storedEntry(entry: unknown, allowLegacyEnvArray: boolean): McpRegistration | undefined {
    return fromEntry === undefined ? readStdioRegistration(entry, allowLegacyEnvArray) : fromEntry(entry);
  }

  function inspectConfig(path: string, read: JsonReadResult, registration: McpRegistration): InspectionResult {
    if (read.status === "missing") return { state: "absent" };
    if (read.status === "invalid") {
      const noun = config.configNoun === "settings" ? "settings are" : "config is";
      return { state: "unreadable", detail: `${label} ${noun} unreadable: ${path}` };
    }
    const container = read.value[containerKey];
    if (container !== undefined && (typeof container !== "object" || container === null || Array.isArray(container))) {
      return { state: "unreadable", detail: `${label} ${config.containerLabel ?? containerKey} is not an object: ${path}` };
    }
    const entry = (container as Record<string, unknown> | undefined)?.rocky;
    if (entry === undefined) return { state: "absent" };
    const stored = storedEntry(entry, true);
    if (stored !== undefined && isIdenticalMcpRegistration(stored, registration)) {
      return { state: "identical" };
    }
    return { state: "conflict", detail: conflict };
  }

  function inspectTargets(primary: string, registration: McpRegistration): InspectionResult {
    const inspections = [primary, ...(config.alternateTargets ?? [])]
      .map((path) => inspectConfig(path, readJsoncObject(path), registration));
    return inspections.find(({ state }) => state !== "absent") ?? { state: "absent" };
  }

  function removeAt(path: string, registration: McpRegistration): SetupResult {
    const prior = readJsoncObject(path);
    const inspection = inspectConfig(path, prior, registration);
    if (prior.status === "invalid") return { client, status: "failed", detail: inspection.detail };
    if (inspection.state === "unreadable") {
      if (config.throwOnMalformedContainerRemoval) throw new Error(inspection.detail);
      return { client, status: "failed", detail: inspection.detail };
    }
    if (inspection.state === "absent") return { client, status: "not-configured" };
    const stored = storedEntry((prior.value[containerKey] as Record<string, unknown>).rocky, false);
    if (stored === undefined || !isOwnedRockyRegistration(stored, registration, ownership)) {
      return { client, status: "failed", detail: "refusing to remove a rocky entry not owned by Rocky" };
    }
    const written = writeRockyMcpEntry(path, containerKey, undefined, prior, true);
    return written.status === "written"
      ? { client, status: "removed" }
      : { client, status: "failed", detail: `${label} removal stopped before mutation (${written.status}); target unchanged` };
  }

  return {
    id: client,
    async inspect(registration, mode) {
      if (!await findHost(mode ?? "check")) return { state: "blocked", detail: missing };
      const { target } = config;
      if (typeof target !== "string") return { state: "unreadable", detail: target.inspectDetail };
      return mode === "configure" ? inspectConfig(target, readJsoncObject(target), registration)
        : inspectTargets(target, registration);
    },
    async configure(registration, replace) {
      const exe = await findHost("configure");
      if (!exe) return { client, status: "skipped", detail: missing };
      const { target } = config;
      if (typeof target !== "string") return { client, status: "failed", detail: target.inspectDetail };
      const prior = readJsoncObject(target);
      const inspection = inspectConfig(target, prior, registration);
      if (prior.status === "invalid" || inspection.state === "unreadable") {
        return { client, status: "failed", detail: inspection.detail };
      }
      if (inspection.state === "identical") return { client, status: "already-configured" };
      const existing = prior.status === "valid" ? (prior.value[containerKey] as Record<string, unknown> | undefined)?.rocky : undefined;
      if (inspection.state === "conflict") {
        if (!replace) return { client, status: "requires-confirmation", detail: conflict, manualRegistration: registration };
        const stored = storedEntry(existing, true);
        if (stored === undefined || !isOwnedRockyRegistration(stored, registration, ownership)) {
          return { client, status: "failed", detail: "refusing to replace a rocky entry not owned by Rocky; resolve manually" };
        }
      }
      const written = writeRockyMcpEntry(target, containerKey, config.toEntry(registration, existing), prior, true);
      if (written.status !== "written") {
        return { client, status: "failed", detail: `${label} write stopped before mutation (${written.status}); target unchanged` };
      }
      const verified = await verifyMcpAfterWrite({
        runner: deps.runner,
        registration,
        listCommand: config.listArgs === undefined || typeof exe !== "string" ? undefined : { command: exe, args: config.listArgs, timeoutMs: 10_000 },
        mustContain: "rocky",
      });
      return verified.verified
        ? { client, status: "configured" }
        : { client, status: "failed", detail: `configured; MCP unverified: ${verified.detail}` };
    },
    async remove(registration) {
      if (!await findHost("remove")) return { client, status: "skipped", detail: missing };
      const { target } = config;
      if (typeof target !== "string") return { client, status: "failed", detail: target.mutationDetail };
      const results = [target, ...(config.alternateTargets ?? [])].map((path) => removeAt(path, registration));
      return results.find(({ status }) => status === "failed") ?? results.find(({ status }) => status === "removed")
        ?? { client, status: "not-configured" };
    },
    async check(registration) {
      if (!await findHost("check")) return { client, status: "skipped", detail: missing };
      const { target } = config;
      if (typeof target !== "string") return { client, status: "failed", detail: target.inspectDetail };
      const inspection = inspectTargets(target, registration);
      if (inspection.state === "identical") return { client, status: "healthy", healthRegistration: registration };
      if (inspection.state === "absent") return { client, status: "not-configured" };
      return { client, status: "failed", detail: inspection.detail };
    },
  };
}

export function writeRockyMcpEntry(
  path: string,
  containerKey: string,
  entry: Record<string, unknown> | undefined,
  prior: Exclude<JsonReadResult, { status: "invalid" }>,
  backup: boolean,
) {
  return editJsoncPathAtomicSync(path, [containerKey, "rocky"], entry, { prior, backup });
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
