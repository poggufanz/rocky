import { Buffer } from "node:buffer";
import { createHash } from "node:crypto";
import { closeSync, constants, opendirSync, fstatSync, lstatSync, openSync, readSync, realpathSync } from "node:fs";
import { dirname, isAbsolute, relative, resolve } from "node:path";
import { NO_BLOCK_FLAG, NO_FOLLOW_FLAG, regularDescriptorSafe, sameFilesystemIdentity } from "./fs-safety.js";
import {
  isLifecycleRationaleSource,
  isOperationalMemoryRecord,
  isSafeRepoRelativePath,
  sameCwd,
  type CodeCitation,
  type MemoryRecord,
  type PredicateSignature,
  type RationaleFileAnchor,
  type RationaleRecord,
} from "./memory-read.js";
import type { InvariantNote } from "./invariants.js";
import { explainContentHash } from "./teach.js";

/** Write-time cap: larger files are not hashed, so they get no anchor. */
export const MAX_ANCHOR_HASH_BYTES = 1024 * 1024;
/** Read-time cap: aligned with write-time cap (1 MiB per file per query); no `git` subprocess. */
export const MAX_READ_ANCHOR_BYTES = MAX_ANCHOR_HASH_BYTES;
/** A cited span's hash is searched this many lines either side of its recorded start. */
const CITATION_LINE_SLACK = 25;
/** Longer cited spans are not re-hashed at read time; witnesses still apply. */
const MAX_CITATION_SPAN_LINES = 200;

function inside(root: string, target: string): boolean {
  const rel = relative(root, target);
  return rel.length > 0 && !rel.startsWith("..") && !isAbsolute(rel);
}

/**
 * No-follow bounded read of one repo-relative regular file under `cwd`.
 * Returns at most `cap` bytes; `complete` is false when the file is larger.
 * With `allowTruncated: false` an oversized file returns undefined before any
 * open or allocation (write-time anchoring); with `true` its prefix is read
 * (read-time witness search). Undefined when the path is unsafe, missing, a
 * symlink, resolves outside `cwd`, or changes during the read (identity
 * recheck as in `readConsentedFileBytes`).
 */
export function readSafePrefix(
  root: string | undefined,
  relPath: string,
  cap: number,
  allowTruncated: boolean,
  dirRealpathCache?: Map<string, string | undefined>,
): { bytes: Buffer; complete: boolean } | undefined {
  if (root === undefined || !isSafeRepoRelativePath(relPath)) return undefined;
  try {
    const target = resolve(root, relPath);
    if (!inside(root, target)) return undefined;
    const pre = lstatSync(target, { bigint: true });
    if (!regularDescriptorSafe(pre) || (!allowTruncated && pre.size > BigInt(cap))) return undefined;
    // A symlinked ancestor directory can still lead outside the root.
    if (dirRealpathCache !== undefined) {
      const parent = dirname(target);
      let realParent: string | undefined;
      if (dirRealpathCache.has(parent)) {
        realParent = dirRealpathCache.get(parent);
      } else {
        try { realParent = realpathSync(parent); } catch { realParent = undefined; }
        dirRealpathCache.set(parent, realParent);
      }
      if (realParent === undefined || (realParent !== root && !inside(root, realParent))) return undefined;
    } else if (!inside(root, realpathSync(target))) {
      return undefined;
    }
    const fd = openSync(target, constants.O_RDONLY | NO_FOLLOW_FLAG | NO_BLOCK_FLAG);
    try {
      const opened = fstatSync(fd, { bigint: true });
      if (!regularDescriptorSafe(opened) || !sameFilesystemIdentity(pre, opened)) return undefined;
      const complete = opened.size <= BigInt(cap);
      if (!complete && !allowTruncated) return undefined;
      // Sized to the file; one byte past a complete file detects growth during the read.
      const buf = Buffer.alloc(complete ? Number(opened.size) + 1 : cap);
      let offset = 0;
      while (offset < buf.byteLength) {
        const read = readSync(fd, buf, offset, buf.byteLength - offset, null);
        if (read <= 0) break;
        offset += read;
      }
      if (complete && BigInt(offset) > opened.size) return undefined;
      const after = fstatSync(fd, { bigint: true });
      if (!sameFilesystemIdentity(opened, after) || after.size !== opened.size) return undefined;
      return { bytes: buf.subarray(0, offset), complete };
    } finally {
      closeSync(fd);
    }
  } catch {
    // fail-open for the caller: unreadable reads as absent.
    return undefined;
  }
}

/** Real path of `cwd`, or undefined when it cannot be resolved (reads then report absent). */
function realRoot(cwd: string): string | undefined {
  try {
    return realpathSync(cwd);
  } catch {
    // fail-open for the caller: an unresolvable root reads as absent.
    return undefined;
  }
}

function digestOf(bytes: Buffer): string {
  return createHash("sha256").update(bytes).digest("hex").slice(0, 32);
}

/**
 * sha256/32 of one repo-relative regular file under `cwd`; undefined when the
 * path is unsafe, a symlink, resolves outside `cwd`, changes during the read,
 * or exceeds the cap.
 */
export function computeFileAnchor(cwd: string, relPath: string): RationaleFileAnchor | undefined {
  const read = readSafePrefix(realRoot(cwd), relPath, MAX_ANCHOR_HASH_BYTES, false);
  // fail-open: an unreadable or oversized file gets no anchor; the reason is still recorded.
  if (read === undefined || !read.complete) return undefined;
  return { path: relPath, digest: digestOf(read.bytes) };
}

/** Anchors for every readable named file, or undefined when none was named or none could be hashed. */
export function captureFileAnchors(cwd: string, files: readonly string[] | undefined): RationaleFileAnchor[] | undefined {
  if (files === undefined) return undefined;
  const anchors = files.flatMap((file) => computeFileAnchor(cwd, file) ?? []);
  return anchors.length === 0 ? undefined : anchors;
}

export type RationaleTier = "repo-invariant" | "human" | "test-anchored" | "candidate";
export type AnchorStatus = "fresh" | "drifted" | "stale" | "unanchored";
export type RationaleEvidenceStatus = "invalidated" | "relocated" | "renamed" | "uncertain";
export interface RationaleEvidence {
  status: RationaleEvidenceStatus;
  path?: string;
  unknown?: string;
}
export interface LifecycleState { retired: boolean; accepted: boolean; supersededBy?: string; promoted: boolean }
/** Per-query read of one file. `digest` is undefined when the file exceeded `MAX_READ_ANCHOR_BYTES`. */
export interface CachedFileRead {
  exists: boolean;
  digest?: string;
  content: string;
  lines?: string[];
}
export interface RationaleStanding {
  tier: RationaleTier;
  status: AnchorStatus;
  hidden: boolean;
  lifecycle: LifecycleState;
  witnessMatched: number;
  witnessTotal: number;
  exclusiveWarning: boolean;
  /** Repo-invariant tier only: the `Id:` the invariant declares, when it declares one. */
  invariantId?: string;
  /** Structured read-time verification evidence when a cited rationale drifted, relocated, renamed, or hit a search cap. */
  evidence?: RationaleEvidence;
}

const EXCLUSIVE_QUANTIFIER_RE = /(?<!-)\b(?:only|never|always|exclusively|solely|must\s+not|do\s+not\s+include|hanya)\b/iu;
const TEST_FILE_RE = /(?:^|\/)(?:test|tests|__tests__|spec|specs|e2e|integration)\/|(?:^|\/)test_[^/]+\.[^./]+$|[._-](?:test|spec)\.[^./]+$/i;
const CAMEL_TEST_SUFFIX_RE = /[a-z0-9](?:Test|Tests|Spec|Specs)\.[^./]+$/;
const MISSING_FILE: CachedFileRead = { exists: false, content: "", lines: [] };

export function findExclusiveQuantifier(text: string): string | undefined {
  const match = EXCLUSIVE_QUANTIFIER_RE.exec(text);
  return match?.[0]?.toLowerCase().replace(/\s+/gu, " ");
}

