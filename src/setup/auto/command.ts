/**
 * `rocky setup --auto <action> --json`: the prompt-free entry a desktop app
 * or daemon calls. It never reads stdin, prints exactly one JSON object to
 * stdout, and writes only under an approved consent record (except `remove`).
 */
import { closeSync, constants as fsConstants, existsSync, lstatSync, mkdirSync, openSync, statSync, unlinkSync } from "node:fs";
import { homedir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { NO_FOLLOW_FLAG } from "../../core/fs-safety.js";
import { proposeRuleEnabled, proposeRuleEnvOverride } from "../../core/mcp-write-input.js";
import { resolveRockyPaths } from "../../core/state-paths.js";
import { purgeRepoCapture, setRepoCapture } from "../../listening/consent.js";
import { readRepoDecision } from "../../listening/repo-consent-read.js";
import { defaultAgentHooksEntryPath } from "../agent-hooks.js";
import { CODEX_HOOK_TRUST_NOTICE } from "../codex-hooks.js";
import { resolveMcpRegistration } from "../registration.js";
import { detectClaudeLegacyHooks } from "./claude-settings.js";
import { legacyCodexMcpRemovalNotes } from "./codex-hooks.js";
import { AUTO_HARNESSES, detectHarnesses, validateConfigLocation, type DetectEnv } from "./detect.js";
import {
  applyAll,
  applyShellOnly,
  harnessAllowsNewTargets,
  inspectAll,
  refusalReports,
  removeAll,
  removeCardData,
  removeHarness,
  removeShellOnly,
  type AutoContext,
  type AutoResult,
} from "./engine.js";
import { listRepos } from "./repo-list.js";
import { createShellHookPort } from "./shell.js";
import {
  hookBinPath,
  readConsentRecord,
  writeConsentRecord,
  type ConsentRecord,
  type ConsentState,
  type AutoHarnessId,
} from "./state.js";

const JSON_FLAG = "--json";

type RepoAction = "status" | "allow" | "decline" | "revoke" | "purge";

type Parsed =
  | { kind: "plan" | "status" | "apply" | "remove"; label: string }
  | { kind: "consent"; decision: "approve" | "later"; label: string }
  | { kind: "harness"; harness: AutoHarnessId; enabled: boolean; label: string }
  | { kind: "shell"; enabled: boolean; label: string }
  | { kind: "propose-rule"; enabled: boolean; label: string }
  | { kind: "repo-list"; label: string }
  | { kind: "config-dir"; harness: AutoHarnessId; location: string; label: string }
  | { kind: "repo"; action: RepoAction; root: string; label: string };

function isHarnessId(value: string): value is AutoHarnessId {
  return (AUTO_HARNESSES as readonly string[]).includes(value);
}

function isRepoAction(value: string): value is RepoAction {
  return value === "status" || value === "allow" || value === "decline"
    || value === "revoke" || value === "purge";
}

/** `<action> [args...] --json`; anything else is a usage error. */
function parseAutoArgs(argv: readonly string[]): Parsed | undefined {
  if (argv.length < 2 || argv[argv.length - 1] !== JSON_FLAG) return undefined;
  const args = argv.slice(0, -1);
  const label = args.join(" ");
  const [first, second, third] = args;
  if (args.length === 1) {
    if (first === "plan" || first === "status" || first === "apply" || first === "remove") {
      return { kind: first, label };
    }
    return undefined;
  }
  if (first === "consent" && args.length === 2 && (second === "approve" || second === "later")) {
    return { kind: "consent", decision: second, label };
  }
  if (first === "harness" && args.length === 3 && isHarnessId(second) && (third === "on" || third === "off")) {
    return { kind: "harness", harness: second, enabled: third === "on", label };
  }
  if (first === "shell" && args.length === 2 && (second === "on" || second === "off")) {
    return { kind: "shell", enabled: second === "on", label };
  }
  if (first === "propose-rule" && args.length === 2 && (second === "on" || second === "off")) {
    return { kind: "propose-rule", enabled: second === "on", label };
  }
  if (first === "repo" && args.length === 2 && second === "list") {
    return { kind: "repo-list", label };
  }
  if (first === "config-dir" && args.length === 3 && isHarnessId(second)) {
    return { kind: "config-dir", harness: second, location: third, label };
  }
  if (first === "repo" && args.length === 3 && isRepoAction(second) && third.length > 0) {
    return { kind: "repo", action: second, root: third, label };
  }
  return undefined;
}

/** Every consent write keeps the scope fields a valid record carried. */
function consentRecord(
  record: ConsentRecord | undefined,
  state: ConsentState,
  at: number,
): ConsentRecord {
  return {
    v: 1,
    scope: 1,
    state,
    at,
    harness_off: record === undefined ? [] : [...record.harness_off],
    ...(record?.harness_on === undefined ? {} : { harness_on: [...record.harness_on] }),
    shell_hook: record?.shell_hook ?? true,
    config_dirs: record === undefined ? {} : { ...record.config_dirs },
  };
}

export async function runAutoCommand(
  argv: readonly string[],
  ctx: AutoContext,
  out: (json: string) => void,
): Promise<number> {
  const parsed = parseAutoArgs(argv);
  if (parsed === undefined) {
    out(JSON.stringify({ v: 1, error: "usage" }));
    return 2;
  }
  const read = readConsentRecord(ctx.rockyHome);
  const record = read.status === "valid" ? read.record : undefined;
  const initialEnvOverride = proposeRuleEnvOverride(ctx.detect.env);
  const result: AutoResult = {
    v: 1,
    action: parsed.label,
    consent: read.status === "valid" ? read.record.state : read.status === "invalid" ? "invalid" : "none",
    targets: [],
    notes: [],
    harness_off: record === undefined ? [] : [...record.harness_off],
    shell_hook: record?.shell_hook ?? true,
    propose_rule_enabled: proposeRuleEnabled(ctx.detect.env, ctx.rockyHome),
    ...(initialEnvOverride === undefined ? {} : { propose_rule_env_override: initialEnvOverride }),
    legacy_hooks: [],
  };

  try {
    await executeAction(parsed, ctx, result, record);
    syncScopeFields(ctx, result);
  } catch (error) {
    // A valid action owes the caller one result object even when a Rocky-home
    // write fails after a partial pass.
    result.notes.push(`internal error: ${error instanceof Error ? error.message : String(error)}`);
    syncScopeFields(ctx, result);
    out(JSON.stringify(result));
    return 1;
  }

  out(JSON.stringify(result));
  return 0;
}

/**
 * Build the context before the command runs. A failure here is still owed to
 * the caller as one result object, because a daemon parses stdout, not stderr.
 */
export async function runAutoSetup(
  argv: readonly string[],
  buildContext: () => AutoContext,
  out: (json: string) => void,
): Promise<number> {
  let ctx: AutoContext;
  try {
    ctx = buildContext();
  } catch (error) {
    out(JSON.stringify({
      v: 1,
      action: parseAutoArgs(argv)?.label ?? argv.filter((arg) => arg !== JSON_FLAG).join(" "),
      consent: "none",
      targets: [],
      harness_off: [],
      shell_hook: true,
      propose_rule_enabled: false,
      legacy_hooks: [],
      notes: [`internal error: ${error instanceof Error ? error.message : String(error)}`],
    }));
    return 1;
  }
  return runAutoCommand(argv, ctx, out);
}

/** Report the scope fields as the record stands after the action ran. */
function syncScopeFields(ctx: AutoContext, result: AutoResult): void {
  const read = readConsentRecord(ctx.rockyHome);
  const record = read.status === "valid" ? read.record : undefined;
  result.harness_off = [...(record?.harness_off ?? [])];
  if (result.action === "plan" || result.action === "status") {
    const planned = new Set(result.targets.map(({ harness }) => harness));
    const off = detectHarnesses(ctx.detect).map(({ id }) => id)
      .filter((id) => !harnessAllowsNewTargets(id, record) && !planned.has(id));
    result.harness_off = [...new Set([...result.harness_off, ...off])];
  }
  result.shell_hook = record?.shell_hook ?? true;
  result.propose_rule_enabled = proposeRuleEnabled(ctx.detect.env, ctx.rockyHome);
  const envOverride = proposeRuleEnvOverride(ctx.detect.env);
  if (envOverride === undefined) delete result.propose_rule_env_override;
  else result.propose_rule_env_override = envOverride;
  result.legacy_hooks = record?.harness_off.includes("claude-code")
    ? []
    : detectClaudeLegacyHooks(ctx, (record?.config_dirs["claude-code"] ?? []).map((entry) => entry.location));
}

function validateRockyHomeAncestors(rockyHome: string): { exists: boolean } {
  const chain: string[] = [];
  for (let current = resolve(rockyHome); ; current = dirname(current)) {
    chain.push(current);
    if (dirname(current) === current) break;
  }
  let missingStarted = false;
  let existingCount = 0;
  for (const dir of chain.reverse()) {
    const stat = lstatSync(dir, { throwIfNoEntry: false });
    if (stat === undefined) {
      if (existingCount === 0) throw new Error("Rocky home path must be a real directory");
      missingStarted = true;
      continue;
    }
    if (missingStarted || stat.isSymbolicLink() || !stat.isDirectory()) {
      throw new Error("Rocky home path must not traverse symbolic links");
    }
    existingCount += 1;
  }
  return { exists: !missingStarted };
}

function ensureRealDirectory(dir: string): void {
  const { exists } = validateRockyHomeAncestors(dir);
  if (exists) return;
  mkdirSync(dir, { recursive: true, mode: 0o700 });
  if (!validateRockyHomeAncestors(dir).exists) {
    throw new Error("Rocky home path must be a real directory");
  }
}

function removeRegularMarker(path: string, label: string): void {
  const stat = lstatSync(path, { throwIfNoEntry: false });
  if (stat === undefined) return;
  if (stat.isSymbolicLink() || !stat.isFile()) {
    throw new Error(`${label} must be a regular file`);
  }
  try {
    unlinkSync(path);
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code !== "ENOENT") throw error;
  }
}

