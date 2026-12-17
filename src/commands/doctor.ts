/**
 * Read-only `rocky doctor` diagnostic report.
 *
 * Aggregates five strictly read-only diagnostic layers with bounded timeouts:
 *   1. Host & MCP registration (plus Claude Code / Codex agent-hook state)
 *   2. Shell hooks (Bash `.bashrc` and Windows PowerShell profiles, without settling transactions)
 *   3. Spool state (agent spool pending/stale files and desk spool quarantine)
 *   4. Repo capture (current repository or `--repo` listening consent and disk usage)
 *   5. Local model (AI config and bounded loopback Ollama check when enabled)
 *
 * Strictly read-only: no `--fix` mode, no filesystem writes, no transaction
 * recovery/pruning, and no spool sweeping/locking.
 */

import { existsSync, lstatSync, readdirSync, readFileSync, realpathSync } from "node:fs";
import type { Stats } from "node:fs";
import { dirname, join, posix, resolve, win32 } from "node:path";
import { createOllamaClient, type OllamaClient } from "../ai/ollama.js";
import { MAX_SPOOL_BATCHES, ORPHAN_AGE_MS } from "../agent/spool.js";
import { loadConfig } from "../core/config-read.js";
import { classifyHookBlock, powershellHookBlockCodec } from "../core/hook-block.js";
import { PACKAGE_VERSION } from "../core/package-info.js";
import { flattenControls, redactSecrets } from "../core/redact.js";
import { configuredRockyHome, resolveRockyPaths } from "../core/state-paths.js";
import { listeningStoreUsage } from "../listening/event-log-read.js";
import { getRepoConsentDetail, listConsentedRepos, readRepoDecision } from "../listening/repo-consent-read.js";
import { LISTENING_DISK_BUDGET_BYTES_PER_REPO } from "../listening/types.js";
import {
  agentHooksStatus,
  defaultAgentHooksEntryPath,
  defaultAgentHooksTarget,
  rockyGateHookCommand,
  rockyHookCommand,
  rockySessionStartHookCommand,
  rockyToolResultHookCommand,
} from "../setup/agent-hooks.js";
import type { McpRegistration, SetupClientAdapter, SetupResult } from "../setup/clients.js";
import { codexAgentHooksStatus, defaultCodexHooksTarget } from "../setup/codex-hooks.js";
import { isAgentHooksRetiredAt } from "../setup/desk-hooks.js";
import { inspectFileTransaction } from "../setup/file-transaction.js";
import { checkMcpRegistration } from "../setup/health.js";
import { createPlatformServices, type PlatformServices } from "../setup/platform.js";
import { processRunner, type ProcessRunner } from "../setup/process.js";
import { isEphemeralInstall, resolveMcpRegistration } from "../setup/registration.js";
import { detail, heading, say } from "../ui/rocky.js";
import { CliUsageError } from "./cli-args.js";
import {
  detectPowerShellHosts,
  policyBlocksProfile,
  ROCKY_HOOK_PROTOCOL_VERSION,
  type PowerShellHost,
} from "./hook.js";
import { createProductionAdapters, quoteRepoArgument } from "./setup.js";

export type DoctorStatus = "pass" | "warn" | "fail";

export type DoctorCategoryId =
  | "host_mcp"
  | "shell_hooks"
  | "spool"
  | "repo_capture"
  | "model";

export interface DoctorCheckItem {
  id: string;
  label: string;
  status: DoctorStatus;
  summary: string;
  details?: string[];
  remediation?: string;
}

export interface DoctorCategoryReport {
  id: DoctorCategoryId;
  label: string;
  status: DoctorStatus;
  checks: DoctorCheckItem[];
}

export interface DoctorReport {
  version: string;
  readOnly: true;
  status: DoctorStatus;
  summary: {
    pass: number;
    warn: number;
    fail: number;
  };
  categories: DoctorCategoryReport[];
}

export interface DoctorOptions {
  json: boolean;
  repo?: string;
}

export interface DoctorDependencies {
  platform?: PlatformServices;
  runner?: ProcessRunner;
  adapters?: readonly SetupClientAdapter[];
  ollama?: OllamaClient;
  loadConfig?: typeof loadConfig;
  detectPowerShellHosts?: () => PowerShellHost[];
  env?: NodeJS.ProcessEnv;
  cwd?: string;
  now?: () => number;
  nodePath?: string;
  entryPath?: string;
  rockyHome?: string;
  mcpTimeoutMs?: number;
  ollamaTimeoutMs?: number;
  hostTimeoutMs?: number;
  out?: (line: string) => void;
}

const USAGE = "rocky doctor [--json] [--repo <path>]";
const DEFAULT_MCP_TIMEOUT_MS = 3_000;
const DEFAULT_OLLAMA_TIMEOUT_MS = 2_000;
const DEFAULT_HOST_TIMEOUT_MS = 5_000;
const MIB = 1024 * 1024;
const CLAIM_FILE_RE = /^[A-Za-z0-9_-]{1,120}\.claim\.[a-f0-9]{32}\.jsonl$/u;
const SAFE_BATCH_RE = /^[A-Za-z0-9_-]{1,120}\.jsonl$/u;

