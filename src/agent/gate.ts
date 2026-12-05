/**
 * Advisory PreToolUse dispatcher — `rocky hook gate-event`.
 *
 * A Claude Code PreToolUse hook calls this once per tool call. It runs
 * deterministic, local advisory checks for prompt clarity and failure cycles
 * (against `<ROCKY_HOME>/gate-state/<session>.cycles.json`). Fix-touch checks
 * the derived cache for edits between failing and passing runs when enabled
 * by `<ROCKY_HOME>/fixtouch-on`. A fresh repo invariant from
 * `.rocky/invariants.md` guarding the edited file is pushed once per
 * (session, file) unless `ROCKY_INVARIANT_GATE=off`.
 * The hook returns `{}` when silent or one `additionalContext` advisory.
 *
 * Hard rule: `gateEvent` NEVER throws, NEVER denies an edit, and NEVER
 * returns a non-zero exit code. Unparseable stdin, an unrecognized vendor
 * or tool, or a missing file path or session id print `{}` and exit 0.
 * Corrupt or stale cycle state reads as a fresh session, and a failed
 * cycle-state save keeps only the cycle note silent, so a prompt-clarity
 * note can still print.
 */

import { randomBytes } from "node:crypto";
import {
  closeSync, fstatSync, lstatSync, mkdirSync, openSync, renameSync, unlinkSync, writeFileSync, type BigIntStats,
} from "node:fs";
import { dirname, isAbsolute, join, relative, resolve } from "node:path";
import { sanitizeSessionId } from "../core/agent-session.js";
import { clarityNudgeLine } from "../core/prompt-clarity.js";
import {
  countCycleClusters,
  cycleClusterLine,
  cycleNudgeLine,
  loadCycleState,
  observeFailureCycle,
  saveCycleState,
} from "../core/failure-cycle.js";
import { fingerprint } from "../core/fingerprint.js";
import {
  FIXTOUCH_CMD_MAX, FIXTOUCH_PATH_MAX, FIXTOUCH_SIGNATURE_MAX,
  fileGitRoot, findFixTouchEntry, fixTouchCachePath, fixTouchEnabled,
  fixTouchPathKey, readFixTouchCache, readFixTouchFile, rootKey, sanitizeField,
} from "../core/fixtouch-cache.js";
import { sameFilesystemIdentity } from "../core/fs-safety.js";
import { evaluateInvariantWitnessDrift, type CachedFileRead } from "../core/anchor-status.js";
import { loadRepoInvariants, matchesGlob, repoRelativePath } from "../core/invariants.js";
import { resolveRockyPaths } from "../core/state-paths.js";
import { logHookError } from "../commands/agent-hook.js";

export { sanitizeSessionId };

const GATED_TOOLS: ReadonlySet<string> = new Set(["Edit", "Write", "MultiEdit"]);
/** Known PreToolUse payload shapes accepted by `gate-event`. */
const KNOWN_GATE_VENDORS: ReadonlySet<string> = new Set(["claude-code", "generic"]);
const EXPLICIT_FINGERPRINT = /^[0-9a-f]{16}$/u;
const MAX_GATE_STDOUT_BYTES = 1024;
const MAX_GATE_SHOWN_KEYS = 256;
// Allows all 256 keys even when cache roots and paths need JSON escapes.
const MAX_GATE_STATE_BYTES = 2 * 1024 * 1024;
const GATE_STATE_STALE_LOCK_MS = 5_000;
/** UTF-8 byte budget of one pushed repo invariant, before the `rocky: ` prefix. */
export const MAX_INVARIANT_PUSH_BYTES = 240;

export interface GateInput {
  vendor: string;
  toolName: string;
  filePath?: string;
  sessionKey: string;
  cwd: string;
  /** Optional rationale draft carried by the hook payload for the clarity advisory. */
  rationale?: string;
  /**
   * Optional failure fingerprint carried by the hook payload (explicit
   * 16-hex `fingerprint`, or derived from `stderr`/`cmd`/`exitCode` via
   * `fingerprint()`). Feeds the failure-cycle advisory.
   */
  fingerprint?: string;
}

type PlainRecord = Record<string, unknown>;

function isPlainRecord(value: unknown): value is PlainRecord {
  if (typeof value !== "object" || value === null || Array.isArray(value)) return false;
  const prototype = Object.getPrototypeOf(value);
  return prototype === Object.prototype || prototype === null;
}

