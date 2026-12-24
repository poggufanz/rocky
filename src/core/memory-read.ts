import {
  closeSync,
  constants,
  fstatSync,
  lstatSync,
  openSync,
  readSync,
  type BigIntStats,
} from "node:fs";
import { Buffer } from "node:buffer";
import { createHash } from "node:crypto";
import { resolveRockyPaths } from "./state-paths.js";
import { commandIdentity, type FingerprintAlgorithmVersion } from "./fingerprint.js";
import { NO_BLOCK_FLAG, NO_FOLLOW_FLAG, regularDescriptorSafe, sameFilesystemIdentity } from "./fs-safety.js";

export type FailureOrigin = "run" | "hook" | "watch" | "agent";

export interface AgentStamp {
  vendor: "claude-code" | "codex" | "gemini-cli" | "cursor" | "copilot-cli" | "vscode" | "opencode" | "pi" | "omp" | "generic";
  session: string;
  agentId?: string;
  toolUseId?: string;
}

const GEMINI_LIFECYCLE_PHASES = ["SessionStart", "UserPromptSubmit", "PreToolUse", "Stop", "SessionEnd"] as const;

export interface GeminiLifecycleRecord {
  v: 1;
  kind: "lifecycle";
  id: string;
  ts: number;
  agent: "gemini-cli";
  sessionId: string;
  phase: typeof GEMINI_LIFECYCLE_PHASES[number];
}

export function isHookLifecyclePhase(value: unknown): value is GeminiLifecycleRecord["phase"] {
  return GEMINI_LIFECYCLE_PHASES.some((phase) => phase === value);
}

export interface FailureRecord {
  kind: "failure";
  id: string;
  ts: number;
  cwd: string;
  cmd: string;
  exitCode: number;
  fingerprint: string;
  /** Absent means a pre-v2 record; v1 is retained for explicit migrations. */
  fingerprintV?: FingerprintAlgorithmVersion;
  signature: string[];
  excerpt: string;
  origin?: FailureOrigin;
  agent?: AgentStamp;
  resolvedBy?: string;
  commandIdentity?: string;
  identityV?: 1;
  identityReliable?: boolean;
  platform?: NodeJS.Platform;
}

/** Basis values a current writer may emit. `sequence` is read/ranked only; no writer emits it yet. */
export type KnownLinkBasis = "identity" | "signature" | "program" | "sequence";
/** Durable evidence may carry a basis older/newer than this reader's known set; keep it readable. */
export type LinkBasis = string;
export type LinkConfidence = "confirmed" | "possible";
export interface FixLink { id: string; basis: LinkBasis; confidence?: LinkConfidence }

const LINK_BASIS_RANK: ReadonlyMap<KnownLinkBasis, number> = new Map([
  ["identity", 0],
  ["signature", 1],
  ["program", 2],
  ["sequence", 3],
]);

const CONFIRMABLE_LINK_BASES: ReadonlySet<KnownLinkBasis> = new Set(["identity", "signature"]);

/** Display/ranking order: identity 0, signature 1, program 2, sequence 3, unknown 4. */
export function linkBasisRank(basis: string): number {
  return LINK_BASIS_RANK.get(basis as KnownLinkBasis) ?? 4;
}

/** Only `identity` and `signature` may ever back a confirmed presentation. */
export function isConfirmableLinkBasis(basis: string): boolean {
  return CONFIRMABLE_LINK_BASES.has(basis as KnownLinkBasis);
}

const LINK_BASIS_CONTROL_CHARS = /[\u0000-\u001f\u007f-\u009f]/u;

/**
 * One rule shared by every reader that decides whether a link's `basis` is
 * acceptable: durable memory (`parseFixLinks` below), MCP `fetch_record`
 * (`safeProviderFixRecord`), and MCP projection (`projectFixRecord`). A
 * bounded-but-unrecognized basis (non-empty, no control characters, at most
 * `MAX_RECORD_ITEM_CHARS`) must never be dropped by any of the three; only a
 * genuinely malformed basis fails this check.
 */
export function isBoundedLinkBasis(value: unknown): value is string {
  return typeof value === "string" && value.length > 0 && value.length <= MAX_RECORD_ITEM_CHARS
    && !LINK_BASIS_CONTROL_CHARS.test(value);
}

export interface FixRecord {
  kind: "fix";
  id: string;
  ts: number;
  cwd: string;
  cmd: string;
  failureIds: string[];
  candidateFailureIds?: string[];
  links?: FixLink[];
  agent?: AgentStamp;
  commandIdentity?: string;
  identityV?: 1;
  identityReliable?: boolean;
  platform?: NodeJS.Platform;
}

export interface AssociationRecord {
  kind: "association";
  id: string;
  ts: number;
  cwd: string;
  cmd: string;
  candidateFailureIds: string[];
  links: FixLink[];
  agent?: AgentStamp;
  commandIdentity?: string;
  identityV?: 1;
  identityReliable?: boolean;
  platform?: NodeJS.Platform;
}

export interface NoteRecord {
  kind: "note";
  id: string;
  ts: number;
  cwd: string;
  cmd: string;
  file: string;
  line: number;
  subject: string;
  answer: string;
}

export interface BriefRunRecord {
  v: 1;
  kind: "brief_run";
  id: string;
  ts: number;
  cwd: string;
  sinceTs: number;
  commits: number;
  files: number;
}

export interface InvariantTouchRecord {
  v: 1;
  kind: "invariant_touch";
  id: string;
  ts: number;
  cwd: string;
  invariant: string;
  path: string;
}

export type GuardOutcome = "cancelled" | "proceeded";

export interface GuardRecord {
  v: 1;
  kind: "guard";
  id: string;
  ts: number;
  cwd: string;
  cmd: string;
  rule: string;
  outcome: GuardOutcome;
}

export type RationaleFidelity = "raw" | "summary" | "none";
export type KnownRationaleSource =
  | "log-thinking" | "log-response" | "notify" | "human" | "mcp"
  | "propose" | "retire" | "accept" | "supersede" | "promote";
export type RationaleSource = KnownRationaleSource | string;
export const RATIONALE_SOURCE_PATTERN = /^[a-z][a-z-]{0,31}$/u;
export const MAX_EXPECTED_COMMAND_CODE_POINTS = 200;

const KNOWN_RATIONALE_SOURCES: ReadonlySet<string> = new Set<KnownRationaleSource>([
  "log-thinking",
  "log-response",
  "notify",
  "human",
  "mcp",
  "propose",
  "retire",
  "accept",
  "supersede",
  "promote",
]);

export function isKnownRationaleSource(source: string): source is KnownRationaleSource {
  return KNOWN_RATIONALE_SOURCES.has(source);
}

/** Sources that act on another rationale record (named by `target`) rather than state a new reason. */
export const LIFECYCLE_RATIONALE_SOURCES: ReadonlySet<string> = new Set<KnownRationaleSource>([
  "retire",
  "accept",
  "supersede",
  "promote",
]);

export function isLifecycleRationaleSource(source: string): boolean {
  return LIFECYCLE_RATIONALE_SOURCES.has(source);
}

/** Bounds for the optional rationale `files` list (notify lane `--files`). */
export const MAX_RATIONALE_FILES = 8;
export const MAX_RATIONALE_FILE_CHARS = 512;

export interface RationalePointer { logPath?: string; sessionId?: string; turnRef?: string }
export interface RationaleLinks { tripleId?: string; fixId?: string; failureId?: string }
export const MAX_GIT_SNAPSHOT_CHARS = 8 * 1024;
export const MAX_GIT_SNAPSHOT_PRE_REDACT_CHARS = 64 * 1024;
export interface GitAnchor {
  base?: string;
  dirty?: boolean;
  snapshot?: string;
}
export const MAX_RATIONALE_CITATIONS = 3;
export const MAX_WITNESS_TOKENS = 6;
export const MAX_WITNESS_TOKEN_CHARS = 80;
export const MAX_CLAIM_SYMBOLS = 8;
export const HEX_32_PATTERN = /^[0-9a-f]{32}$/u;
export const SAFE_ID_PATTERN = /^[A-Za-z0-9._:-]{1,128}$/u;
/** A file the rationale covers, pinned by content digest (sha256, first 32 hex chars). */
export interface RationaleFileAnchor { path: string; digest: string }
/** Compact structural witness for a cited predicate (operators and literals only, never quoted code). */
export interface PredicateSignature {
  operators: string[];
  constants: string[];
  negated: boolean;
  polarity: "positive" | "negative";
  boundary?: string;
  divisibility?: string;
  equality?: string;
}
/** A pointer into code: never the quoted source, only its hash, line span, and short witness tokens. */
export interface CodeCitation {
  path: string;
  lineStart?: number;
  lineEnd?: number;
  snippetHash: string;
  witnessTokens: string[];
  predicate?: PredicateSignature;
}

/** Repo-relative, non-empty, bounded, no `..` segment, no absolute or drive-rooted path, no controls. */
export function isSafeRepoRelativePath(path: unknown): path is string {
  if (typeof path !== "string" || path.length === 0 || path.length > MAX_RATIONALE_FILE_CHARS) return false;
  if (/[\u0000-\u001f\u007f-\u009f]/u.test(path)) return false;
  if (path.startsWith("/") || path.startsWith("\\") || /^[A-Za-z]:/u.test(path)) return false;
  return !path.split(/[\\/]/u).includes("..");
}

function isPositiveSafeInteger(value: unknown): value is number {
  return typeof value === "number" && Number.isSafeInteger(value) && value > 0;
}

/** Field-level fail-soft: a malformed list is reported `corrupt` instead of rejecting the record. */
export function parseRationaleAnchors(raw: unknown): { value?: RationaleFileAnchor[]; corrupt: boolean } {
  if (raw === undefined) return { corrupt: false };
  if (!Array.isArray(raw) || raw.length === 0 || raw.length > MAX_RATIONALE_FILES) return { corrupt: true };
  const value: RationaleFileAnchor[] = [];
  for (const item of raw) {
    const entry = objectValue(item);
    if (!entry || !isSafeRepoRelativePath(entry.path) ||
        typeof entry.digest !== "string" || !HEX_32_PATTERN.test(entry.digest)) return { corrupt: true };
    value.push({ path: entry.path, digest: entry.digest });
  }
  return { value, corrupt: false };
}

export function parseRationaleCitations(raw: unknown): { value?: CodeCitation[]; corrupt: boolean } {
  if (raw === undefined) return { corrupt: false };
  if (!Array.isArray(raw) || raw.length === 0 || raw.length > MAX_RATIONALE_CITATIONS) return { corrupt: true };
  const value: CodeCitation[] = [];
  for (const item of raw) {
    const entry = objectValue(item);
    if (!entry || !isSafeRepoRelativePath(entry.path) ||
        typeof entry.snippetHash !== "string" || !HEX_32_PATTERN.test(entry.snippetHash) ||
        (entry.lineStart !== undefined && !isPositiveSafeInteger(entry.lineStart)) ||
        (entry.lineEnd !== undefined && !isPositiveSafeInteger(entry.lineEnd)) ||
        !Array.isArray(entry.witnessTokens) || entry.witnessTokens.length > MAX_WITNESS_TOKENS ||
        entry.witnessTokens.some((t) => typeof t !== "string" || t.length === 0 || t.length > MAX_WITNESS_TOKEN_CHARS)) {
      return { corrupt: true };
    }
    let predicate: PredicateSignature | undefined;
    if (entry.predicate !== undefined) {
      const p = objectValue(entry.predicate);
      const bounded = (v: unknown): v is string[] =>
        Array.isArray(v) && v.length <= 8 && v.every((x) => typeof x === "string" && x.length > 0 && x.length <= 24);
      if (
        !p || !bounded(p.operators) || !bounded(p.constants) || typeof p.negated !== "boolean" ||
        (p.polarity !== "positive" && p.polarity !== "negative") ||
        (p.boundary !== undefined && (typeof p.boundary !== "string" || p.boundary.length > 24)) ||
        (p.divisibility !== undefined && (typeof p.divisibility !== "string" || p.divisibility.length > 24)) ||
        (p.equality !== undefined && (typeof p.equality !== "string" || p.equality.length > 24))
      ) {
        return { corrupt: true };
      }
      predicate = {
        operators: [...p.operators],
        constants: [...p.constants],
        negated: p.negated,
        polarity: p.polarity,
        ...(p.boundary === undefined ? {} : { boundary: p.boundary }),
        ...(p.divisibility === undefined ? {} : { divisibility: p.divisibility }),
        ...(p.equality === undefined ? {} : { equality: p.equality }),
      };
    }
    value.push({
      path: entry.path,
      ...(entry.lineStart === undefined ? {} : { lineStart: entry.lineStart }),
      ...(entry.lineEnd === undefined ? {} : { lineEnd: entry.lineEnd }),
      snippetHash: entry.snippetHash,
      witnessTokens: entry.witnessTokens as string[],
      ...(predicate === undefined ? {} : { predicate }),
    });
  }
  return { value, corrupt: false };
}