const STATUS_RANK: Readonly<Record<DoctorStatus, number>> = {
  pass: 0,
  warn: 1,
  fail: 2,
};

function worstStatus(statuses: readonly DoctorStatus[]): DoctorStatus {
  let worst: DoctorStatus = "pass";
  for (const status of statuses) {
    if (STATUS_RANK[status] > STATUS_RANK[worst]) worst = status;
  }
  return worst;
}

/** Sanitize and redact a single output string so neither terminal nor JSON leaks secrets or control bytes. */
export function sanitizeDoctorText(value: string): string {
  return flattenControls(redactSecrets(value)).trim();
}

function sanitizeCheck(check: DoctorCheckItem): DoctorCheckItem {
  const details = check.details
    ?.map((line) => sanitizeDoctorText(line))
    .filter((line) => line.length > 0);
  const remediation = check.remediation === undefined ? undefined : sanitizeDoctorText(check.remediation);
  return {
    id: check.id,
    label: sanitizeDoctorText(check.label),
    status: check.status,
    summary: sanitizeDoctorText(check.summary),
    ...(details !== undefined && details.length > 0 ? { details } : {}),
    ...(remediation !== undefined && remediation.length > 0 ? { remediation } : {}),
  };
}

function mib(bytes: number): string {
  return `${Number((bytes / MIB).toFixed(1))} MiB`;
}

async function withTimeout<T>(work: Promise<T>, timeoutMs: number, label: string): Promise<T> {
  const bounded = Number.isFinite(timeoutMs) && timeoutMs > 0 ? timeoutMs : DEFAULT_HOST_TIMEOUT_MS;
  let timer: ReturnType<typeof setTimeout> | undefined;
  try {
    return await Promise.race([
      work,
      new Promise<never>((_, reject) => {
        timer = setTimeout(() => reject(new Error(`${label} timed out after ${bounded}ms`)), bounded);
      }),
    ]);
  } finally {
    if (timer !== undefined) clearTimeout(timer);
  }
}

export function parseDoctorArgs(argv: readonly string[]): DoctorOptions {
  let json = false;
  let repo: string | undefined;
  for (let i = 0; i < argv.length; i += 1) {
    const arg = argv[i]!;
    if (arg === "--json") {
      json = true;
      continue;
    }
    if (arg === "--repo") {
      const value = argv[i + 1];
      if (typeof value !== "string" || value.length === 0 || value.startsWith("--")) {
        throw new CliUsageError("--repo requires a directory path", USAGE);
      }
      repo = value;
      i += 1;
      continue;
    }
    if (arg === "--fix") {
      throw new CliUsageError("rocky doctor is strictly read-only and has no --fix mode", USAGE);
    }
    throw new CliUsageError(`unexpected argument: ${arg}`, USAGE);
  }
  return { json, ...(repo === undefined ? {} : { repo }) };
}

function resolveInstalledFilePath(candidate: string, fileExists: (path: string) => boolean): string {
  if (!posix.isAbsolute(candidate) && !win32.isAbsolute(candidate)) {
    throw new Error("path must be absolute");
  }
  if (!fileExists(candidate)) throw new Error("missing path");
  const resolved = realpathSync(candidate);
  const metadata = lstatSync(resolved);
  if (!metadata.isFile() || metadata.isSymbolicLink()) throw new Error("path is not a file");
  if (isEphemeralInstall(resolved)) throw new Error("path is ephemeral");
  return resolved;
}

function remediationForMcpClient(client: string, status: SetupResult["status"]): string {
  if (status === "not-configured") {
    return client === "claude-desktop"
      ? "rocky setup"
      : `rocky setup --harness ${client} --yes`;
  }
  return "rocky setup --check";
}