export function hasExclusiveQuantifier(text: string): boolean {
  return EXCLUSIVE_QUANTIFIER_RE.test(text);
}

export function isTestFilePath(path: string): boolean {
  const normalized = path.includes("\\") ? path.replace(/\\/gu, "/") : path;
  return TEST_FILE_RE.test(normalized) || CAMEL_TEST_SUFFIX_RE.test(normalized);
}

function isAsciiWordChar(code: number): boolean {
  return (code >= 48 && code <= 57) ||
    (code >= 65 && code <= 90) ||
    (code >= 97 && code <= 122) ||
    code === 95 || code === 36;
}

/** Case-sensitive whole-word symbol check without regex allocation per call. */
export function hasWholeWord(text: string, symbol: string): boolean {
  if (symbol.length === 0 || text.length < symbol.length) return false;
  let at = text.indexOf(symbol);
  while (at !== -1) {
    const beforeOk = at === 0 || !isAsciiWordChar(text.charCodeAt(at - 1));
    const end = at + symbol.length;
    const afterOk = end === text.length || !isAsciiWordChar(text.charCodeAt(end));
    if (beforeOk && afterOk) return true;
    at = text.indexOf(symbol, at + 1);
  }
  return false;
}

/** One `realpathSync(cwd)` per query: keyed on the query's file cache so it lives exactly as long. */
const queryRoots = new WeakMap<Map<string, CachedFileRead>, Map<string, string | undefined>>();
const queryDirRealpaths = new WeakMap<Map<string, CachedFileRead>, Map<string, string | undefined>>();

function queryRoot(cwd: string, cache: Map<string, CachedFileRead>): string | undefined {
  let roots = queryRoots.get(cache);
  if (roots === undefined) {
    roots = new Map();
    queryRoots.set(cache, roots);
  }
  if (!roots.has(cwd)) roots.set(cwd, realRoot(cwd));
  return roots.get(cwd);
}

function queryDirCache(cache: Map<string, CachedFileRead>): Map<string, string | undefined> {
  let dirs = queryDirRealpaths.get(cache);
  if (dirs === undefined) {
    dirs = new Map();
    queryDirRealpaths.set(cache, dirs);
  }
  return dirs;
}

export function readBoundedFile(cwd: string, relPath: string, cache: Map<string, CachedFileRead>): CachedFileRead {
  const norm = relPath.includes("\\") ? relPath.replace(/\\/gu, "/") : relPath;
  const key = `${cwd}\0${norm}`;
  const cached = cache.get(key);
  if (cached !== undefined) return cached;
  const read = readSafePrefix(queryRoot(cwd, cache), relPath, MAX_READ_ANCHOR_BYTES, true, queryDirCache(cache));
  let entry = MISSING_FILE;
  if (read !== undefined) {
    const content = read.bytes.toString("utf8");
    // Preflight ruling: a truncated prefix is searched for witnesses but never compared as a digest.
    entry = {
      exists: true,
      ...(read.complete ? { digest: digestOf(read.bytes) } : {}),
      content,
    };
  }
  cache.set(key, entry);
  return entry;
}

function fileLines(file: CachedFileRead): string[] {
  if (file.lines === undefined) file.lines = file.content.split(/\r?\n/u);
  return file.lines;
}

/** Folds human lifecycle events by target id. Agent-authored lifecycle records never change standing. */
export function foldRationaleLifecycle(records: readonly MemoryRecord[]): Map<string, LifecycleState> {
  const states = new Map<string, LifecycleState>();
  for (const record of records) {
    if (record.kind !== "rationale" || !isLifecycleRationaleSource(record.source)) continue;
    if (record.agent !== "human" || record.target === undefined) continue;
    const prev = states.get(record.target) ?? { retired: false, accepted: false, promoted: false };
    switch (record.source) {
      case "retire": states.set(record.target, { ...prev, retired: true }); break;
      case "accept": states.set(record.target, { ...prev, accepted: true }); break;
      case "supersede":
        states.set(record.target, {
          ...prev,
          retired: true,
          ...(record.supersededBy === undefined ? {} : { supersededBy: record.supersededBy }),
        });
        break;
      case "promote": states.set(record.target, { ...prev, promoted: true }); break;
    }
  }
  return states;
}

/** True when the recorded span hash is found within ±CITATION_LINE_SLACK lines of the recorded start. */
function snippetMatches(citation: CodeCitation, file: CachedFileRead): boolean {
  if (citation.lineStart === undefined) return false;
  const span = (citation.lineEnd ?? citation.lineStart) - citation.lineStart + 1;
  if (span < 1 || span > MAX_CITATION_SPAN_LINES) return false;
  const lines = fileLines(file);
  const maxStart = lines.length - span;
  if (maxStart < 0) return false;
  const target = citation.lineStart - 1;
  const first = Math.max(0, target - CITATION_LINE_SLACK);
  const last = Math.min(maxStart, target + CITATION_LINE_SLACK);
  // Check exact recorded line first, then expand outward so unshifted citations hash once instead of 26x.
  const matchesAt = (start: number): boolean =>
    explainContentHash(lines.slice(start, start + span).join("\n")) === citation.snippetHash;
  if (target >= first && target <= last && matchesAt(target)) return true;
  for (let delta = 1; delta <= CITATION_LINE_SLACK; delta += 1) {
    const down = target + delta;
    if (down >= first && down <= last && matchesAt(down)) return true;
    const up = target - delta;
    if (up >= first && up <= last && matchesAt(up)) return true;
  }
  return false;
}

/** Bounded full-file span hash match used for shifted-line predicate guard and moved-file verification. */
function snippetMatchesAnywhere(citation: CodeCitation, file: CachedFileRead): boolean {
  const span = (citation.lineEnd ?? citation.lineStart ?? 1) - (citation.lineStart ?? 1) + 1;
  if (span < 1 || span > MAX_CITATION_SPAN_LINES) return false;
  const lines = fileLines(file);
  const maxStart = lines.length - span;
  if (maxStart < 0 || lines.length > 4000) return false;
  let needle: string | undefined;
  for (const token of citation.witnessTokens) {
    if (needle === undefined || token.length > needle.length) needle = token;
  }
  for (let start = 0; start <= maxStart; start += 1) {
    if (needle !== undefined) {
      let hasNeedle = false;
      for (let off = 0; off < span; off += 1) {
        if (lines[start + off]!.includes(needle)) { hasNeedle = true; break; }
      }
      if (!hasNeedle) continue;
    }
    if (explainContentHash(lines.slice(start, start + span).join("\n")) === citation.snippetHash) return true;
  }
  return false;
}

// The persisted predicate format keeps the first eight distinct values in each list.
const MAX_PREDICATE_TERMS = 8;