export function parseClaimSymbols(raw: unknown): { value?: string[]; corrupt: boolean } {
  if (raw === undefined) return { corrupt: false };
  if (!Array.isArray(raw) || raw.length === 0 || raw.length > MAX_CLAIM_SYMBOLS) return { corrupt: true };
  const value: string[] = [];
  for (const item of raw) {
    if (typeof item !== "string" || item.length === 0 || item.length > MAX_WITNESS_TOKEN_CHARS ||
        !/^[A-Za-z_$][\w$]*$/u.test(item)) {
      return { corrupt: true };
    }
    value.push(item);
  }
  return { value, corrupt: false };
}

function parseSafeId(raw: unknown): string | undefined {
  return typeof raw === "string" && SAFE_ID_PATTERN.test(raw) ? raw : undefined;
}

export interface RationaleRecord {
  kind: "rationale"; id: string; ts: number; v: 1;
  cwd: string;
  agent: "claude-code" | "codex" | "dsh" | "generic" | "human";
  rationale_fidelity: RationaleFidelity;
  source: RationaleSource;
  excerpt: string;
  expectedCommand?: string;
  pointer?: RationalePointer;
  links?: RationaleLinks;
  /** Bounded file paths this stated reason covers (notify lane `--files`). */
  files?: string[];
  git?: GitAnchor;
  anchors?: RationaleFileAnchor[];
  citations?: CodeCitation[];
  /** Specific code symbols named in `excerpt` that existed in cited files at write time. */
  claimSymbols?: string[];
  /** Lifecycle sources: id of the rationale record acted on. */
  target?: string;
  supersededBy?: string;
  invariantHash?: string;
  proposedSupersedes?: string;
  /** In-memory parser flag: stored anchors/citations were malformed and dropped. Never serialized. */
  anchorCorrupt?: true;
}
export interface ExplainRecord {
  kind: "explain"; id: string; ts: number; v: 1;
  cwd: string;
  path: string;
  source: string;
  code: string;
  business: string;
  snippet?: string;
  contentHash?: string;
  git?: GitAnchor;
}
export interface AliasRecord {
  kind: "alias"; id: string; ts: number; v: 1;
  alias: string; concept: string; action: "add" | "retract";
}

export interface TripleFile {
  path: string;
  plusMinus: [number, number];
  props: string[];
  excerpt?: string;
  provenance?: "tool-observed" | "git-diff-inferred" | "unknown";
  /** Internal collision discriminator; never projected as user evidence. */
  identityHash?: string;
}

const ephemeralTripleIdentities = new WeakMap<object, string>();

export function rememberTripleFileIdentity(file: TripleFile, identity: string): void {
  if (identity) ephemeralTripleIdentities.set(file, identity);
}

export function pathIdentityHash(value: string, options: CanonicalPathOptions = {}): string {
  const identity = options.canonical === true ? value : canonicalPath(value, options);
  return createHash("sha256").update(identity, "utf8").digest("hex").slice(0, 32);
}

export interface TripleRecord {
  kind: "triple";
  id: string;
  ts: number;
  cwd: string;
  schemaV: 1;
  agent: "claude-code" | "codex" | "gemini-cli";
  origin: "agent-hook";
  /** Origin platform keeps case-sensitive POSIX paths safe after reload. */
  platform?: NodeJS.Platform;
  intent?: { text: string };
  rationale?: { text: string; tags: string[]; source: "transcript" | "notify" };
  mechanism: {
    head?: string;
    files: TripleFile[];
    truncatedFiles: number;
    baseline?: "captured" | "unknown";
    coverageStatus?: "complete" | "truncated" | "unknown";
  };
}

export function isTripleAgent(value: unknown): value is TripleRecord["agent"] {
  return value === "claude-code" || value === "codex" || value === "gemini-cli";
}

/** Shared durable knowledge contract: only this many file witnesses survive. */
export const MAX_TRIPLE_FILES = 8;
/** Reject hostile nested file arrays before any per-entry traversal. */
const MAX_TRIPLE_INPUT_FILES = 256;
const KNOWN_PATH_PLATFORMS: ReadonlySet<string> = new Set([
  "aix", "android", "darwin", "freebsd", "haiku", "linux", "openbsd", "sunos", "win32",
]);

export function isKnownPathPlatform(value: unknown): value is NodeJS.Platform {
  return typeof value === "string" && KNOWN_PATH_PLATFORMS.has(value);
}

const ANSI_OR_OSC = /(?:\u001b\][^\u0007]*(?:\u0007|\u001b\\)|\u001b\[[0-?]*[ -/]*[@-~]|\u009d[^\u009c]*(?:\u009c|$)|\u009b[0-?]*[ -/]*[@-~])/gu;
const PATH_CONTROL = /[\u0000-\u001f\u007f-\u009f\u061c\u200b-\u200f\u2060-\u206f\ufeff]/u;

export interface CanonicalPathOptions {
  /** Unknown means preserve case; live records default to current platform. */
  platform?: NodeJS.Platform | "unknown";
  /** Resolve a relative spelling against known turn cwd for identity only. */
  cwd?: string;
  /** Hash an already canonical identity without reapplying reader platform policy. */
  canonical?: boolean;
}

/** Shared canonical file identity. See README for platform case policy. */
export function canonicalPath(value: string, options: CanonicalPathOptions = {}): string {
  if (typeof value !== "string") return "";
  const cleaned = value
    .replace(ANSI_OR_OSC, " ")
    .replace(/[\u0000-\u001f\u007f-\u009f\u061c\u200b-\u200f\u2060-\u206f\ufeff]/gu, "");
  const trimmed = cleaned.trim();
  if (!trimmed) return "";
  const platform = options.platform ?? process.platform;
  const source = trimmed.replaceAll("\\", "/");
  // UNC syntax is a Windows identity, not a generic slash spelling.  An
  // explicit POSIX/Linux origin must collapse duplicate separators so a
  // reload on another platform cannot silently invent a UNC root.
  const hadUncPrefix = platform === "win32" && source.startsWith("//") && !/^\/{3,}/u.test(source);
  const normalized = source.replace(/\/{2,}/gu, "/");
  const driveAbsolute = /^[A-Za-z]:\//u.test(normalized);
  const driveRelative = /^[A-Za-z]:/u.test(normalized) && !driveAbsolute;
  const posixAbsolute = normalized.startsWith("/") && !hadUncPrefix;
  let prefix = "";
  let rest = normalized;
  if (hadUncPrefix && normalized.length > 1) {
    prefix = "//";
    rest = normalized.slice(1);
  } else if (hadUncPrefix) {
    prefix = "/";
    rest = "";
  } else if (driveAbsolute) {
    prefix = `${normalized.slice(0, 2)}/`;
    rest = normalized.slice(3);
  } else if (driveRelative) {
    prefix = normalized.slice(0, 2);
    rest = normalized.slice(2);
  } else if (posixAbsolute) {
    prefix = "/";
    rest = normalized.slice(1);
  }
  const segments = rest.split("/").filter((segment) => segment.length > 0 && segment !== ".");
  let result = `${prefix}${segments.join("/")}`;
  if (prefix === "//" && segments.length === 0) result = "/";
  if (prefix === "/" && segments.length === 0) result = "/";
  if (prefix.endsWith("/") && segments.length === 0) result = prefix;
  if (prefix === "" && result.length === 0) return "";

  if (platform === "win32") result = result.toLowerCase();

  // Relative paths are compared against the turn cwd only when a caller asks
  // for an identity key. Keep display paths relative at the storage boundary.
  if (options.cwd !== undefined && prefix === "" && result.length > 0) {
    const cwd = canonicalPath(options.cwd, { platform });
    if (cwd.length > 0) {
      const joined = cwd.endsWith("/") ? `${cwd}${result}` : `${cwd}/${result}`;
      return canonicalPath(joined, { platform });
    }
  }
  return result;
}

/**
 * Directory identity for a stored `cwd`, on the platform that will compare it.
 * Windows records one directory under several spellings: the Git Bash hook
 * records the MSYS-converted `C:/p`, `rocky run` and the PowerShell hook
 * record `C:\p`, and a hand-typed `c:\P\` is the same place. So win32 ignores
 * slash direction, case, and trailing separators; a root keeps its separator,
 * because `c:\` (the drive root), `c:` (that drive's working directory) and
 * `\` (the current drive's root) are three different directories. Every other
 * platform compares exactly, so the key is the string itself.
 *
 * For comparing and grouping only. Never store it and never print it: a
 * record keeps the spelling it was recorded under. This is not `canonicalPath()`,
 * which is file identity (it also drops `.` segments and doubled separators).
 */
export function cwdIdentityKey(cwd: string, platform: NodeJS.Platform | "unknown"): string {
  if (platform !== "win32") return cwd;
  const spelled = cwd.replaceAll("/", "\\").toLowerCase();
  const trimmed = spelled.replace(/\\+$/u, "");
  if (/^[a-z]:$/u.test(trimmed)) return trimmed === spelled ? trimmed : `${trimmed}\\`;
  return trimmed.length === 0 ? spelled.slice(0, 1) : trimmed;
}

/**
 * Do two stored cwd strings name the same directory? Widens equality on win32
 * only, and only to spellings of one physical directory (Windows file systems
 * are case-insensitive by default); callers pass `process.platform`. A
 * directory that merely shares a prefix, or differs by anything beyond slash
 * direction, case, or trailing separators, stays apart.
 */
export function sameCwd(a: string, b: string, platform: NodeJS.Platform | "unknown"): boolean {
  if (a === b) return true;
  // Memory is untrusted evidence: a malformed in-memory cwd is a different
  // directory, never an exception thrown out of a comparison.
  if (platform !== "win32" || typeof a !== "string" || typeof b !== "string") return false;
  return cwdIdentityKey(a, platform) === cwdIdentityKey(b, platform);
}

export function isSafeNonNegativeInteger(value: unknown): value is number {
  return typeof value === "number" && Number.isSafeInteger(value) && value >= 0;
}

function addTruncatedFiles(declared: number, omitted: number): { value: number; valid: boolean } {
  if (!isSafeNonNegativeInteger(declared) || !isSafeNonNegativeInteger(omitted)) {
    return { value: 0, valid: false };
  }
  const total = declared + omitted;
  return Number.isSafeInteger(total)
    ? { value: total, valid: true }
    : { value: Number.MAX_SAFE_INTEGER, valid: false };
}

function normalizedCoverageStatus(
  declared: TripleRecord["mechanism"]["coverageStatus"],
  truncatedFiles: number,
  valid: boolean,
  files: readonly TripleFile[],
): TripleRecord["mechanism"]["coverageStatus"] {
  if (!valid) return "unknown";
  if (declared === "unknown") return "unknown";
  if (truncatedFiles > 0) return "truncated";
  // Historical triples had no coverage proof.  Keep that omission
  // conservative at every read/write boundary rather than upgrading it to a
  // complete turn merely because no truncation count was declared.
  if (declared !== "complete") return "unknown";
  return files.length === 0 ? "unknown" : "complete";
}