async function checkHostAndMcp(
  deps: Required<Pick<DoctorDependencies, "platform" | "runner" | "env" | "cwd" | "mcpTimeoutMs" | "hostTimeoutMs">> &
    Pick<DoctorDependencies, "adapters" | "nodePath" | "entryPath" | "rockyHome">,
): Promise<DoctorCategoryReport> {
  const checks: DoctorCheckItem[] = [];
  const { platform, runner, env, cwd, mcpTimeoutMs, hostTimeoutMs } = deps;

  let registration: McpRegistration | undefined;
  let registrationError: string | undefined;
  try {
    registration = resolveMcpRegistration({
      exposure: "sanitized",
      nodePath: deps.nodePath,
      entryPath: deps.entryPath,
      rockyHome: deps.rockyHome ?? configuredRockyHome(env),
      home: platform.home,
      fileExists: platform.fileExists,
    });
    const entry = registration.args[0];
    if (entry === undefined || isEphemeralInstall(entry)) {
      registration = undefined;
      registrationError = "Rocky is running from an ephemeral install path that cannot own durable MCP host setup.";
    }
  } catch {
    registrationError = "MCP registration paths could not be resolved.";
  }

  if (registration === undefined) {
    checks.push({
      id: "mcp-registration",
      label: "MCP host registration",
      status: "fail",
      summary: registrationError ?? "MCP registration paths are unavailable.",
      remediation: "rocky setup --check",
    });
  } else {
    let adapters: readonly SetupClientAdapter[];
    try {
      adapters = deps.adapters ?? await createProductionAdapters(platform, runner, registration, env);
    } catch {
      adapters = [];
      checks.push({
        id: "mcp-adapters",
        label: "MCP host discovery",
        status: "fail",
        summary: "Could not enumerate MCP host adapters.",
        remediation: "rocky setup --check",
      });
    }

    let healthyCount = 0;
    let skippedCount = 0;
    for (const adapter of adapters) {
      let inspected: SetupResult;
      try {
        inspected = await withTimeout(adapter.check(registration), hostTimeoutMs, `${adapter.id} check`);
      } catch {
        checks.push({
          id: `mcp-${adapter.id}`,
          label: `MCP (${adapter.id})`,
          status: "fail",
          summary: `${adapter.id} registration check failed or timed out.`,
          remediation: "rocky setup --check",
        });
        continue;
      }

      if (inspected.status === "skipped") {
        skippedCount += 1;
        checks.push({
          id: `mcp-${adapter.id}`,
          label: `MCP (${adapter.id})`,
          status: "pass",
          summary: inspected.detail ?? `${adapter.id} is not installed on this host.`,
        });
        continue;
      }

      if (inspected.status === "healthy") {
        if (adapter.kind === "agent-hooks") {
          healthyCount += 1;
          checks.push({
            id: `mcp-${adapter.id}`,
            label: `MCP (${adapter.id})`,
            status: "pass",
            summary: inspected.detail ?? `${adapter.id} is healthy.`,
          });
          continue;
        }
        if (inspected.healthRegistration === undefined) {
          checks.push({
            id: `mcp-${adapter.id}`,
            label: `MCP (${adapter.id})`,
            status: "fail",
            summary: `${adapter.id} registration is missing health probe metadata.`,
            remediation: "rocky setup --check",
          });
          continue;
        }
        try {
          const health = await withTimeout(
            checkMcpRegistration(inspected.healthRegistration, runner, mcpTimeoutMs),
            mcpTimeoutMs + 500,
            `${adapter.id} MCP health probe`,
          );
          if (health.healthy) {
            healthyCount += 1;
            checks.push({
              id: `mcp-${adapter.id}`,
              label: `MCP (${adapter.id})`,
              status: "pass",
              summary: health.detail,
            });
          } else {
            checks.push({
              id: `mcp-${adapter.id}`,
              label: `MCP (${adapter.id})`,
              status: "fail",
              summary: health.detail,
              remediation: "rocky setup --check",
            });
          }
        } catch {
          checks.push({
            id: `mcp-${adapter.id}`,
            label: `MCP (${adapter.id})`,
            status: "fail",
            summary: `${adapter.id} MCP health probe timed out.`,
            remediation: "rocky setup --check",
          });
        }
        continue;
      }

      if (inspected.status === "not-configured") {
        checks.push({
          id: `mcp-${adapter.id}`,
          label: `MCP (${adapter.id})`,
          status: "warn",
          summary: inspected.detail ?? `${adapter.id} is detected but Rocky MCP is not configured.`,
          remediation: remediationForMcpClient(adapter.id, inspected.status),
        });
        continue;
      }

      checks.push({
        id: `mcp-${adapter.id}`,
        label: `MCP (${adapter.id})`,
        status: "fail",
        summary: inspected.detail ?? `${adapter.id} MCP status: ${inspected.status}.`,
        remediation: remediationForMcpClient(adapter.id, inspected.status),
      });
    }

    if (adapters.length > 0 && healthyCount === 0 && skippedCount === adapters.length) {
      checks.push({
        id: "mcp-any-host",
        label: "MCP hosts",
        status: "warn",
        summary: "No supported MCP host was detected on this machine.",
        remediation: "rocky setup --harness generic",
      });
    }
  }

  // Read-only agent-hooks status for Claude Code and Codex.
  const nodeCandidate = deps.nodePath ?? process.execPath;
  const entryCandidate = deps.entryPath ?? defaultAgentHooksEntryPath();
  let resolvedNode: string | undefined;
  let resolvedEntry: string | undefined;
  try {
    rockyHookCommand("claude-code", nodeCandidate, entryCandidate);
    resolvedNode = resolveInstalledFilePath(nodeCandidate, platform.fileExists);
    resolvedEntry = resolveInstalledFilePath(entryCandidate, platform.fileExists);
  } catch {
    checks.push({
      id: "agent-hooks-paths",
      label: "Agent hooks",
      status: "warn",
      summary: "Agent hook command paths could not be resolved from this install.",
      remediation: "rocky setup --status",
    });
  }

  if (resolvedNode !== undefined && resolvedEntry !== undefined) {
    // Claude Code agent hooks (read-only)
    const claudeResolution = defaultAgentHooksTarget(platform.home, env, cwd);
    if (claudeResolution.status === "refused") {
      checks.push({
        id: "agent-hooks-claude",
        label: "Claude Code agent hooks",
        status: "fail",
        summary: claudeResolution.reason === "empty"
          ? "CLAUDE_CONFIG_DIR is set but empty."
          : "CLAUDE_CONFIG_DIR is not a normalized absolute directory path.",
        remediation: "rocky setup --status --harness claude-code",
      });
    } else {
      const target = claudeResolution.target;
      const claudeStatus = agentHooksStatus(target, {
        command: rockyHookCommand("claude-code", resolvedNode, resolvedEntry),
        sessionCommand: rockySessionStartHookCommand(resolvedNode, resolvedEntry),
        toolResultCommand: rockyToolResultHookCommand(resolvedNode, resolvedEntry),
        gateCommand: rockyGateHookCommand(resolvedNode, resolvedEntry),
      });
      const retired = claudeStatus.claudeCode === "absent" && isAgentHooksRetiredAt(target.settingsPath);
      if (claudeStatus.claudeCode === "installed" || retired) {
        checks.push({
          id: "agent-hooks-claude",
          label: "Claude Code agent hooks",
          status: "pass",
          summary: retired ? "Claude Code desk hooks installed (CLI agent hooks retired)." : "Claude Code agent hooks are installed.",
        });
      } else if (claudeStatus.claudeCode === "unreadable") {
        checks.push({
          id: "agent-hooks-claude",
          label: "Claude Code agent hooks",
          status: "fail",
          summary: "Claude Code settings file is unreadable.",
          remediation: "rocky setup --status --harness claude-code",
        });
      } else {
        checks.push({
          id: "agent-hooks-claude",
          label: "Claude Code agent hooks",
          status: "warn",
          summary: "Claude Code agent hooks are not installed.",
          remediation: "rocky setup --agent-hooks --harness claude-code",
        });
      }
    }

    // Codex agent hooks (read-only)
    const codexResolution = defaultCodexHooksTarget(platform.home, env);
    if (codexResolution.status === "refused") {
      checks.push({
        id: "agent-hooks-codex",
        label: "Codex agent hooks",
        status: "fail",
        summary: codexResolution.reason === "empty"
          ? "CODEX_HOME is set but empty."
          : "CODEX_HOME is not a normalized absolute directory path.",
        remediation: "rocky setup --status --harness codex",
      });
    } else {
      const codexHomeStat = lstatSync(codexResolution.target.codexHome, { throwIfNoEntry: false });
      if (codexHomeStat !== undefined && !codexHomeStat.isDirectory()) {
        checks.push({
          id: "agent-hooks-codex",
          label: "Codex agent hooks",
          status: "fail",
          summary: "CODEX_HOME exists but is not a regular directory.",
          remediation: "rocky setup --status --harness codex",
        });
      } else if (codexHomeStat?.isDirectory() === true) {
        const codexStatus = codexAgentHooksStatus(codexResolution.target, {
          command: rockyHookCommand("codex", resolvedNode, resolvedEntry),
        });
        if (codexStatus === "current") {
          checks.push({
            id: "agent-hooks-codex",
            label: "Codex agent hooks",
            status: "pass",
            summary: "Codex agent hooks are current.",
          });
        } else if (codexStatus === "outdated") {
          checks.push({
            id: "agent-hooks-codex",
            label: "Codex agent hooks",
            status: "warn",
            summary: "Codex agent hooks are outdated.",
            remediation: "rocky setup --agent-hooks --harness codex",
          });
        } else if (codexStatus === "absent") {
          checks.push({
            id: "agent-hooks-codex",
            label: "Codex agent hooks",
            status: "warn",
            summary: "Codex agent hooks are not installed.",
            remediation: "rocky setup --agent-hooks --harness codex",
          });
        } else {
          checks.push({
            id: "agent-hooks-codex",
            label: "Codex agent hooks",
            status: "fail",
            summary: `Codex agent hooks status: ${codexStatus}.`,
            remediation: "rocky setup --status --harness codex",
          });
        }
      }
    }
  }

  const sanitized = checks.map(sanitizeCheck);
  return {
    id: "host_mcp",
    label: "Host & MCP registration",
    status: worstStatus(sanitized.map((c) => c.status)),
    checks: sanitized,
  };
}

