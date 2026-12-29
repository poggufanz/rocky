import { posix } from "node:path";
import { similarity, tokens } from "./fingerprint.js";
import { boundTripleRecord, canonicalPath, isLifecycleRationaleSource, isOperationalMemoryRecord, sameCwd } from "./memory-read.js";
import { whyFile } from "./memory-query.js";
import type { MemoryRecord, NoteRecord, RationaleRecord, TripleRecord } from "./memory-read.js";
import { matchConcepts } from "./concepts.js";
import { CS_CONCEPT_IDS } from "./cs-explain.js";
import {
  canReplace,
  compareRationaleStandings,
  createProposedReplacementFinder,
  isActiveReplacement,
  evaluateRationaleStanding,
  foldRationaleLifecycle,
  isTestFilePath,
  rationaleStandingPath,
  standingWithReplacement,
  tierRank,
  type AnchorStatus,
  type CachedFileRead,
  type LifecycleState,
  type RationaleStanding,
  type RationaleTier,
} from "./anchor-status.js";
import { invariantRationale, loadRepoInvariants, matchesGlob, promotedInvariantIds, repoRelativePath } from "./invariants.js";
import { fileImportsTarget, isHighFanOutBarrel, outgoingImportTargets, toRepoRelative } from "./related-files.js";

const WEEK_MS = 7 * 24 * 60 * 60 * 1000;
const QUIZ_MIN_AGE_MS = 24 * 60 * 60 * 1000;

export interface DictionaryHit { triple: TripleRecord; score: number }
export interface NoteHit { note: NoteRecord; score: number }
export interface DigestBucket { tag: string; count: number; examples: string[] }

function triples(records: readonly MemoryRecord[]): TripleRecord[] {
  return records
    .filter((record): record is TripleRecord => record.kind === "triple")
    .map((record) => boundTripleRecord(record));
}

function mechanismIdentity(triple: TripleRecord): string {
  const first = triple.mechanism.files[0];
  return first ? first.props[0] ?? first.path : "";
}

export function queryDictionary(records: readonly MemoryRecord[], query: string, limit = 5, now = Date.now()): DictionaryHit[] {
  const queryTokens = tokens(query);
  const scored: DictionaryHit[] = [];
  for (const triple of triples(records)) {
    if (!isOperationalMemoryRecord(triple, now)) continue;
    if (!triple.intent) continue;
    const witness = triple.mechanism.files[0];
    if (witness === undefined || typeof witness.path !== "string" || witness.path.trim().length === 0) continue;
    const haystack = `${triple.intent.text} ${triple.rationale?.tags.join(" ") ?? ""}`;
    const score = similarity(queryTokens, tokens(haystack));
    if (score > 0) scored.push({ triple, score });
  }
  scored.sort((a, b) => b.score - a.score || b.triple.ts - a.triple.ts || a.triple.id.localeCompare(b.triple.id));
  const seen = new Set<string>();
  const hits: DictionaryHit[] = [];
  for (const hit of scored) {
    const identity = mechanismIdentity(hit.triple);
    if (seen.has(identity)) continue;
    seen.add(identity);
    hits.push(hit);
    if (hits.length >= limit) break;
  }
  return hits;
}

export function queryNotes(records: readonly MemoryRecord[], query: string, limit = 5, now = Date.now()): NoteHit[] {
  const queryTokens = tokens(query);
  const seen = new Set<string>();
  return records
    .filter((record): record is NoteRecord => record.kind === "note" && isOperationalMemoryRecord(record, now)
      && !seen.has(record.id) && (seen.add(record.id), true))
    .map((note) => ({ note, score: similarity(queryTokens, tokens(`${note.cmd} ${note.file} ${note.subject} ${note.answer}`)) }))
    .filter((hit) => hit.score > 0)
    .sort((a, b) => b.score - a.score || b.note.ts - a.note.ts || a.note.id.localeCompare(b.note.id))
    .slice(0, Math.max(0, limit));
}

export function triplesForFile(records: readonly MemoryRecord[], path: string, limit = 5): TripleRecord[] {
  // Keep this legacy helper on the same trusted-root, platform-aware matcher
  // as why/why_file.  Dictionary consumers must not grow a weaker path rule.
  return whyFile(records, path, limit);
}