/**
 * Normalize a triple at every durable/read boundary.  Keeping this helper in
 * the record contract prevents writers, readers, and projections from drifting
 * into different file caps.
 */
export interface TriplePathIdentityContext {
  platform?: NodeJS.Platform | "unknown";
  cwd?: string;
}

export function boundTripleMechanism(
  mechanism: TripleRecord["mechanism"],
  context: TriplePathIdentityContext = {},
): TripleRecord["mechanism"] {
  const source = (mechanism ?? {}) as unknown as Record<string, unknown>;
  const contextCwd = context.cwd;
  const contextCwdBounded = contextCwd === undefined
    || (contextCwd.length <= MAX_RECORD_ITEM_CHARS * 2
      && Buffer.byteLength(contextCwd, "utf8") <= MAX_RECORD_ITEM_CHARS * 2);
  const canonicalCwd = contextCwdBounded ? contextCwd : undefined;
  const rawFiles = Array.isArray(source.files) ? source.files : [];
  let rawFilesLength = 0;
  let rawFilesShapeValid = true;
  try {
    rawFilesLength = rawFiles.length;
    if (!Number.isSafeInteger(rawFilesLength) || rawFilesLength < 0) rawFilesLength = 0;
  } catch {
    rawFilesLength = 0;
    rawFilesShapeValid = false;
  }
  const rawFilesTooLarge = rawFilesLength > MAX_TRIPLE_INPUT_FILES;
  const boundedRawFilesLength = Math.min(rawFilesLength, MAX_TRIPLE_INPUT_FILES);
  const rawFilesOmitted = rawFilesTooLarge ? rawFilesLength - boundedRawFilesLength : 0;
  const contextPlatform = context.platform;
  const contextPlatformValid = contextPlatform === undefined || contextPlatform === "unknown" || isKnownPathPlatform(contextPlatform);
  let valid = Array.isArray(source.files) && contextPlatformValid && contextCwdBounded && rawFilesShapeValid && !rawFilesTooLarge;
  const byIdentity = new Map<string, TripleFile>();
  const hashPaths = new Map<string, string>();
  const ordinaryPathHashes = new Map<string, string | undefined>();
  const redactedDisplayHashes = new Map<string, string | undefined>();
  const platform = contextPlatform ?? process.platform;
  let hasBoundablePath = false;
  try {
    for (let index = 0; index < boundedRawFilesLength; index += 1) {
      const value = rawFiles[index];
      if (typeof value !== "object" || value === null || Array.isArray(value)) continue;
      const candidate = (value as Record<string, unknown>).path;
      if (typeof candidate === "string" && candidate.length > 0 && candidate.length <= 1024) {
        hasBoundablePath = true;
        break;
      }
    }
  } catch {
    valid = false;
  }
  for (let fileIndex = 0; fileIndex < boundedRawFilesLength; fileIndex += 1) {
    const value = rawFiles[fileIndex];
    if (typeof value !== "object" || value === null || Array.isArray(value)) {
      valid = false;
      continue;
    }
    const raw = value as Record<string, unknown>;
    if (typeof raw.path !== "string" || raw.path.length === 0) {
      valid = false;
      continue;
    }
    if (PATH_CONTROL.test(raw.path)) valid = false;
    // Keep one witness for a record made solely from hostile overlong paths,
    // but discard such entries when any ordinary bounded path is available.
    // Ingress adapters reject these paths; durable/reader boundaries retain
    // them only as explicit unknown evidence so they cannot claim completeness
    // or consume a slot ahead of valid paths.
    if (raw.path.length > 1024) {
      valid = false;
      if (hasBoundablePath) continue;
    }
    const path = raw.path.length > 1024
      ? raw.path
      : canonicalPath(raw.path, { platform });
    const identityPath = raw.path.length > 1024
      ? raw.path
      : canonicalPath(raw.path, { platform, cwd: canonicalCwd }) || path;
    const ephemeralIdentity = ephemeralTripleIdentities.get(value as object);
    const rawIdentityHash = raw.identityHash;
    const identityHash = typeof rawIdentityHash === "string" && /^[0-9a-f]{32}$/u.test(rawIdentityHash)
      ? rawIdentityHash
      : undefined;
    if (rawIdentityHash !== undefined && identityHash === undefined) valid = false;
    if (identityHash !== undefined) {
      const priorPath = hashPaths.get(identityHash);
      // A durable discriminator is only trustworthy once it identifies one
      // file. Keep distinct display paths instead of collapsing them, but
      // downgrade coverage whenever a forged/repeated hash is encountered.
      if (priorPath !== undefined && priorPath !== path) valid = false;
      else hashPaths.set(identityHash, path);
    }
    // A normal (non-redacted) display path is the authoritative durable
    // identity.  Conflicting valid hashes for that path are contradictory
    // evidence, not two files.  Hash-backed identity remains reserved for
    // redacted displays where two raw paths can intentionally project alike.
    const redactedDisplay = /\[redacted(?:[^\]]*)\]/iu.test(path);
    if (!redactedDisplay) {
      const priorHash = ordinaryPathHashes.get(identityPath);
      if (ordinaryPathHashes.has(identityPath) && priorHash !== identityHash) valid = false;
      else ordinaryPathHashes.set(identityPath, identityHash);
    } else {
      const priorHash = redactedDisplayHashes.get(path);
      // One redacted display may represent one raw file without a hash, or
      // several files only when each has a distinct valid discriminator.
      // Repeated absent/repeated hashes are ambiguous and cannot prove a
      // complete turn after durable reload.
      if (redactedDisplayHashes.has(path) && (priorHash === undefined || identityHash === undefined || priorHash === identityHash)) {
        valid = false;
      } else if (!redactedDisplayHashes.has(path)) {
        redactedDisplayHashes.set(path, identityHash);
      }
    }
    const plusMinus = Array.isArray(raw.plusMinus) && raw.plusMinus.length === 2
      ? raw.plusMinus
      : undefined;
    const plusMinusValid = plusMinus !== undefined
      && isSafeNonNegativeInteger(plusMinus[0]) && isSafeNonNegativeInteger(plusMinus[1]);
    const props = strings(raw.props);
    if (!path || !plusMinusValid || props === undefined) {
      valid = false;
      continue;
    }
    const file: TripleFile = {
      path,
      plusMinus: plusMinusValid ? [plusMinus[0] as number, plusMinus[1] as number] : [0, 0],
      props: props.slice(),
      ...(typeof raw.excerpt === "string" ? { excerpt: raw.excerpt } : {}),
      ...(raw.provenance === "tool-observed" || raw.provenance === "git-diff-inferred" || raw.provenance === "unknown"
        ? { provenance: raw.provenance }
        : {}),
    };
    // Keep the persisted discriminator available to identity-aware queries,
    // while keeping the historical in-memory record shape stable for callers
    // that inspect or export a bounded TripleFile.  The writer receives the
    // enumerable ingress object; normalized/reloaded records carry the same
    // value as a non-enumerable operational witness.
    if (identityHash !== undefined) {
      Object.defineProperty(file, "identityHash", {
        value: identityHash,
        enumerable: false,
        configurable: true,
        writable: false,
      });
    }
    // Namespace every discriminator and bind it to canonical display path.
    // This prevents a hash-shaped plain path from colliding with a hash key,
    // while preserving distinct redacted paths that share one hash.
    const key = !redactedDisplay
      ? `path:${identityPath}`
      : identityHash !== undefined
      ? `hash:${identityPath}\u0000${identityHash}`
      : ephemeralIdentity !== undefined
        ? `ephemeral:${identityPath}\u0000${canonicalPath(ephemeralIdentity, { platform, cwd: canonicalCwd })}`
      : `path:${identityPath}`;
    // Map.set replaces evidence without changing first-seen insertion order.
    byIdentity.set(key, file);
  }
  const allFiles = [...byIdentity.values()];
  const files = allFiles.slice(0, MAX_TRIPLE_FILES);
  const declared = source.truncatedFiles;
  const omittedFromBound = Math.max(0, allFiles.length - files.length);
  const firstOmission = addTruncatedFiles(isSafeNonNegativeInteger(declared) ? declared : 0, rawFilesOmitted);
  const added = addTruncatedFiles(firstOmission.value, omittedFromBound);
  if (!firstOmission.valid || !added.valid) valid = false;
  if (!isSafeNonNegativeInteger(declared)) valid = false;
  if (source.coverageStatus !== undefined && source.coverageStatus !== "complete" &&
      source.coverageStatus !== "truncated" && source.coverageStatus !== "unknown") valid = false;
  const truncatedFiles = added.value;
  const coverageStatus = normalizedCoverageStatus(
    source.coverageStatus as TripleRecord["mechanism"]["coverageStatus"], truncatedFiles, valid && added.valid, files,
  );
  return {
    ...(typeof source.head === "string" ? { head: source.head } : {}),
    files: files.map((file) => {
      const copy: TripleFile = {
        ...file,
        plusMinus: [...file.plusMinus] as [number, number],
        props: [...file.props],
      };
      if (file.identityHash !== undefined) {
        Object.defineProperty(copy, "identityHash", {
          value: file.identityHash,
          enumerable: false,
          configurable: true,
          writable: false,
        });
      }
      return copy;
    }),
    truncatedFiles,
    ...(source.baseline === "captured" || source.baseline === "unknown" ? { baseline: source.baseline } : {}),
    coverageStatus,
  };
}

export function boundTripleRecord(record: TripleRecord): TripleRecord {
  const cwdValid = typeof record.cwd === "string" && record.cwd.length <= MAX_RECORD_ITEM_CHARS * 2
    && Buffer.byteLength(record.cwd, "utf8") <= MAX_RECORD_ITEM_CHARS * 2;
  const cwd = cwdValid ? record.cwd : "";
  const mechanism = boundTripleMechanism(record.mechanism, {
    platform: record.platform ?? "unknown",
    cwd,
  });
  if (!cwdValid) mechanism.coverageStatus = "unknown";
  // A legacy triple without origin platform cannot prove case-sensitive path
  // identity, even when its display spelling is relative to an absolute cwd.
  // Keep it readable, but downgrade completeness until a writer supplies the
  // origin marker.
  if (record.platform === undefined && mechanism.files.length > 0) {
    mechanism.coverageStatus = "unknown";
  }
  return {
    ...record,
    cwd,
    mechanism,
  };
}

export type MemoryRecord = FailureRecord | FixRecord | AssociationRecord | NoteRecord | TripleRecord | BriefRunRecord | InvariantTouchRecord | RationaleRecord | AliasRecord | ExplainRecord | GuardRecord | GeminiLifecycleRecord;

/** Future-dated evidence stays readable but is inert for operational answers. */
export function isOperationalMemoryRecord(record: Pick<MemoryRecord, "ts">, now = Date.now()): boolean {
  return Number.isSafeInteger(record.ts) && record.ts <= now;
}

/** Durable memory format version used by coverage metadata and cache entries. */
export const MEMORY_FORMAT_VERSION = 1 as const;
/** Supported envelope: files above this byte count are read only to this boundary. */
export const MAX_MEMORY_FILE_BYTES = 32 * 1024 * 1024;
/** Logical reference envelope used by the Linux Node 22 scorecard. */
export const MAX_MEMORY_RECORDS = 50_000;
/** Enforced platform envelope. Only the exact Linux Node 22 reference
 * runtime has the measured 50k budget; other runtimes stay explicitly
 * degraded until they have their own scorecard. */
export const MAX_SUPPORTED_MEMORY_RECORDS = process.platform === "linux" && process.versions.node.startsWith("22.")
  ? MAX_MEMORY_RECORDS
  : 10_000;

/**
 * Effective supported record cap. Reads the test seam env on every call so
 * tests can shrink the cap without building a multi-thousand-record file.
 */
