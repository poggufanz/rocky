import { Buffer } from "node:buffer";
import { createHash } from "node:crypto";
import { closeSync, constants, fstatSync, lstatSync, openSync, readSync, realpathSync } from "node:fs";
import { dirname, isAbsolute, relative, resolve } from "node:path";
import { isStrictlyUnder, NO_BLOCK_FLAG, NO_FOLLOW_FLAG, regularDescriptorSafe, sameFilesystemIdentity } from "./fs-safety.js";
import {
  isLifecycleRationaleSource,
  isOperationalMemoryRecord,
  isSafeRepoRelativePath,
  sameCwd,
  type CodeCitation,
  type MemoryRecord,
  type RationaleFileAnchor,
  type RationaleRecord,
} from "./memory-read.js";
import type { InvariantNote } from "./invariants.js";
import { explainContentHash } from "./teach.js";

/** Write-time cap: larger files are not hashed, so they get no anchor. */
export const MAX_ANCHOR_HASH_BYTES = 1024 * 1024;
/** Read-time cap: at most this many bytes per file per query; no `git` subprocess. */
export const MAX_READ_ANCHOR_BYTES = 128 * 1024;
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
export function canonicalWorkspaceRoot(cwd: string): string | undefined {
  try {
    return realpathSync(cwd);
  } catch {
    // fail-open for the caller: an unresolvable root reads as absent.
    return undefined;
  }
}

function realRoot(cwd: string): string | undefined {
  return canonicalWorkspaceRoot(cwd);
}

/**
 * Resolves `candidatePath` when it stays strictly inside `root` — either
 * lexically under `root` / its canonical realpath, or for an absolute path
 * whose canonical realpath resolves to a regular file strictly inside canonical
 * `root` (such as macOS `/var` -> `/private/var` or Windows 8.3 short-name
 * aliases). Rejects escaping paths and direct file symlinks.
 */
function resolveConfinedWorkspacePath(root: string, candidatePath: string): string | undefined {
  if (typeof candidatePath !== "string" || candidatePath.length === 0 || candidatePath.includes("\0")) {
    return undefined;
  }
  const canonicalRoot = canonicalWorkspaceRoot(root);
  if (canonicalRoot === undefined) return undefined;
  const rawRoot = resolve(root);
  const resolvedCanonical = resolve(canonicalRoot, candidatePath);
  if (isStrictlyUnder(resolvedCanonical, canonicalRoot, process.platform)) {
    return resolvedCanonical;
  }
  const resolvedRaw = resolve(rawRoot, candidatePath);
  if (isStrictlyUnder(resolvedRaw, rawRoot, process.platform)) {
    return resolvedRaw;
  }
  if (!isAbsolute(candidatePath)) return undefined;
  try {
    const listed = lstatSync(resolvedCanonical, { bigint: true });
    if (!regularDescriptorSafe(listed)) return undefined;
    const realCandidate = realpathSync(resolvedCanonical);
    if (!isStrictlyUnder(realCandidate, canonicalRoot, process.platform)) return undefined;
    if (realCandidate !== resolvedCanonical) {
      const realListed = lstatSync(realCandidate, { bigint: true });
      if (!regularDescriptorSafe(realListed) || !sameFilesystemIdentity(listed, realListed)) return undefined;
    }
    return realCandidate;
  } catch {
    return undefined;
  }
}

export function isConfinedWorkspacePath(root: string, candidatePath: string): boolean {
  return resolveConfinedWorkspacePath(root, candidatePath) !== undefined;
}

export function resolveConfinedFileDir(root: string, file: string): string | undefined {
  const confined = resolveConfinedWorkspacePath(root, file);
  return confined === undefined ? undefined : dirname(confined);
}

/**
 * Bounded, no-follow UTF-8 read of a single regular file strictly inside the
 * canonical workspace root. Rejects paths escaping the root, symlinks,
 * symlinked ancestor directories escaping the root, non-regular files,
 * oversized files, and identity mismatches (including Windows reparse points
 * where `NO_FOLLOW_FLAG` is 0).
 */