export interface FileRationaleEntry {
  record: RationaleRecord;
  standing: RationaleStanding;
  /** Shown for a file it does not name, in place of an old note that did. */
  standsIn?: true;
}
export interface FileRationalesResult { entries: FileRationaleEntry[]; hiddenStale: number; hiddenStaleIds?: string[] }
export interface ProposalTriageResult {
  pending: FileRationaleEntry[];
  stale: FileRationaleEntry[];
}

export type FileRelation = "imports" | "imported_by" | "same_dir";
export interface RelatedRationaleEntry extends FileRationaleEntry {
  relation: FileRelation;
  viaFile: string;
}
export interface RepoInvariantIndexEntry {
  id: string;
  tier: RationaleTier;
  anchorStatus: AnchorStatus;
  files: string[];
  summary: string;
  invariantId?: string;
  exclusiveWarning?: true;
  /** Internal only (never serialized to wire JSON): true for code-cited `propose` records. */
  anchoredPropose?: boolean;
  /** Internal only (never serialized to wire JSON): `summary` is not the whole reason. */
  summaryClipped?: true;
  /** Internal only (never serialized to wire JSON): lets `includeAll` label retired and superseded notes. */
  lifecycle?: LifecycleState;
}
export interface DiscoveryResult {
  related: RelatedRationaleEntry[];
  repoIndex: RepoInvariantIndexEntry[];
  hiddenStale: number;
  hiddenStaleIds?: string[];
}
export interface RepoOverviewResult {
  repoIndex: RepoInvariantIndexEntry[];
  /** Active reasons a person recorded or accepted that name no file. They come first in `repoIndex`. */
  ownerRules: number;
  /** How many of them `repoIndex` holds. */
  ownerRulesListed: number;
  hiddenStale: number;
  hiddenStaleIds: string[];
  activeRules: number;
  evaluatedCandidates: number;
  totalCandidates: number;
  candidatesTruncated: boolean;
  rulesTruncated: boolean;
  summaryTruncated: boolean;
  repoFailures: number;
  repoTriples: number;
  unscopedRationales: number;
}

const DEFAULT_RELATED_LIMIT = 3;
const DEFAULT_REPO_INDEX_LIMIT = 10;
/** Overview slots held for reasons a person recorded without naming a file. */
const OWNER_RULE_SLOTS = 8;
const MAX_REPO_INDEX_SUMMARY_CHARS = 440;
const MAX_INCOMING_SCAN_FILES = 32;
const MAX_DISCOVERY_EVALS = 64;

function relationRank(relation: FileRelation): number {
  return relation === "imports" ? 0 : relation === "imported_by" ? 1 : 2;
}

function compactSummary(text: string): string {
  const single = text.replace(/\s+/gu, " ").trim();
  if (single.length <= MAX_REPO_INDEX_SUMMARY_CHARS) return single;
  return `${single.slice(0, MAX_REPO_INDEX_SUMMARY_CHARS - 3).trimEnd()}...`;
}

/**
 * Stated reasons (the human's `why --add --files`, the notify lane's `--files`,
 * and agent proposals) whose file list names `path`, ranked by derived standing:
 * tier first (repo invariant, human, test-anchored, candidate), then anchor
 * drift, then newest. Agent-log reasons are excluded: only a speaker who named
 * files scopes a reason to them.
 *
 * Tier 0 comes live from the repository's `.rocky/invariants.md` (found from
 * `cwd`): every note whose `Guarded by` glob covers the queried path, as a
 * virtual reason that drift can mark but never hide. A local reason named by a
 * note's `Promoted-from` is hidden, so it is not shown twice.
 *
 * Identity is exact: both spellings resolve through `canonicalPath` against
 * their own cwd (the record's for a stored file, `cwd` for the queried path),
 * the same rule the gate and the pre-push nudge use. No suffix, no basename, so
 * this can only under-match, never hand a reason to a file it did not name. The
 * one exception: a replacement also speaks for the files its old note named.
 *
 * Hidden reasons (stale anchors, retired, replaced, promoted) are dropped unless
 * `includeAll`; `hiddenStale` counts the stale ones so the caller can say so.
 * Anchors resolve against the record's own cwd, where they were captured.
 */