function readHookScriptVersion(hookFilePath: string): { status: "ok"; version: string } | { status: "missing" } | { status: "unreadable" } {
  try {
    if (!existsSync(hookFilePath)) return { status: "missing" };
    const content = readFileSync(hookFilePath, "utf8");
    const match = /ROCKY_HOOK_VERSION="([^"]+)"/.exec(content);
    return { status: "ok", version: match?.[1] ?? "unknown" };
  } catch {
    return { status: "unreadable" };
  }
}

function inspectShellTargetReadOnly(
  rcPath: string,
  targetLabel: string,
  checkId: string,
  classify: (bytes: Buffer) => "managed" | "absent" | "corrupt",
  hookFilePath: string,
  policy?: string,
): DoctorCheckItem {
  const tx = inspectFileTransaction(rcPath);
  if (tx.status === "pending") {
    return {
      id: checkId,
      label: targetLabel,
      status: "warn",
      summary: `Interrupted transaction found for ${targetLabel}; run rocky hook status to settle it.`,
      remediation: "rocky hook status",
    };
  }

  let metadata: Stats | undefined;
  try {
    metadata = lstatSync(rcPath);
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code === "ENOENT") {
      return {
        id: checkId,
        label: targetLabel,
        status: "warn",
        summary: `${targetLabel} shell hook is not installed (profile file missing).`,
        remediation: "rocky hook install",
      };
    }
    return {
      id: checkId,
      label: targetLabel,
      status: "fail",
      summary: `${targetLabel} profile could not be inspected.`,
      remediation: "rocky hook status",
    };
  }

  if (metadata.isSymbolicLink() || !metadata.isFile() || metadata.nlink > 1) {
    const reason = metadata.isSymbolicLink()
      ? "is a symlink"
      : !metadata.isFile()
        ? "is not a regular file"
        : "has multiple hard links";
    return {
      id: checkId,
      label: targetLabel,
      status: "fail",
      summary: `${targetLabel} profile ${reason}; Rocky refuses unsafe profile topology.`,
      remediation: "rocky hook status",
    };
  }

  let bytes: Buffer;
  try {
    bytes = readFileSync(rcPath);
  } catch {
    return {
      id: checkId,
      label: targetLabel,
      status: "fail",
      summary: `${targetLabel} profile could not be read.`,
      remediation: "rocky hook status",
    };
  }

  const classification = classify(bytes);
  if (classification === "corrupt") {
    return {
      id: checkId,
      label: targetLabel,
      status: "fail",
      summary: `Corrupt Rocky hook markers found in ${targetLabel} profile.`,
      remediation: "rocky hook status",
    };
  }
  if (classification === "absent") {
    return {
      id: checkId,
      label: targetLabel,
      status: "warn",
      summary: `${targetLabel} shell hook is not installed.`,
      remediation: "rocky hook install",
    };
  }

  const script = readHookScriptVersion(hookFilePath);
  if (script.status === "missing") {
    return {
      id: checkId,
      label: targetLabel,
      status: "fail",
      summary: `${targetLabel} profile has Rocky's hook block, but the hook script is missing.`,
      remediation: "rocky hook install",
    };
  }
  if (script.status === "unreadable") {
    return {
      id: checkId,
      label: targetLabel,
      status: "fail",
      summary: `${targetLabel} hook script could not be read.`,
      remediation: "rocky hook status",
    };
  }
  if (policyBlocksProfile(policy)) {
    return {
      id: checkId,
      label: targetLabel,
      status: "warn",
      summary: `${targetLabel} blocks scripts under execution policy ${policy} (hook v${script.version}).`,
      remediation: "Set-ExecutionPolicy -Scope CurrentUser RemoteSigned",
    };
  }
  if (script.version !== ROCKY_HOOK_PROTOCOL_VERSION) {
    return {
      id: checkId,
      label: targetLabel,
      status: "warn",
      summary: `${targetLabel} hook version ${script.version} differs from expected ${ROCKY_HOOK_PROTOCOL_VERSION}.`,
      remediation: "rocky hook install",
    };
  }
  return {
    id: checkId,
    label: targetLabel,
    status: "pass",
    summary: `${targetLabel} hook installed (v${script.version}).`,
  };
}