export function maxSupportedMemoryRecords(): number {
  if (process.env.ROCKY_TEST_SEAMS === "1") {
    const raw = process.env.ROCKY_TEST_MAX_MEMORY_RECORDS;
    if (raw !== undefined && /^[1-9][0-9]*$/.test(raw)) {
      const parsed = Number(raw);
      if (Number.isSafeInteger(parsed) && parsed > 0) return parsed;
    }
  }
  return MAX_SUPPORTED_MEMORY_RECORDS;
}
export const MAX_MEMORY_LINE_BYTES = 1024 * 1024;
const MEMORY_READ_CHUNK_BYTES = 64 * 1024;
const MAX_RECORD_ARRAY_ITEMS = 256;
const MAX_RECORD_ITEM_CHARS = 16 * 1024;
const MAX_RECORD_ARRAY_BYTES = 64 * 1024;

/**
 * `complete` distinguishes an empty/valid memory file from a read that failed
 * before its contents could be trusted. Public readers keep their historical
 * fail-closed `[]` behavior; mutation transactions use this bit to avoid
 * deleting pending state from an incomplete snapshot.
 */
export const CLOCK_SKEW_MS = 600_000;

export interface MemoryCoverage {
  version: typeof MEMORY_FORMAT_VERSION;
  scanned: number;
  skipped: number;
  truncated: number;
  bytesScanned: number;
  bytesTotal: number;
  complete: boolean;
  reason?: "file-size-cap" | "record-cap" | "read-race";
  window?: "tail";
  startOffset?: number;
  oldestTs?: number;
}

export interface MemoryLoadResult {
  records: MemoryRecord[];
  complete: boolean;
  coverage: MemoryCoverage;
}

/**
 * A snapshot is safe to use for definitive memory answers only when every
 * byte/record in the bounded envelope was parsed.  `truncated` is a nonzero
 * lower-bound marker for evidence omitted beyond a cap; it is not an exact
 * omitted-record count.
 */
export function isCompleteMemoryCoverage(coverage: MemoryCoverage): boolean {
  return coverage.complete && coverage.skipped === 0 && coverage.truncated === 0 && coverage.reason === undefined;
}

export function skippedLineAllowance(scanned: number): number { return Math.max(1, Math.floor(scanned / 1000)); }

/**
 * True when the snapshot covers either all of memory or a readable window
 * within the skipped-line allowance (never after a read-race).
 */
export function tailReadable(coverage: MemoryCoverage): boolean {
  if (isCompleteMemoryCoverage(coverage)) return true;
  if (coverage.reason === "read-race" || coverage.skipped > skippedLineAllowance(coverage.scanned)) return false;
  if (coverage.window === "tail") return coverage.reason === "record-cap" || coverage.reason === "file-size-cap";
  return coverage.skipped > 0 && coverage.reason === undefined && coverage.truncated === 0;
}

/**
 * True when the snapshot covers the full file (within tolerance) or a readable
 * tail window whose oldest Rocky-timestamped record precedes `now - windowMs - CLOCK_SKEW_MS`.
 */
export function windowCovered(coverage: MemoryCoverage, now: number, windowMs: number): boolean {
  if (!tailReadable(coverage)) return false;
  if (coverage.window !== "tail") return true;
  return coverage.oldestTs !== undefined
    && coverage.oldestTs < now - windowMs - CLOCK_SKEW_MS;
}

function objectValue(value: unknown): Record<string, unknown> | undefined {
  return typeof value === "object" && value !== null && !Array.isArray(value)
    ? value as Record<string, unknown>
    : undefined;
}

export function parseGitAnchor(value: unknown): GitAnchor | undefined {
  const obj = objectValue(value);
  if (!obj) return undefined;
  let base: string | undefined;
  if (obj.base !== undefined) {
    if (typeof obj.base !== "string" || obj.base.length === 0 || obj.base.length > 256) return undefined;
    base = obj.base;
  }
  let dirty: boolean | undefined;
  if (obj.dirty !== undefined) {
    if (typeof obj.dirty !== "boolean") return undefined;
    dirty = obj.dirty;
  }
  let snapshot: string | undefined;
  if (obj.snapshot !== undefined) {
    if (typeof obj.snapshot !== "string" || obj.snapshot.length === 0 || obj.snapshot.length > MAX_GIT_SNAPSHOT_CHARS) return undefined;
    snapshot = obj.snapshot;
  }
  if (base === undefined && dirty === undefined && snapshot === undefined) return undefined;
  return {
    ...(base === undefined ? {} : { base }),
    ...(dirty === undefined ? {} : { dirty }),
    ...(snapshot === undefined ? {} : { snapshot }),
  };
}

function strings(value: unknown): string[] | undefined {
  try {
    if (!Array.isArray(value) || value.length > MAX_RECORD_ARRAY_ITEMS) return undefined;
    const length = value.length;
    if (!Number.isSafeInteger(length) || length < 0) return undefined;
    const output: string[] = [];
    let bytes = 0;
    for (let index = 0; index < length; index += 1) {
      const entry = value[index];
      if (typeof entry !== "string" || entry.length > MAX_RECORD_ITEM_CHARS) return undefined;
      const entryBytes = Buffer.byteLength(entry, "utf8");
      if (bytes + entryBytes > MAX_RECORD_ARRAY_BYTES) return undefined;
      bytes += entryBytes;
      output.push(entry);
    }
    return output;
  } catch {
    return undefined;
  }
}

function identityFields(record: Record<string, unknown>): Pick<FailureRecord, "commandIdentity" | "identityV" | "identityReliable" | "platform"> | undefined {
  if (record.commandIdentity === undefined && record.identityV === undefined &&
      record.identityReliable === undefined && record.platform === undefined) return {};
  if (typeof record.commandIdentity !== "string" || record.identityV !== 1 ||
      typeof record.identityReliable !== "boolean" || !isKnownPathPlatform(record.platform)) return undefined;
  return {
    commandIdentity: record.commandIdentity,
    identityV: 1,
    identityReliable: record.identityReliable,
    platform: record.platform as NodeJS.Platform,
  };
}

function fingerprintFields(record: Record<string, unknown>): Pick<FailureRecord, "fingerprintV"> | undefined {
  if (record.fingerprintV === undefined) return {};
  if (record.fingerprintV !== 1 && record.fingerprintV !== 2) return undefined;
  return { fingerprintV: record.fingerprintV as FingerprintAlgorithmVersion };
}

// A record's origin is defined but not one of the four known values — including when it
// isn't a string at all (a number, an object, null) — is read as "run" rather than
// discarding the whole record. Compatibility cost this design accepts: an already-released
// v0.2.1 binary's parser only knows "run"/"hook" and still discards a "watch" record
// outright, so a v0.3 -> v0.2.1 downgrade loses those records. Accepted because the
// package is still beta; after v1, this kind of loosening must ship before any new
// origin value is introduced, not after.
function normalizeOrigin(origin: unknown): FailureOrigin | undefined {
  if (origin === undefined) return undefined;
  if (origin === "run" || origin === "hook" || origin === "watch" || origin === "agent") return origin;
  return "run";
}

const STAMP_CONTROL_CHARS = /[\u0000-\u001f\u007f-\u009f]/u;

function isStampString(value: unknown): value is string {
  return typeof value === "string"
    && value.length >= 1
    && value.length <= 128
    && !STAMP_CONTROL_CHARS.test(value);
}

function parseAgentStamp(value: unknown): AgentStamp | undefined {
  const obj = objectValue(value);
  if (!obj) return undefined;
  if (obj.vendor !== "claude-code" && obj.vendor !== "codex" && obj.vendor !== "gemini-cli" && obj.vendor !== "cursor"
    && obj.vendor !== "copilot-cli" && obj.vendor !== "vscode" && obj.vendor !== "opencode" && obj.vendor !== "pi" && obj.vendor !== "omp"
    && obj.vendor !== "generic") return undefined;
  if (!isStampString(obj.session)) return undefined;
  if (obj.agentId !== undefined && !isStampString(obj.agentId)) return undefined;
  if (obj.toolUseId !== undefined && !isStampString(obj.toolUseId)) return undefined;
  return {
    vendor: obj.vendor,
    session: obj.session,
    ...(obj.agentId === undefined ? {} : { agentId: obj.agentId }),
    ...(obj.toolUseId === undefined ? {} : { toolUseId: obj.toolUseId }),
  };
}

export function differentAgentSession(a: AgentStamp | undefined, b: AgentStamp | undefined): boolean {
  if (a === undefined || b === undefined) return false;
  if (a.session !== b.session) return true;
  if (a.agentId !== undefined && b.agentId !== undefined && a.agentId !== b.agentId) return true;
  return false;
}

export function parseExpectedCommand(value: unknown): string | undefined {
  if (typeof value !== "string" || value.length === 0 || value.length > MAX_EXPECTED_COMMAND_CODE_POINTS * 2) return undefined;
  if (STAMP_CONTROL_CHARS.test(value)) return undefined;
  const codePoints = [...value].length;
  if (codePoints < 1 || codePoints > MAX_EXPECTED_COMMAND_CODE_POINTS) return undefined;
  return value;
}

export function parseMemoryRecord(value: unknown): MemoryRecord | undefined {
  try {
    return parseMemoryRecordUnsafe(value);
  } catch {
    return undefined;
  }
}