export function rationalesForFileWithStanding(
  records: readonly MemoryRecord[],
  path: string,
  cwd: string,
  now: number,
  limit: number,
  options?: { includeAll?: boolean; fileCache?: Map<string, CachedFileRead> },
): FileRationalesResult {
  const target = canonicalPath(path, { cwd });
  if (target.length === 0) return { entries: [], hiddenStale: 0, hiddenStaleIds: [] };
  const lifecycle = foldRationaleLifecycle(records);
  const fileCache = options?.fileCache ?? new Map<string, CachedFileRead>();
  let hiddenStale = 0;
  const hiddenStaleIds: string[] = [];
  const entries: FileRationaleEntry[] = [];
  // Tier 0: the repository's own `.rocky/invariants.md`, read live, never stored.
  const repo = loadRepoInvariants(cwd);
  const repoRel = repo === undefined ? undefined : repoRelativePath(repo.root, cwd, path);
  const guarding = repoRel === undefined
    ? []
    : (repo?.notes ?? []).filter((note) => note.guardedBy.some((pattern) => matchesGlob(pattern, repoRel)));
  if (repo !== undefined) {
    for (const note of guarding) entries.push(invariantRationale(note, repo.root, repoRel, fileCache, now));
  }
  // A teammate who pulled the invariant file lacks the local promote record: show the invariant once.
  const promotedIds = promotedInvariantIds(repo?.notes);
  // A promoted replacement answers for this file only through an invariant that guards it.
  const activeReplacementOf = createProposedReplacementFinder(
    records, lifecycle, cwd, now, fileCache, promotedInvariantIds(guarding),
  );
  const matching = records.filter((record): record is RationaleRecord =>
    record.kind === "rationale"
    && (record.source === "human" || record.source === "notify" || record.source === "propose")
    && Array.isArray(record.files)
    && isOperationalMemoryRecord(record, now)
    && record.files.some((file) => canonicalPath(file, { cwd: record.cwd }) === target));
  const matchingIds = new Set(matching.map((record) => record.id));
  const namedCount = matching.length;
  // The loop also visits the replacements it appends, so a chain leads to its end.
  for (const [index, record] of matching.entries()) {
    const replacement = activeReplacementOf(record);
    const standing = standingWithReplacement(
      record, evaluateRationaleStanding(record, lifecycle, record.cwd || cwd, fileCache), replacement,
    );
    if (promotedIds.has(record.id)) {
      if (options?.includeAll === true) entries.push({ record, standing: { ...standing, hidden: true } });
      continue;
    }
    if (replacement !== undefined && standing.lifecycle.supersededBy === replacement.id && !matchingIds.has(replacement.id)) {
      matchingIds.add(replacement.id);
      matching.push(replacement);
    }
    if (
      standing.status === "stale"
      && !standing.lifecycle.retired
      && !standing.lifecycle.promoted
      && replacement === undefined
    ) {
      hiddenStale += 1;
      hiddenStaleIds.push(record.id);
    }
    if (standing.hidden && options?.includeAll !== true) continue;
    entries.push({ record, standing, ...(index >= namedCount ? { standsIn: true as const } : {}) });
  }
  entries.sort((a, b) => compareRationaleStandings(a.standing, b.standing)
    || b.record.ts - a.record.ts
    || a.record.id.localeCompare(b.record.id));
  return { entries: entries.slice(0, Math.max(0, limit)), hiddenStale, hiddenStaleIds };
}

/**
 * Discovers cross-file context for `why_file` strictly within the same `cwd`:
 *  1. `related`: inline rationales (cap 3) on 1-hop bidirectional import neighbors
 *     (`imports`, `imported_by`) and same-directory siblings (`same_dir`).
 *  2. `repoIndex`: compact 1-line index (cap 15) of remaining active non-stale
 *     repo invariants and human/proposed rationales in the same repository.
 *
 * Bounded per query (`MAX_INCOMING_SCAN_FILES`, `MAX_DISCOVERY_EVALS`) and reuses
 * the caller's bounded `fileCache` so 500-record stores stay within a few ms.
 */