function checkShellHooks(
  home: string,
  rockyHome: string,
  detectPs: () => PowerShellHost[],
): DoctorCategoryReport {
  const checks: DoctorCheckItem[] = [];
  const bashrc = join(home, ".bashrc");
  checks.push(
    inspectShellTargetReadOnly(
      bashrc,
      "Bash",
      "shell-hook-bash",
      classifyHookBlock,
      join(rockyHome, "rocky-hook.bash"),
    ),
  );

  let psHosts: PowerShellHost[] = [];
  try {
    psHosts = detectPs();
  } catch {
    checks.push({
      id: "shell-hook-powershell",
      label: "PowerShell",
      status: "warn",
      summary: "PowerShell host detection failed.",
      remediation: "rocky hook status",
    });
  }

  for (const host of psHosts) {
    const id = `shell-hook-${host.label.toLowerCase().replace(/[^a-z0-9]+/g, "-")}`;
    checks.push(
      inspectShellTargetReadOnly(
        host.profile,
        host.label,
        id,
        (bytes) => powershellHookBlockCodec.classify(bytes),
        join(rockyHome, "rocky-hook.ps1"),
        host.policy,
      ),
    );
  }

  const sanitized = checks.map(sanitizeCheck);
  return {
    id: "shell_hooks",
    label: "Shell hooks",
    status: worstStatus(sanitized.map((c) => c.status)),
    checks: sanitized,
  };
}