function setProposeRuleMarker(rockyHome: string, enabled: boolean): void {
  const resolvedHome = resolve(rockyHome);
  const offMarker = join(resolvedHome, "propose-rule-off");
  const staleOnMarker = join(resolvedHome, "propose-rule-on");
  if (enabled) {
    const { exists } = validateRockyHomeAncestors(resolvedHome);
    if (!exists) return;
    removeRegularMarker(offMarker, "propose-rule-off");
    return;
  }
  ensureRealDirectory(resolvedHome);
  const existing = lstatSync(offMarker, { throwIfNoEntry: false });
  if (existing !== undefined) {
    if (existing.isSymbolicLink() || !existing.isFile()) {
      throw new Error("propose-rule-off must be a regular file");
    }
  } else {
    try {
      const fd = openSync(
        offMarker,
        fsConstants.O_CREAT | fsConstants.O_EXCL | fsConstants.O_WRONLY | NO_FOLLOW_FLAG,
        0o600,
      );
      closeSync(fd);
    } catch (error) {
      if ((error as NodeJS.ErrnoException).code !== "EEXIST") throw error;
      const raced = lstatSync(offMarker);
      if (raced.isSymbolicLink() || !raced.isFile()) {
        throw new Error("propose-rule-off must be a regular file");
      }
    }
  }
  removeRegularMarker(staleOnMarker, "propose-rule-on");
}