export function discoverRelatedAndRepoInvariants(
  records: readonly MemoryRecord[],
  path: string,
  cwd: string,
  now: number,
  directEntries: readonly FileRationaleEntry[],
  options?: {
    includeAll?: boolean;
    relatedLimit?: number;
    repoIndexLimit?: number;
    fileCache?: Map<string, CachedFileRead>;
  },
): DiscoveryResult {
  const target = canonicalPath(path, { cwd });
  if (target.length === 0) return { related: [], repoIndex: [], hiddenStale: 0, hiddenStaleIds: [] };
  const relatedLimit = Math.max(0, options?.relatedLimit ?? DEFAULT_RELATED_LIMIT);
  const repoIndexLimit = Math.max(0, options?.repoIndexLimit ?? DEFAULT_REPO_INDEX_LIMIT);
  const fileCache = options?.fileCache ?? new Map<string, CachedFileRead>();
  const lifecycle = foldRationaleLifecycle(records);

  const directIds = new Set(directEntries.map((e) => e.record.id));
  const targetRel = toRepoRelative(cwd, path);
  const targetDir = posix.dirname(target);
  const outgoingTargets = targetRel === undefined
    ? new Set<string>()
    : outgoingImportTargets(cwd, targetRel, fileCache);

  const repo = loadRepoInvariants(cwd);
  const promotedIds = promotedInvariantIds(repo?.notes);

  // Collect high-signal same-cwd candidates (human + propose; exclude notify noise) newest-first.
  const candidates: RationaleRecord[] = [];
  for (let i = records.length - 1; i >= 0; i -= 1) {
    const record = records[i]!;
    if (record.kind !== "rationale") continue;
    if (record.source !== "human" && record.source !== "propose") continue;
    if (directIds.has(record.id) || promotedIds.has(record.id)) continue;
    if (!Array.isArray(record.files) || record.files.length === 0) continue;
    if (!isOperationalMemoryRecord(record, now)) continue;
    if (!sameCwd(record.cwd, cwd, process.platform)) continue;
    candidates.push(record);
  }

  // Lazy incoming-import check cache across distinct candidate source files.
  const incomingCache = new Map<string, boolean>();
  let incomingScanned = 0;
  const importsTarget = (recCwd: string, relFile: string): boolean => {
    const key = `${recCwd}\0${relFile}`;
    const hit = incomingCache.get(key);
    if (hit !== undefined) return hit;
    if (incomingScanned >= MAX_INCOMING_SCAN_FILES || isTestFilePath(relFile)) {
      incomingCache.set(key, false);
      return false;
    }
    incomingScanned += 1;
    if (isHighFanOutBarrel(recCwd, relFile, fileCache)) {
      incomingCache.set(key, false);
      return false;
    }
    const res = fileImportsTarget(recCwd, relFile, target, fileCache);
    incomingCache.set(key, res);
    return res;
  };

  const classifyRecord = (record: RationaleRecord): { relation: FileRelation; viaFile: string } | undefined => {
    const recCwd = record.cwd || cwd;
    let best: { relation: FileRelation; viaFile: string } | undefined;
    for (const rawFile of record.files ?? []) {
      const canon = canonicalPath(rawFile, { cwd: recCwd });
      if (canon.length === 0 || canon === target) continue;
      if (outgoingTargets.has(canon)) {
        return { relation: "imports", viaFile: rawFile };
      }
      if (best === undefined && importsTarget(recCwd, rawFile)) {
        best = { relation: "imported_by", viaFile: rawFile };
      } else if (best === undefined && posix.dirname(canon) === targetDir && !isTestFilePath(rawFile)) {
        best = { relation: "same_dir", viaFile: rawFile };
      }
    }
    return best;
  };

  const related: RelatedRationaleEntry[] = [];
  const repoPool: FileRationaleEntry[] = [];

  // Include non-direct repo invariants from `.rocky/invariants.md` in repoIndex (and related if literal path matches).
  if (repo !== undefined) {
    for (const note of repo.notes) {
      const virtual = invariantRationale(note, repo.root, note.guardedBy[0] ?? "", fileCache, now);
      if (directIds.has(virtual.record.id)) continue;
      let relMatch: { relation: FileRelation; viaFile: string } | undefined;
      for (const pattern of note.guardedBy) {
        if (pattern.includes("*") || pattern.includes("?")) continue;
        const canon = canonicalPath(pattern, { cwd: repo.root });
        if (canon.length === 0 || canon === target) continue;
        if (outgoingTargets.has(canon)) {
          relMatch = { relation: "imports", viaFile: pattern };
          break;
        }
        if (relMatch === undefined && importsTarget(repo.root, pattern)) {
          relMatch = { relation: "imported_by", viaFile: pattern };
        } else if (relMatch === undefined && posix.dirname(canon) === targetDir && !isTestFilePath(pattern)) {
          relMatch = { relation: "same_dir", viaFile: pattern };
        }
      }
      if (relMatch !== undefined) related.push({ ...virtual, ...relMatch });
      else repoPool.push(virtual);
    }
  }

  const activeReplacementOf = createProposedReplacementFinder(records, lifecycle, cwd, now, fileCache, promotedIds);
  const hiddenStaleIdSet = new Set<string>();
  let evalCount = 0;
  for (const record of candidates) {
    if (evalCount >= MAX_DISCOVERY_EVALS) break;
    evalCount += 1;
    const replacement = activeReplacementOf(record);
    const standing = standingWithReplacement(
      record, evaluateRationaleStanding(record, lifecycle, record.cwd || cwd, fileCache), replacement,
    );
    if (standing.hidden && options?.includeAll !== true) {
      if (
        standing.status === "stale"
        && !standing.lifecycle.retired
        && !standing.lifecycle.promoted
        && replacement === undefined
        && classifyRecord(record) !== undefined
      ) {
        hiddenStaleIdSet.add(record.id);
      }
      continue;
    }
    const relMatch = classifyRecord(record);
    if (relMatch !== undefined) {
      related.push({ record, standing, ...relMatch });
    } else {
      repoPool.push({ record, standing });
    }
  }

  related.sort((a, b) =>
    relationRank(a.relation) - relationRank(b.relation)
    || compareRationaleStandings(a.standing, b.standing)
    || b.record.ts - a.record.ts
    || a.record.id.localeCompare(b.record.id));
  const keptRelated = related.slice(0, relatedLimit);
  // Any related entries beyond relatedLimit still belong in the compact repoIndex.
  const overflowRelated = related.slice(relatedLimit);
  const allRepoCandidates = [...repoPool, ...overflowRelated];
  allRepoCandidates.sort((a, b) =>
    compareRationaleStandings(a.standing, b.standing)
    || b.record.ts - a.record.ts
    || a.record.id.localeCompare(b.record.id));

  const repoIndex: RepoInvariantIndexEntry[] = allRepoCandidates
    .slice(0, repoIndexLimit)
    .map(({ record, standing }) => ({
      id: record.id,
      tier: standing.tier,
      anchorStatus: standing.status,
      files: record.files ?? [],
      summary: compactSummary(record.excerpt),
      ...(standing.invariantId === undefined ? {} : { invariantId: standing.invariantId }),
      ...(standing.exclusiveWarning && standing.tier === "candidate" ? { exclusiveWarning: true as const } : {}),
      ...(record.source === "propose" && (record.citations?.length ?? 0) > 0 ? { anchoredPropose: true } : {}),
      lifecycle: standing.lifecycle,
    }));

  const hiddenStaleIds = [...hiddenStaleIdSet];
  return { related: keptRelated, repoIndex, hiddenStale: hiddenStaleIds.length, hiddenStaleIds };
}