function checkSpoolState(rockyHome: string, spoolDir: string, nowMs: number): DoctorCategoryReport {
  const checks: DoctorCheckItem[] = [];

  // 1. Agent spool directory (~/.rocky/spool) — strictly read-only stat/readdir.
  let spoolStat: Stats | undefined;
  try {
    spoolStat = lstatSync(spoolDir);
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code === "ENOENT") {
      checks.push({
        id: "spool-agent",
        label: "Agent spool",
        status: "pass",
        summary: "Agent spool is clean (no pending spool files).",
      });
    } else {
      checks.push({
        id: "spool-agent",
        label: "Agent spool",
        status: "fail",
        summary: "Agent spool directory could not be inspected.",
        remediation: "rocky setup --status",
      });
    }
  }

  if (spoolStat !== undefined) {
    if (spoolStat.isSymbolicLink() || !spoolStat.isDirectory()) {
      checks.push({
        id: "spool-agent",
        label: "Agent spool",
        status: "fail",
        summary: "Agent spool path is not a regular directory.",
        remediation: "rocky setup --status",
      });
    } else {
      try {
        const names = readdirSync(spoolDir);
        let activeBatches = 0;
        let staleBatches = 0;
        let staleClaims = 0;
        let totalBytes = 0;

        for (const name of names) {
          const full = join(spoolDir, name);
          let st: Stats;
          try {
            st = lstatSync(full);
          } catch {
            continue;
          }
          if (!st.isFile() || st.isSymbolicLink()) continue;
          totalBytes += st.size;
          const isStale = nowMs - st.mtimeMs >= ORPHAN_AGE_MS;
          if (CLAIM_FILE_RE.test(name)) {
            if (isStale) staleClaims += 1;
          } else if (SAFE_BATCH_RE.test(name)) {
            activeBatches += 1;
            if (isStale) staleBatches += 1;
          }
        }

        const totalStale = staleBatches + staleClaims;
        if (totalStale > 0) {
          checks.push({
            id: "spool-agent",
            label: "Agent spool",
            status: "warn",
            summary: `${totalStale} stale spool file(s) older than 10 minutes (${activeBatches} pending batch(es), ${mib(totalBytes)}).`,
            remediation: "rocky setup --status",
          });
        } else if (activeBatches >= MAX_SPOOL_BATCHES) {
          checks.push({
            id: "spool-agent",
            label: "Agent spool",
            status: "warn",
            summary: `Agent spool backlog is at capacity (${activeBatches}/${MAX_SPOOL_BATCHES} batches, ${mib(totalBytes)}).`,
            remediation: "rocky setup --status",
          });
        } else {
          checks.push({
            id: "spool-agent",
            label: "Agent spool",
            status: "pass",
            summary: activeBatches === 0
              ? "Agent spool is clean (0 pending batches)."
              : `Agent spool healthy (${activeBatches} pending batch(es), 0 stale, ${mib(totalBytes)}).`,
          });
        }
      } catch {
        checks.push({
          id: "spool-agent",
          label: "Agent spool",
          status: "fail",
          summary: "Agent spool directory could not be read.",
          remediation: "rocky setup --status",
        });
      }
    }
  }

  // 2. Desk spool quarantine (~/.rocky/desk/spool/bad) if present.
  const deskBadDir = join(rockyHome, "desk", "spool", "bad");
  try {
    const badStat = lstatSync(deskBadDir);
    if (badStat.isDirectory() && !badStat.isSymbolicLink()) {
      const quarantined = readdirSync(deskBadDir).filter((name) => !name.startsWith("."));
      if (quarantined.length > 0) {
        checks.push({
          id: "spool-desk-quarantine",
          label: "Desk spool quarantine",
          status: "warn",
          summary: `${quarantined.length} quarantined spool file(s) in desk/spool/bad.`,
          remediation: "rocky setup --status",
        });
      }
    }
  } catch {
    // No desk/spool/bad directory is the normal healthy state.
  }

  const sanitized = checks.map(sanitizeCheck);
  return {
    id: "spool",
    label: "Spool state",
    status: worstStatus(sanitized.map((c) => c.status)),
    checks: sanitized,
  };
}

/** Walk upward read-only to find the nearest directory containing a `.git` entry. */
function findGitRootReadOnly(startDir: string): string | undefined {
  let current = resolve(startDir);
  for (;;) {
    const marker = join(current, ".git");
    try {
      lstatSync(marker);
      return current;
    } catch {
      const parent = dirname(current);
      if (parent === current) return undefined;
      current = parent;
    }
  }
}

function checkRepoCapture(
  cwd: string,
  rockyHome: string,
  explicitRepo?: string,
): DoctorCategoryReport {
  const checks: DoctorCheckItem[] = [];
  const consentedRepos = listConsentedRepos(rockyHome);

  if (explicitRepo !== undefined) {
    const target = resolve(cwd, explicitRepo);
    if (!existsSync(target)) {
      checks.push({
        id: "repo-capture-target",
        label: "Repository capture",
        status: "fail",
        summary: "The specified repository path does not exist.",
        remediation: `rocky setup --repo ${quoteRepoArgument(target)} --check-capture`,
      });
      const sanitized = checks.map(sanitizeCheck);
      return {
        id: "repo_capture",
        label: "Repo capture",
        status: worstStatus(sanitized.map((c) => c.status)),
        checks: sanitized,
      };
    }
    const probe = getRepoConsentDetail(target, rockyHome);
    if (probe.root.length === 0) {
      checks.push({
        id: "repo-capture-target",
        label: "Repository capture",
        status: "fail",
        summary: "The specified repository path could not be resolved.",
        remediation: `rocky setup --repo ${quoteRepoArgument(target)} --check-capture`,
      });
    } else {
      checks.push(buildRepoCaptureCheck(target, probe.root, rockyHome));
    }
  } else {
    const gitRoot = findGitRootReadOnly(cwd);
    if (gitRoot !== undefined) {
      const probe = getRepoConsentDetail(gitRoot, rockyHome);
      const canonical = probe.root.length > 0 ? probe.root : gitRoot;
      checks.push(buildRepoCaptureCheck(gitRoot, canonical, rockyHome));
    } else if (consentedRepos.length > 0) {
      checks.push({
        id: "repo-capture-summary",
        label: "Repository capture",
        status: "pass",
        summary: `Not inside a git repository; ${consentedRepos.length} consented repo(s) configured.`,
      });
    } else {
      checks.push({
        id: "repo-capture-summary",
        label: "Repository capture",
        status: "warn",
        summary: "Not inside a git repository and no repositories have capture enabled.",
        remediation: "rocky setup --repo <path> --allow-capture",
      });
    }
  }

  const sanitized = checks.map(sanitizeCheck);
  return {
    id: "repo_capture",
    label: "Repo capture",
    status: worstStatus(sanitized.map((c) => c.status)),
    checks: sanitized,
  };
}