function parseMemoryRecordUnsafe(value: unknown): MemoryRecord | undefined {
  const record = objectValue(value);
  if (!record || typeof record.id !== "string" || record.id.length === 0 || record.id.length > 512 ||
      /[\u0000-\u001f\u007f-\u009f]/u.test(record.id) || !isSafeNonNegativeInteger(record.ts)) return undefined;
  if (record.kind === "lifecycle") {
    const { v, agent, sessionId, phase, id, ts } = record;
    return v === 1 && agent === "gemini-cli" && isStampString(sessionId) && isHookLifecyclePhase(phase)
      ? { v, kind: "lifecycle", id, ts, agent, sessionId, phase } : undefined;
  }
  if (record.kind === "alias") {
    if (record.v !== 1 ||
        typeof record.alias !== "string" || record.alias.length === 0 || record.alias.length > MAX_RECORD_ITEM_CHARS ||
        typeof record.concept !== "string" || record.concept.length === 0 || record.concept.length > MAX_RECORD_ITEM_CHARS ||
        (record.action !== "add" && record.action !== "retract")) return undefined;
    return {
      v: 1, kind: "alias", id: record.id, ts: Number(record.ts),
      alias: record.alias, concept: record.concept, action: record.action,
    };
  }
  if (typeof record.cwd !== "string") return undefined;
  if (record.kind === "rationale") {
    const agent = record.agent;
    const fidelity = record.rationale_fidelity;
    const source = record.source;
    if (record.v !== 1 ||
        (agent !== "claude-code" && agent !== "codex" && agent !== "dsh" && agent !== "generic" && agent !== "human") ||
        (fidelity !== "raw" && fidelity !== "summary" && fidelity !== "none") ||
        typeof source !== "string" ||
        (!isKnownRationaleSource(source) && !RATIONALE_SOURCE_PATTERN.test(source)) ||
        typeof record.excerpt !== "string" || record.excerpt.length === 0 || record.excerpt.length > MAX_RECORD_ITEM_CHARS) return undefined;
    const expectedCommand = parseExpectedCommand(record.expectedCommand);
    let pointer: RationalePointer | undefined;
    if (record.pointer !== undefined) {
      const value = objectValue(record.pointer);
      if (!value ||
          (value.logPath !== undefined && typeof value.logPath !== "string") ||
          (value.sessionId !== undefined && typeof value.sessionId !== "string") ||
          (value.turnRef !== undefined && typeof value.turnRef !== "string")) return undefined;
      pointer = {
        ...(value.logPath === undefined ? {} : { logPath: value.logPath }),
        ...(value.sessionId === undefined ? {} : { sessionId: value.sessionId }),
        ...(value.turnRef === undefined ? {} : { turnRef: value.turnRef }),
      };
    }
    let links: RationaleLinks | undefined;
    if (record.links !== undefined) {
      const value = objectValue(record.links);
      if (!value ||
          (value.tripleId !== undefined && typeof value.tripleId !== "string") ||
          (value.fixId !== undefined && typeof value.fixId !== "string") ||
          (value.failureId !== undefined && typeof value.failureId !== "string")) return undefined;
      links = {
        ...(value.tripleId === undefined ? {} : { tripleId: value.tripleId }),
        ...(value.fixId === undefined ? {} : { fixId: value.fixId }),
        ...(value.failureId === undefined ? {} : { failureId: value.failureId }),
      };
    }
    let files: string[] | undefined;
    if (record.files !== undefined) {
      if (!Array.isArray(record.files) || record.files.length > MAX_RATIONALE_FILES ||
          record.files.some((f) => typeof f !== "string" || f.length === 0 || f.length > MAX_RATIONALE_FILE_CHARS)) return undefined;
      files = record.files as string[];
    }
    let git: GitAnchor | undefined;
    if (record.git !== undefined) {
      git = parseGitAnchor(record.git);
      if (git === undefined) return undefined;
    }
    // Additive fields fail soft per field: a malformed value never skips the record.
    const anchors = parseRationaleAnchors(record.anchors);
    const citations = parseRationaleCitations(record.citations);
    const claimSymbols = parseClaimSymbols(record.claimSymbols);
    const target = parseSafeId(record.target);
    const supersededBy = parseSafeId(record.supersededBy);
    const proposedSupersedes = parseSafeId(record.proposedSupersedes);
    const invariantHash = typeof record.invariantHash === "string" && HEX_32_PATTERN.test(record.invariantHash)
      ? record.invariantHash : undefined;
    return {
      kind: "rationale", id: record.id, ts: Number(record.ts), v: 1, cwd: record.cwd,
      agent, rationale_fidelity: fidelity, source, excerpt: record.excerpt,
      ...(expectedCommand === undefined ? {} : { expectedCommand }),
      ...(pointer === undefined ? {} : { pointer }),
      ...(links === undefined ? {} : { links }),
      ...(files === undefined ? {} : { files }),
      ...(git === undefined ? {} : { git }),
      ...(anchors.value === undefined ? {} : { anchors: anchors.value }),
      ...(citations.value === undefined ? {} : { citations: citations.value }),
      ...(claimSymbols.value === undefined ? {} : { claimSymbols: claimSymbols.value }),
      ...(target === undefined ? {} : { target }),
      ...(supersededBy === undefined ? {} : { supersededBy }),
      ...(invariantHash === undefined ? {} : { invariantHash }),
      ...(proposedSupersedes === undefined ? {} : { proposedSupersedes }),
      ...(anchors.corrupt || citations.corrupt || claimSymbols.corrupt ? { anchorCorrupt: true as const } : {}),
    };
  }
  if (record.kind === "explain") {
    if (record.v !== 1 ||
        typeof record.cwd !== "string" || record.cwd.length === 0 || record.cwd.length > MAX_RECORD_ITEM_CHARS ||
        typeof record.path !== "string" || record.path.length === 0 || record.path.length > MAX_RATIONALE_FILE_CHARS ||
        typeof record.source !== "string" || record.source.length === 0 || record.source.length > MAX_RECORD_ITEM_CHARS ||
        typeof record.code !== "string" || record.code.length === 0 || record.code.length > MAX_RECORD_ITEM_CHARS ||
        typeof record.business !== "string" || record.business.length === 0 || record.business.length > MAX_RECORD_ITEM_CHARS) return undefined;
    let snippet: string | undefined;
    if (record.snippet !== undefined) {
      if (typeof record.snippet !== "string" || record.snippet.length === 0 || record.snippet.length > MAX_RECORD_ITEM_CHARS) return undefined;
      snippet = record.snippet;
    }
    let contentHash: string | undefined;
    if (record.contentHash !== undefined) {
      if (typeof record.contentHash !== "string" || record.contentHash.length === 0 || record.contentHash.length > MAX_RECORD_ITEM_CHARS) return undefined;
      contentHash = record.contentHash;
    }
    let git: GitAnchor | undefined;
    if (record.git !== undefined) {
      git = parseGitAnchor(record.git);
      if (git === undefined) return undefined;
    }
    return {
      kind: "explain", id: record.id, ts: Number(record.ts), v: 1, cwd: record.cwd,
      path: record.path, source: record.source, code: record.code, business: record.business,
      ...(snippet === undefined ? {} : { snippet }),
      ...(contentHash === undefined ? {} : { contentHash }),
      ...(git === undefined ? {} : { git }),
    };
  }
  if (record.kind === "failure") {
    const signature = strings(record.signature);
    const identity = identityFields(record);
    const fingerprintVersion = fingerprintFields(record);
    if (typeof record.exitCode !== "number" || !Number.isSafeInteger(record.exitCode) || typeof record.fingerprint !== "string" ||
        !signature || !identity || !fingerprintVersion || typeof record.excerpt !== "string" || typeof record.cmd !== "string") return undefined;
    const origin = normalizeOrigin(record.origin);
    const agent = parseAgentStamp(record.agent);
    return {
      kind: "failure", id: record.id, ts: Number(record.ts), cwd: record.cwd,
      cmd: record.cmd, exitCode: Number(record.exitCode), fingerprint: record.fingerprint,
      ...fingerprintVersion, signature, excerpt: record.excerpt,
      ...(origin === undefined ? {} : { origin }),
      ...(agent === undefined ? {} : { agent }),
      ...identity,
    };
  }
  if (record.kind === "fix") {
    const failureIds = strings(record.failureIds);
    const candidateFailureIds = record.candidateFailureIds === undefined ? undefined : strings(record.candidateFailureIds);
    const identity = identityFields(record);
    if (!failureIds || !identity || (record.candidateFailureIds !== undefined && !candidateFailureIds) || typeof record.cmd !== "string") return undefined;
    let links: FixLink[] | undefined;
    if (record.links !== undefined) {
      links = parseFixLinks(record.links);
      if (!links) return undefined;
    }
    const agent = parseAgentStamp(record.agent);
    return {
      kind: "fix", id: record.id, ts: Number(record.ts), cwd: record.cwd, cmd: record.cmd, failureIds,
      ...(candidateFailureIds === undefined ? {} : { candidateFailureIds }),
      ...(links === undefined ? {} : { links }),
      ...(agent === undefined ? {} : { agent }),
      ...identity,
    };
  }
  if (record.kind === "association") {
    const candidateFailureIds = strings(record.candidateFailureIds);
    const identity = identityFields(record);
    const links = parseFixLinks(record.links);
    // An association may never carry evidence strong enough to back a
    // confirmed presentation (identity/signature). Program, sequence, and
    // unknown bases are all valid weak evidence; a link with no confidence at
    // all is not "not possible" and must not reject the record on its own.
    if (!candidateFailureIds || !identity || !links || typeof record.cmd !== "string" ||
        links.some((link) => isConfirmableLinkBasis(link.basis) ||
          (link.confidence !== undefined && link.confidence !== "possible"))) return undefined;
    const agent = parseAgentStamp(record.agent);
    return {
      kind: "association", id: record.id, ts: Number(record.ts), cwd: record.cwd, cmd: record.cmd,
      candidateFailureIds, links,
      ...(agent === undefined ? {} : { agent }),
      ...identity,
    };
  }
  if (record.kind === "note") {
    if (typeof record.file !== "string" || typeof record.line !== "number" || !Number.isInteger(record.line) ||
        typeof record.subject !== "string" || typeof record.answer !== "string" || typeof record.cmd !== "string") return undefined;
    return {
      kind: "note", id: record.id, ts: Number(record.ts), cwd: record.cwd, cmd: record.cmd,
      file: record.file, line: Number(record.line), subject: record.subject, answer: record.answer,
    };
  }
  if (record.kind === "brief_run") {
    if (record.v !== 1 || !isSafeNonNegativeInteger(record.sinceTs) ||
        !isSafeNonNegativeInteger(record.commits) || !isSafeNonNegativeInteger(record.files)) return undefined;
    return {
      v: 1, kind: "brief_run", id: record.id, ts: Number(record.ts), cwd: record.cwd,
      sinceTs: Number(record.sinceTs), commits: Number(record.commits), files: Number(record.files),
    };
  }
  if (record.kind === "invariant_touch") {
    if (record.v !== 1 ||
        typeof record.invariant !== "string" || record.invariant.length === 0 || record.invariant.length > MAX_RECORD_ITEM_CHARS ||
        typeof record.path !== "string" || record.path.length === 0 || record.path.length > MAX_RECORD_ITEM_CHARS) return undefined;
    return {
      v: 1, kind: "invariant_touch", id: record.id, ts: Number(record.ts), cwd: record.cwd,
      invariant: record.invariant, path: record.path,
    };
  }
  if (record.kind === "guard") {
    if (record.v !== 1 ||
        typeof record.cwd !== "string" || record.cwd.length === 0 || record.cwd.length > MAX_RECORD_ITEM_CHARS ||
        typeof record.cmd !== "string" || record.cmd.length === 0 || record.cmd.length > MAX_RECORD_ITEM_CHARS ||
        typeof record.rule !== "string" || record.rule.length === 0 || record.rule.length > MAX_RECORD_ITEM_CHARS ||
        (record.outcome !== "cancelled" && record.outcome !== "proceeded")) return undefined;
    return {
      v: 1, kind: "guard", id: record.id, ts: Number(record.ts), cwd: record.cwd,
      cmd: record.cmd, rule: record.rule, outcome: record.outcome,
    };
  }
  if (record.kind === "triple") return parseTripleRecord(record);
  return undefined;
}

function parseTripleRecord(record: Record<string, unknown>): TripleRecord | undefined {
  try {
    return parseTripleRecordUnsafe(record);
  } catch {
    return undefined;
  }
}