/** Compact canonical predicate signature used both at write time (`rule-gate`) and read time (`anchor-status`). */
export function extractPredicateSignature(text: string): PredicateSignature | undefined {
  // Strip Rust return arrow `->` and JS/TS fat arrow `=>` so `>` never pollutes comparison operators.
  const cleaned = text.replace(/->|=>/gu, " ");
  const operators: string[] = [];
  for (const [raw] of cleaned.matchAll(/!==|===|<=|>=|!=|==|%|<|>/gu)) {
    const op = raw === "===" ? "==" : raw === "!==" ? "!=" : raw;
    if (!operators.includes(op)) operators.push(op);
    if (operators.length === MAX_PREDICATE_TERMS) break;
  }
  const negated = /(?<![=!])!\s*(?:\(|[A-Za-z_$])/u.test(cleaned)
    || /(?<!\b(?:do|does|did|must|should|would|could|will|can|is|are|was|were|has|have|had)\s+)\bnot\s*(?:\(|[A-Za-z_$])/iu.test(cleaned);
  if (operators.length === 0 && !negated) return undefined;
  const constants: string[] = [];
  for (const [value] of cleaned.matchAll(/(?<![\w$])(?:0x[\da-f]+|\d+(?:\.\d+)?)(?![\w$])/giu)) {
    if (!constants.includes(value)) constants.push(value);
    if (constants.length === MAX_PREDICATE_TERMS) break;
  }
  const boundary = operators.find((v) => v === "<" || v === "<=" || v === ">" || v === ">=");
  const divisibility = cleaned.match(/%\s*([\d.]+)/u)?.[1];
  const equality = operators.find((v) => v === "==" || v === "!=");
  return {
    operators,
    constants,
    negated,
    polarity: negated ? "negative" : "positive",
    ...(boundary === undefined ? {} : { boundary }),
    ...(divisibility === undefined ? {} : { divisibility }),
    ...(equality === undefined ? {} : { equality }),
  };
}

function predicateDiffers(expected: PredicateSignature | undefined, actual: PredicateSignature | undefined): boolean {
  if (expected === undefined) return false;
  if (actual === undefined) return true;
  if (expected.negated !== actual.negated || expected.polarity !== actual.polarity) return true;
  if (expected.boundary !== actual.boundary || expected.divisibility !== actual.divisibility || expected.equality !== actual.equality) return true;
  if (expected.operators.length !== actual.operators.length || expected.constants.length !== actual.constants.length) return true;
  for (let i = 0; i < expected.operators.length; i += 1) {
    if (expected.operators[i] !== actual.operators[i]) return true;
  }
  for (let i = 0; i < expected.constants.length; i += 1) {
    if (expected.constants[i] !== actual.constants[i]) return true;
  }
  return false;
}

interface CitationCheck { exists: boolean; snippetMatched: boolean; matched: number; total: number; intact: boolean; predicateInvalidated: boolean }

function locateLiveSpanStart(lines: readonly string[], targetLine: number, primarySymbol: string | undefined): number {
  const clamped = Math.min(Math.max(0, targetLine), Math.max(0, lines.length - 1));
  if (primarySymbol === undefined) return clamped;
  if (lines[clamped] !== undefined && hasWholeWord(lines[clamped]!, primarySymbol)) return clamped;
  let bestLine = -1;
  let bestDist = Number.POSITIVE_INFINITY;
  const limit = Math.min(lines.length, 2000);
  for (let i = 0; i < limit; i += 1) {
    if (!hasWholeWord(lines[i]!, primarySymbol)) continue;
    const dist = Math.abs(i - clamped);
    if (dist < bestDist) {
      bestDist = dist;
      bestLine = i;
    }
  }
  return bestLine >= 0 ? bestLine : clamped;
}

function checkCitation(
  citation: CodeCitation,
  cwd: string,
  cache: Map<string, CachedFileRead>,
  primarySymbol?: string,
): CitationCheck {
  const file = readBoundedFile(cwd, citation.path, cache);
  const total = citation.witnessTokens.length;
  if (!file.exists) return { exists: false, snippetMatched: false, matched: 0, total, intact: false, predicateInvalidated: false };
  const snippetMatched = snippetMatches(citation, file);
  let matched = 0;
  for (let i = 0; i < total; i += 1) {
    if (file.content.includes(citation.witnessTokens[i]!)) matched += 1;
  }
  const intact = snippetMatched || (total > 0 && matched * 2 >= total);
  let predicateInvalidated = false;
  if (!snippetMatched && citation.lineStart !== undefined) {
    const expectedPredicate = citation.predicate;
    if (expectedPredicate !== undefined) {
      // Only check predicate inversion when the primary symbol is still present in the file
      // and the exact cited snippet has not simply shifted beyond ±CITATION_LINE_SLACK lines.
      const symbolPresent = primarySymbol === undefined || hasWholeWord(file.content, primarySymbol);
      if (symbolPresent && !snippetMatchesAnywhere(citation, file)) {
        const span = Math.max(1, (citation.lineEnd ?? citation.lineStart) - citation.lineStart + 1);
        const lines = fileLines(file);
        const start = locateLiveSpanStart(lines, citation.lineStart - 1, primarySymbol);
        const end = Math.min(lines.length, start + span);
        let actual = extractPredicateSignature(lines.slice(start, end).join("\n"));
        if (actual === undefined && span < 6 && end < lines.length) {
          actual = extractPredicateSignature(lines.slice(start, Math.min(lines.length, start + span + 2)).join("\n"));
        }
        if (actual !== undefined && predicateDiffers(expectedPredicate, actual)) {
          predicateInvalidated = true;
        }
      }
    }
  }
  return { exists: true, snippetMatched, matched, total, intact, predicateInvalidated };
}

/**
 * Derives a rationale's standing at read time from its source, human
 * lifecycle events, and live anchor state. Never reads a stored authority.
 */
export function evaluateRationaleStanding(
  record: RationaleRecord,
  lifecycle: ReadonlyMap<string, LifecycleState>,
  cwd: string,
  fileCache: Map<string, CachedFileRead>,
): RationaleStanding {
  const life = lifecycle.get(record.id) ?? { retired: false, accepted: false, promoted: false };
  const exclusiveWarning = hasExclusiveQuantifier(record.excerpt);
  const humanTier = record.source === "human" || life.accepted;
  if (record.anchorCorrupt === true) {
    return {
      tier: humanTier ? "human" : "candidate",
      status: "stale",
      hidden: true,
      lifecycle: life,
      witnessMatched: 0,
      witnessTotal: 0,
      exclusiveWarning,
    };
  }

  const anchors = record.anchors ?? [];
  const citations = record.citations ?? [];
  let anchorsMissing = false;
  let anchorsMatch = true;
  let sourceAnchorCount = 0;
  let sourceAnchorMissing = false;
  let testAnchorMissing = false;
  for (let i = 0; i < anchors.length; i += 1) {
    const anchor = anchors[i]!;
    const file = readBoundedFile(cwd, anchor.path, fileCache);
    const isTest = isTestFilePath(anchor.path);
    if (!isTest) sourceAnchorCount += 1;
    if (!file.exists) {
      anchorsMissing = true;
      anchorsMatch = false;
      if (isTest) testAnchorMissing = true;
      else sourceAnchorMissing = true;
    } else if (file.digest === undefined || file.digest !== anchor.digest) {
      anchorsMatch = false;
    }
  }

  let witnessMatched = 0;
  let witnessTotal = 0;
  let allChecksIntact = true;
  let allSnippets = true;
  let sourceCheckCount = 0;
  let sourceChecksIntact = true;
  let predicateInvalidated = false;
  let invalidatedPath: string | undefined;
  let testCheckIntactAny = false;
  let testCheckBrokenAny = false;
  const primarySymbol = record.claimSymbols?.[0];
  for (let i = 0; i < citations.length; i += 1) {
    const citation = citations[i]!;
    const check = checkCitation(citation, cwd, fileCache, primarySymbol);
    if (check.predicateInvalidated) {
      predicateInvalidated = true;
      invalidatedPath ??= citation.path;
    }
    witnessMatched += check.matched;
    witnessTotal += check.total;
    if (!check.intact) allChecksIntact = false;
    if (!check.snippetMatched) allSnippets = false;
    if (isTestFilePath(citation.path)) {
      if (check.intact) testCheckIntactAny = true;
      else testCheckBrokenAny = true;
    } else {
      sourceCheckCount += 1;
      if (!check.intact) sourceChecksIntact = false;
    }
  }

  // Separate primary source/contract anchors from auxiliary test anchors:
  // a broken/missing source file always fails closed as stale (an intact test
  // never masks dead production code), while a missing/moved test file alone
  // degrades standing to drifted/candidate instead of hiding an intact contract.
  const hasSourceEvidence = sourceAnchorCount > 0 || sourceCheckCount > 0;
  const primaryAnchorsMissing = hasSourceEvidence ? sourceAnchorMissing : anchorsMissing;
  const primaryChecksIntact = hasSourceEvidence ? sourceChecksIntact : allChecksIntact;
  const testEvidenceDegraded = hasSourceEvidence && (testAnchorMissing || testCheckBrokenAny);

  // Any code symbol named in the claim itself that existed at write time must still
  // exist in at least one cited/anchored file; refactored-away helpers fail closed as stale.
  let claimSymbolsIntact = true;
  const claimSymbols = record.claimSymbols ?? [];
  if (claimSymbols.length > 0 && !(anchors.length > 0 && !anchorsMissing && anchorsMatch)) {
    const filesForSymbols = new Map<string, CachedFileRead>();
    for (const anchor of anchors) {
      filesForSymbols.set(anchor.path, readBoundedFile(cwd, anchor.path, fileCache));
    }
    for (const citation of citations) {
      if (!filesForSymbols.has(citation.path)) filesForSymbols.set(citation.path, readBoundedFile(cwd, citation.path, fileCache));
    }
    for (const relPath of record.files ?? []) {
      if (!filesForSymbols.has(relPath)) filesForSymbols.set(relPath, readBoundedFile(cwd, relPath, fileCache));
    }
    const existingFiles = [...filesForSymbols.values()].filter((file) => file.exists);
    if (existingFiles.length === 0) {
      claimSymbolsIntact = false;
    } else if (existingFiles.every((file) => file.digest !== undefined)) {
      claimSymbolsIntact = claimSymbols.every((sym) => existingFiles.some((file) => hasWholeWord(file.content, sym)));
    }
  }

  let status: AnchorStatus;
  if (primaryAnchorsMissing || !primaryChecksIntact || !claimSymbolsIntact) {
    status = "stale";
  } else if (testEvidenceDegraded) {
    status = "drifted";
  } else if (citations.length > 0) {
    status = (anchors.length > 0 ? anchorsMatch : allSnippets) ? "fresh" : "drifted";
  } else if (anchors.length > 0) {
    status = anchorsMatch ? "fresh" : "drifted";
  } else {
    status = "unanchored";
  }

  // A stale note stays hidden: a symbol left in a comment is not a changed condition.
  const conditionChanged = predicateInvalidated && status !== "stale";
  if (conditionChanged) status = "drifted";

  const testAnchored = record.source === "propose" && status !== "stale" && primaryChecksIntact && testCheckIntactAny;
  const tier: RationaleTier = humanTier ? "human" : testAnchored ? "test-anchored" : "candidate";

  return {
    tier,
    status,
    hidden: life.retired || life.promoted || status === "stale",
    lifecycle: life,
    witnessMatched,
    witnessTotal,
    exclusiveWarning: exclusiveWarning && !testAnchored,
    ...(conditionChanged ? { evidence: { status: "invalidated" as const, ...(invalidatedPath === undefined ? {} : { path: invalidatedPath }) } } : {}),
  };
}

/** The file a rationale's standing speaks about: first anchor, then first citation, then first named file. */
export function rationaleStandingPath(record: RationaleRecord): string | undefined {
  return record.anchors?.[0]?.path ?? record.citations?.[0]?.path ?? record.files?.[0];
}

export function tierRank(tier: RationaleTier): number {
  return tier === "repo-invariant" ? 0 : tier === "human" ? 1 : tier === "test-anchored" ? 2 : 3;
}

/**
 * Witness drift of one repo invariant against one guarded file under
 * `repoRoot`. Never "stale": a repo invariant is never hidden by drift.
 * Fresh when at least half the witness tokens are present, drifted below that
 * (or when the file is gone), unanchored when the note names no witness.
 */
export function evaluateInvariantWitnessDrift(
  note: InvariantNote,
  targetRelPath: string,
  repoRoot: string,
  fileCache: Map<string, CachedFileRead>,
): { status: "fresh" | "drifted" | "unanchored"; witnessMatched: number; witnessTotal: number } {
  const witness = note.witness ?? [];
  if (witness.length === 0) return { status: "unanchored", witnessMatched: 0, witnessTotal: 0 };
  const file = readBoundedFile(repoRoot, targetRelPath, fileCache);
  const witnessMatched = file.exists ? witness.filter((token) => file.content.includes(token)).length : 0;
  return { status: witnessMatched * 2 >= witness.length ? "fresh" : "drifted", witnessMatched, witnessTotal: witness.length };
}

export function driftRank(status: AnchorStatus): number {
  return status === "fresh" ? 0 : status === "unanchored" ? 1 : status === "drifted" ? 2 : 3;
}

export function compareRationaleStandings(a: RationaleStanding, b: RationaleStanding): number {
  return tierRank(a.tier) - tierRank(b.tier) || driftRank(a.status) - driftRank(b.status);
}

/**
 * Whether `candidate` can stand in for the note it names: not when it is older,
 * and not without files, because it would then show nowhere in its place. Of two
 * notes from the same millisecond that name each other, one must stay.
 */
export function canReplace(candidate: RationaleRecord, replaced: RationaleRecord): boolean {
  if (candidate.id === replaced.id || (candidate.files?.length ?? 0) === 0) return false;
  const namedBack = replaced.proposedSupersedes === candidate.id;
  return candidate.ts > replaced.ts || (candidate.ts === replaced.ts && (!namedBack || candidate.id > replaced.id));
}

/**
 * Whether a replacement still speaks for the rule it took over. A promoted one
 * does so only through its repo invariant, so its id must be in `promotedIds`:
 * the invariants the caller can show here.
 */
export function isActiveReplacement(id: string, standing: RationaleStanding, promotedIds: ReadonlySet<string>): boolean {
  return !standing.lifecycle.retired
    && standing.status !== "stale"
    && standing.evidence?.status !== "invalidated"
    && (!standing.lifecycle.promoted || promotedIds.has(id));
}

/**
 * Builds a lazy lookup of the newest active, non-stale replacement
 * (`proposedSupersedes`) of a rationale in the same repository (`cwd`), so a
 * replaced agent note is not shown next to its replacement and `hiddenStale`
 * does not emit a teaser for resolved drift. Performs no extra file reads when
 * no record carries `proposedSupersedes`.
 */
export function createProposedReplacementFinder(
  records: readonly MemoryRecord[],
  lifecycle: ReadonlyMap<string, LifecycleState>,
  fallbackCwd: string,
  now: number,
  fileCache: Map<string, CachedFileRead>,
  promotedIds: ReadonlySet<string>,
): (replaced: RationaleRecord) => RationaleRecord | undefined {
  let byTarget: Map<string, RationaleRecord[]> | undefined;
  return (replaced: RationaleRecord): RationaleRecord | undefined => {
    if (byTarget === undefined) {
      byTarget = new Map();
      for (const candidate of records) {
        if (candidate.kind !== "rationale" || isLifecycleRationaleSource(candidate.source)) continue;
        if (candidate.proposedSupersedes === undefined || !isOperationalMemoryRecord(candidate, now)) continue;
        const list = byTarget.get(candidate.proposedSupersedes);
        if (list === undefined) byTarget.set(candidate.proposedSupersedes, [candidate]);
        else list.push(candidate);
      }
    }
    const replacements = byTarget.get(replaced.id);
    if (replacements === undefined) return undefined;
    const replacedCwd = replaced.cwd || fallbackCwd;
    let newest: RationaleRecord | undefined;
    for (const replacement of replacements) {
      if (!canReplace(replacement, replaced) || (newest !== undefined && replacement.ts <= newest.ts)) continue;
      const repCwd = replacement.cwd || fallbackCwd;
      if (!sameCwd(repCwd, replacedCwd, process.platform)) continue;
      const standing = evaluateRationaleStanding(replacement, lifecycle, repCwd, fileCache);
      if (isActiveReplacement(replacement.id, standing, promotedIds)) newest = replacement;
    }
    return newest;
  };
}

/**
 * Standing of a rationale once its active replacement is known. An agent note
 * gives way to it; a note a person wrote, accepted, or promoted keeps its own
 * standing, because an agent proposal must not hide the owner's word.
 */
export function standingWithReplacement(
  record: RationaleRecord,
  standing: RationaleStanding,
  replacement: RationaleRecord | undefined,
): RationaleStanding {
  const { retired, accepted, promoted } = standing.lifecycle;
  if (replacement === undefined || record.source !== "propose" || retired || accepted || promoted) return standing;
  return {
    ...standing,
    hidden: true,
    lifecycle: { ...standing.lifecycle, retired: true, supersededBy: replacement.id },
  };
}

/** Narrow source discovery for lexical fallback. A partial walk cannot prove a unique move. */
export function nearbySources(cwd: string): { files: Map<string,string>; partial: boolean } {
  const files = new Map<string,string>();
  const root = realRoot(cwd);
  if (!root || !lstatSync(resolve(root,".git"),{throwIfNoEntry:false})) return {files,partial:true};
  let entries=0, bytes=0, partial=false;
  const dirs=[""];
  while (dirs.length) {
    const dir=dirs.shift()!;
    const path=resolve(root,dir);
    try {
      if (realpathSync(path)!==path || (dir && lstatSync(resolve(path,".git"),{throwIfNoEntry:false}))) continue;
      const handle=opendirSync(path);
      try {
        for (let item=handle.readSync(); item; item=handle.readSync()) {
          if (++entries>128 || files.size>=40 || bytes>512*1024) return {files,partial:true};
          if (item.name.startsWith(".") || ["node_modules","target","dist","vendor","build"].includes(item.name)) continue;
          const relative=dir ? dir+"/"+item.name : item.name;
          if (item.isDirectory()) {
            if (relative.split("/").length<=2) dirs.push(relative);
            else partial=true;
          } else if (item.isFile() && /\.(?:[cm]?[jt]sx?|rs|py)$/i.test(item.name)) {
            const src=readSafePrefix(root,relative,64*1024,false);
            if (!src || realpathSync(resolve(root,relative))!==resolve(root,relative)) { partial=true; continue; }
            bytes+=src.bytes.length;
            files.set(relative,src.bytes.toString("utf8"));
          }
        }
      } finally { handle.closeSync(); }
    } catch { partial=true; }
  }
  return {files,partial};
}

/** Only an exact byte-for-byte reconstruction proves an identifier-only edit. */
export function matchingAnchor(record:RationaleRecord, nearby:ReturnType<typeof nearbySources>):
  {path:string; renamed?:string} | undefined {
  const anchor=record.anchors?.[0];
  if (!anchor || record.anchors?.length!==1 || record.anchorCorrupt || record.citations?.length) return;
  const content=nearby.files.get(anchor.path);
  if (content===undefined) {
    if (nearby.partial) return;
    const matches=[...nearby.files].filter(([p,src])=>p.split(".").pop()===anchor.path.split(".").pop() &&
      digestOf(Buffer.from(src))===anchor.digest);
    return matches.length===1 ? {path:matches[0]![0]} : undefined;
  }
  const names=[...content.matchAll(/\b(?:function|fn|def)\s+([A-Za-z_]\w*)\s*\(/g)];
  if (names.length!==1) return;
  const current=names[0]![1]!;
  const oldNames=record.excerpt.match(/\b[A-Za-z_]\w{2,95}\b/g)?.slice(0,12) ?? [];
  for (const old of oldNames) {
    if (old===current) continue;
    const reconstructed=content.replace(/\b[A-Za-z_]\w*\b/g,name=>name===current?old:name);
    if (digestOf(Buffer.from(reconstructed))===anchor.digest) return {path:anchor.path,renamed:current};
  }
  return;
}

const DECL_NAME_RE = /\b(?:(?:pub(?:\([^)]{0,64}\))?\s+)?(?:async\s+)?fn|(?:async\s+)?function|(?:async\s+)?def|class|const|let|var)\s+([A-Za-z_$][\w$]*)/gu;

function candidateOldSymbols(record: RationaleRecord): string[] {
  const out: string[] = [];
  const seen = new Set<string>();
  const add = (value: string): void => {
    if (value.length === 0 || seen.has(value) || out.length >= 16) return;
    seen.add(value);
    out.push(value);
  };
  for (const sym of record.claimSymbols ?? []) add(sym);
  for (const word of record.excerpt.match(/\b[A-Za-z_$][\w$]{2,95}\b/gu) ?? []) add(word);
  return out;
}

/** Most spellings one rename check hashes, so a file with a declaration on every line stays cheap. */
const MAX_RENAME_HASHES = 2_000;

/**
 * Reversible single-identifier rename check inside an existing `citation.path` ONLY.
 * Never scans other files and never accepts a rename if any predicate or literal changed.
 * `focus` limits the check to that one new name.
 */
export function matchInPlaceRename(
  record: RationaleRecord,
  citation: CodeCitation,
  file: CachedFileRead,
  focus?: string,
): { path: string; renamed: string } | undefined {
  if (!file.exists || (focus !== undefined && !file.content.includes(focus))) return undefined;
  const symbols = candidateOldSymbols(record);
  if (symbols.length === 0) return undefined;
  const span = (citation.lineEnd ?? citation.lineStart ?? 1) - (citation.lineStart ?? 1) + 1;
  if (span < 1 || span > MAX_CITATION_SPAN_LINES) return undefined;
  const lines = fileLines(file);
  const maxStart = lines.length - span;
  if (maxStart < 0 || lines.length > 2000) return undefined;
  const hinted = citation.lineStart !== undefined ? Math.min(Math.max(0, citation.lineStart - 1), maxStart) : 0;
  const symbolSet = new Set(symbols);
  // A rename leaves every other quoted token in place.
  const required = citation.witnessTokens.filter((token) => !symbols.some((old) => token.includes(old)));
  if (focus !== undefined) required.push(focus);
  if (!required.every((token) => file.content.includes(token))) return undefined;
  // The quoted code is still there, so its symbol was not renamed.
  if (snippetMatchesAnywhere(citation, file)) return undefined;
  let hashes = 0;
  const testAt = (at: number): { path: string; renamed: string } | undefined => {
    const text = lines.slice(at, at + span).join("\n");
    if (!required.every((token) => text.includes(token))) return undefined;
    DECL_NAME_RE.lastIndex = 0;
    const seenDecls = new Set<string>();
    let match: RegExpExecArray | null;
    while ((match = DECL_NAME_RE.exec(text)) !== null) {
      const declaration = match[1]!;
      if (seenDecls.has(declaration) || symbolSet.has(declaration)) continue;
      if (focus !== undefined && declaration !== focus) continue;
      seenDecls.add(declaration);
      const escaped = declaration.replace(/[.*+?^${}()|[\]\\]/gu, "\\$&");
      const re = new RegExp(`(?<![\\w$])${escaped}(?![\\w$])`, "gu");
      for (const old of symbols) {
        if (old === declaration) continue;
        if (++hashes > MAX_RENAME_HASHES) return undefined;
        if (explainContentHash(text.replace(re, old)) === citation.snippetHash) {
          return { path: citation.path, renamed: declaration };
        }
      }
    }
    return undefined;
  };
  // Nearest to the recorded line first, because the hash budget can end the search early.
  for (let distance = 0; distance <= maxStart && hashes <= MAX_RENAME_HASHES; distance += 1) {
    for (const at of distance === 0 ? [hinted] : [hinted - distance, hinted + distance]) {
      const hit = at < 0 || at > maxStart ? undefined : testAt(at);
      if (hit !== undefined) return hit;
    }
  }
  return undefined;
}

const MAX_RELOC_FILES = 4096;
const MAX_RELOC_ENTRIES = 16384;
const MAX_RELOC_BYTES = 16 * 1024 * 1024;
const SKIP_DIRS = new Set(["node_modules", "target", "dist", "vendor", "build"]);

interface RepoExtensionIndex {
  byExt: Map<string, string[]>;
  partial: boolean;
}

const queryRepoIndex = new WeakMap<Map<string, CachedFileRead>, Map<string, RepoExtensionIndex>>();

function fileExtension(relPath: string): string {
  const slash = Math.max(relPath.lastIndexOf("/"), relPath.lastIndexOf("\\"));
  const dot = relPath.lastIndexOf(".");
  return dot > slash ? relPath.slice(dot + 1).toLowerCase() : "";
}

/** Fast bounded no-follow regular-file read (skips redundant realpath when parent dir was already verified). */
function readVerifiedFileBytes(root: string, relPath: string, maxBytes: number): Buffer | undefined {
  try {
    const abs = resolve(root, relPath);
    const fd = openSync(abs, constants.O_RDONLY | NO_FOLLOW_FLAG | NO_BLOCK_FLAG);
    try {
      const st = fstatSync(fd, { bigint: true });
      if (!regularDescriptorSafe(st) || st.size > BigInt(maxBytes)) return undefined;
      const size = Number(st.size);
      const buf = Buffer.allocUnsafe(size);
      let offset = 0;
      while (offset < size) {
        const n = readSync(fd, buf, offset, size - offset, null);
        if (n <= 0) break;
        offset += n;
      }
      return offset === size ? buf : buf.subarray(0, offset);
    } finally {
      closeSync(fd);
    }
  } catch {
    return undefined;
  }
}

function getRepoExtensionIndex(cwd: string, cache: Map<string, CachedFileRead>): RepoExtensionIndex {
  let byCwd = queryRepoIndex.get(cache);
  if (byCwd === undefined) {
    byCwd = new Map();
    queryRepoIndex.set(cache, byCwd);
  }
  const existing = byCwd.get(cwd);
  if (existing !== undefined) return existing;
  const byExt = new Map<string, string[]>();
  const root = queryRoot(cwd, cache);
  if (!root || !lstatSync(resolve(root, ".git"), { throwIfNoEntry: false })) {
    const empty = { byExt, partial: false };
    byCwd.set(cwd, empty);
    return empty;
  }
  let entries = 0;
  let fileCount = 0;
  let partial = false;
  const dirs = [""];
  while (dirs.length > 0) {
    const dir = dirs.pop()!;
    const abs = dir.length > 0 ? resolve(root, dir) : root;
    try {
      if (realpathSync(abs) !== abs || (dir.length > 0 && lstatSync(resolve(abs, ".git"), { throwIfNoEntry: false }))) {
        continue;
      }
      const handle = opendirSync(abs);
      try {
        for (let item = handle.readSync(); item !== null; item = handle.readSync()) {
          if (++entries > MAX_RELOC_ENTRIES) { partial = true; break; }
          if (item.name.startsWith(".") || SKIP_DIRS.has(item.name)) continue;
          const rel = dir.length > 0 ? `${dir}/${item.name}` : item.name;
          if (item.isDirectory()) {
            dirs.push(rel);
          } else if (item.isFile()) {
            if (++fileCount > MAX_RELOC_FILES) { partial = true; break; }
            const ext = fileExtension(item.name);
            if (ext.length === 0) continue;
            const list = byExt.get(ext);
            if (list === undefined) byExt.set(ext, [rel]);
            else list.push(rel);
          }
        }
      } finally {
        handle.closeSync();
      }
    } catch {
      partial = true;
    }
    if (partial) break;
  }
  const index = { byExt, partial };
  byCwd.set(cwd, index);
  return index;
}

/**
 * Two-stage bounded missing-file relocation search (ONLY called when `citation.path` is ENOENT).
 * Stage 1: walk same-extension paths up to 4,096 files, prefilter by cheap raw-byte substring.
 * Stage 2: verify exact `anchor.digest` or `explainContentHash === citation.snippetHash`.
 */
export function relocateMissingCitation(
  record: RationaleRecord,
  citation: CodeCitation,
  cwd: string,
  cache: Map<string, CachedFileRead>,
  knownTarget?: string,
): { status: "relocated"; path: string } | { status: "uncertain" } | undefined {
  const root = queryRoot(cwd, cache);
  if (!root) return undefined;
  const ext = fileExtension(citation.path);
  let needle: string | undefined = record.claimSymbols?.[0];
  if (needle === undefined) {
    for (const token of citation.witnessTokens) {
      if (needle === undefined || token.length > needle.length) needle = token;
    }
  }
  const needleBuf = needle !== undefined && needle.length > 0 ? Buffer.from(needle, "utf8") : undefined;
  const matchingAnchorEntry = record.anchors?.length === 1 && record.anchors[0]!.path === citation.path
    ? record.anchors[0]!
    : undefined;

  const verifyCandidate = (rel: string): { matched: boolean; bytes: number } => {
    const buf = readVerifiedFileBytes(root, rel, MAX_READ_ANCHOR_BYTES);
    if (buf === undefined) return { matched: false, bytes: 0 };
    if (needleBuf !== undefined && !buf.includes(needleBuf)) return { matched: false, bytes: buf.byteLength };
    if (matchingAnchorEntry !== undefined && digestOf(buf) === matchingAnchorEntry.digest) {
      return { matched: true, bytes: buf.byteLength };
    }
    const content = buf.toString("utf8");
    const syntheticFile: CachedFileRead = { exists: true, content };
    return { matched: snippetMatchesAnywhere(citation, syntheticFile), bytes: buf.byteLength };
  };

  // Another note already showed where this file went.
  if (knownTarget !== undefined && verifyCandidate(knownTarget).matched) return { status: "relocated", path: knownTarget };

  let candidates: string[];
  let readPartial = false;

  if (
    GRAPH_SOURCE_EXTS.has(ext)
    && lstatSync(resolve(root, ".git"), { throwIfNoEntry: false }) !== undefined
  ) {
    const symIndex = getRepoSymbolDeclIndex(root);
    // Stage 0: O(1) stat-validated symbol declaration lookup verified live on disk.
    if (!symIndex.partial && needle !== undefined && needle.length >= 3) {
      const declFiles = symIndex.declToFiles.get(needle);
      if (declFiles !== undefined && declFiles.length > 0) {
        const fastMatches: string[] = [];
        for (const rel of declFiles) {
          if (fileExtension(rel) !== ext) continue;
          if (verifyCandidate(rel).matched) {
            fastMatches.push(rel);
            if (fastMatches.length > 1) return undefined;
          }
        }
        if (fastMatches.length === 1) return { status: "relocated", path: fastMatches[0]! };
      }
    }
    candidates = symIndex.byExt.get(ext) ?? [];
    readPartial = symIndex.partial;
  } else {
    const index = getRepoExtensionIndex(cwd, cache);
    candidates = index.byExt.get(ext) ?? [];
    readPartial = index.partial;
  }

  const matches: string[] = [];
  let totalBytes = 0;
  for (const rel of candidates) {
    if (totalBytes >= MAX_RELOC_BYTES) { readPartial = true; break; }
    const check = verifyCandidate(rel);
    totalBytes += check.bytes;
    if (check.matched) {
      matches.push(rel);
      if (matches.length > 1) return undefined;
    }
  }
  if (matches.length === 1) return { status: "relocated", path: matches[0]! };
  if (matches.length === 0 && readPartial) return { status: "uncertain" };
  return undefined;
}

/**
 * Bounded cited-file scan for direct compound-symbol queries that have no verbatim
 * match in memory: checks whether an existing cited file was renamed in-place to `focus`.
 */
export function findInPlaceRenamedRecords(
  records: readonly RationaleRecord[],
  focus: string,
  cwd: string,
  cache: Map<string, CachedFileRead>,
  preindexedByPath?: ReadonlyMap<string, readonly RationaleRecord[]>,
): string[] {
  const root = queryRoot(cwd, cache);
  if (!root || focus.length < 3) return [];
  let byPath: ReadonlyMap<string, readonly RationaleRecord[]>;
  if (preindexedByPath !== undefined) {
    byPath = preindexedByPath;
  } else {
    const built = new Map<string, RationaleRecord[]>();
    for (const r of records) {
      if (r.source !== "propose" || !r.citations?.length || !sameCwd(r.cwd, cwd, process.platform)) continue;
      for (const c of r.citations) {
        const norm = c.path.includes("\\") ? c.path.replace(/\\/gu, "/") : c.path;
        const list = built.get(norm);
        if (list === undefined) built.set(norm, [r]);
        else list.push(r);
      }
    }
    byPath = built;
  }
  if (byPath.size === 0) return [];

  const checkCitedPath = (relPath: string, recs: readonly RationaleRecord[], matchedIds: string[]): void => {
    const file = readBoundedFile(cwd, relPath, cache);
    if (!file.exists) return;
    for (const rec of recs) {
      if (!sameCwd(rec.cwd, cwd, process.platform)) continue;
      const citation = rec.citations?.find((c) => {
        const norm = c.path.includes("\\") ? c.path.replace(/\\/gu, "/") : c.path;
        return norm === relPath;
      });
      if (citation === undefined) continue;
      if (matchInPlaceRename(rec, citation, file, focus) !== undefined) matchedIds.push(rec.id);
    }
  };

  const matchedIds: string[] = [];
  if (
    lstatSync(resolve(root, ".git"), { throwIfNoEntry: false }) !== undefined
  ) {
    // O(1) declaration-index lookup first: locate the exact file(s) declaring `focus`,
    // then check ONLY the propose records citing that exact path.
    const declFiles = findDeclaringFilesForSymbol(cwd, focus, cache, 8);
    const checkedPaths = new Set<string>();
    for (const rel of declFiles) {
      const norm = rel.includes("\\") ? rel.replace(/\\/gu, "/") : rel;
      if (checkedPaths.has(norm)) continue;
      checkedPaths.add(norm);
      const recs = byPath.get(norm);
      if (recs !== undefined && recs.length > 0) {
        checkCitedPath(norm, recs, matchedIds);
      }
    }
    if (matchedIds.length > 0) return matchedIds;
    // Check only any cited files outside GRAPH_SOURCE_EXTS that the symbol declaration index does not cover.
    const focusBuf = Buffer.from(focus, "utf8");
    let checkedNonGraph = 0;
    for (const [relPath, recs] of byPath) {
      if (GRAPH_SOURCE_EXTS.has(fileExtension(relPath)) || checkedPaths.has(relPath)) continue;
      if (++checkedNonGraph > MAX_RELOC_FILES) break;
      const buf = readVerifiedFileBytes(root, relPath, MAX_READ_ANCHOR_BYTES);
      if (buf === undefined || !buf.includes(focusBuf)) continue;
      checkCitedPath(relPath, recs, matchedIds);
    }
    return matchedIds;
  }

  const focusBuf = Buffer.from(focus, "utf8");
  let checked = 0;
  for (const [relPath, recs] of byPath) {
    if (++checked > MAX_RELOC_FILES) break;
    const buf = readVerifiedFileBytes(root, relPath, MAX_READ_ANCHOR_BYTES);
    if (buf === undefined || !buf.includes(focusBuf)) continue;
    checkCitedPath(relPath, recs, matchedIds);
  }
  return matchedIds;
}

const GRAPH_SOURCE_EXTS = new Set(["ts", "tsx", "mts", "cts", "js", "jsx", "mjs", "cjs", "rs", "py"]);
const MAX_SYMBOL_INDEX_ROOTS = 4;

interface RepoSymbolDeclIndex {
  files: string[];
  byExt: Map<string, string[]>;
  partial: boolean;
  dirMtimes: Map<string, number>;
  declToFiles: Map<string, string[]>;
}

const repoSymbolDeclCache = new Map<string, RepoSymbolDeclIndex>();

/**
 * Shortens long runs of whitespace, so a pattern with several `\s*` cannot spend
 * seconds on a file full of blank lines. The last line's indentation stays.
 */
export function compactSpacing(text: string): string {
  return text.replace(/\s{32,}/gu, (run) => {
    const newline = run.lastIndexOf("\n");
    return newline < 0 ? " " : run.slice(newline, newline + 100);
  });
}

const TS_JS_DECL_SCAN_RE = /(?:^|[\n;{])[ \t]*(?:export\s+(?:default\s+)?)?(?:(?:async\s+)?function\s+([A-Za-z_]\w*)\s*(?:<[^>\n]{0,200}>)?\s*\(|(?:const|let|var)\s+([A-Za-z_]\w*)(?:\s*:\s*(?=\S)[^=\n]{1,512})?\s*=|class\s+([A-Za-z_]\w*))/gu;
const TS_JS_REEXPORT_SCAN_RE = /\bexport\s*\{([^}]{1,512})\}\s*from\s*["']/gu;
const RUST_DECL_SCAN_RE = /(?:^|[\n;{])[ \t]*(?:pub(?:\s*\([^)]{0,64}\))?\s+)?(?:async\s+)?(?:const\s+)?(?:unsafe\s+)?fn\s+([A-Za-z_]\w*)\s*[<(]/gu;
const RUST_REEXPORT_SCAN_RE = /\bpub(?:\s*\([^)]{0,64}\))?\s+use\s+([^;]{1,512});/gu;
const PY_DECL_SCAN_RE = /^[ \t]*(?:(?:async\s+)?def|class)\s+([A-Za-z_]\w*)\s*[(:]/gmu;
const PY_IMPORT_SCAN_RE = /^from[ \t]+[.\w]+[ \t]+import[ \t]+([^\n]+)/gmu;

function addIndexedDecl(map: Map<string, string[]>, sym: string, rel: string): void {
  if (sym.length < 3 || sym === "default") return;
  const list = map.get(sym);
  if (list === undefined) map.set(sym, [rel]);
  else if (list[list.length - 1] !== rel && !list.includes(rel)) list.push(rel);
}

function indexFileDeclarations(ext: string, rel: string, source: string, map: Map<string, string[]>): void {
  const text = compactSpacing(source);
  if (ext === "rs") {
    if (text.includes("fn ")) {
      RUST_DECL_SCAN_RE.lastIndex = 0;
      let m: RegExpExecArray | null;
      while ((m = RUST_DECL_SCAN_RE.exec(text)) !== null) addIndexedDecl(map, m[1]!, rel);
    }
    if (text.includes("use ")) {
      RUST_REEXPORT_SCAN_RE.lastIndex = 0;
      let m: RegExpExecArray | null;
      while ((m = RUST_REEXPORT_SCAN_RE.exec(text)) !== null) {
        const clause = m[1]!;
        for (const asMatch of clause.matchAll(/\bas\s+([A-Za-z_]\w*)/gu)) addIndexedDecl(map, asMatch[1]!, rel);
        const plain = /::([A-Za-z_]\w*)\s*$/u.exec(clause);
        if (plain !== null) addIndexedDecl(map, plain[1]!, rel);
      }
    }
    return;
  }
  if (ext === "py") {
    if (text.includes("def ") || text.includes("class ")) {
      PY_DECL_SCAN_RE.lastIndex = 0;
      let m: RegExpExecArray | null;
      while ((m = PY_DECL_SCAN_RE.exec(text)) !== null) addIndexedDecl(map, m[1]!, rel);
    }
    if (text.includes("import ")) {
      PY_IMPORT_SCAN_RE.lastIndex = 0;
      let m: RegExpExecArray | null;
      while ((m = PY_IMPORT_SCAN_RE.exec(text)) !== null) {
        for (const part of m[1]!.replace(/[()]/gu, "").split(",")) {
          const trimmed = part.trim();
          const asIdx = trimmed.indexOf(" as ");
          const local = asIdx >= 0 ? trimmed.slice(asIdx + 4).trim() : trimmed;
          if (/^[A-Za-z_]\w*$/u.test(local)) addIndexedDecl(map, local, rel);
        }
      }
    }
    return;
  }
  TS_JS_DECL_SCAN_RE.lastIndex = 0;
  let m: RegExpExecArray | null;
  while ((m = TS_JS_DECL_SCAN_RE.exec(text)) !== null) {
    const sym = m[1] ?? m[2] ?? m[3];
    if (sym !== undefined) addIndexedDecl(map, sym, rel);
  }
  if (text.includes("export")) {
    TS_JS_REEXPORT_SCAN_RE.lastIndex = 0;
    while ((m = TS_JS_REEXPORT_SCAN_RE.exec(text)) !== null) {
      for (const part of m[1]!.split(",")) {
        const trimmed = part.trim().replace(/^type\s+/u, "");
        const pieces = trimmed.split(/\s+as\s+/u);
        const exported = (pieces[1] ?? pieces[0] ?? "").trim();
        if (/^[A-Za-z_]\w*$/u.test(exported)) addIndexedDecl(map, exported, rel);
      }
    }
  }
}

function escapeRegExpLiteral(value: string): string {
  return value.replace(/[.*+?^${}()|[\]\\]/gu, "\\$&");
}

function fileDeclaresOrReexportsSymbol(relPath: string, source: string, symbol: string): boolean {
  if (!source.includes(symbol)) return false;
  const content = compactSpacing(source);
  const ext = fileExtension(relPath);
  const esc = escapeRegExpLiteral(symbol);
  if (ext === "rs") {
    return new RegExp(`(?:^|[\\n;{])[ \\t]*(?:pub(?:\\s*\\([^)]{0,64}\\))?\\s+)?(?:async\\s+)?(?:const\\s+)?(?:unsafe\\s+)?fn\\s+${esc}\\s*[<(]`, "u").test(content)
      || new RegExp(`\\bpub(?:\\s*\\([^)]{0,64}\\))?\\s+use\\s+[^;]{0,512}(?:::${esc}\\b|\\bas\\s+${esc}\\b)`, "u").test(content);
  }
  if (ext === "py") {
    return new RegExp(`^[ \\t]*(?:(?:async\\s+)?def|class)\\s+${esc}\\s*[(:]`, "mu").test(content)
      || new RegExp(`^from[ \\t]+[.\\w]+[ \\t]+import[ \\t]+[^\\n]*(?:\\b${esc}\\b)`, "mu").test(content);
  }
  return new RegExp(`(?:^|[\\n;{])[ \\t]*(?:export\\s+(?:default\\s+)?)?(?:async\\s+)?function\\s+${esc}\\s*(?:<[^>\\n]{0,200}>)?\\s*\\(`, "u").test(content)
    || new RegExp(`(?:^|[\\n;])[ \\t]*(?:export\\s+)?(?:const|let|var)\\s+${esc}(?:\\s*:\\s*(?=\\S)[^=\\n]{1,512})?\\s*=`, "u").test(content)
    || new RegExp(`(?:^|[\\n;{])[ \\t]*(?:export\\s+(?:default\\s+)?)?class\\s+${esc}\\b`, "u").test(content)
    || new RegExp(`\\bexport\\s*\\{[^}]{0,512}(?:\\b${esc}\\b)[^}]{0,512}\\}\\s*from\\s*["']`, "u").test(content);
}

function isSymbolDeclIndexFresh(root: string, entry: RepoSymbolDeclIndex): boolean {
  for (const [dirRel, expectedMtime] of entry.dirMtimes) {
    const abs = dirRel.length > 0 ? resolve(root, dirRel) : root;
    try {
      const st = lstatSync(abs);
      if (!st.isDirectory() || st.mtimeMs !== expectedMtime) return false;
    } catch {
      return false;
    }
  }
  return true;
}

function buildRepoSymbolDeclIndex(root: string): RepoSymbolDeclIndex {
  const files: string[] = [];
  const byExt = new Map<string, string[]>();
  const dirMtimes = new Map<string, number>();
  const declToFiles = new Map<string, string[]>();
  let entries = 0;
  let fileCount = 0;
  let totalBytes = 0;
  let partial = false;
  const dirs = [""];
  while (dirs.length > 0 && !partial) {
    const dir = dirs.pop()!;
    const abs = dir.length > 0 ? resolve(root, dir) : root;
    try {
      const st = lstatSync(abs);
      if (!st.isDirectory() || st.isSymbolicLink()) continue;
      if (dir.length === 0 && realpathSync(abs) !== abs) continue;
      if (dir.length > 0 && lstatSync(resolve(abs, ".git"), { throwIfNoEntry: false })) continue;
      dirMtimes.set(dir, st.mtimeMs);
      const handle = opendirSync(abs);
      try {
        for (let item = handle.readSync(); item !== null; item = handle.readSync()) {
          if (++entries > MAX_RELOC_ENTRIES) { partial = true; break; }
          if (item.name.startsWith(".") || SKIP_DIRS.has(item.name)) continue;
          const rel = dir.length > 0 ? `${dir}/${item.name}` : item.name;
          if (item.isDirectory()) {
            dirs.push(rel);
          } else if (item.isFile()) {
            const ext = fileExtension(item.name);
            if (!GRAPH_SOURCE_EXTS.has(ext)) continue;
            if (++fileCount > MAX_RELOC_FILES) { partial = true; break; }
            files.push(rel);
            const extList = byExt.get(ext);
            if (extList === undefined) byExt.set(ext, [rel]);
            else extList.push(rel);
            if (totalBytes >= MAX_RELOC_BYTES) { partial = true; continue; }
            const buf = readVerifiedFileBytes(root, rel, MAX_READ_ANCHOR_BYTES);
            if (buf === undefined) continue;
            totalBytes += buf.byteLength;
            indexFileDeclarations(ext, rel, buf.toString("utf8"), declToFiles);
          }
        }
      } finally {
        handle.closeSync();
      }
    } catch {
      partial = true;
    }
  }
  return { files, byExt, partial, dirMtimes, declToFiles };
}

function getRepoSymbolDeclIndex(root: string): RepoSymbolDeclIndex {
  const cached = repoSymbolDeclCache.get(root);
  if (cached !== undefined && isSymbolDeclIndexFresh(root, cached)) return cached;
  const fresh = buildRepoSymbolDeclIndex(root);
  if (repoSymbolDeclCache.size >= MAX_SYMBOL_INDEX_ROOTS && !repoSymbolDeclCache.has(root)) {
    const oldest = repoSymbolDeclCache.keys().next().value;
    if (oldest !== undefined) repoSymbolDeclCache.delete(oldest);
  }
  repoSymbolDeclCache.set(root, fresh);
  return fresh;
}

/**
 * Bounded two-stage seed caller discovery for multi-language graph diffusion.
 * Uses a directory-mtime-validated bounded declaration index (up to 4,096 files / 16 MiB)
 * with live readBoundedFile verification and an in-place-edit fallback Buffer.includes scan.
 */
export function findDeclaringFilesForSymbol(
  cwd: string,
  symbol: string,
  cache: Map<string, CachedFileRead>,
  maxMatches = 8,
): string[] {
  const root = queryRoot(cwd, cache);
  if (!root || symbol.length < 3 || !lstatSync(resolve(root, ".git"), { throwIfNoEntry: false })) {
    return [];
  }
  const index = getRepoSymbolDeclIndex(root);
  const matches: string[] = [];
  const checked = new Set<string>();
  const indexed = index.declToFiles.get(symbol);
  if (indexed !== undefined) {
    for (const rel of indexed) {
      checked.add(rel);
      const file = readBoundedFile(cwd, rel, cache);
      if (file.exists && fileDeclaresOrReexportsSymbol(rel, file.content, symbol)) {
        matches.push(rel);
        if (matches.length >= maxMatches) return matches;
      }
    }
    if (matches.length > 0) return matches;
  }
  // Cache miss or stale in-place file edit: bounded raw-byte prefilter fallback across indexed source files.
  const needleBuf = Buffer.from(symbol, "utf8");
  let scannedBytes = 0;
  for (const rel of index.files) {
    if (checked.has(rel)) continue;
    if (scannedBytes >= MAX_RELOC_BYTES) break;
    const buf = readVerifiedFileBytes(root, rel, MAX_READ_ANCHOR_BYTES);
    if (buf === undefined) continue;
    scannedBytes += buf.byteLength;
    if (!buf.includes(needleBuf)) continue;
    const file = readBoundedFile(cwd, rel, cache);
    if (file.exists && fileDeclaresOrReexportsSymbol(rel, file.content, symbol)) {
      matches.push(rel);
      addIndexedDecl(index.declToFiles, symbol, rel);
      if (matches.length >= maxMatches) break;
    }
  }
  return matches;
}