export function readConfinedFileUtf8(
  root: string,
  candidatePath: string,
  maxBytes: number,
): string | undefined {
  if (typeof candidatePath !== "string" || candidatePath.length === 0 || candidatePath.includes("\0")) {
    return undefined;
  }
  const canonicalRoot = canonicalWorkspaceRoot(root);
  if (canonicalRoot === undefined) return undefined;
  const rawRoot = resolve(root);
  const candidate = resolve(canonicalRoot, candidatePath);
  const lexicallyInside =
    isStrictlyUnder(candidate, canonicalRoot, process.platform) ||
    isStrictlyUnder(resolve(rawRoot, candidatePath), rawRoot, process.platform);
  if (!lexicallyInside && !isAbsolute(candidatePath)) {
    return undefined;
  }
  try {
    const listed = lstatSync(candidate, { bigint: true });
    if (!regularDescriptorSafe(listed) || listed.size > BigInt(maxBytes)) return undefined;
    const realCandidate = realpathSync(candidate);
    if (!isStrictlyUnder(realCandidate, canonicalRoot, process.platform)) return undefined;
    if (realCandidate !== candidate) {
      const realListed = lstatSync(realCandidate, { bigint: true });
      if (!regularDescriptorSafe(realListed) || !sameFilesystemIdentity(listed, realListed)) return undefined;
    }
    const fd = openSync(realCandidate, constants.O_RDONLY | NO_FOLLOW_FLAG | NO_BLOCK_FLAG);
    try {
      const opened = fstatSync(fd, { bigint: true });
      if (!regularDescriptorSafe(opened) || !sameFilesystemIdentity(listed, opened) || opened.size > BigInt(maxBytes)) {
        return undefined;
      }
      const buf = Buffer.alloc(Number(opened.size) + 1);
      let offset = 0;
      while (offset < buf.byteLength) {
        const read = readSync(fd, buf, offset, buf.byteLength - offset, null);
        if (read <= 0) break;
        offset += read;
      }
      if (BigInt(offset) > opened.size || offset > maxBytes) return undefined;
      const after = fstatSync(fd, { bigint: true });
      if (!regularDescriptorSafe(after) || !sameFilesystemIdentity(opened, after) || after.size !== opened.size) {
        return undefined;
      }
      if (NO_FOLLOW_FLAG === 0) {
        const postListed = lstatSync(realCandidate, { bigint: true });
        if (!regularDescriptorSafe(postListed) || !sameFilesystemIdentity(opened, postListed)) {
          return undefined;
        }
      }
      const text = buf.subarray(0, offset).toString("utf8");
      return Buffer.byteLength(text, "utf8") > maxBytes ? undefined : text;
    } finally {
      closeSync(fd);
    }
  } catch {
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
export interface LifecycleState { retired: boolean; accepted: boolean; supersededBy?: string; promoted: boolean }
/** Per-query read of one file. `digest` is undefined when the file exceeded `MAX_READ_ANCHOR_BYTES`. */
export interface CachedFileRead { exists: boolean; digest?: string; content: string; lines?: string[] }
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
}

const EXCLUSIVE_QUANTIFIER_RE = /\b(?:only|never|always|exclusively|solely|must\s+not|do\s+not\s+include|hanya)\b/iu;
const TEST_FILE_RE = /(?:^|\/)(?:test|tests|__tests__|spec|specs)\/|\.(?:test|spec)\.[^./]+$/i;
const MISSING_FILE: CachedFileRead = { exists: false, content: "", lines: [] };

export function hasExclusiveQuantifier(text: string): boolean {
  return EXCLUSIVE_QUANTIFIER_RE.test(text);
}

export function isTestFilePath(path: string): boolean {
  return TEST_FILE_RE.test(path.includes("\\") ? path.replace(/\\/gu, "/") : path);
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

interface CitationCheck { exists: boolean; snippetMatched: boolean; matched: number; total: number; intact: boolean }

function checkCitation(citation: CodeCitation, cwd: string, cache: Map<string, CachedFileRead>): CitationCheck {
  const file = readBoundedFile(cwd, citation.path, cache);
  const total = citation.witnessTokens.length;
  if (!file.exists) return { exists: false, snippetMatched: false, matched: 0, total, intact: false };
  const snippetMatched = snippetMatches(citation, file);
  let matched = 0;
  for (let i = 0; i < total; i += 1) {
    if (file.content.includes(citation.witnessTokens[i]!)) matched += 1;
  }
  const intact = snippetMatched || (total > 0 && matched * 2 >= total);
  return { exists: true, snippetMatched, matched, total, intact };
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
  let testCheckIntactAny = false;
  let testCheckBrokenAny = false;
  for (let i = 0; i < citations.length; i += 1) {
    const citation = citations[i]!;
    const check = checkCitation(citation, cwd, fileCache);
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

  const testAnchored = record.source === "propose" && status !== "stale" && primaryChecksIntact && testCheckIntactAny;
  const tier: RationaleTier = humanTier ? "human" : testAnchored ? "test-anchored" : "candidate";

  return {
    tier,
    status,
    hidden: life.retired || life.promoted || status === "stale",
    lifecycle: life,
    witnessMatched,
    witnessTotal,
    exclusiveWarning,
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
 * Builds a lazy predicate reporting whether a stale rationale id is already
 * covered by an active, non-stale replacement (`proposedSupersedes`) in the
 * same repository (`cwd`), so `hiddenStale` does not emit a teaser for
 * resolved drift. Performs no extra file reads when no record carries
 * `proposedSupersedes`.
 */
export function createProposedReplacementChecker(
  records: readonly MemoryRecord[],
  lifecycle: ReadonlyMap<string, LifecycleState>,
  fallbackCwd: string,
  now: number,
  fileCache: Map<string, CachedFileRead>,
): (staleRecord: RationaleRecord) => boolean {
  let byTarget: Map<string, RationaleRecord[]> | undefined;
  return (staleRecord: RationaleRecord): boolean => {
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
    const replacements = byTarget.get(staleRecord.id);
    if (replacements === undefined) return false;
    const staleCwd = staleRecord.cwd || fallbackCwd;
    for (const replacement of replacements) {
      if (replacement.id === staleRecord.id) continue;
      const repCwd = replacement.cwd || fallbackCwd;
      if (!sameCwd(repCwd, staleCwd, process.platform)) continue;
      const standing = evaluateRationaleStanding(replacement, lifecycle, repCwd, fileCache);
      if (!standing.lifecycle.retired && standing.status !== "stale") return true;
    }
    return false;
  };
}