async function applyScope(ctx: AutoContext, result: AutoResult, record: ConsentRecord): Promise<void> {
  result.targets = await applyAll(ctx, record);
  if (result.targets.some((target) => target.harness === "codex" && target.kind === "desk-hooks"
    && (target.state === "written" || target.state === "ok"))) {
    result.notes.push(CODEX_HOOK_TRUST_NOTICE);
  }
}

async function executeAction(
  parsed: Parsed,
  ctx: AutoContext,
  result: AutoResult,
  record: ConsentRecord | undefined,
): Promise<void> {
  switch (parsed.kind) {
    case "plan":
    case "status":
      result.targets = inspectAll(ctx, record);
      break;
    case "apply":
      if (record?.state === "approved") await applyScope(ctx, result, record);
      else result.targets = refusalReports(inspectAll(ctx, record));
      break;
    case "remove": {
      // Record the decision first: a daemon re-applies while consent reads
      // approved, so a slow removal must not run under that state. Removal
      // itself is safe in any consent state.
      writeConsentRecord(ctx.rockyHome, consentRecord(record, "removed", ctx.now()));
      result.consent = "removed";
      result.notes.push(...legacyCodexMcpRemovalNotes(ctx, record));
      result.targets = await removeAll(ctx, record);
      const cardData = removeCardData(ctx.rockyHome);
      if (cardData.errors > 0) {
        result.cleanup_errors = cardData.errors;
        result.notes.push(
          cardData.errors === 1
            ? "1 card data entry could not be removed"
            : `${cardData.errors} card data entries could not be removed`,
        );
      }
      break;
    }
    case "consent":
      if (parsed.decision === "approve") {
        const next = consentRecord(record, "approved", ctx.now());
        writeConsentRecord(ctx.rockyHome, next);
        result.consent = "approved";
        await applyScope(ctx, result, next);
      } else {
        writeConsentRecord(ctx.rockyHome, consentRecord(record, "later", ctx.now()));
        result.consent = "later";
      }
      break;
    case "harness": {
      if (record?.state !== "approved") {
        result.targets = refusalReports(inspectAll(ctx, record));
        break;
      }
      if (parsed.enabled) {
        const next: ConsentRecord = {
          ...record,
          harness_off: record.harness_off.filter((harness) => harness !== parsed.harness),
          harness_on: [...new Set([...(record.harness_on ?? []), parsed.harness])],
        };
        writeConsentRecord(ctx.rockyHome, next);
        await applyScope(ctx, result, next);
      } else {
        const next: ConsentRecord = {
          ...record,
          harness_off: [...new Set([...record.harness_off, parsed.harness])],
          ...(record.harness_on === undefined ? {} : {
            harness_on: record.harness_on.filter((harness) => harness !== parsed.harness),
          }),
        };
        writeConsentRecord(ctx.rockyHome, next);
        if (parsed.harness === "codex") result.notes.push(...legacyCodexMcpRemovalNotes(ctx, next));
        result.targets = await removeHarness(ctx, next, parsed.harness);
      }
      break;
    }
    case "shell": {
      if (!parsed.enabled) {
        // Removal is safe in any consent state; the record only changes when one is valid.
        if (record !== undefined) writeConsentRecord(ctx.rockyHome, { ...record, shell_hook: false });
        result.targets = removeShellOnly(ctx);
        break;
      }
      if (record?.state !== "approved") {
        result.targets = refusalReports(inspectAll(ctx, record));
        break;
      }
      writeConsentRecord(ctx.rockyHome, { ...record, shell_hook: true });
      result.targets = applyShellOnly(ctx);
      break;
    }
    case "propose-rule":
      setProposeRuleMarker(ctx.rockyHome, parsed.enabled);
      break;
    case "repo-list":
      result.repos = listRepos(ctx.rockyHome);
      break;
    case "config-dir": {
      if (record?.state !== "approved") {
        result.targets = refusalReports(inspectAll(ctx, record));
        break;
      }
      const validated = validateConfigLocation(parsed.harness, parsed.location, ctx.detect);
      if (!validated.ok) {
        result.notes.push(validated.reason);
        result.targets = inspectAll(ctx, record);
        break;
      }
      const existing = record.config_dirs[parsed.harness] ?? [];
      const next: ConsentRecord = {
        ...record,
        config_dirs: {
          ...record.config_dirs,
          [parsed.harness]: [
            ...existing.filter((entry) => entry.location !== validated.location),
            { location: validated.location, last_seen: ctx.now() },
          ],
        },
      };
      writeConsentRecord(ctx.rockyHome, next);
      if (!detectHarnesses(ctx.detect).some((harness) => harness.id === parsed.harness)) {
        // The location is valid and kept for later, but this run cannot write
        // anything for a harness detection does not report.
        result.notes.push(`harness not detected: ${parsed.harness}`);
      }
      await applyScope(ctx, result, next);
      break;
    }
    case "repo": {
      const before = readRepoDecision(parsed.root, ctx.rockyHome);
      if (parsed.action === "purge") {
        // The store is per worktree, so purge names the path it was given.
        const purged = purgeRepoCapture(
          parsed.root,
          { yes: true, actor: "desk", onRevoke: "decline" },
          ctx.rockyHome,
        );
        if (!purged.ok) result.notes.push(purged.reason ?? "purge failed");
      } else if (parsed.action !== "status") {
        // Revoke and decline act on the path the desk named, so a worktree
        // store is cleared even when its own key, not the main key, is set.
        const changed = setRepoCapture(
          parsed.action === "allow" ? before.main : parsed.root,
          parsed.action === "allow",
          { yes: true, actor: "desk", onRevoke: "decline" },
          ctx.rockyHome,
        );
        if (!changed.ok) result.notes.push(changed.reason ?? "repo action failed");
      }
      result.repo = readRepoDecision(parsed.root, ctx.rockyHome);
      break;
    }
  }
}