/**
 * Pathless repository overview for `search_knowledge({})` strictly scoped to `cwd`.
 * Uses a single snapshot, `now`, `fileCache`, lifecycle fold, and replacement
 * checker so callers get active non-stale repo rules (`.rocky/invariants.md` +
 * same-cwd human/propose rationales), stale counts, and same-cwd store counts in
 * one bounded call without fabricating a target file path.
 */
export function discoverRepoOverview(
  records: readonly MemoryRecord[],
  cwd: string,
  now: number,
  options?: {
    repoIndexLimit?: number;
    fileCache?: Map<string, CachedFileRead>;
  },
): RepoOverviewResult {
  const repoIndexLimit = Math.max(0, options?.repoIndexLimit ?? DEFAULT_REPO_INDEX_LIMIT);
  const fileCache = options?.fileCache ?? new Map<string, CachedFileRead>();
  const operationalRecords = records.filter((record) => isOperationalMemoryRecord(record, now));
  const lifecycle = foldRationaleLifecycle(operationalRecords);
  const repo = loadRepoInvariants(cwd);
  const promotedIds = promotedInvariantIds(repo?.notes);

  const seenIds = new Set<string>();
  const candidates: RationaleRecord[] = [];
  // Newest first, like the walk that fills it.
  const replacementsByTarget = new Map<string, RationaleRecord[]>();
  let repoFailures = 0;
  let repoTriples = 0;
  let unscopedRationales = 0;

  // Walk newest-first with deduplication so duplicate JSONL ids cannot double-count.
  for (let i = operationalRecords.length - 1; i >= 0; i -= 1) {
    const record = operationalRecords[i]!;
    if (seenIds.has(record.id)) continue;
    seenIds.add(record.id);
    if (record.kind !== "failure" && record.kind !== "triple" && record.kind !== "rationale") continue;
    if (!sameCwd(record.cwd, cwd, process.platform)) continue;
    if (record.kind === "failure") {
      repoFailures += 1;
      continue;
    }
    if (record.kind === "triple") {
      repoTriples += 1;
      continue;
    }
    if (isLifecycleRationaleSource(record.source)) continue;
    if (record.source === "propose" && record.proposedSupersedes !== undefined) {
      const list = replacementsByTarget.get(record.proposedSupersedes) ?? [];
      list.push(record);
      replacementsByTarget.set(record.proposedSupersedes, list);
    }
    if (promotedIds.has(record.id)) continue;
    if ((record.source !== "human" && record.source !== "propose") || !Array.isArray(record.files) || record.files.length === 0) {
      const lc = lifecycle.get(record.id);
      if (record.excerpt.trim().length > 0 && !lc?.retired && !lc?.promoted && lc?.supersededBy === undefined) {
        unscopedRationales += 1;
        // Words the owner wrote or accepted need no file to be a rule here.
        if (record.source === "human" || lc?.accepted) candidates.push(record);
      }
      continue;
    }
    candidates.push(record);
  }

  const repoPool: Array<FileRationaleEntry & { allFiles?: string[] }> = [];
  if (repo !== undefined) {
    for (const note of repo.notes) {
      const literal = note.guardedBy.find((pattern) => !/[*?]/u.test(pattern));
      const virtual = invariantRationale(note, repo.root, literal, fileCache, now);
      repoPool.push({ ...virtual, allFiles: [...note.guardedBy] });
    }
  }

  // Share one standing cache and one MAX_DISCOVERY_EVALS budget across both
  // primary candidate evaluation and active-replacement checks. A note that
  // points at no file reads none, so it does not use up the budget.
  const standingCache = new Map<string, RationaleStanding>();
  let evaluations = 0;
  const evalStanding = (record: RationaleRecord): RationaleStanding | undefined => {
    const cached = standingCache.get(record.id);
    if (cached !== undefined) return cached;
    if (rationaleStandingPath(record) !== undefined) {
      if (evaluations >= MAX_DISCOVERY_EVALS) return undefined;
      evaluations += 1;
    }
    const computed = evaluateRationaleStanding(record, lifecycle, record.cwd || cwd, fileCache);
    standingCache.set(record.id, computed);
    return computed;
  };

  const activeReplacementOf = (record: RationaleRecord): RationaleRecord | undefined =>
    replacementsByTarget.get(record.id)?.find((replacement) => {
      const standing = canReplace(replacement, record) ? evalStanding(replacement) : undefined;
      return standing !== undefined && isActiveReplacement(replacement.id, standing, promotedIds);
    });

  const hiddenStaleIds: string[] = [];
  let skippedCandidates = 0;
  for (const record of candidates) {
    const evaluated = evalStanding(record);
    if (evaluated === undefined) {
      skippedCandidates += 1;
      continue;
    }
    const replacement = activeReplacementOf(record);
    const standing = standingWithReplacement(record, evaluated, replacement);
    if (!standing.hidden) {
      repoPool.push({ record, standing });
    } else if (
      standing.status === "stale"
      && !standing.lifecycle.retired
      && !standing.lifecycle.promoted
      && replacement === undefined
    ) {
      hiddenStaleIds.push(record.id);
    }
  }

  repoPool.sort((a, b) =>
    compareRationaleStandings(a.standing, b.standing)
    || b.record.ts - a.record.ts
    || a.record.id.localeCompare(b.record.id));

  // The owner's reasons without a file come first, because no file lookup would ever show them.
  // Reasons that name a file take the slots left, best first.
  const namesFile = (entry: { record: RationaleRecord; allFiles?: string[] }): boolean =>
    (entry.allFiles ?? entry.record.files ?? []).length > 0;
  const named = repoPool.filter(namesFile);
  const ownerRules = repoPool.filter((entry) => !namesFile(entry));
  const listedOwnerRules = ownerRules.slice(0, Math.min(repoIndexLimit, Math.max(OWNER_RULE_SLOTS, repoIndexLimit - named.length)));

  let summaryTruncated = false;
  const repoIndex: RepoInvariantIndexEntry[] = [...listedOwnerRules, ...named]
    .slice(0, repoIndexLimit)
    .map(({ record, standing, allFiles }) => {
      const single = record.excerpt.replace(/\s+/gu, " ").trim();
      const clipped = single.length > MAX_REPO_INDEX_SUMMARY_CHARS;
      if (clipped) summaryTruncated = true;
      return {
        id: record.id,
        tier: standing.tier,
        anchorStatus: standing.status,
        files: allFiles ?? record.files ?? [],
        summary: compactSummary(record.excerpt),
        ...(clipped ? { summaryClipped: true as const } : {}),
        ...(standing.invariantId === undefined ? {} : { invariantId: standing.invariantId }),
        ...(standing.exclusiveWarning && standing.tier === "candidate" ? { exclusiveWarning: true as const } : {}),
        ...(record.source === "propose" && (record.citations?.length ?? 0) > 0 ? { anchoredPropose: true } : {}),
      };
    });

  const totalCandidates = candidates.length;
  const candidatesTruncated = skippedCandidates > 0;
  const activeRules = repoPool.length;
  const rulesTruncated = activeRules > repoIndex.length || candidatesTruncated || summaryTruncated;
  return {
    repoIndex,
    ownerRules: ownerRules.length,
    ownerRulesListed: listedOwnerRules.length,
    hiddenStale: hiddenStaleIds.length,
    hiddenStaleIds,
    activeRules,
    evaluatedCandidates: totalCandidates - skippedCandidates,
    totalCandidates,
    candidatesTruncated,
    rulesTruncated,
    summaryTruncated,
    repoFailures,
    repoTriples,
    unscopedRationales,
  };
}