function parseTripleRecordUnsafe(record: Record<string, unknown>): TripleRecord | undefined {
  if (record.schemaV !== 1 || record.origin !== "agent-hook" || !isTripleAgent(record.agent)) return undefined;

  const platform = record.platform === undefined ? undefined : record.platform;
  if (platform !== undefined && !isKnownPathPlatform(platform)) return undefined;

  const mechanism = objectValue(record.mechanism);
  if (!mechanism || !Array.isArray(mechanism.files) || mechanism.files.length > MAX_RECORD_ARRAY_ITEMS ||
      typeof mechanism.truncatedFiles !== "number" || !Number.isSafeInteger(mechanism.truncatedFiles) ||
      mechanism.truncatedFiles < 0 ||
      (mechanism.head !== undefined && typeof mechanism.head !== "string")) return undefined;

  const allFiles: TripleFile[] = [];
  const mechanismFilesLength = mechanism.files.length;
  for (let fileIndex = 0; fileIndex < mechanismFilesLength; fileIndex += 1) {
    const value = mechanism.files[fileIndex];
    const file = objectValue(value);
    const props = file ? strings(file.props) : undefined;
    if (!file || typeof file.path !== "string" || !Array.isArray(file.plusMinus) || file.plusMinus.length !== 2 ||
        !isSafeNonNegativeInteger(file.plusMinus[0]) ||
        !isSafeNonNegativeInteger(file.plusMinus[1]) ||
        props === undefined ||
        (file.excerpt !== undefined && typeof file.excerpt !== "string") ||
        (file.identityHash !== undefined && (typeof file.identityHash !== "string" || !/^[0-9a-f]{32}$/u.test(file.identityHash))) ||
        (file.provenance !== undefined && file.provenance !== "tool-observed" &&
          file.provenance !== "git-diff-inferred" && file.provenance !== "unknown")) return undefined;
    allFiles.push({
      path: file.path,
      plusMinus: [file.plusMinus[0], file.plusMinus[1]],
      props,
      ...(file.excerpt === undefined ? {} : { excerpt: file.excerpt }),
      ...(file.identityHash === undefined ? {} : { identityHash: file.identityHash }),
      ...(file.provenance === undefined ? {} : { provenance: file.provenance as TripleFile["provenance"] }),
    });
  }
  const baseline = mechanism.baseline === undefined ? undefined : mechanism.baseline;
  if (baseline !== undefined && baseline !== "captured" && baseline !== "unknown") return undefined;
  const coverageStatus = mechanism.coverageStatus === undefined ? undefined : mechanism.coverageStatus;
  if (coverageStatus !== undefined && coverageStatus !== "complete" && coverageStatus !== "truncated" && coverageStatus !== "unknown") return undefined;
  const bounded = boundTripleMechanism({
    ...(mechanism.head === undefined ? {} : { head: mechanism.head as string }),
    files: allFiles,
    truncatedFiles: mechanism.truncatedFiles,
    ...(baseline === undefined ? {} : { baseline }),
    ...(coverageStatus === undefined ? {} : { coverageStatus }),
  }, { platform: platform as NodeJS.Platform | undefined ?? "unknown", cwd: record.cwd as string });
  if (platform === undefined && bounded.files.length > 0) bounded.coverageStatus = "unknown";

  let intent: TripleRecord["intent"];
  if (record.intent !== undefined) {
    const value = objectValue(record.intent);
    if (!value || typeof value.text !== "string") return undefined;
    intent = { text: value.text };
  }

  let rationale: TripleRecord["rationale"];
  if (record.rationale !== undefined) {
    const value = objectValue(record.rationale);
    const tags = value ? strings(value.tags) : undefined;
    if (!value || typeof value.text !== "string" || !tags ||
        (value.source !== "transcript" && value.source !== "notify")) return undefined;
    rationale = { text: value.text, tags, source: value.source };
  }

  return {
    kind: "triple",
    id: record.id as string,
    ts: record.ts as number,
    cwd: record.cwd as string,
    schemaV: 1,
    agent: record.agent,
    origin: "agent-hook",
    ...(platform === undefined ? {} : { platform: platform as NodeJS.Platform }),
    ...(intent === undefined ? {} : { intent }),
    ...(rationale === undefined ? {} : { rationale }),
    mechanism: {
      ...(mechanism.head === undefined ? {} : { head: mechanism.head }),
      files: bounded.files,
      truncatedFiles: bounded.truncatedFiles,
      ...(baseline === undefined ? {} : { baseline }),
      coverageStatus: bounded.coverageStatus,
    },
  };
}

function parseFixLinks(value: unknown): FixLink[] | undefined {
  try {
    if (!Array.isArray(value) || value.length > MAX_RECORD_ARRAY_ITEMS) return undefined;
    const length = value.length;
    if (!Number.isSafeInteger(length) || length < 0) return undefined;
    const links: FixLink[] = [];
    let bytes = 0;
    for (let index = 0; index < length; index += 1) {
      const obj = objectValue(value[index]);
      // `basis` is a bounded, control-character-free string rather than a
      // closed whitelist: a future writer basis value must stay readable
      // here (invariant section 2.7), not drop the whole record. Unknown
      // bases are bounded the same way `id` already is, so a hostile file
      // cannot grow a record past the envelope through basis strings.
      if (!obj || typeof obj.id !== "string" || obj.id.length === 0 || obj.id.length > MAX_RECORD_ITEM_CHARS
          || /[\u0000-\u001f\u007f-\u009f]/u.test(obj.id) ||
          !isBoundedLinkBasis(obj.basis) ||
          (obj.confidence !== undefined && obj.confidence !== "confirmed" && obj.confidence !== "possible")) return undefined;
      const idBytes = Buffer.byteLength(obj.id, "utf8");
      const basisBytes = Buffer.byteLength(obj.basis, "utf8");
      if (bytes + idBytes + basisBytes > MAX_RECORD_ARRAY_BYTES) return undefined;
      bytes += idBytes + basisBytes;
      // An unknown (or `sequence`) basis can never present as confirmed
      // (invariants section 2.1, 2.5). Downgrade on read; never invent a
      // value when the record carried no confidence at all.
      const confidence: LinkConfidence | undefined = obj.confidence === undefined
        ? undefined
        : (!isConfirmableLinkBasis(obj.basis) && obj.confidence === "confirmed" ? "possible" : obj.confidence);
      links.push({
        id: obj.id,
        basis: obj.basis,
        ...(confidence === undefined ? {} : { confidence }),
      });
    }
    return links;
  } catch {
    return undefined;
  }
}

function readFlags(): number {
  // POSIX provides both flags. Windows has no portable equivalent, so its
  // lstat/fstat type and identity checks below are the strongest available
  // protection there; a namespace race not observable through those checks is
  // a platform limitation of Node's descriptor API.
  return constants.O_RDONLY | NO_FOLLOW_FLAG | NO_BLOCK_FLAG;
}

const MAX_MEMORY_CACHE_ENTRIES = 8;

interface MemoryCacheEntry {
  path: string;
  key: string;
  /** Full bounded-content witness for metadata-collision invalidation. */
  witness?: string;
  records: readonly MemoryRecord[];
  complete: boolean;
  coverage: MemoryCoverage;
  /** Raw fingerprint -> record indices, built in the same consumeBytes pass. */
  fpByRaw: Map<string, number[]>;
  /** File byte offset per record index; -1 for non-failure rows. */
  fpOffsets: number[];
  /** Raw fingerprint -> file byte offsets, built in the same pass (sidecar source). */
  fpOffsetsByRaw: Map<string, number[]>;
  /** Newest record index per raw fingerprint (representative for dedup). */
  fpRepresentative: Map<string, number>;
  /** True when any failure needs legacy/migration proof (exact fast path falls back for single-hex queries). */
  fpHasLegacy: boolean;
  /** Precomputed flag: true when any record is a fix requiring resolution. */
  needsRes: boolean;
  /** Maximum ts across failure/fix records; for `now >= maxResTs`, resolved snapshot is invariant. */
  maxResTs: number;
  /** Cached frozen resolved snapshot for `now >= maxResTs` so WeakMap indexes stay warm across queries. */
  resolvedRecords?: MemoryRecord[];
}

export interface MemoryFingerprintIndex {
  byFp: ReadonlyMap<string, readonly number[]>;
  hasLegacy: boolean;
}

const fingerprintIndexByRecords = new WeakMap<readonly MemoryRecord[], MemoryFingerprintIndex>();

/**
 * In-memory exact index for an already-loaded snapshot. Returns undefined
 * when the records did not come from `loadMemoryChecked` (custom providers
 * keep the full-scan contract). Never throws.
 */
export function getMemoryFingerprintIndex(records: readonly MemoryRecord[]): MemoryFingerprintIndex | undefined {
  try {
    return fingerprintIndexByRecords.get(records);
  } catch {
    return undefined;
  }
}

function publishFingerprintIndex(
  records: readonly MemoryRecord[],
  byFp: Map<string, number[]>,
  hasLegacy: boolean,
): void {
  try {
    fingerprintIndexByRecords.set(records, { byFp, hasLegacy });
  } catch { /* best effort; queries fall back to scanning */ }
}

const recordOffsetsByRecords = new WeakMap<readonly MemoryRecord[], readonly number[]>();

/**
 * File byte offset per record index for writer-side sidecar maintenance.
 * Pure read metadata; undefined for custom providers. Never throws.
 */
export function getMemoryRecordOffsets(records: readonly MemoryRecord[]): readonly number[] | undefined {
  try {
    return recordOffsetsByRecords.get(records);
  } catch {
    return undefined;
  }
}

function publishRecordOffsets(records: readonly MemoryRecord[], offsets: readonly number[]): void {
  try {
    recordOffsetsByRecords.set(records, offsets);
  } catch { /* best effort */ }
}

// Bounded stat-validated LRU cache (up to MAX_MEMORY_CACHE_ENTRIES)
// so alternating stores in multi-store sessions or persistent MCP processes stay warm
// without unbounded retention. A changed identity, size, or timestamp invalidates it.
const memoryCacheByPath = new Map<string, MemoryCacheEntry>();
let memoryParseCount = 0;
let memoryCacheHitCount = 0;
let memoryWitnessProbeCount = 0;

function getMemoryCacheEntry(path: string): MemoryCacheEntry | undefined {
  const entry = memoryCacheByPath.get(path);
  if (entry !== undefined) {
    // Refresh LRU recency
    memoryCacheByPath.delete(path);
    memoryCacheByPath.set(path, entry);
  }
  return entry;
}

function setMemoryCacheEntry(path: string, entry: MemoryCacheEntry): void {
  memoryCacheByPath.delete(path);
  while (memoryCacheByPath.size >= MAX_MEMORY_CACHE_ENTRIES) {
    const oldest = memoryCacheByPath.keys().next().value;
    if (oldest === undefined) break;
    memoryCacheByPath.delete(oldest);
  }
  memoryCacheByPath.set(path, entry);
}

function clearMemoryCacheEntry(path: string): void {
  memoryCacheByPath.delete(path);
}

/** Small observable counter used by the bounded-reader scorecard. */
export function memoryReadMetrics(): { parses: number; cacheHits: number; witnessProbes: number } {
  return { parses: memoryParseCount, cacheHits: memoryCacheHitCount, witnessProbes: memoryWitnessProbeCount };
}

function emptyCoverage(
  bytesTotal = 0,
  complete = false,
  reason?: MemoryCoverage["reason"],
): MemoryCoverage {
  return Object.freeze({
    version: MEMORY_FORMAT_VERSION,
    scanned: 0,
    skipped: 0,
    // A read-race/I/O failure is unknown evidence. Keep one conservative
    // lower-bound marker so callers cannot mistake an empty fallback for a
    // complete empty file.
    truncated: reason === "read-race" ? 1 : 0,
    bytesScanned: 0,
    bytesTotal,
    complete,
    ...(reason === undefined ? {} : { reason }),
  });
}

function emptyLoad(
  complete: boolean,
  bytesTotal = 0,
  reason?: MemoryCoverage["reason"],
): MemoryLoadResult {
  return { records: [], complete, coverage: emptyCoverage(bytesTotal, complete, reason) };
}

function statBytes(value: bigint): number {
  return value > BigInt(Number.MAX_SAFE_INTEGER) ? Number.MAX_SAFE_INTEGER : Number(value);
}

function memorySnapshotKey(path: string, stats: BigIntStats): string {
  return [
    path,
    stats.dev.toString(),
    stats.ino.toString(),
    stats.size.toString(),
    stats.mtimeNs.toString(),
    stats.ctimeNs.toString(),
  ].join("\u0000");
}

/**
 * Verify all bytes in the accepted envelope when metadata says a snapshot is
 * unchanged.  Windows can expose identical dev/ino/size/timestamp tuples for
 * rapid same-size rewrites, so metadata alone cannot authorize reuse.  A file
 * above the bounded envelope is witnessed through its complete bounded
 * prefix plus total-size metadata; no probabilistic sample is used here.
 */
function memoryContentWitness(path: string, expected: BigIntStats): string | undefined {
  memoryWitnessProbeCount += 1;
  let descriptor: number | undefined;
  try {
    descriptor = openSync(path, readFlags());
    const opened = fstatSync(descriptor, { bigint: true });
    if (!regularDescriptorSafe(opened) || !sameFilesystemIdentity(expected, opened) ||
        memorySnapshotKey(path, expected) !== memorySnapshotKey(path, opened)) return undefined;
    const hash = createHash("sha256");
    const total = Math.min(statBytes(opened.size), MAX_MEMORY_FILE_BYTES);
    const buffer = Buffer.allocUnsafe(Math.min(256 * 1024, Math.max(1, total)));
    let offset = 0;
    while (offset < total) {
      const requested = Math.min(buffer.byteLength, total - offset);
      const count = readSync(descriptor, buffer, 0, requested, offset);
      if (count <= 0) return undefined;
      hash.update(buffer.subarray(0, count));
      offset += count;
    }
    const after = fstatSync(descriptor, { bigint: true });
    if (!regularDescriptorSafe(after) || !sameFilesystemIdentity(opened, after) ||
        memorySnapshotKey(path, opened) !== memorySnapshotKey(path, after) ||
        offset !== Math.min(statBytes(after.size), MAX_MEMORY_FILE_BYTES)) return undefined;
    return hash.digest("hex");
  } catch {
    return undefined;
  } finally {
    if (descriptor !== undefined) {
      try { closeSync(descriptor); } catch { /* best effort */ }
    }
  }
}