function readFailureFingerprint(raw: PlainRecord): string | undefined {
  try {
    const explicit = raw.fingerprint;
    if (typeof explicit === "string" && EXPLICIT_FINGERPRINT.test(explicit)) return explicit;
    const stderr = raw.stderr;
    if (typeof stderr !== "string") return undefined;
    const cmd = raw.cmd ?? raw.command;
    const exitCode = raw.exitCode;
    return fingerprint(
      stderr,
      typeof cmd === "string" ? cmd : "",
      typeof exitCode === "number" && Number.isSafeInteger(exitCode) ? exitCode : 1,
    );
  } catch {
    return undefined;
  }
}

/**
 * Advisory clarity check for an optional rationale draft. Never throws;
 * returns `""` when silent (absent rationale, clear draft, or
 * `ROCKY_CLARITY_ADVISORY=off`).
 */
export function clarityNudge(input: GateInput, env: NodeJS.ProcessEnv): string {
  try {
    if (env.ROCKY_CLARITY_ADVISORY === "off") return "";
    if (input.rationale === undefined) return "";
    return clarityNudgeLine(input.rationale) ?? "";
  } catch {
    return "";
  }
}

/**
 * Advisory failure-cycle check. Records one observation into
 * `<ROCKY_HOME>/gate-state/<sessionKey>.cycles.json` when both `fingerprint`
 * and `rationale` are present, and returns the nudge line (plus
 * `cycleClusterLine` when 2 or more clusters exist) or `""` when silent or
 * opted out via `ROCKY_CYCLE_ADVISORY=off`. Never throws.
 */
export function cycleNudge(input: GateInput, env: NodeJS.ProcessEnv): string {
  try {
    if (env.ROCKY_CYCLE_ADVISORY === "off") return "";
    if (input.fingerprint === undefined || input.rationale === undefined) return "";
    const paths = resolveRockyPaths();
    const stateFile = join(paths.home, "gate-state", `${input.sessionKey}.cycles.json`);
    const state = loadCycleState(stateFile, Date.now());
    const observation = observeFailureCycle(state, input.fingerprint, input.rationale);
    if (!saveCycleState(stateFile, state)) return "";
    const line = cycleNudgeLine(observation.cycle);
    if (line === undefined) return "";
    const clusters = countCycleClusters(state);
    return clusters >= 2 ? `${line} ${cycleClusterLine(clusters)}` : line;
  } catch {
    return "";
  }
}

function readShownGateKeys(stateFile: string): string[] | undefined {
  const text = readFixTouchFile(stateFile, MAX_GATE_STATE_BYTES);
  if (text === null) return [];
  if (text === undefined) return undefined;
  const shown: unknown = JSON.parse(text);
  return Array.isArray(shown) && shown.every((key) => typeof key === "string")
    ? shown.slice(-MAX_GATE_SHOWN_KEYS)
    : undefined;
}

function acquireGateStateLock(lockFile: string): number | undefined {
  try {
    return openSync(lockFile, "wx", 0o600);
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code !== "EEXIST") throw error;
  }

  const existing = lstatSync(lockFile, { bigint: true, throwIfNoEntry: false });
  if (existing !== undefined) {
    if (!existing.isFile() || Date.now() - Number(existing.mtimeMs) <= GATE_STATE_STALE_LOCK_MS) return undefined;
    // Another process may have replaced the stale lock since it was observed.
    const current = lstatSync(lockFile, { bigint: true, throwIfNoEntry: false });
    if (current !== undefined) {
      if (!sameFilesystemIdentity(existing, current) || existing.mtimeNs !== current.mtimeNs) return undefined;
      try {
        unlinkSync(lockFile);
      } catch (error) {
        if ((error as NodeJS.ErrnoException).code !== "ENOENT") throw error;
      }
    }
  }
  return openSync(lockFile, "wx", 0o600);
}