function buildRepoCaptureCheck(repoPath: string, canonicalRoot: string, rockyHome: string): DoctorCheckItem {
  const decision = readRepoDecision(repoPath, rockyHome);
  const usage = listeningStoreUsage(canonicalRoot, rockyHome);
  const heldBytes = usage.eventsBytes + usage.objectsBytes;
  const quoted = quoteRepoArgument(repoPath);

  if (decision.decision === "allowed") {
    const nearBudget = heldBytes >= LISTENING_DISK_BUDGET_BYTES_PER_REPO * 0.9;
    return {
      id: "repo-capture-current",
      label: "Current repo capture",
      status: nearBudget ? "warn" : "pass",
      summary: nearBudget
        ? `Capture allowed, but disk usage is near budget (${mib(heldBytes)} of ${mib(LISTENING_DISK_BUDGET_BYTES_PER_REPO)}).`
        : `Capture allowed (${mib(heldBytes)} of ${mib(LISTENING_DISK_BUDGET_BYTES_PER_REPO)} budget).`,
      details: [`events ${mib(usage.eventsBytes)}, snapshots ${mib(usage.objectsBytes)} in ${usage.objects} file${usage.objects === 1 ? "" : "s"}`],
      ...(nearBudget ? { remediation: `rocky setup --repo ${quoted} --check-capture` } : {}),
    };
  }

  const reason = decision.decision === "declined" ? "declined" : "off";
  return {
    id: "repo-capture-current",
    label: "Current repo capture",
    status: "warn",
    summary: `Capture is ${reason} for this repository.${heldBytes > 0 ? ` Retained history: ${mib(heldBytes)}.` : ""}`,
    remediation: `rocky setup --repo ${quoted} --allow-capture`,
  };
}

async function checkModelStatus(
  configPath: string,
  readConfig: typeof loadConfig,
  ollama: OllamaClient,
  ollamaTimeoutMs: number,
): Promise<DoctorCategoryReport> {
  const checks: DoctorCheckItem[] = [];

  let current: ReturnType<typeof loadConfig>;
  try {
    current = readConfig(configPath);
  } catch {
    checks.push({
      id: "model-config",
      label: "Local model",
      status: "fail",
      summary: "AI configuration could not be read.",
      remediation: "rocky model status",
    });
    const sanitized = checks.map(sanitizeCheck);
    return {
      id: "model",
      label: "Local model",
      status: worstStatus(sanitized.map((c) => c.status)),
      checks: sanitized,
    };
  }

  if (current.status === "invalid") {
    checks.push({
      id: "model-config",
      label: "Local model",
      status: "fail",
      summary: "AI configuration file is invalid.",
      remediation: "rocky model status",
    });
  } else if (!current.config.ai.enabled) {
    checks.push({
      id: "model-config",
      label: "Local model",
      status: "pass",
      summary: "Local model is off. Deterministic memory works without Ollama.",
    });
  } else {
    const configuredModel = current.config.ai.model;
    const exposure = current.config.ai.exposure;
    const controller = new AbortController();
    const bounded = Number.isFinite(ollamaTimeoutMs) && ollamaTimeoutMs > 0 ? ollamaTimeoutMs : DEFAULT_OLLAMA_TIMEOUT_MS;
    const timer = setTimeout(() => controller.abort(new Error("ollama doctor probe timed out")), bounded);
    try {
      const installed = await withTimeout(
        ollama.listInstalledModels(controller.signal),
        bounded + 250,
        "Ollama model probe",
      );
      if (installed.some((candidate) => candidate.name === configuredModel)) {
        checks.push({
          id: "model-ollama",
          label: "Local model",
          status: "pass",
          summary: `Local model ${configuredModel} (${exposure}) is installed and Ollama is reachable.`,
        });
      } else {
        checks.push({
          id: "model-ollama",
          label: "Local model",
          status: "fail",
          summary: `Configured model ${configuredModel} is not installed in local Ollama.`,
          remediation: `rocky model use ${configuredModel}`,
        });
      }
    } catch {
      checks.push({
        id: "model-ollama",
        label: "Local model",
        status: "fail",
        summary: `Local model ${configuredModel} is enabled, but loopback Ollama did not respond within ${bounded}ms.`,
        remediation: "rocky model status",
      });
    } finally {
      clearTimeout(timer);
    }
  }

  const sanitized = checks.map(sanitizeCheck);
  return {
    id: "model",
    label: "Local model",
    status: worstStatus(sanitized.map((c) => c.status)),
    checks: sanitized,
  };
}