/** The desk hook binary is usable only as a regular file; a symlink is not one. */
export function deskHookBinFor(rockyHome: string, platform: NodeJS.Platform): string | undefined {
  const bin = hookBinPath(rockyHome, platform);
  try {
    return lstatSync(bin).isFile() ? bin : undefined;
  } catch {
    return undefined;
  }
}

export function defaultAutoContext(): AutoContext {
  const rockyHome = resolveRockyPaths().home;
  const home = homedir();
  const entryPath = defaultAgentHooksEntryPath();
  const detect: DetectEnv = {
    home,
    env: process.env,
    platform: process.platform,
    appData: process.env.APPDATA,
    fileExists: existsSync,
    isFile: (path) => {
      try {
        return statSync(path).isFile();
      } catch {
        return false;
      }
    },
  };
  const deskHookBin = deskHookBinFor(rockyHome, process.platform);
  return {
    rockyHome,
    detect,
    paths: deskHookBin === undefined
      ? { nodePath: process.execPath, entryPath }
      : { nodePath: process.execPath, entryPath, deskHookBin },
    registration: resolveMcpRegistration({
      exposure: "sanitized",
      nodePath: process.execPath,
      entryPath,
      rockyHome,
      home,
      env: process.env,
      fileExists: existsSync,
    }),
    shell: createShellHookPort(),
    now: () => Date.now(),
  };
}