function markGateKeyShown(stateFile: string, key: string): boolean {
  const lockFile = `${stateFile}.lock`;
  let lockFd: number | undefined;
  let lock: BigIntStats | undefined;
  let temp: string | undefined;
  try {
    const parent = dirname(stateFile);
    mkdirSync(parent, { recursive: true, mode: 0o700 });
    const directory = lstatSync(parent, { bigint: true });
    if (!directory.isDirectory() || directory.isSymbolicLink()) return false;
    lockFd = acquireGateStateLock(lockFile);
    if (lockFd === undefined) return false;
    lock = fstatSync(lockFd, { bigint: true });
    const shown = readShownGateKeys(stateFile);
    if (shown === undefined || shown.includes(key)) return false;
    const next = [...shown, key].slice(-MAX_GATE_SHOWN_KEYS);
    const tempPath = `${stateFile}.${process.pid}.${randomBytes(4).toString("hex")}.tmp`;
    const fd = openSync(tempPath, "wx", 0o600);
    temp = tempPath;
    try {
      writeFileSync(fd, JSON.stringify(next), "utf8");
    } finally {
      closeSync(fd);
    }
    const current = lstatSync(lockFile, { bigint: true, throwIfNoEntry: false });
    if (!sameFilesystemIdentity(lock, current) ||
        !sameFilesystemIdentity(directory, lstatSync(parent, { bigint: true }))) return false;
    renameSync(tempPath, stateFile);
    temp = undefined;
    return true;
  } catch {
    return false;
  } finally {
    if (temp !== undefined) {
      try { unlinkSync(temp); } catch { /* Best effort after an unsuccessful update. */ }
    }
    if (lockFd !== undefined) {
      try {
        const current = lstatSync(lockFile, { bigint: true, throwIfNoEntry: false });
        if (sameFilesystemIdentity(lock, current)) unlinkSync(lockFile);
      } catch { /* Best-effort cleanup. */ }
      try { closeSync(lockFd); } catch { /* Best-effort cleanup. */ }
    }
  }
}

function fixTouchNote(
  input: GateInput, env: NodeJS.ProcessEnv, now: number,
): { text: string; markShown: () => boolean } | undefined {
  try {
    const { home } = resolveRockyPaths(env);
    if (!fixTouchEnabled(home)) return undefined;
    if (!GATED_TOOLS.has(input.toolName)) return undefined;
    const { filePath, cwd, sessionKey } = input;
    if (filePath === undefined) return undefined;
    const abs = isAbsolute(filePath) ? filePath : resolve(cwd || process.cwd(), filePath);
    const root = fileGitRoot(abs) ?? (cwd ? resolve(cwd) : undefined);
    if (root === undefined) return undefined;
    const rel = relative(root, abs).replaceAll("\\", "/");
    if (!rel || rel.startsWith("..") || isAbsolute(rel)) return undefined;

    const cache = readFixTouchCache(fixTouchCachePath(home), now);
    const entry = findFixTouchEntry(cache, root, rel, process.platform);
    if (entry === undefined) return undefined;
    const date = new Date(entry.ts).toISOString().slice(0, 10);
    if (!/^\d{4}-\d{2}-\d{2}$/u.test(date)) return undefined;
    const key = `${rootKey(root, process.platform)}\n${fixTouchPathKey(rel, process.platform)}`;
    const stateFile = join(home, "gate-state", `${sessionKey}.fixtouch.json`);
    const shown = readShownGateKeys(stateFile);
    if (shown === undefined || shown.includes(key)) return undefined;

    const path = sanitizeField(rel, FIXTOUCH_PATH_MAX);
    const cmd = sanitizeField(entry.cmd, FIXTOUCH_CMD_MAX);
    const signature = sanitizeField(entry.signature, FIXTOUCH_SIGNATURE_MAX);
    const text = `Earlier record for ${path}: edited between a failing and a passing run of ${cmd} (${date}, error "${signature}"). Rocky records order, not cause.`;
    return { text, markShown: () => markGateKeyShown(stateFile, key) };
  } catch {
    return undefined;
  }
}

/** `text` cut to at most `max` UTF-8 bytes at a code-point boundary, ending in `...` when cut. */
function clipUtf8(text: string, max: number): string {
  if (Buffer.byteLength(text, "utf8") <= max) return text;
  let out = "";
  let bytes = 3;
  for (const char of text) {
    const size = Buffer.byteLength(char, "utf8");
    if (bytes + size > max) break;
    out += char;
    bytes += size;
  }
  return `${out}...`;
}

/**
 * Asymmetric push: only Tier 0 `.rocky/invariants.md` rules reach an edit,
 * and only when a `Guarded by` glob matches the edited file and its witness
 * check is not drifted. Reads that one file through `node:fs` (no `git`
 * process) and never `memory.jsonl`, so human, test-anchored, and candidate
 * reasons stay pull-only. Shown once per (session, file). Never throws.
 */