export async function runDoctor(
  options: DoctorOptions,
  dependencies: DoctorDependencies = {},
): Promise<DoctorReport> {
  const env = dependencies.env ?? process.env;
  const cwd = dependencies.cwd ?? process.cwd();
  const platform = dependencies.platform ?? createPlatformServices({ env });
  const runner = dependencies.runner ?? processRunner;
  const paths = resolveRockyPaths(env, platform.home, cwd);
  const rockyHome = dependencies.rockyHome ?? paths.home;
  const configPath = dependencies.rockyHome !== undefined ? join(rockyHome, "config.json") : paths.config;
  const spoolDir = dependencies.rockyHome !== undefined ? join(rockyHome, "spool") : paths.spoolDir;
  const nowMs = (dependencies.now ?? Date.now)();
  const mcpTimeoutMs = dependencies.mcpTimeoutMs ?? DEFAULT_MCP_TIMEOUT_MS;
  const ollamaTimeoutMs = dependencies.ollamaTimeoutMs ?? DEFAULT_OLLAMA_TIMEOUT_MS;
  const hostTimeoutMs = dependencies.hostTimeoutMs ?? DEFAULT_HOST_TIMEOUT_MS;
  const ollama = dependencies.ollama ?? createOllamaClient({ timeoutMs: ollamaTimeoutMs });
  const readConfig = dependencies.loadConfig ?? loadConfig;
  const detectPs = dependencies.detectPowerShellHosts ?? detectPowerShellHosts;

  const [hostMcp, model] = await Promise.all([
    checkHostAndMcp({
      platform,
      runner,
      adapters: dependencies.adapters,
      env,
      cwd,
      nodePath: dependencies.nodePath,
      entryPath: dependencies.entryPath,
      rockyHome,
      mcpTimeoutMs,
      hostTimeoutMs,
    }),
    checkModelStatus(configPath, readConfig, ollama, ollamaTimeoutMs),
  ]);

  const shellHooks = checkShellHooks(platform.home, rockyHome, detectPs);
  const spool = checkSpoolState(rockyHome, spoolDir, nowMs);
  const repoCapture = checkRepoCapture(cwd, rockyHome, options.repo);

  const categories: DoctorCategoryReport[] = [
    hostMcp,
    shellHooks,
    spool,
    repoCapture,
    model,
  ];

  let pass = 0;
  let warn = 0;
  let fail = 0;
  for (const category of categories) {
    for (const check of category.checks) {
      if (check.status === "pass") pass += 1;
      else if (check.status === "warn") warn += 1;
      else fail += 1;
    }
  }

  return {
    version: PACKAGE_VERSION,
    readOnly: true,
    status: worstStatus(categories.map((c) => c.status)),
    summary: { pass, warn, fail },
    categories,
  };
}

export function formatDoctorReport(report: DoctorReport): string {
  const lines: string[] = [];
  lines.push(
    `rocky doctor (${report.status}): ${report.summary.pass} pass, ${report.summary.warn} warn, ${report.summary.fail} fail (read-only)`,
  );
  for (const category of report.categories) {
    lines.push("");
    lines.push(`${category.label} [${category.status}]`);
    for (const check of category.checks) {
      lines.push(`  [${check.status}] ${check.label}: ${check.summary}`);
      if (check.details !== undefined) {
        for (const item of check.details) {
          lines.push(`         ${item}`);
        }
      }
      if (check.status !== "pass" && check.remediation !== undefined) {
        lines.push(`         fix: ${check.remediation}`);
      }
    }
  }
  return lines.join("\n");
}

export async function doctorCommand(
  argv: readonly string[],
  dependencies: DoctorDependencies = {},
): Promise<number> {
  const options = parseDoctorArgs(argv);
  const report = await runDoctor(options, dependencies);
  const out = dependencies.out ?? ((line: string) => console.log(line));

  if (options.json) {
    out(JSON.stringify(report, null, 2));
  } else {
    say(`Doctor report: ${report.summary.pass} pass, ${report.summary.warn} warn, ${report.summary.fail} fail (read-only).`);
    for (const category of report.categories) {
      heading(`${category.label} [${category.status}]`);
      for (const check of category.checks) {
        detail(`[${check.status}] ${check.label}: ${check.summary}`);
        if (check.details !== undefined) {
          for (const item of check.details) {
            detail(`  ${item}`);
          }
        }
        if (check.status !== "pass" && check.remediation !== undefined) {
          detail(`  fix: ${check.remediation}`);
        }
      }
    }
  }

  return report.status === "fail" ? 1 : 0;
}