/**
 * Read-only triage queue for the current repository (`cwd` only):
 *  1. `pending`: unreviewed `source === "propose"` records (excluding retired,
 *     superseded, accepted, promoted, and stale), ordered `test-anchored` first,
 *     then `candidate`, newest first.
 *  2. `stale`: non-retired, non-superseded, non-promoted `stale` records hidden
 *     from default reads, newest first.
 */
export function listProposalTriageEntries(
  records: readonly MemoryRecord[],
  cwd: string,
  now: number,
  limit = 20,
  options?: { fileCache?: Map<string, CachedFileRead>; offset?: number },
): ProposalTriageResult {
  const cap = Math.max(0, limit);
  const offset = Math.max(0, options?.offset ?? 0);
  const lifecycle = foldRationaleLifecycle(records);
  const fileCache = options?.fileCache ?? new Map<string, CachedFileRead>();
  const repo = loadRepoInvariants(cwd);
  const promotedIds = promotedInvariantIds(repo?.notes);
  const seen = new Set<string>();
  const pending: FileRationaleEntry[] = [];
  const stale: FileRationaleEntry[] = [];

  for (const record of records) {
    if (record.kind !== "rationale" || isLifecycleRationaleSource(record.source)) continue;
    if (seen.has(record.id)) continue;
    seen.add(record.id);
    if (!isOperationalMemoryRecord(record, now)) continue;
    if (!sameCwd(record.cwd, cwd, process.platform)) continue;
    const standing = evaluateRationaleStanding(record, lifecycle, record.cwd || cwd, fileCache);
    if (
      standing.lifecycle.retired
      || standing.lifecycle.supersededBy !== undefined
      || standing.lifecycle.promoted
      || promotedIds.has(record.id)
    ) continue;
    if (standing.status === "stale") {
      stale.push({ record, standing });
      continue;
    }
    if (record.source === "propose" && !standing.lifecycle.accepted) {
      pending.push({ record, standing });
    }
  }

  pending.sort((a, b) =>
    tierRank(a.standing.tier) - tierRank(b.standing.tier)
    || b.record.ts - a.record.ts
    || a.record.id.localeCompare(b.record.id));
  stale.sort((a, b) =>
    b.record.ts - a.record.ts
    || a.record.id.localeCompare(b.record.id));

  return {
    pending: pending.slice(offset, offset + cap),
    stale: stale.slice(offset, offset + cap),
  };
}