function repoInvariantNote(
  input: GateInput, env: NodeJS.ProcessEnv,
): { text: string; markShown: () => boolean } | undefined {
  try {
    if (env.ROCKY_INVARIANT_GATE === "off") return undefined;
    if (!GATED_TOOLS.has(input.toolName)) return undefined;
    const { filePath, sessionKey } = input;
    if (filePath === undefined) return undefined;
    const cwd = input.cwd || process.cwd();
    const abs = resolve(cwd, filePath);
    const repo = loadRepoInvariants(dirname(abs));
    if (repo === undefined || repo.notes.length === 0) return undefined;
    const rel = repoRelativePath(repo.root, cwd, abs);
    if (rel === undefined) return undefined;

    const fileCache = new Map<string, CachedFileRead>();
    // Policy: first live match only; one invariant per (session, file) keeps the push inside its budget.
    const note = repo.notes.find((candidate) =>
      candidate.guardedBy.some((glob) => matchesGlob(glob, rel)) &&
      evaluateInvariantWitnessDrift(candidate, rel, repo.root, fileCache).status !== "drifted");
    if (note === undefined) return undefined;

    const { home } = resolveRockyPaths(env);
    const key = `${rootKey(repo.root, process.platform)}\n${fixTouchPathKey(rel, process.platform)}`;
    const stateFile = join(home, "gate-state", `${sessionKey}.invariants.json`);
    const shown = readShownGateKeys(stateFile);
    if (shown === undefined || shown.includes(key)) return undefined;

    const idPart = note.id ? ` (${note.id})` : "";
    const raw = `Repo invariant${idPart}: ${note.invariant}`;
    // Sanitize and trim the whole line before any cut: a pre-cut followed by
    // trim could shrink a cut text back under budget and lose its `...`.
    // The line is already bounded by MAX_INVARIANTS_BYTES; clipUtf8 enforces the push budget.
    const text = clipUtf8(sanitizeField(raw, Number.MAX_SAFE_INTEGER).trim(), MAX_INVARIANT_PUSH_BYTES);
    return { text, markShown: () => markGateKeyShown(stateFile, key) };
  } catch {
    return undefined;
  }
}

function silent(): string {
  return "{}";
}

function advise(text: string): string {
  return JSON.stringify({
    hookSpecificOutput: {
      hookEventName: "PreToolUse",
      additionalContext: `rocky: ${text}`,
    },
  });
}

function extractFilePath(toolInput: unknown): string | undefined {
  if (!isPlainRecord(toolInput)) return undefined;
  const filePath = toolInput.file_path;
  if (typeof filePath === "string" && filePath.length > 0) return filePath;
  const altPath = toolInput.path;
  return typeof altPath === "string" && altPath.length > 0 ? altPath : undefined;
}

function logGateNote(message: string): void {
  try {
    logHookError(message);
  } catch {
    // logHookError is already a fail-open sink; a throw here still must not escape.
  }
}

function dispatch(vendor: string, stdinJson: string): string {
  if (!KNOWN_GATE_VENDORS.has(vendor)) {
    logGateNote(`gate-event: unknown vendor "${vendor}", ignoring`);
    return silent();
  }
  let raw: unknown;
  try {
    raw = JSON.parse(stdinJson);
  } catch {
    return silent();
  }
  if (!isPlainRecord(raw)) return silent();

  const toolName = typeof raw.tool_name === "string" ? raw.tool_name : "";
  if (vendor === "generic" ? toolName.length === 0 : !GATED_TOOLS.has(toolName)) return silent();

  const filePath = extractFilePath(raw.tool_input);
  if (filePath === undefined) return silent();

  const sessionKey = sanitizeSessionId(raw.session_id);
  if (sessionKey === undefined) {
    logGateNote("gate-event: session_id missing or unsafe, ignoring without gate-state");
    return silent();
  }

  const cwd = typeof raw.cwd === "string" ? raw.cwd : "";
  const rationale = typeof raw.rationale === "string" && raw.rationale.length > 0 ? raw.rationale : undefined;
  const failureFingerprint = readFailureFingerprint(raw);
  const input: GateInput = {
    vendor, toolName, filePath, sessionKey, cwd,
    ...(rationale === undefined ? {} : { rationale }),
    ...(failureFingerprint === undefined ? {} : { fingerprint: failureFingerprint }),
  };

  const parts = [clarityNudge(input, process.env), cycleNudge(input, process.env)].filter((s) => s.length > 0);
  // Each optional note joins only if the whole stdout stays inside the ceiling
  // and its once-per-session mark lands; otherwise it stays silent.
  for (const note of [repoInvariantNote(input, process.env), fixTouchNote(input, process.env, Date.now())]) {
    if (note === undefined) continue;
    if (Buffer.byteLength(advise([...parts, note.text].join(" ")), "utf8") > MAX_GATE_STDOUT_BYTES) continue;
    if (note.markShown()) parts.push(note.text);
  }
  return parts.length === 0 ? silent() : advise(parts.join(" "));
}

/** Never throws, never denies, never returns a non-zero exit code. */
export function gateEvent(vendor: string, stdinJson: string): { stdout: string; exitCode: 0 } {
  try {
    return { stdout: dispatch(vendor, stdinJson), exitCode: 0 };
  } catch {
    return { stdout: silent(), exitCode: 0 };
  }
}
