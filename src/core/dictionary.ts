import { similarity, tokens } from "./fingerprint.js";
import { boundTripleRecord, canonicalPath, isOperationalMemoryRecord } from "./memory-read.js";
import { whyFile } from "./memory-query.js";
import type { MemoryRecord, NoteRecord, RationaleRecord, TripleRecord } from "./memory-read.js";
import { matchConcepts } from "./concepts.js";
import { CS_CONCEPT_IDS } from "./cs-explain.js";
import {
  compareRationaleStandings,
  evaluateRationaleStanding,
  foldRationaleLifecycle,
  type CachedFileRead,
  type RationaleStanding,
} from "./anchor-status.js";
import { invariantRationale, loadRepoInvariants, matchesGlob, promotedInvariantIds, repoRelativePath } from "./invariants.js";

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

export interface FileRationaleEntry { record: RationaleRecord; standing: RationaleStanding }
export interface FileRationalesResult { entries: FileRationaleEntry[]; hiddenStale: number }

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
 * this can only under-match, never hand a reason to a file it did not name.
 *
 * Hidden reasons (stale anchors, retired, promoted) are dropped unless
 * `includeAll`; `hiddenStale` counts the stale ones so the caller can say so.
 * Anchors resolve against the record's own cwd, where they were captured.
 */
export function rationalesForFileWithStanding(
  records: readonly MemoryRecord[],
  path: string,
  cwd: string,
  now: number,
  limit: number,
  options?: { includeAll?: boolean },
): FileRationalesResult {
  const target = canonicalPath(path, { cwd });
  if (target.length === 0) return { entries: [], hiddenStale: 0 };
  const lifecycle = foldRationaleLifecycle(records);
  const fileCache = new Map<string, CachedFileRead>();
  let hiddenStale = 0;
  const entries: FileRationaleEntry[] = [];
  // Tier 0: the repository's own `.rocky/invariants.md`, read live, never stored.
  const repo = loadRepoInvariants(cwd);
  const repoRel = repo === undefined ? undefined : repoRelativePath(repo.root, cwd, path);
  if (repo !== undefined && repoRel !== undefined) {
    for (const note of repo.notes) {
      if (note.guardedBy.some((pattern) => matchesGlob(pattern, repoRel))) {
        entries.push(invariantRationale(note, repo.root, repoRel, fileCache, now));
      }
    }
  }
  // A teammate who pulled the invariant file lacks the local promote record: show the invariant once.
  const promotedIds = promotedInvariantIds(repo?.notes);
  for (const record of records) {
    if (record.kind !== "rationale") continue;
    if (record.source !== "human" && record.source !== "notify" && record.source !== "propose") continue;
    if (!Array.isArray(record.files) || !isOperationalMemoryRecord(record, now)) continue;
    if (!record.files.some((file) => canonicalPath(file, { cwd: record.cwd }) === target)) continue;
    const standing = evaluateRationaleStanding(record, lifecycle, record.cwd || cwd, fileCache);
    if (promotedIds.has(record.id)) {
      if (options?.includeAll === true) entries.push({ record, standing: { ...standing, hidden: true } });
      continue;
    }
    if (standing.status === "stale" && !standing.lifecycle.retired && !standing.lifecycle.promoted) hiddenStale += 1;
    if (standing.hidden && options?.includeAll !== true) continue;
    entries.push({ record, standing });
  }
  entries.sort((a, b) => compareRationaleStandings(a.standing, b.standing)
    || b.record.ts - a.record.ts
    || a.record.id.localeCompare(b.record.id));
  return { entries: entries.slice(0, Math.max(0, limit)), hiddenStale };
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