/** Records-only view of `rationalesForFileWithStanding`, for callers that render no standing. */
export function rationalesForFile(
  records: readonly MemoryRecord[],
  path: string,
  cwd: string,
  now: number,
  limit: number,
): RationaleRecord[] {
  return rationalesForFileWithStanding(records, path, cwd, now, limit).entries.map((entry) => entry.record);
}

function basename(path: string): string {
  const parts = canonicalPath(path).split("/");
  return parts[parts.length - 1] || path;
}

export function digestBuckets(records: readonly MemoryRecord[], now: number, windowMs = WEEK_MS): DigestBucket[] {
  const buckets = new Map<string, { count: number; examples: string[] }>();
  const seen = new Set<string>();
  for (const record of records) {
    if (seen.has(record.id)) continue;
    seen.add(record.id);
    if (!isOperationalMemoryRecord(record, now) || now - record.ts > windowMs) continue;
    const triple = record.kind === "triple" ? boundTripleRecord(record) : undefined;
    const note = record.kind === "note" ? record : undefined;
    if (triple === undefined && note === undefined) continue;
    if (note !== undefined) {
      const tag = note.subject || basename(note.file) || "untagged";
      const bucket = buckets.get(tag) ?? { count: 0, examples: [] };
      bucket.count += 1;
      if (bucket.examples.length < 3 && note.subject && !bucket.examples.includes(note.subject)) bucket.examples.push(note.subject);
      buckets.set(tag, bucket);
      continue;
    }
    if (triple === undefined) continue;
    let tags: string[] = triple.rationale?.tags.length ? triple.rationale.tags : [];
    if (tags.length === 0) tags = triple.mechanism.files.map((file) => file.props[0]).filter((prop): prop is string => Boolean(prop));
    if (tags.length === 0) tags = triple.mechanism.files.map((file) => basename(file.path));
    for (const tag of tags.length ? [...new Set(tags)] : ["untagged"]) {
      const bucket = buckets.get(tag) ?? { count: 0, examples: [] };
      bucket.count += 1;
      const example = triple.intent?.text;
      if (example && bucket.examples.length < 3 && !bucket.examples.includes(example)) bucket.examples.push(example);
      buckets.set(tag, bucket);
    }
  }
  return [...buckets.entries()]
    .map(([tag, value]) => ({ tag, count: value.count, examples: value.examples }))
    .sort((a, b) => b.count - a.count || a.tag.localeCompare(b.tag));
}