function freezeMemoryRecord(record: MemoryRecord): MemoryRecord {
  if (record.kind === "failure") {
    return Object.freeze({ ...record, signature: Object.freeze([...record.signature]) }) as unknown as MemoryRecord;
  }
  if (record.kind === "fix") {
    return Object.freeze({
      ...record,
      failureIds: Object.freeze([...record.failureIds]),
      ...(record.candidateFailureIds === undefined ? {} : { candidateFailureIds: Object.freeze([...record.candidateFailureIds]) }),
      ...(record.links === undefined ? {} : { links: Object.freeze(record.links.map((link) => Object.freeze({ ...link }))) }),
    }) as unknown as MemoryRecord;
  }
  if (record.kind === "association") {
    return Object.freeze({
      ...record,
      candidateFailureIds: Object.freeze([...record.candidateFailureIds]),
      links: Object.freeze(record.links.map((link) => Object.freeze({ ...link }))),
    }) as unknown as MemoryRecord;
  }
  if (record.kind === "triple") {
    const files = record.mechanism.files.map((file) => {
      const frozenFile = {
        ...file,
        plusMinus: Object.freeze([...file.plusMinus]) as unknown as [number, number],
        props: Object.freeze([...file.props]),
      } as TripleFile;
      // `identityHash` is intentionally non-enumerable on durable witnesses.
      // Rebuilding a frozen snapshot must preserve that collision discriminator
      // even though a plain spread would silently drop it.
      if (file.identityHash !== undefined) {
        Object.defineProperty(frozenFile, "identityHash", {
          value: file.identityHash,
          enumerable: false,
          configurable: false,
          writable: false,
        });
      }
      return Object.freeze(frozenFile);
    });
    const intent = record.intent === undefined
      ? undefined
      : Object.freeze({ text: record.intent.text });
    const rationale = record.rationale === undefined
      ? undefined
      : Object.freeze({ text: record.rationale.text, tags: Object.freeze([...record.rationale.tags]), source: record.rationale.source });
    return Object.freeze({
      ...record,
      ...(intent === undefined ? {} : { intent }),
      ...(rationale === undefined ? {} : { rationale }),
      mechanism: Object.freeze({ ...record.mechanism, files: Object.freeze(files) }),
    }) as unknown as MemoryRecord;
  }
  return Object.freeze({ ...record });
}

function materializeMemoryRecords(records: readonly MemoryRecord[]): MemoryRecord[] {
  return records.map((record) => {
    if (record.kind !== "failure") return record;
    const { resolvedBy: _resolvedBy, ...withoutResolution } = record;
    return { ...withoutResolution };
  });
}

function freezeMaterializedRecords(records: MemoryRecord[]): MemoryRecord[] {
  return Object.freeze(records.map(freezeMemoryRecord)) as unknown as MemoryRecord[];
}

export function resolveMemoryRecords(records: MemoryRecord[], now: number): void {
  const byId = new Map(records.map((record) => [record.id, record]));
  for (const record of records) {
    if (record.kind !== "fix") continue;
    if (record.ts > now) continue;
    for (const failureId of record.failureIds) {
      const failure = byId.get(failureId);
      // Resolution is a one-way transition. Legacy duplicate fix lines stay
      // readable, but a later duplicate must not rewrite provenance or make
      // resolvedBy depend on append order beyond the first confirmed event.
      if (failure?.kind !== "failure" || failure.resolvedBy !== undefined || failure.ts > now || record.ts < failure.ts) continue;
      // Fix attribution is cwd-bound. Cross-directory recall still admits a
      // fix from elsewhere, but it must never mutate the failure's local
      // resolution state or clear a local pending marker. "Same directory" is
      // by identity, not spelling: the lanes record `C:/p` and `C:\p`.
      if (!sameCwd(failure.cwd, record.cwd, process.platform)) continue;
      if (differentAgentSession(failure.agent, record.agent)) continue;
      const failureIdentity = failure.identityV === 1 && failure.commandIdentity !== undefined
        ? validateStoredIdentity(failure.cmd, failure.commandIdentity, failure.identityReliable, failure.platform)
        : commandIdentity(failure.cmd, { platform: failure.platform ?? "unknown" });
      const fixIdentity = record.identityV === 1 && record.commandIdentity !== undefined
        ? validateStoredIdentity(record.cmd, record.commandIdentity, record.identityReliable, record.platform)
        : commandIdentity(record.cmd, { platform: record.platform ?? "unknown" });
      // Old records remain readable, but legacy signature/program grades are
      // re-proved with v1 identity before they can count as resolved.
      if (failureIdentity.reliable && fixIdentity.reliable && failureIdentity.value === fixIdentity.value) {
        failure.resolvedBy = record.id;
      }
    }
  }
}

interface ParsedMemoryRange {
  records: MemoryRecord[];
  scanned: number;
  skipped: number;
  bytesScanned: number;
  stoppedAtRecordCap: boolean;
  fpByRaw: Map<string, number[]>;
  fpOffsetsByRaw: Map<string, number[]>;
  fpRepresentative: Map<string, number>;
  recordOffsets: number[];
  fpHasLegacy: boolean;
  needsRes: boolean;
  maxResTs: number;
}

function parseMemoryRange(
  descriptor: number,
  startOffset: number,
  endOffset: number,
  options: {
    recordCap?: number;
    consumeTrailingPartialLine: boolean;
    contentHash?: ReturnType<typeof createHash>;
    buildIndex: boolean;
  },
): ParsedMemoryRange | undefined {
  const lineChunks: Buffer[] = [];
  let lineBytes = 0;
  let lineOversized = false;
  let stoppedAtRecordCap = false;
  let scanned = 0;
  let skipped = 0;
  let offset = startOffset;
  const records: MemoryRecord[] = [];
  const seenIds = new Set<string>();
  // Lazy exact index, built in this same byte pass (never a second scan):
  // raw fingerprint -> record indices + file offsets, plus the newest
  // record index per fingerprint as the dedup representative. For modern
  // v2-only files raw == canonical, so the representative is exact; legacy
  // families are resolved later via the migration index in the query layer.
  const fpByRaw = new Map<string, number[]>();
  const fpOffsetsByRaw = new Map<string, number[]>();
  const fpRepresentative = new Map<string, number>();
  const recordOffsets: number[] = [];
  let fpHasLegacy = false;
  let needsRes = false;
  let maxResTs = 0;
  let lineStartFileOffset = startOffset;

  const resetLine = (): void => {
    lineChunks.length = 0;
    lineBytes = 0;
    lineOversized = false;
  };
  const trackFailureIndex = (record: MemoryRecord, fileOffset: number): void => {
    if (!options.buildIndex) return;
    const index = records.length - 1;
    recordOffsets.push(fileOffset);
    if (record.kind !== "failure") return;
    const fp = record.fingerprint;
    const bucket = fpByRaw.get(fp);
    if (bucket === undefined) fpByRaw.set(fp, [index]);
    else bucket.push(index);
    const offsets = fpOffsetsByRaw.get(fp);
    if (offsets === undefined) fpOffsetsByRaw.set(fp, [fileOffset]);
    else offsets.push(fileOffset);
    fpRepresentative.set(fp, index);
    if (record.fingerprintV !== 2 || !/^[0-9a-f]{16}$/u.test(fp)) fpHasLegacy = true;
  };
  const consumeDecodedLine = (rawLine: string, nextStart: number): void => {
    const line = rawLine.trim();
    if (!line) {
      lineStartFileOffset = nextStart;
      return;
    }
    try {
      const record = parseMemoryRecord(JSON.parse(line));
      // Append-only history can contain a repeated id after a crash or a
      // manual merge. First valid provenance wins; later duplicates are
      // retained only as inert bytes in the file, never in operational state.
      if (record && !seenIds.has(record.id)) {
        if (options.recordCap !== undefined && records.length >= options.recordCap) {
          stoppedAtRecordCap = true;
          lineStartFileOffset = nextStart;
          return;
        }
        seenIds.add(record.id);
        records.push(record);
        if (record.kind === "fix") {
          needsRes = true;
          if (record.ts > maxResTs) maxResTs = record.ts;
        } else if (record.kind === "failure") {
          if (record.ts > maxResTs) maxResTs = record.ts;
        }
        trackFailureIndex(record, lineStartFileOffset);
      } else {
        skipped += 1;
      }
    } catch {
      // A corrupt line never kills the memory; the skipped count discloses it.
      skipped += 1;
    }
    lineStartFileOffset = nextStart;
  };
  const consumeLine = (nextStart: number): void => {
    if (lineBytes === 0 && !lineOversized) {
      resetLine();
      lineStartFileOffset = nextStart;
      return;
    }
    scanned += 1;
    if (lineOversized || lineBytes > MAX_MEMORY_LINE_BYTES) {
      skipped += 1;
      resetLine();
      lineStartFileOffset = nextStart;
      return;
    }
    const rawLine = lineChunks.length === 1
      ? lineChunks[0]!.toString("utf8")
      : Buffer.concat(lineChunks, lineBytes).toString("utf8");
    resetLine();
    consumeDecodedLine(rawLine, nextStart);
  };
  const consumeBytes = (chunk: Buffer, chunkStart: number): void => {
    let pos = 0;
    const len = chunk.byteLength;
    while (pos < len && !stoppedAtRecordCap) {
      const newline = chunk.indexOf(0x0a, pos);
      if (newline >= 0 && lineChunks.length === 0 && !lineOversized) {
        const nextStart = chunkStart + newline + 1;
        const partBytes = newline - pos;
        if (partBytes === 0) {
          lineStartFileOffset = nextStart;
        } else {
          scanned += 1;
          if (partBytes > MAX_MEMORY_LINE_BYTES) {
            skipped += 1;
            lineStartFileOffset = nextStart;
          } else {
            consumeDecodedLine(chunk.toString("utf8", pos, newline), nextStart);
          }
        }
        pos = newline + 1;
        continue;
      }
      const partEnd = newline < 0 ? len : newline;
      const partBytes = partEnd - pos;
      if (!lineOversized) {
        lineBytes += partBytes;
        if (lineBytes > MAX_MEMORY_LINE_BYTES) {
          lineOversized = true;
          lineChunks.length = 0;
        } else if (partBytes > 0) {
          // The read buffer is reused on the next syscall; retain carried
          // bytes as an immutable copy before that overwrite.
          lineChunks.push(Buffer.from(chunk.subarray(pos, partEnd)));
        }
      }
      if (newline < 0) break;
      consumeLine(chunkStart + newline + 1);
      pos = newline + 1;
    }
  };

  const buffer = Buffer.alloc(MEMORY_READ_CHUNK_BYTES);
  while (offset < endOffset && !stoppedAtRecordCap) {
    const requested = Math.min(buffer.byteLength, endOffset - offset);
    const count = readSync(descriptor, buffer, 0, requested, offset);
    if (count <= 0) return undefined;
    const chunkStart = offset;
    offset += count;
    const bytes = buffer.subarray(0, count);
    options.contentHash?.update(bytes);
    consumeBytes(bytes, chunkStart);
  }
  if (!stoppedAtRecordCap && options.consumeTrailingPartialLine) {
    consumeLine(offset);
  }
  return {
    records,
    scanned,
    skipped,
    bytesScanned: offset - startOffset,
    stoppedAtRecordCap,
    fpByRaw,
    fpOffsetsByRaw,
    fpRepresentative,
    recordOffsets,
    fpHasLegacy,
    needsRes,
    maxResTs,
  };
}