export function quizCandidates(records: readonly MemoryRecord[], now: number, limit = 5): Array<TripleRecord | NoteRecord> {
  const seen = new Set<string>();
  return records
    .map((record) => record.kind === "triple" ? boundTripleRecord(record) : record)
    .filter((record): record is TripleRecord | NoteRecord =>
      (record.kind === "triple" && Boolean(record.intent)
        && record.mechanism.files.some((file) => file.props.length > 0)
        || record.kind === "note" && record.answer.length > 0)
      && isOperationalMemoryRecord(record, now)
      && now - record.ts >= QUIZ_MIN_AGE_MS
      && !seen.has(record.id) && (seen.add(record.id), true))
    .sort((a, b) => b.ts - a.ts || a.id.localeCompare(b.id))
    .slice(0, limit);
}

export function csConceptCounts(records: readonly MemoryRecord[], now: number, windowMs = WEEK_MS): Map<string, number> {
  const out = new Map<string, number>();
  const seen = new Set<string>();
  for (const record of records) {
    if (seen.has(record.id)) continue;
    seen.add(record.id);
    if (!isOperationalMemoryRecord(record, now) || now - record.ts > windowMs) continue;
    const text = record.kind === "triple"
      ? `${record.intent?.text ?? ""} ${(record.rationale?.tags ?? []).join(" ")}`
      : record.kind === "note"
        ? `${(record as NoteRecord).subject} ${(record as NoteRecord).answer}`
        : "";
    if (!text.trim()) continue;
    for (const hit of matchConcepts(text)) {
      if (!(CS_CONCEPT_IDS as readonly string[]).includes(hit.concept.id)) continue;
      out.set(hit.concept.id, (out.get(hit.concept.id) ?? 0) + 1);
    }
  }
  return out;
}