function isNonWhitespaceByte(byte: number): boolean {
  return byte !== 0x20 && byte !== 0x09 && byte !== 0x0d && byte !== 0x0b && byte !== 0x0c;
}

/**
 * Scan backward from EOF in 64 KiB byte chunks without decoding UTF-8, stopping
 * after `recordCap` non-whitespace lines or `MAX_MEMORY_FILE_BYTES` bytes.
 */
function findTailStartOffset(
  descriptor: number,
  totalBytes: number,
  recordCap: number,
): number | undefined {
  const minReadOffset = Math.max(0, totalBytes - MAX_MEMORY_FILE_BYTES);
  const buffer = Buffer.alloc(MEMORY_READ_CHUNK_BYTES);
  let cursor = totalBytes;
  let nonBlankLines = 0;
  let hasNonWhitespace = false;
  let earliestNewlineOffset: number | undefined;

  while (cursor > minReadOffset) {
    const requested = Math.min(buffer.byteLength, cursor - minReadOffset);
    const readPos = cursor - requested;
    let filled = 0;
    while (filled < requested) {
      const count = readSync(descriptor, buffer, filled, requested - filled, readPos + filled);
      if (count <= 0) return undefined;
      filled += count;
    }
    const chunk = buffer.subarray(0, requested);
    let searchLimit = requested - 1;
    while (searchLimit >= 0) {
      const idx = chunk.lastIndexOf(0x0a, searchLimit);
      if (!hasNonWhitespace) {
        for (let i = searchLimit; i > idx; i -= 1) {
          if (isNonWhitespaceByte(chunk[i]!)) {
            hasNonWhitespace = true;
            break;
          }
        }
      }
      if (idx < 0) break;
      if (hasNonWhitespace) {
        nonBlankLines += 1;
        if (nonBlankLines === recordCap) {
          return readPos + idx + 1;
        }
        hasNonWhitespace = false;
      }
      earliestNewlineOffset = readPos + idx;
      searchLimit = idx - 1;
    }
    cursor = readPos;
  }

  if (minReadOffset === 0) return 0;
  return earliestNewlineOffset !== undefined ? earliestNewlineOffset + 1 : totalBytes;
}

function computeOldestWindowTs(records: readonly MemoryRecord[]): number | undefined {
  let oldest: number | undefined;
  for (const record of records) {
    if (record.kind !== "failure" && record.kind !== "fix" && record.kind !== "association") continue;
    if (oldest === undefined || record.ts < oldest) oldest = record.ts;
  }
  return oldest;
}

export function loadMemoryChecked(path = resolveRockyPaths().memory, now = Date.now()): MemoryLoadResult {
  let descriptor: number | undefined;
  let listed: BigIntStats | undefined;
  let opened: BigIntStats | undefined;
  try {
    listed = lstatSync(path, { bigint: true });
    if (!regularDescriptorSafe(listed) || !sameFilesystemIdentity(listed, listed)) {
      return emptyLoad(false, statBytes(listed.size), "read-race");
    }

    const listedKey = memorySnapshotKey(path, listed);
    const cachedEntry = getMemoryCacheEntry(path);
    if (cachedEntry !== undefined && cachedEntry.key === listedKey && cachedEntry.witness !== undefined) {
      // Metadata is only a fast candidate. Verify every accepted byte before
      // reusing records so rapid same-size rewrites cannot poison answers or
      // mutation decisions with a stale snapshot.
      const witness = memoryContentWitness(path, listed);
      if (witness === cachedEntry.witness) {
        memoryCacheHitCount += 1;
        if (!cachedEntry.needsRes) {
          const cached = cachedEntry.records as MemoryRecord[];
          publishFingerprintIndex(cached, cachedEntry.fpByRaw, cachedEntry.fpHasLegacy);
          publishRecordOffsets(cached, cachedEntry.fpOffsets);
          return { records: cached, complete: cachedEntry.complete, coverage: cachedEntry.coverage };
        }
        if (now >= cachedEntry.maxResTs) {
          if (cachedEntry.resolvedRecords === undefined) {
            const records = materializeMemoryRecords(cachedEntry.records);
            resolveMemoryRecords(records, now);
            const frozen = freezeMaterializedRecords(records);
            publishFingerprintIndex(frozen, cachedEntry.fpByRaw, cachedEntry.fpHasLegacy);
            publishRecordOffsets(frozen, cachedEntry.fpOffsets);
            cachedEntry.resolvedRecords = frozen;
          }
          return { records: cachedEntry.resolvedRecords, complete: cachedEntry.complete, coverage: cachedEntry.coverage };
        }
        const records = materializeMemoryRecords(cachedEntry.records);
        resolveMemoryRecords(records, now);
        const frozen = freezeMaterializedRecords(records);
        publishFingerprintIndex(frozen, cachedEntry.fpByRaw, cachedEntry.fpHasLegacy);
        publishRecordOffsets(frozen, cachedEntry.fpOffsets);
        return { records: frozen, complete: cachedEntry.complete, coverage: cachedEntry.coverage };
      }
    }

    descriptor = openSync(path, readFlags());
    opened = fstatSync(descriptor, { bigint: true });
    if (!regularDescriptorSafe(opened) || !sameFilesystemIdentity(listed, opened)) {
      return emptyLoad(false, statBytes(listed.size), "read-race");
    }

    const totalBytes = statBytes(opened.size);
    const recordCap = maxSupportedMemoryRecords();
    const overByteCap = opened.size > BigInt(MAX_MEMORY_FILE_BYTES);

    let isTailMode = overByteCap;
    let startOffset = 0;
    let parsed: ParsedMemoryRange | undefined;
    let witnessHash: ReturnType<typeof createHash> | undefined;

    if (!overByteCap) {
      witnessHash = createHash("sha256");
      parsed = parseMemoryRange(descriptor, 0, totalBytes, {
        recordCap,
        consumeTrailingPartialLine: true,
        contentHash: witnessHash,
        buildIndex: true,
      });
      if (!parsed) {
        // A regular file advertised bytes still remaining but returned no
        // bytes. Do not parse/cache this partial snapshot as complete.
        clearMemoryCacheEntry(path);
        return emptyLoad(false, totalBytes, "read-race");
      }
      if (parsed.stoppedAtRecordCap) {
        isTailMode = true;
      }
    }

    if (isTailMode) {
      witnessHash = undefined;
      parsed = undefined;
      const tailStart = findTailStartOffset(descriptor, totalBytes, recordCap);
      if (tailStart === undefined) {
        clearMemoryCacheEntry(path);
        return emptyLoad(false, totalBytes, "read-race");
      }
      startOffset = tailStart;
      parsed = parseMemoryRange(descriptor, startOffset, totalBytes, {
        consumeTrailingPartialLine: true,
        buildIndex: false,
      });
      if (!parsed) {
        clearMemoryCacheEntry(path);
        return emptyLoad(false, totalBytes, "read-race");
      }
    }

    const after = fstatSync(descriptor, { bigint: true });
    const afterKey = memorySnapshotKey(path, after);
    if (!regularDescriptorSafe(after) || !sameFilesystemIdentity(opened, after)
      || !sameFilesystemIdentity(listed, after)
      || memorySnapshotKey(path, opened) !== afterKey
      || listedKey !== afterKey) {
      clearMemoryCacheEntry(path);
      return emptyLoad(false, totalBytes, "read-race");
    }

    const records = isTailMode && parsed!.records.length > recordCap
      ? parsed!.records.slice(-recordCap)
      : parsed!.records;
    const scanned = parsed!.scanned;
    const skipped = parsed!.skipped;
    const bytesScanned = isTailMode ? totalBytes - startOffset : parsed!.bytesScanned;
    const truncated = isTailMode ? 1 : 0;
    const complete = !isTailMode && skipped === 0;
    const reason: MemoryCoverage["reason"] = isTailMode
      ? (overByteCap ? "file-size-cap" : "record-cap")
      : undefined;
    const oldestTs = isTailMode ? computeOldestWindowTs(records) : undefined;
    const coverage: MemoryCoverage = Object.freeze({
      version: MEMORY_FORMAT_VERSION,
      scanned,
      skipped,
      truncated,
      bytesScanned,
      bytesTotal: totalBytes,
      complete,
      ...(reason === undefined ? {} : { reason }),
      ...(isTailMode ? { window: "tail" as const, startOffset } : {}),
      ...(oldestTs === undefined ? {} : { oldestTs }),
    });
    const frozenRecords = Object.freeze(records.map(freezeMemoryRecord));
    memoryParseCount += 1;
    // A complete or skipped snapshot within the byte envelope is stable
    // bounded evidence and may be reused with explicit metadata. Tail
    // snapshots are intentionally not cached and publish no sidecar index.
    const witness = !isTailMode ? witnessHash?.digest("hex") : undefined;
    let newEntry: MemoryCacheEntry | undefined;
    if (witness !== undefined) {
      newEntry = {
        path,
        key: afterKey,
        witness,
        records: frozenRecords,
        complete,
        coverage,
        fpByRaw: parsed!.fpByRaw,
        fpOffsets: [...parsed!.recordOffsets],
        fpOffsetsByRaw: parsed!.fpOffsetsByRaw,
        fpRepresentative: parsed!.fpRepresentative,
        fpHasLegacy: parsed!.fpHasLegacy,
        needsRes: parsed!.needsRes,
        maxResTs: parsed!.maxResTs,
      };
      setMemoryCacheEntry(path, newEntry);
      publishFingerprintIndex(frozenRecords as MemoryRecord[], parsed!.fpByRaw, parsed!.fpHasLegacy);
      publishRecordOffsets(frozenRecords as MemoryRecord[], [...parsed!.recordOffsets]);
    } else {
      clearMemoryCacheEntry(path);
    }
    if (!parsed!.needsRes) {
      return { records: frozenRecords as MemoryRecord[], complete, coverage };
    }
    const materialized = materializeMemoryRecords(frozenRecords);
    resolveMemoryRecords(materialized, now);
    const frozenMaterialized = freezeMaterializedRecords(materialized);
    if (witness !== undefined) {
      publishFingerprintIndex(frozenMaterialized, parsed!.fpByRaw, parsed!.fpHasLegacy);
      publishRecordOffsets(frozenMaterialized, [...parsed!.recordOffsets]);
      if (newEntry !== undefined && now >= newEntry.maxResTs) {
        newEntry.resolvedRecords = frozenMaterialized;
      }
    }
    return { records: frozenMaterialized, complete, coverage };
  } catch {
    // Missing memory is a complete empty state; every other read failure is
    // incomplete and must be treated conservatively by mutation callers.
    // If the first lstat succeeded, a later open/read failure is a replacement
    // or I/O race even when a second lstat now reports ENOENT.
    if (listed !== undefined) {
      clearMemoryCacheEntry(path);
      return emptyLoad(false, statBytes(listed.size), "read-race");
    }
    try {
      if (lstatSync(path, { bigint: true }).isFile()) return emptyLoad(false, 0, "read-race");
    } catch (error) {
      if ((error as NodeJS.ErrnoException).code === "ENOENT") {
        clearMemoryCacheEntry(path);
        return emptyLoad(true, 0);
      }
    }
    clearMemoryCacheEntry(path);
    return emptyLoad(false, 0, "read-race");
  } finally {
    if (descriptor !== undefined) {
      try {
        closeSync(descriptor);
      } catch {
        // A failed close must not expose memory-read details to callers.
      }
    }
  }

}

/** Backward-compatible reader: malformed lines and unreadable files read as empty. */
export function loadMemory(path = resolveRockyPaths().memory, now = Date.now()): MemoryRecord[] {
  return loadMemoryChecked(path, now).records;
}

function validateStoredIdentity(
  cmd: string,
  value: string,
  reliable: boolean | undefined,
  platform: NodeJS.Platform | undefined,
): { value: string; reliable: boolean } {
  const derived = commandIdentity(cmd, { platform: platform ?? "unknown" });
  return { value, reliable: reliable === true && derived.reliable && value === derived.value };
}
