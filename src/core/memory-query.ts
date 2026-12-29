import {
  addRetrievalTokens,
  commandBase,
  commandIdentity,
  fingerprint,
  fingerprintSignature,
  legacyFingerprint,
  legacyFingerprintSignature,
  fillRawCommandTokens,
  fillRetrievalTokens,
  queryTokens,
  retrievalTokens,
  similarity,
} from "./fingerprint.js";
import {
  diffuseSymbolGraph,
  extractGraphSeedSymbols,
  identifierMatch,
  resolveCallEdges,
  type DiffusedSymbolHit,
} from "./related-files.js";
import { isAgentEnvelopeText } from "./envelope.js";
import {
  createProposedReplacementFinder,
  evaluateRationaleStanding,
  findInPlaceRenamedRecords,
  hasWholeWord,
  isActiveReplacement,
  nearbySources,
  matchingAnchor,
  matchInPlaceRename,
  readBoundedFile,
  relocateMissingCitation,
  foldRationaleLifecycle,
  rationaleStandingPath,
  type AnchorStatus,
  type CachedFileRead,
  type LifecycleState,
  type RationaleEvidence,
  type RationaleStanding,
  type RationaleTier,
} from "./anchor-status.js";
import { invariantRationale, loadRepoInvariants, promotedInvariantIds, type InvariantNote } from "./invariants.js";
import {
  boundTripleRecord,
  canonicalPath,
  differentAgentSession,
  getMemoryFingerprintIndex,
  isLifecycleRationaleSource,
  isOperationalMemoryRecord,
  isTripleAgent,
  linkBasisRank,
  loadMemory,
  loadMemoryChecked,
  pathIdentityHash,
  sameCwd,
} from "./memory-read.js";
import type { AgentStamp, AssociationRecord, FailureRecord, FixRecord, GuardRecord, LinkBasis, LinkConfidence, MemoryCoverage, MemoryRecord, RationaleFidelity, RationaleRecord, TripleRecord } from "./memory-read.js";

/** Missing cited files searched for in one query. Notes citing the same file share one search. */
const MAX_RELOCATION_SEARCHES = 8;

export interface RecallQuery { query: string; limit?: number; cwd?: string; now?: number }
/**
 * `possible` is a CLI-display-only hint: the top weak
 * `AssociationRecord` candidate for `failure` when no `FixRecord` exists.
 * It is intentionally excluded from `src/mcp/privacy.ts` projection —
 * `SourceHit`/`snapshotSourceHit` there copy only `failure`/`fix` through an
 * explicit allowlist, so this field never crosses the MCP boundary without a
 * deliberate future change.
 */
export interface RecallHit { failure: FailureRecord; fix?: FixRecord; possible?: PossibleFix; score: number }
export interface RecentFailuresQuery { limit?: number; cwd?: string; unresolvedOnly?: boolean; now?: number }
export interface RecentFailureHit { failure: FailureRecord; fix?: FixRecord }
export interface StatsQuery { cwd?: string; now?: number }
export interface MemoryStats {
  failures: number;
  fixEvents: number;
  resolved: number;
  unresolved: number;
  /** New v0.5 counters are optional for third-party MemoryQueries implementations. */
  confirmedFixes?: number;
  possibleFixes?: number;
  triples?: number;
  notes?: number;
  total?: number;
  /** Operational record count per kind; new v0.6 kinds appear automatically. */
  byKind?: Record<string, number>;
  /** Rationale evidence count by fidelity. Gate denials are never included: that state is ephemeral, never written to memory. */
  rationaleByFidelity?: Record<RationaleFidelity, number>;
  /** Guard stops: hook guard triggers, never counted as failure or fix. */
  guardTotal?: number;
  guardCancelled?: number;
  guardProceeded?: number;
  /** Guard stops by rule pattern, top entries. */
  guardByRule?: Record<string, number>;
}
export interface LinkQuery { cwd: string; now?: number; windowMs?: number; agent: AgentStamp | undefined }
export interface KnowledgeSearchQuery {
  query: string;
  kind?: "failure" | "fix" | "triple" | "note" | "rationale" | "explain";
  limit?: number;
  now?: number;
  /** Fallback base for anchor reads when a rationale record carries no cwd. */
  cwd?: string;
  /** Keep hidden (stale, retired, promoted) rationales in the result. */
  includeAll?: boolean;
}
export interface KnowledgeSearchHit {
  id: string;
  ts: number;
  kind: "failure" | "fix" | "triple" | "note" | "rationale" | "explain";
  snippet: string;
  score: number;
  agent?: TripleRecord["agent"];
  source?: string;
  filesCovered?: string[];
  truncatedFiles?: number;
  complete?: boolean;
  coverageStatus?: "complete" | "truncated" | "unknown";
  /** Derived at read time by `searchKnowledgeWithStanding`; rationale hits only. */
  tier?: RationaleTier;
  anchorStatus?: AnchorStatus;
  lifecycle?: LifecycleState;
  exclusiveWarning?: boolean;
  witnessMatched?: number;
  witnessTotal?: number;
  /** File the drift note names: first anchor, citation, or named file. */
  standingPath?: string;
  /** Structured read-time verification evidence when a cited rationale drifted, relocated, renamed, or hit a search cap. */
  evidence?: RationaleEvidence;
  /** Repo-invariant hits only: the `Id:` the invariant declares. */
  invariantId?: string;
  /** Internal only (never serialized to wire JSON): true for code-cited `propose` rationale hits. */
  anchoredPropose?: boolean;
}

// A caller can copy fields from a canonical hit, but cannot manufacture this
// module-private capability. MCP projections use it only for in-process query
// results; custom providers remain conservative even in raw mode.
const canonicalKnowledgeProof = new WeakSet<object>();
const canonicalMemoryQueries = new WeakSet<object>();
const durableMemorySnapshotLoaders = new WeakMap<object, (requestedNow?: number) => DurableMemorySnapshot>();

export function hasCanonicalKnowledgeProof(value: unknown): boolean {
  try { return typeof value === "object" && value !== null && canonicalKnowledgeProof.has(value); }
  catch { return false; }
}

/** Only the in-process durable query object may surface operational I/O errors. */
export function hasCanonicalMemoryQueries(value: unknown): boolean {
  try { return typeof value === "object" && value !== null && canonicalMemoryQueries.has(value); }
  catch { return false; }
}
export interface KnowledgeCoverageSummary {
  status: "complete" | "truncated" | "unknown";
  complete: boolean;
  filesCovered: number;
  truncatedFiles: number;
}
export interface WhyFilePossible {
  id: string;
  ts: number;
  source: "agent-hook";
  reason: "path_may_be_omitted";
}
export interface WhyFileEvidence {
  matches: TripleRecord[];
  possible: WhyFilePossible[];
  coverage: KnowledgeCoverageSummary;
  coverageIncomplete: boolean;
  ambiguousPath?: boolean;
}
export interface MemoryQueries {
  recall(input: RecallQuery): RecallHit[];
  recentFailures(input?: RecentFailuresQuery): RecentFailureHit[];
  stats(input?: StatsQuery): MemoryStats;
  searchKnowledge(input: KnowledgeSearchQuery): KnowledgeSearchHit[];
  fetchRecord(id: string): MemoryRecord | undefined;
  whyFile(path: string, limit?: number, now?: number): TripleRecord[];
  whyFileEvidence?: (path: string, limit?: number) => WhyFileEvidence;
  /** Present for the built-in durable reader; custom providers stay legacy-shaped. */
  coverage?: () => MemoryCoverage;
}

/** Internal immutable reader boundary used to batch per-cwd durable stats. */
export interface DurableMemorySnapshot {
  readonly records: readonly MemoryRecord[];
  readonly coverage: MemoryCoverage;
}

/** True only for the default on-disk reader, not arbitrary custom loaders. */
export function hasDurableMemoryQueries(value: unknown): boolean {
  try { return typeof value === "object" && value !== null && durableMemorySnapshotLoaders.has(value); }
  catch { return false; }
}

/** Load one paired durable snapshot, propagating operational read errors to the caller. */
export function loadDurableMemorySnapshotOrThrow(
  value: MemoryQueries,
  requestedNow = Date.now(),
): DurableMemorySnapshot | undefined {
  if (!hasDurableMemoryQueries(value)) return undefined;
  return durableMemorySnapshotLoaders.get(value)?.(requestedNow);
}

/** Load one paired durable snapshot for multiple pure per-cwd queries. */
export function loadDurableMemorySnapshot(
  value: MemoryQueries,
  requestedNow = Date.now(),
): DurableMemorySnapshot | undefined {
  try { return loadDurableMemorySnapshotOrThrow(value, requestedNow); }
  catch { return undefined; }
}

export type FingerprintLookup = string | readonly string[];

const FINGERPRINT_TEXT = /^[0-9a-f]{16}$/u;

function lookupFingerprints(fp: FingerprintLookup): Set<string> {
  return new Set(typeof fp === "string" ? [fp] : fp);
}

interface EvidenceDerivation {
  current: string;
  legacy: string;
}

/**
 * Visit only evidence that can assert recurrence or a cross-version family.
 *
 * Excerpts are intentionally absent here. They are raw user text and can be
 * newer, lossy, or forged relative to a persisted v1 signature; allowing an
 * excerpt to derive an exact current hash turns a stale 404 into a 500 match.
 * Command-only evidence and the stored signature are independently
 * provenance-safe after their persisted v1 hash validates.
 */
function visitExactEvidence(
  record: FailureRecord,
  visitor: (evidence: EvidenceDerivation) => boolean,
): boolean {
  if (record.origin === "hook" || (record.signature.length === 0 && record.excerpt.length === 0)) {
    return visitor({
      current: fingerprint("", record.cmd, record.exitCode),
      legacy: legacyFingerprint("", record.cmd, record.exitCode),
    });
  }

  const signature = record.signature.join("\n");
  if (signature.length > 0) {
    // Stored signatures are already normalized. Avoid running the full line
    // normalizer again in the common migration path; the full v1 derivation is
    // only a compatibility fallback for older punctuation/spacing variants.
    const fast: EvidenceDerivation = {
      current: fingerprintSignature(record.signature, record.cmd, record.exitCode),
      legacy: legacyFingerprintSignature(record.signature, record.cmd, record.exitCode),
    };
    if (visitor(fast)) return true;
    if (fast.legacy !== record.fingerprint) {
      const fullLegacy = legacyFingerprint(signature, record.cmd, record.exitCode);
      if (fullLegacy === record.fingerprint) {
        if (visitor({ ...fast, legacy: fullLegacy })) return true;
      } else if (fullLegacy !== fast.legacy && visitor({ ...fast, legacy: fullLegacy })) return true;
    }
  }
  return false;
}

function fingerprintMatches(record: FailureRecord, candidates: Set<string>): boolean {
  // A single exact lookup is an explicit request for the persisted hash and
  // remains backward-compatible with synthetic/opaque records. Migration
  // callers pass both current and legacy candidates; that path must prove
  // semantic provenance below instead of accepting the legacy member early.
  if (record.fingerprintV !== 2 && candidates.size === 1 && candidates.has(record.fingerprint) &&
      !FINGERPRINT_TEXT.test(record.fingerprint)) return true;
  if (!FINGERPRINT_TEXT.test(record.fingerprint)) return false;
  if (record.fingerprintV === 2) return candidates.has(record.fingerprint);
  // A v1/absent-marker record is trusted only when its persisted hash proves
  // the legacy derivation from its own command/signature. This prevents a
  // persisted v2 hash without a v2 marker from being treated as current, and
  // it deliberately excludes raw excerpts from exact identity.
  return visitExactEvidence(record, ({ current, legacy }) =>
    record.fingerprint === legacy && (candidates.size === 1
      ? (candidates.has(legacy) || candidates.has(current))
      : candidates.has(current)));
}

export interface FingerprintMigrationIndex {
  migrated: ReadonlyMap<string, ReadonlySet<string>>;
  provenLegacyRecords: ReadonlySet<string>;
}

function trustedCurrentEvidence(record: FailureRecord, current: string): boolean {
  return visitExactEvidence(record, (evidence) => record.fingerprint === current && evidence.current === current);
}

/**
 * Prove legacy records from command/signature evidence and, when a trustworthy
 * v2 witness exists, index the current family derived from that same source.
 * Raw excerpts never participate in either state; malformed records remain
 * outside the proven legacy set.
 */
export function fingerprintMigrationIndex(records: readonly FailureRecord[]): FingerprintMigrationIndex {
  // Modern records already carry their current fingerprint witness. Avoid a
  // 50k-entry hash/array index when there is no legacy family to migrate.
  if (!records.some((record) => record.fingerprintV !== 2)) {
    return { migrated: new Map(), provenLegacyRecords: new Set() };
  }
  const currentByHash = new Map<string, FailureRecord[]>();
  for (const record of records) {
    if (record.fingerprintV !== 2 || !FINGERPRINT_TEXT.test(record.fingerprint)) continue;
    const bucket = currentByHash.get(record.fingerprint);
    if (bucket === undefined) currentByHash.set(record.fingerprint, [record]);
    else bucket.push(record);
  }
  const migrated = new Map<string, Set<string>>();
  const provenLegacyRecords = new Set<string>();
  const trustedCurrent = new Set<string>();
  const untrustedCurrent = new Set<string>();
  for (const record of records) {
    if (record.fingerprintV === 2 || !FINGERPRINT_TEXT.test(record.fingerprint)) continue;
    visitExactEvidence(record, (evidence) => {
      if (record.fingerprint !== evidence.legacy) return false;
      provenLegacyRecords.add(record.id);
      if (currentByHash.size === 0) return true;
      const current = evidence.current;
      const witnesses = currentByHash.get(current);
      if (witnesses === undefined || untrustedCurrent.has(current)) return false;
      if (!trustedCurrent.has(current)) {
        if (!witnesses.some((witness) => trustedCurrentEvidence(witness, current))) {
          untrustedCurrent.add(current);
          return false;
        }
        trustedCurrent.add(current);
      }
      const family = migrated.get(record.fingerprint);
      if (family === undefined) migrated.set(record.fingerprint, new Set([current]));
      else family.add(current);
      // The first source that proves both legacy provenance and a current
      // witness is sufficient. Raw excerpts never provide that proof.
      return true;
    });
  }
  return { migrated, provenLegacyRecords };
}

export function canonicalFingerprint(record: FailureRecord, migration: FingerprintMigrationIndex): string {
  if (record.fingerprintV === 2) return record.fingerprint;
  const unprovenKey = `legacy:${record.id}`;
  if (!FINGERPRINT_TEXT.test(record.fingerprint)) return unprovenKey;
  const family = migration.migrated.get(record.fingerprint);
  if (family === undefined) {
    return migration.provenLegacyRecords.has(record.id) ? `legacy:${record.fingerprint}` : unprovenKey;
  }
  let canonical = migration.provenLegacyRecords.has(record.id) ? `legacy:${record.fingerprint}` : unprovenKey;
  visitExactEvidence(record, ({ current, legacy }) => {
    if (record.fingerprint !== legacy || !family.has(current)) return false;
    canonical = current;
    return true;
  });
  return canonical;
}

function knowledgeFailureKey(record: FailureRecord, migration: FingerprintMigrationIndex): string {
  const canonical = canonicalFingerprint(record, migration);
  return canonical;
}

/**
 * Return semantic retrieval evidence for one failure. A v2 excerpt is
 * admitted unconditionally (finding 3): the current writer stored it as the
 * first error line plus the last three, ANSI-stripped and secret-redacted at
 * write time, so it is that writer's own account of the failure. It is not
 * masked at storage; retrieval masks its volatile values at query time, when
 * the text is tokenized. A `SIGNAL`-regex miss (e.g. an npm "No matching
 * version found for left-pad@^99.0.0" line) must not make the package name
 * unfindable just because it never made it into the bounded `signature`
 * lines. A legacy (v1/absent) excerpt stays gated behind proof: it is
 * admitted only after the persisted v1 signature independently hashes to the
 * stored fingerprint, since an inherited excerpt cannot otherwise be trusted
 * not to be newer, lossy, or forged relative to that hash. Hook-origin
 * records have no stderr at all, so their excerpt (`exit N`) is never
 * evidence either way.
 */
export function retrievalEvidenceTokens(record: FailureRecord): Set<string> {
  const evidence = retrievalTokens(`${record.cmd} ${record.signature.join(" ")}`);
  // Layer in the command's literal words too. `record.cmd` is raw user text
  // (never itself masked at write time -- only `signature`/`excerpt` are),
  // but concatenating it with already-masked signature text above can push
  // the combined string through the same volatile-value masking the
  // fingerprint uses, erasing a path segment that was never volatile from
  // the user's point of view. This is what makes a hook-origin record (no
  // stderr, so `signature`/`excerpt` carry almost no free-form evidence)
  // findable by the distinctive part of the command instead of only by
  // program name.
  if (record.cmd.includes("/") || record.cmd.includes("\\")) {
    fillRawCommandTokens(record.cmd, evidence);
  }
  if (record.origin === "hook" || record.excerpt.length === 0) return evidence;
  if (record.fingerprintV === 2) {
    addRetrievalTokens(record.excerpt, evidence);
    return evidence;
  }
  if (record.signature.length === 0) return evidence;
  const signature = record.signature.join("\n");
  const proven = legacyFingerprintSignature(record.signature, record.cmd, record.exitCode) === record.fingerprint ||
    legacyFingerprint(signature, record.cmd, record.exitCode) === record.fingerprint ||
    legacyFingerprint(record.excerpt, record.cmd, record.exitCode) === record.fingerprint;
  if (!proven) return evidence;
  addRetrievalTokens(record.excerpt, evidence);
  return evidence;
}

/**
 * Reuse one caller-owned token bag during bounded scans. Kept in exact
 * lockstep with `retrievalEvidenceTokens` above -- same v2-unconditional /
 * legacy-proven-only excerpt admission -- so recall's scoring loop and the
 * allocating public helper never diverge in what counts as evidence.
 */
function fillRetrievalEvidenceTokens(record: FailureRecord, target: Set<string>): void {
  fillRetrievalTokens(`${record.cmd} ${record.signature.join(" ")}`, target);
  if (record.cmd.includes("/") || record.cmd.includes("\\")) {
    fillRawCommandTokens(record.cmd, target);
  }
  if (record.origin === "hook" || record.excerpt.length === 0) return;
  if (record.fingerprintV === 2) {
    addRetrievalTokens(record.excerpt, target);
    return;
  }
  if (record.signature.length === 0) return;
  const signature = record.signature.join("\n");
  const proven = legacyFingerprintSignature(record.signature, record.cmd, record.exitCode) === record.fingerprint ||
    legacyFingerprint(signature, record.cmd, record.exitCode) === record.fingerprint ||
    legacyFingerprint(record.excerpt, record.cmd, record.exitCode) === record.fingerprint;
  if (!proven) return;
  addRetrievalTokens(record.excerpt, target);
}

// Only the durable reader publishes a fingerprint index. Its frozen records
// and signatures remain identical across reads while the byte witness holds.
// Cache just the expensive base evidence for path-bearing commands. Linked
// reasons, scores, clock filters and projections still belong to each request.
interface FailureTokenCache {
  byRecord: Map<FailureRecord, string>;
  remaining: number;
}
const failureTokenCaches = new WeakMap<readonly MemoryRecord[], FailureTokenCache>();

function failureTokenCache(records: readonly MemoryRecord[]): FailureTokenCache | undefined {
  if (getMemoryFingerprintIndex(records) === undefined) return undefined;
  let cache = failureTokenCaches.get(records);
  if (cache === undefined) {
    cache = { byRecord: new Map(), remaining: 4 * 1024 * 1024 };
    failureTokenCaches.set(records, cache);
  }
  return cache;
}

function fillFailureTokens(record: FailureRecord, target: Set<string>, cache: FailureTokenCache | undefined): void {
  if (cache === undefined || (!record.cmd.includes("/") && !record.cmd.includes("\\"))) {
    fillRetrievalEvidenceTokens(record, target);
    return;
  }
  const packed = cache.byRecord.get(record);
  if (packed !== undefined) {
    target.clear();
    for (const token of packed.split(" ")) target.add(token);
    return;
  }
  fillRetrievalEvidenceTokens(record, target);
  // Tokens cannot contain whitespace. Joining two or more makes a compact
  // string independent of potentially large source substrings. Cap both row
  // count and total UTF-16 units per snapshot. A miss always uses full evidence.
  if (target.size < 2 || target.size > 256 || cache.byRecord.size >= 10_000 || cache.remaining <= 0) return;
  const value = [...target].join(" ");
  if (value.length > cache.remaining) return;
  cache.byRecord.set(record, value);
  cache.remaining -= value.length;
}

/**
 * Byte-identical retrieval inputs imply byte-identical token bags. Compares
 * only the fields `fillRetrievalEvidenceTokens` reads, without running the
 * normalizer, so the fuzzy dedup fast path never diverges from a full scan.
 */
function sameRetrievalEvidence(left: FailureRecord, right: FailureRecord): boolean {
  if (left === right) return true;
  if (left.cmd !== right.cmd || left.excerpt !== right.excerpt || left.origin !== right.origin ||
      left.fingerprintV !== right.fingerprintV || left.fingerprint !== right.fingerprint ||
      left.exitCode !== right.exitCode) return false;
  if (left.signature.length !== right.signature.length) return false;
  for (let index = 0; index < left.signature.length; index += 1) {
    if (left.signature[index] !== right.signature[index]) return false;
  }
  return true;
}

const FINGERPRINT_HEX = /^[0-9a-f]{16}$/u;

/** Pure lookup parsing shared with the writer-side sidecar fast path. */
export function parseFingerprintLookup(fp: FingerprintLookup): Set<string> {
  return lookupFingerprints(fp);
}

/** Pure exact-match proof shared with the writer-side sidecar fast path. */
export function matchFailureFingerprint(record: FailureRecord, candidates: ReadonlySet<string>): boolean {
  return fingerprintMatches(record, candidates as Set<string>);
}

/** Hex shape shared with the writer-side sidecar fast path. */
export function isHexFingerprint(value: string): boolean {
  return FINGERPRINT_HEX.test(value);
}

function canUseMemIndexForQuery(index: { byFp: ReadonlyMap<string, readonly number[]>; hasLegacy: boolean }, candidates: Set<string>): boolean {
  if (candidates.size === 0) return false;
  // A single non-hex lookup is synthetic equality: the raw map is complete.
  if (candidates.size === 1) {
    const only = [...candidates][0]!;
    if (!FINGERPRINT_HEX.test(only)) return true;
    // A single hex lookup could match a legacy family via migration proof
    // that the raw map alone cannot see. Fall back to the full scan there;
    // dual (current+legacy) queries and legacy-free files stay indexed.
    return !index.hasLegacy;
  }
  return true;
}

export function findByFingerprint(records: readonly MemoryRecord[], fp: FingerprintLookup, now = Date.now()): FailureRecord[] {
  const candidates = lookupFingerprints(fp);
  const index = getMemoryFingerprintIndex(records);
  if (index !== undefined && canUseMemIndexForQuery(index, candidates)) {
    // Warm path: O(hits) positional reuse of the same-pass index. The raw
    // map is advisory like the sidecar: every candidate still proves itself
    // through `fingerprintMatches`, so a stale map can only lose speed, not
    // correctness. File order is restored so dual-candidate answers match
    // the full-scan contract exactly.
    const ordered: number[] = [];
    for (const candidate of candidates) {
      const bucket = index.byFp.get(candidate);
      if (bucket === undefined) continue;
      for (const recordIndex of bucket) ordered.push(recordIndex);
    }
    if (ordered.length === 0) return [];
    ordered.sort((left, right) => left - right);
    const seen = new Set<string>();
    const hits: FailureRecord[] = [];
    for (const recordIndex of ordered) {
      const record = records[recordIndex];
      if (record === undefined || record.kind !== "failure" || record.ts > now) continue;
      if (seen.has(record.id)) continue;
      seen.add(record.id);
      if (fingerprintMatches(record, candidates)) hits.push(record);
    }
    return hits;
  }
  return uniqueRecords(records).filter((record): record is FailureRecord =>
    record.kind === "failure" && record.ts <= now && fingerprintMatches(record, candidates),
  );
}

interface FixIndex {
  byId: Map<string, FixRecord>;
  byFailureId: Map<string, FixRecord[]>;
}

function uniqueRecords(records: readonly MemoryRecord[]): MemoryRecord[] {
  const seen = new Set<string>();
  const unique: MemoryRecord[] = [];
  for (const record of records) {
    if (seen.has(record.id)) continue;
    seen.add(record.id);
    unique.push(record);
  }
  return unique;
}

function fixesIndex(records: readonly MemoryRecord[], now = Date.now()): FixIndex {
  const index: FixIndex = { byId: new Map(), byFailureId: new Map() };
  for (const record of records) {
    if (record.kind !== "fix" || record.ts > now || index.byId.has(record.id)) continue;
    index.byId.set(record.id, record);
    for (const failureId of record.failureIds) {
      const linked = index.byFailureId.get(failureId);
      if (linked === undefined) index.byFailureId.set(failureId, [record]);
      else linked.push(record);
    }
  }
  return index;
}

interface IndexedAssociation {
  record: AssociationRecord;
  basis: LinkBasis;
}

interface AssociationIndex {
  byFailureId: Map<string, IndexedAssociation[]>;
}

function associationsIndex(records: readonly MemoryRecord[], now = Date.now()): AssociationIndex {
  const index: AssociationIndex = { byFailureId: new Map() };
  const seenIds = new Set<string>();
  for (const record of records) {
    if (record.kind !== "association" || !isOperationalMemoryRecord(record, now) || seenIds.has(record.id)) continue;
    seenIds.add(record.id);
    const seenFailureIds = new Set<string>();
    for (const entry of record.links) {
      if (seenFailureIds.has(entry.id)) continue;
      seenFailureIds.add(entry.id);
      const linked = index.byFailureId.get(entry.id);
      const item: IndexedAssociation = { record, basis: entry.basis };
      if (linked === undefined) index.byFailureId.set(entry.id, [item]);
      else linked.push(item);
    }
    for (const failureId of record.candidateFailureIds) {
      if (seenFailureIds.has(failureId)) continue;
      seenFailureIds.add(failureId);
      const linked = index.byFailureId.get(failureId);
      const item: IndexedAssociation = { record, basis: "unknown" };
      if (linked === undefined) index.byFailureId.set(failureId, [item]);
      else linked.push(item);
    }
  }
  return index;
}

function confirmedLocalFix(index: FixIndex, failure: FailureRecord, now: number): FixRecord | undefined {
  if (!failure.resolvedBy) return undefined;
  const resolved = index.byId.get(failure.resolvedBy);
  if (resolved === undefined || !sameCwd(resolved.cwd, failure.cwd, process.platform) || resolved.ts < failure.ts ||
      resolved.ts > now || !resolved.failureIds.includes(failure.id)) return undefined;
  return resolved;
}

function fixForFailure(index: FixIndex, failure: FailureRecord, now = Date.now()): FixRecord | undefined {
  if (index.byId.size === 0 && index.byFailureId.size === 0) return undefined;
  const local = confirmedLocalFix(index, failure, now);
  if (local !== undefined) return local;
  const linked = index.byFailureId.get(failure.id);
  if (linked === undefined) return undefined;
  // A fix remembered in another directory remains useful for recall and
  // passive hook speech, but it is not a local resolution: the loader leaves
  // `resolvedBy` empty when fix.cwd names a different directory than failure.cwd.
  const failureIdentity = commandIdentity(failure.cmd, { platform: failure.platform ?? "unknown" });
  if (!failureIdentity.reliable) return undefined;
  if (failure.ts > now) return undefined;
  return linked.find((record) => {
    if (sameCwd(record.cwd, failure.cwd, process.platform) || record.ts < failure.ts || record.ts > now) return false;
    const fixIdentity = commandIdentity(record.cmd, { platform: record.platform ?? "unknown" });
    return fixIdentity.reliable && fixIdentity.value === failureIdentity.value;
  });
}

export function getFix(records: readonly MemoryRecord[], failure: FailureRecord, now = Date.now()): FixRecord | undefined {
  const unique = uniqueRecords(records);
  return fixForFailure(fixesIndex(unique, now), failure, now);
}

/**
 * Walk findByFingerprint's results in reverse file order. A fix on any
 * sighting takes precedence over even the newest weak association. Build
 * indexes once for this request only, since callers may supply mutable data.
 */
export function recurrenceEvidence(
  records: readonly MemoryRecord[],
  occurrences: readonly FailureRecord[],
  now: number,
  mode: "fix-only" | "include-possible",
): { failure: FailureRecord; fix: FixRecord } | { possible: PossibleFix | undefined } {
  const unique = uniqueRecords(records);
  const fixes = fixesIndex(unique, now);
  for (let i = occurrences.length - 1; i >= 0; i -= 1) {
    const failure = occurrences[i]!;
    const fix = fixForFailure(fixes, failure, now);
    if (fix !== undefined) return { failure, fix };
  }
  return {
    possible: mode === "include-possible"
      ? possibleForOccurrences(occurrences, associationsIndex(unique, now))
      : undefined,
  };
}

/**
 * Cross-directory fix matching is kept — the same error in another project
 * often has the same cure — but a fix served from elsewhere must admit it.
 * Returns the fix's cwd when it names a different directory than `cwd` (the
 * caller speaks that), or undefined when it names the same one (the caller
 * adds no line at all). Same directory means same place, not same spelling:
 * on Windows the Git Bash hook records `C:/p` where `rocky run` records
 * `C:\p`. Nothing is normalized in storage, and an elsewhere answer returns
 * the fix's own recorded spelling.
 */
export function fixFromElsewhere(fix: FixRecord, cwd: string): string | undefined {
  return sameCwd(fix.cwd, cwd, process.platform) ? undefined : fix.cwd;
}

export function queryRecall(records: readonly MemoryRecord[], input: RecallQuery): RecallHit[] {
  const unique = uniqueRecords(records);
  const now = input.now ?? Date.now();
  const fixes = fixesIndex(unique, now);
  // Preserve the public contract exactly: `undefined` defaults to three, but
  // explicit zero/negative limits are honored by the final slice.
  const limit = input.limit ?? 3;
  const queryTokenSet = queryTokens(input.query);
  const queryTokenList = [...queryTokenSet];
  const queryTokenIndex = new Map(queryTokenList.map((token, index) => [token, index]));
  const candidates = unique
    .filter((record): record is FailureRecord => record.kind === "failure" && isOperationalMemoryRecord(record, now) &&
      (input.cwd === undefined || sameCwd(record.cwd, input.cwd, process.platform)));
  // Moved ahead of the frequency pass below (finding 1): every candidate's
  // canonical key must be available while scoring token frequency, not only
  // afterward while deduplicating hits.
  const migration = fingerprintMigrationIndex(candidates);
  // Do not retain one Set per failure. A 50k snapshot used to keep tens of
  // thousands of token hash tables alive for the whole query, pushing cold
  // recall well beyond the supported RSS envelope. Recompute one bounded set
  // while scoring after the compact frequency pass.
  //
  // Count each token's document frequency once per *canonical
  // fingerprint*, not once per record. Two identical failures (the same
  // error recurring -- Rocky's core use case) used to double-count a
  // distinctive token like `enospc`, pushing it past the rare-token floor
  // (`rareFrequency`, as low as 1 for small memories) and collapsing the
  // score to plain Jaccard, below the 0.05 visibility cutoff -- the bug hit
  // hardest exactly when a user most needs it: right after an error recurs.
  // The value is a `Set` of canonical keys rather than a count so frequency
  // means the number of *distinct* recurring failures a token appears in;
  // like the count it replaces, it stays tiny because it is only populated
  // for tokens that intersect the query.
  const documentFrequency = new Map<string, Set<string>>();
  const failureTokens = failureTokenCache(records);
  const scratchTokens = new Set<string>();
  const candidateSizes = new Uint32Array(candidates.length);
  const candidateIntersections = new Uint32Array(candidates.length);
  const candidateMasks = new Int32Array(candidates.length);
  // Canonical key per candidate, computed once here and reused by the second
  // pass below instead of calling `canonicalFingerprint` a second time.
  const candidateKeys = new Array<string>(candidates.length);
  // The common short-query path needs no overflow list at all. Keep the
  // long-query witness only when query tokens exceed the inline bit mask.
  const candidateMatches: Array<readonly number[] | undefined> | undefined = queryTokenList.length > 31
    ? new Array<readonly number[] | undefined>(candidates.length)
    : undefined;
  // One representative tokenization per canonical fingerprint when the
  // evidence bytes are identical (the recurring-error core case). Identical
  // inputs imply identical token bags, so the second and later duplicates
  // reuse size/intersection/mask without re-running the normalizer. Any
  // divergent excerpt/command falls through to a full tokenization, keeping
  // scores and the rare-token floor bit-identical to the unindexed scan.
  const representativeByKey = new Map<string, {
    record: FailureRecord;
    size: number;
    intersection: number;
    mask: number;
    matches: readonly number[] | undefined;
  }>();
  const rareFrequency = candidates.length >= 10
    ? Math.min(8, Math.max(2, Math.ceil(candidates.length * 0.05)))
    : 1;
  for (let candidateIndex = 0; candidateIndex < candidates.length; candidateIndex += 1) {
    const record = candidates[candidateIndex]!;
    const key = canonicalFingerprint(record, migration);
    candidateKeys[candidateIndex] = key;
    const representative = representativeByKey.get(key);
    if (representative !== undefined && sameRetrievalEvidence(representative.record, record)) {
      candidateSizes[candidateIndex] = representative.size;
      candidateIntersections[candidateIndex] = representative.intersection;
      candidateMasks[candidateIndex] = representative.mask;
      if (candidateMatches !== undefined) candidateMatches[candidateIndex] = representative.matches;
      continue;
    }
    let intersection = 0;
    let mask = 0;
    let matches: number[] | undefined;
    fillFailureTokens(record, scratchTokens, failureTokens);
    const size = scratchTokens.size;
    candidateSizes[candidateIndex] = size;
    for (const token of scratchTokens) {
      const queryIndex = queryTokenIndex.get(token);
      if (queryIndex === undefined) continue;
      intersection += 1;
      if (queryIndex < 31) mask |= 1 << queryIndex;
      else (matches ??= []).push(queryIndex);
      const seenKeys = documentFrequency.get(token);
      if (seenKeys === undefined) documentFrequency.set(token, new Set([key]));
      else if (seenKeys.size <= rareFrequency) seenKeys.add(key);
    }
    candidateIntersections[candidateIndex] = intersection;
    candidateMasks[candidateIndex] = mask;
    const frozenMatches = matches === undefined || matches.length === 0 ? undefined : matches;
    if (candidateMatches !== undefined) {
      candidateMatches[candidateIndex] = frozenMatches;
    }
    if (representative === undefined) {
      representativeByKey.set(key, { record, size, intersection, mask, matches: frozenMatches });
    }
  }
  const best = new Map<string, RecallHit>();
  // Every candidate that shares a canonical fingerprint key with a hit —
  // regardless of whether it scored high enough to become the representative
  // hit — is a prior occurrence of the same recurring failure. Recorded here
  // (oldest-first, matching `candidates`' own order) so `withPossibleFix` can
  // walk the full history newest-first instead of only the single record
  // recall's dedup happened to pick.
  const occurrencesByKey = new Map<string, FailureRecord[]>();
  for (let candidateIndex = 0; candidateIndex < candidates.length; candidateIndex += 1) {
    const record = candidates[candidateIndex]!;
    const candidateSize = candidateSizes[candidateIndex] ?? 0;
    const intersection = candidateIntersections[candidateIndex] ?? 0;
    const denominator = queryTokenSet.size + candidateSize - intersection;
    const base = denominator <= 0 ? 0 : intersection / denominator;
    let rareExact = false;
    const mask = candidateMasks[candidateIndex] ?? 0;
    for (let queryIndex = 0; queryIndex < Math.min(31, queryTokenList.length); queryIndex += 1) {
      if ((mask & (1 << queryIndex)) === 0) continue;
      const token = queryTokenList[queryIndex]!;
      if (distinctiveToken(token) && (documentFrequency.get(token)?.size ?? 0) <= rareFrequency) {
        rareExact = true;
        break;
      }
    }
    if (!rareExact && candidateMatches?.[candidateIndex] !== undefined) {
      for (const queryIndex of candidateMatches[candidateIndex]!) {
        const token = queryTokenList[queryIndex];
        if (token !== undefined && distinctiveToken(token) && (documentFrequency.get(token)?.size ?? 0) <= rareFrequency) {
          rareExact = true;
          break;
        }
      }
    }
    const score = rareExact ? Math.min(1, Math.max(base, 0.06)) : base;
    const key = candidateKeys[candidateIndex]!;
    const occurrences = occurrencesByKey.get(key);
    if (occurrences === undefined) occurrencesByKey.set(key, [record]);
    else occurrences.push(record);
    if (score <= 0.05) continue;
    const fix = fixes.byId.size === 0 && fixes.byFailureId.size === 0
      ? undefined
      : fixForFailure(fixes, record, now);
    const hit = { failure: record, fix, score };
    const previous = best.get(key);
    const shouldReplace = previous === undefined || (!previous.fix && hit.fix)
      || (!!previous.fix === !!hit.fix && record.ts > previous.failure.ts);
    if (shouldReplace) best.set(key, hit);
  }
  const topHits = [...best.entries()]
    .sort(([, a], [, b]) => b.score - a.score || b.failure.ts - a.failure.ts)
    .slice(0, limit);
  if (!topHits.some(([, hit]) => !hit.fix)) {
    return topHits.map(([, hit]) => hit);
  }
  const associations = associationsIndex(unique, now);
  return topHits.map(([key, hit]) => withPossibleFix(hit, occurrencesByKey.get(key) ?? [hit.failure], associations));
}

export function queryRecentFailures(
  records: readonly MemoryRecord[],
  input: RecentFailuresQuery = {},
): RecentFailureHit[] {
  const unique = uniqueRecords(records);
  const now = input.now ?? Date.now();
  const fixes = fixesIndex(unique, now);
  return unique
    .filter((record): record is FailureRecord => record.kind === "failure")
    .filter((failure) => isOperationalMemoryRecord(failure, now))
    .filter((failure) => input.cwd === undefined || sameCwd(failure.cwd, input.cwd, process.platform))
    .filter((failure) => !input.unresolvedOnly || !failure.resolvedBy)
    .sort((a, b) => b.ts - a.ts)
    .slice(0, input.limit ?? 10)
    .map((failure) => ({ failure, fix: fixForFailure(fixes, failure, now) }));
}

export function queryStats(records: readonly MemoryRecord[], input: StatsQuery = {}): MemoryStats {
  const unique = uniqueRecords(records);
  const now = input.now ?? Date.now();
  // Cwd-less kinds (alias) are global knowledge; a cwd scope must not hide them.
  const scoped = unique.filter((record) => isOperationalMemoryRecord(record, now) &&
    (input.cwd === undefined || !("cwd" in record) || sameCwd(record.cwd, input.cwd, process.platform)));
  const failures = scoped.filter((record): record is FailureRecord => record.kind === "failure");
  const fixes = fixesIndex(unique, now);
  const confirmedFailures = unique.filter((record): record is FailureRecord =>
    record.kind === "failure" && record.ts <= now && confirmedLocalFix(fixes, record, now) !== undefined,
  );
  const confirmedFixIds = new Set(
    confirmedFailures.map((failure) => failure.resolvedBy!),
  );
  const fixEvents = scoped.filter((record) => record.kind === "fix" && confirmedFixIds.has(record.id)).length;
  const resolved = failures.filter((failure) => confirmedLocalFix(fixes, failure, now) !== undefined).length;
  const possibleFixes = scoped.filter((record) => record.kind === "association" ||
    (record.kind === "fix" && record.links?.some((link) => link.confidence === "possible"))).length;
  const result: MemoryStats = {
    failures: failures.length, fixEvents, resolved, unresolved: failures.length - resolved,
  };
  const byKind: Record<string, number> = {};
  for (const record of scoped) byKind[record.kind] = (byKind[record.kind] ?? 0) + 1;
  // Rationale evidence broken down by fidelity, computed from the same
  // deduped/operational `scoped` set as byKind so the two never disagree.
  // Gate denials are deliberately absent: that state is ephemeral (never
  // written to memory) and counting it would imply a durability Rocky does
  // not have.
  const rationaleByFidelity: Record<RationaleFidelity, number> = { raw: 0, summary: 0, none: 0 };
  for (const record of scoped) {
    if (record.kind === "rationale") rationaleByFidelity[record.rationale_fidelity] += 1;
  }
  // Guard stops are their own kind: never failure, never fix. Count from the
  // same deduped/operational `scoped` set so byKind stays in agreement.
  const guards = scoped.filter((record): record is GuardRecord => record.kind === "guard");
  const ruleCounts = new Map<string, number>();
  let guardCancelled = 0;
  for (const guard of guards) {
    if (guard.outcome === "cancelled") guardCancelled += 1;
    ruleCounts.set(guard.rule, (ruleCounts.get(guard.rule) ?? 0) + 1);
  }
  const guardByRule: Record<string, number> = {};
  for (const [rule, count] of [...ruleCounts.entries()]
    .sort((a, b) => b[1] - a[1] || (a[0] < b[0] ? -1 : a[0] > b[0] ? 1 : 0))
    .slice(0, 10)) guardByRule[rule] = count;
  return {
    ...result,
    confirmedFixes: fixEvents,
    possibleFixes,
    triples: scoped.filter((record) => record.kind === "triple").length,
    notes: scoped.filter((record) => record.kind === "note").length,
    total: scoped.length,
    byKind,
    rationaleByFidelity,
    guardTotal: guards.length,
    guardCancelled,
    guardProceeded: guards.length - guardCancelled,
    guardByRule,
  };
}

function completeTriple(record: TripleRecord): boolean {
  try {
    const bounded = boundTripleRecord(record);
    return bounded.mechanism.coverageStatus === "complete"
      && bounded.mechanism.truncatedFiles === 0
      && bounded.mechanism.baseline === "captured"
      && bounded.mechanism.files.length > 0
      && bounded.mechanism.files.every((file) => file.provenance === "tool-observed" || file.provenance === "git-diff-inferred");
  } catch {
    return false;
  }
}

function extractRelevantSnippet(text: string, queryTokens: Set<string>, maxChars: number): string {
  if (text.length <= maxChars) return text;
  const lower = text.toLowerCase();
  let earliestMatch = -1;
  for (const token of queryTokens) {
    if (token.length >= 3 && !token.startsWith("<") && !token.startsWith("#")) {
      const idx = lower.indexOf(token);
      if (idx !== -1 && (earliestMatch === -1 || idx < earliestMatch)) {
        earliestMatch = idx;
      }
    }
  }
  if (earliestMatch === -1 || earliestMatch < 60) {
    return `${text.slice(0, maxChars - 1)}…`;
  }
  const start = Math.max(0, earliestMatch - 40);
  const end = Math.min(text.length, start + maxChars - 2);
  const prefix = start > 0 ? "…" : "";
  const suffix = end < text.length ? "…" : "";
  return `${prefix}${text.slice(start, end).trim()}${suffix}`;
}

interface RankedKnowledge {
  hits: KnowledgeSearchHit[];
  limit: number;
  rationales: Map<string, RationaleRecord>;
}

export function searchKnowledge(
  records: readonly MemoryRecord[],
  input: KnowledgeSearchQuery,
): KnowledgeSearchHit[] {
  const ranked = rankKnowledge(records, input, Math.min(Math.max(input.limit ?? 10, 1), Math.max(records.length, 1)));
  return ranked.hits.slice(0, ranked.limit);
}

/** Candidate rationale hits whose standing is evaluated: the top raw-score window, so anchor I/O stays bounded. */
const STANDING_WINDOW_MIN = 60;

function standingDriftRank(status: AnchorStatus | undefined): number {
  return status === "drifted" ? 1 : status === "stale" ? 2 : 0;
}

function effectiveStandingScore(hit: KnowledgeSearchHit): number {
  // Small tie-breaking penalty for ordinary drifted hits without explicit verification evidence;
  // never put a hard lexicographic drift wall ahead of relevance score.
  const penalty = hit.anchorStatus === "drifted" && hit.evidence === undefined ? 0.04 : 0;
  return hit.score - penalty;
}

/**
 * `searchKnowledge` plus derived rationale standing: hidden rationales (stale,
 * retired, promoted) are dropped unless `includeAll`, `hiddenStale` counts the
 * stale ones, and hits sort lexicographically by hidden, tier bucket (repo
 * invariants first, agent candidates last), anchor drift, then raw score and
 * recency. A keyword score never lifts a candidate above a human or
 * test-anchored reason. Repo invariants come live from `.rocky/invariants.md`
 * (rationale or unfiltered queries only); a local reason a note was promoted
 * from is hidden so it is not shown twice.
 */
export function searchKnowledgeWithStanding(
  records: readonly MemoryRecord[],
  input: KnowledgeSearchQuery,
): { hits: KnowledgeSearchHit[]; hiddenStale: number } {
  const limitHint = Math.min(Math.max(input.limit ?? 10, 1), Math.max(records.length, 1));
  const standingWindow = Math.max(limitHint * 3, STANDING_WINDOW_MIN);
  const now = input.now ?? Date.now();
  const storeIdx = getStoreKnowledgeIndex(records, now);
  const lifecycle = storeIdx !== undefined
    ? storeIdx.lifecycle
    : foldRationaleLifecycle(records.filter((record) => isOperationalMemoryRecord(record, now)));
  const fileCache = new Map<string, CachedFileRead>();
  // Load repo invariants unconditionally so `Promoted-from` hides promoted local
  // rationales even when filtering to parent kinds (`failure` / `triple`).
  const repo = loadRepoInvariants(input.cwd || process.cwd());
  // A teammate who pulled the invariant file lacks the local promote record: show the invariant once.
  const promotedIds = promotedInvariantIds(repo?.notes);
  const standingCache = new Map<string, RationaleStanding>();
  let replacementByTarget: ReadonlyMap<string, readonly RationaleRecord[]>;
  if (storeIdx !== undefined) {
    replacementByTarget = storeIdx.replacementByTarget;
  } else {
    const built = new Map<string, RationaleRecord[]>();
    for (const candidate of records) {
      if (
        candidate.kind !== "rationale"
        || candidate.source !== "propose"
        || candidate.proposedSupersedes === undefined
        || !isOperationalMemoryRecord(candidate, now)
      ) continue;
      const list = built.get(candidate.proposedSupersedes);
      if (list === undefined) built.set(candidate.proposedSupersedes, [candidate]);
      else list.push(candidate);
    }
    replacementByTarget = built;
  }
  let linkedStandingEvals = 0;
  const cwd = input.cwd || process.cwd();
  let nearby: ReturnType<typeof nearbySources> | undefined;
  const inspect = () => nearby ??= nearbySources(cwd);
  const relocated = new Map<string, string>();
  let relocationChecks = 0;
  const movedTo = new Map<string, string>();
  const getStanding = (record: RationaleRecord): RationaleStanding => {
    const cached = standingCache.get(record.id);
    if (cached !== undefined) return cached;
    const recCwd = record.cwd || cwd;
    let computed = evaluateRationaleStanding(record, lifecycle, recCwd, fileCache);
    if (record.source === "propose" && sameCwd(record.cwd, cwd, process.platform)) {
      if (record.citations?.length) {
        // Invalidated predicates skip relocation/rename completely.
        // Existing cited files with intact/shifted snippets (drifted, !hidden) stay untouched with evidence: undefined.
        if (computed.evidence?.status !== "invalidated" && computed.status === "stale") {
          let missingCitation = undefined as (typeof record.citations)[number] | undefined;
          for (const citation of record.citations) {
            if (!readBoundedFile(recCwd, citation.path, fileCache).exists) {
              missingCitation = citation;
              break;
            }
          }
          if (missingCitation === undefined) {
            // All cited files exist on disk: check reversible in-place rename ONLY inside citation.path.
            for (const citation of record.citations) {
              const file = readBoundedFile(recCwd, citation.path, fileCache);
              const renamed = matchInPlaceRename(record, citation, file);
              if (renamed !== undefined) {
                computed = {
                  ...computed,
                  status: "drifted",
                  hidden: computed.lifecycle.retired || computed.lifecycle.promoted,
                  evidence: { status: "renamed", path: citation.path },
                };
                break;
              }
            }
          } else if (movedTo.has(missingCitation.path) || ++relocationChecks <= MAX_RELOCATION_SEARCHES) {
            // Cited file is missing (ENOENT): run bounded two-stage cross-file relocation search.
            const reloc = relocateMissingCitation(record, missingCitation, recCwd, fileCache, movedTo.get(missingCitation.path));
            if (reloc?.status === "relocated") {
              movedTo.set(missingCitation.path, reloc.path);
              relocated.set(record.id, reloc.path);
              computed = {
                ...computed,
                status: "drifted",
                hidden: computed.lifecycle.retired || computed.lifecycle.promoted,
                evidence: { status: "relocated", path: reloc.path },
              };
            } else if (reloc?.status === "uncertain") {
              computed = {
                ...computed,
                status: "drifted",
                hidden: computed.lifecycle.retired || computed.lifecycle.promoted,
                evidence: { status: "uncertain", unknown: "cited file missing; relocation search capped" },
              };
            }
            // If reloc is undefined (full walk found no unique target), keep status: "stale", hidden: true.
          }
        }
      } else if (record.anchors?.length === 1 && (computed.status === "stale" || computed.status === "drifted")) {
        const match = ++relocationChecks <= MAX_RELOCATION_SEARCHES ? matchingAnchor(record, inspect()) : undefined;
        if (match) {
          relocated.set(record.id, match.path);
          computed = { ...computed, status: "drifted", hidden: computed.lifecycle.retired || computed.lifecycle.promoted };
        } else {
          computed = { ...computed, status: "stale", hidden: true };
        }
      }
    }
    standingCache.set(record.id, computed);
    return computed;
  };
  const replacementFor = (record: RationaleRecord): RationaleRecord | undefined => {
    let current = record;
    let resolved: RationaleRecord | undefined;
    const seen = new Set<string>([record.id]);
    for (let depth = 0; depth < 8; depth += 1) {
      const candidates = replacementByTarget.get(current.id);
      if (candidates === undefined) break;
      let active: RationaleRecord | undefined;
      for (const candidate of candidates) {
        if (seen.has(candidate.id) || !sameCwd(candidate.cwd, record.cwd, process.platform)) continue;
        const standing = getStanding(candidate);
        if (
          isActiveReplacement(candidate.id, standing, promotedIds)
          && (active === undefined || candidate.ts > active.ts)
        ) {
          active = candidate;
        }
      }
      if (active === undefined) break;
      seen.add(active.id);
      resolved = active;
      current = active;
      // A later proposal does not hide a note a person accepted.
      if (getStanding(active).lifecycle.accepted) break;
    }
    return resolved;
  };
  const includeLinkedRationale = (record: RationaleRecord): boolean => {
    if (!isOperationalMemoryRecord(record, now) || isLifecycleRationaleSource(record.source)) return false;
    if (input.includeAll === true) return true;
    if (promotedIds.has(record.id)) return false;
    if (!standingCache.has(record.id)) {
      if (linkedStandingEvals >= standingWindow) return false;
      linkedStandingEvals += 1;
    }
    const standing = getStanding(record);
    return !standing.hidden;
  };
  const isVisible = (record: RationaleRecord): boolean =>
    !promotedIds.has(record.id) && !getStanding(record).hidden;
  const ranked = rankKnowledge(records, input, standingWindow, includeLinkedRationale, inspect, fileCache, storeIdx, isVisible);
  let hiddenStale = 0;
  const scored: Array<{ hit: KnowledgeSearchHit; hidden: boolean }> = [];
  const scoredById = new Map<string, { hit: KnowledgeSearchHit; hidden: boolean }>();
  const inheritedBoosts = new Map<string, { record: RationaleRecord; score: number }>();
  const invariantHits = repo !== undefined && (input.kind === undefined || input.kind === "rationale")
    ? repoInvariantHits(repo, input.query, fileCache, now)
    : [];
  for (const hit of invariantHits) scored.push({ hit, hidden: false });
  const activeReplacementOf = createProposedReplacementFinder(records, lifecycle, input.cwd || process.cwd(), now, fileCache, promotedIds);
  for (const hit of ranked.hits.slice(0, Math.max(ranked.limit * 3, STANDING_WINDOW_MIN))) {
    const record = hit.kind === "rationale" ? ranked.rationales.get(hit.id) : undefined;
    if (record === undefined) {
      scored.push({ hit, hidden: false });
      continue;
    }
    const standing = getStanding(record);
    // An agent proposal never hides an accepted note, but it still answers for one that is already hidden.
    const replacement = record.source === "propose" && (!standing.lifecycle.accepted || standing.hidden)
      ? replacementFor(record)
      : undefined;
    const promotedToRepo = promotedIds.has(record.id);
    // Accumulate inherited score for any active successor BEFORE skipping the superseded predecessor.
    if (replacement !== undefined && input.includeAll !== true) {
      const inheritedScore = hit.score + 0.01;
      const prev = inheritedBoosts.get(replacement.id);
      if (prev === undefined || inheritedScore > prev.score) {
        inheritedBoosts.set(replacement.id, { record: replacement, score: inheritedScore });
      }
      continue;
    }
    if (
      !promotedToRepo
      && standing.status === "stale"
      && !standing.lifecycle.retired
      && !standing.lifecycle.promoted
      && replacement === undefined
      && activeReplacementOf(record) === undefined
    ) hiddenStale += 1;
    const hidden = standing.hidden || promotedToRepo;
    if (hidden && input.includeAll !== true) continue;
    const effectiveLifecycle: LifecycleState = replacement !== undefined
      ? { ...standing.lifecycle, retired: true, supersededBy: replacement.id }
      : promotedToRepo && !standing.lifecycle.promoted
      ? { ...standing.lifecycle, promoted: true }
      : standing.lifecycle;
    const hasLifecycleSignal = effectiveLifecycle.retired
      || effectiveLifecycle.accepted
      || effectiveLifecycle.promoted
      || effectiveLifecycle.supersededBy !== undefined;
    const standingPath = relocated.get(record.id) ?? rationaleStandingPath(record);
    const entry = {
      hit: {
        ...hit,
        ...(standingPath === undefined ? {} : { standingPath }),
        ...(standing.evidence === undefined ? {} : { evidence: standing.evidence }),
        tier: standing.tier,
        anchorStatus: standing.status,
        ...(hasLifecycleSignal ? { lifecycle: effectiveLifecycle } : {}),
        exclusiveWarning: standing.exclusiveWarning,
        witnessMatched: standing.witnessMatched,
        witnessTotal: standing.witnessTotal,
        ...(record.source === "propose" && Array.isArray(record.citations) && record.citations.length > 0 ? { anchoredPropose: true } : {}),
      },
      hidden: hidden || replacement !== undefined,
    };
    scored.push(entry);
    scoredById.set(record.id, entry);
  }
  // Apply inherited relevance from superseded predecessors to their active successors.
  const wantedTokens = queryTokens(input.query);
  for (const [successorId, { record: successor, score: inheritedScore }] of inheritedBoosts) {
    const existing = scoredById.get(successorId);
    if (existing !== undefined) {
      existing.hit = { ...existing.hit, score: Math.max(existing.hit.score, inheritedScore) };
      continue;
    }
    if (promotedIds.has(successorId)) {
      const note = repo?.notes.find((item) => item.promotedFrom?.includes(successorId));
      if (repo === undefined || note === undefined) continue;
      const hit = repoInvariantHit(repo.root, note, wantedTokens, inheritedScore, fileCache, now);
      if (!scored.some((entry) => entry.hit.id === hit.id)) scored.push({ hit, hidden: false });
      continue;
    }
    const successorStanding = getStanding(successor);
    if (successorStanding.hidden || successorStanding.status === "stale") continue;
    const parts: string[] = [];
    if (successor.excerpt) parts.push(successor.excerpt);
    if (successor.files && successor.files.length > 0) parts.push(successor.files.join(", "));
    const snippet = extractRelevantSnippet(parts.join(" — ") || successor.excerpt || "rationale", wantedTokens, 500);
    const standingPath = relocated.get(successor.id) ?? rationaleStandingPath(successor);
    const hasLifecycleSignal = successorStanding.lifecycle.retired
      || successorStanding.lifecycle.accepted
      || successorStanding.lifecycle.promoted
      || successorStanding.lifecycle.supersededBy !== undefined;
    const added = {
      hit: {
        id: successor.id,
        ts: successor.ts,
        kind: "rationale" as const,
        snippet,
        score: inheritedScore,
        agent: successor.agent === "claude-code" || successor.agent === "codex" ? successor.agent : undefined,
        source: successor.source,
        filesCovered: successor.files ? [...successor.files] : undefined,
        ...(standingPath === undefined ? {} : { standingPath }),
        ...(successorStanding.evidence === undefined ? {} : { evidence: successorStanding.evidence }),
        tier: successorStanding.tier,
        anchorStatus: successorStanding.status,
        ...(hasLifecycleSignal ? { lifecycle: successorStanding.lifecycle } : {}),
        exclusiveWarning: successorStanding.exclusiveWarning,
        witnessMatched: successorStanding.witnessMatched,
        witnessTotal: successorStanding.witnessTotal,
        ...(Array.isArray(successor.citations) && successor.citations.length > 0 ? { anchoredPropose: true } : {}),
      },
      hidden: false,
    };
    scored.push(added);
    scoredById.set(successorId, added);
  }
  // rankKnowledge clamps its limit to the memory size; live invariants are not in memory.
  const limit = Math.min(Math.max(input.limit ?? 10, 1), ranked.limit + invariantHits.length);
  const hits = scored
    .sort((a, b) => Number(a.hidden) - Number(b.hidden)
      || Number(a.hit.tier !== "repo-invariant") - Number(b.hit.tier !== "repo-invariant")
      || Number(a.hit.tier === "candidate") - Number(b.hit.tier === "candidate")
      || effectiveStandingScore(b.hit) - effectiveStandingScore(a.hit)
      || standingDriftRank(a.hit.anchorStatus) - standingDriftRank(b.hit.anchorStatus)
      || b.hit.ts - a.hit.ts)
    .slice(0, limit)
    .map(({ hit }) => hit);
  return { hits, hiddenStale };
}

/**
 * Tier 0 search hits: `.rocky/invariants.md` notes whose text shares a token
 * with the query. Witness drift is checked against the first literal (glob-free)
 * guard; a note guarded only by globs names no single file, so it reads unanchored.
 */
function repoInvariantHits(
  repo: { root: string; notes: readonly InvariantNote[] },
  query: string,
  fileCache: Map<string, CachedFileRead>,
  now: number,
): KnowledgeSearchHit[] {
  const wanted = queryTokens(query);
  const hits: KnowledgeSearchHit[] = [];
  for (const note of repo.notes) {
    const guardedBy = note.guardedBy.map((pattern) => pattern.replace(/[\\/]/g, " ")).join(" ");
    const score = similarity(wanted, queryTokens(`${note.invariant} ${note.why ?? ""} ${guardedBy}`));
    if (score <= 0) continue;
    hits.push(repoInvariantHit(repo.root, note, wanted, score, fileCache, now));
  }
  return hits;
}

function repoInvariantHit(
  root: string,
  note: InvariantNote,
  wanted: Set<string>,
  score: number,
  fileCache: Map<string, CachedFileRead>,
  now: number,
): KnowledgeSearchHit {
  const literal = note.guardedBy.find((pattern) => !/[*?]/u.test(pattern));
  const { record, standing } = invariantRationale(note, root, literal, fileCache, now);
  return {
    id: record.id,
    ts: record.ts,
    kind: "rationale",
    snippet: extractRelevantSnippet(record.excerpt, wanted, 500),
    score,
    source: record.source,
    ...(literal === undefined ? {} : { standingPath: literal }),
    tier: standing.tier,
    anchorStatus: standing.status,
    exclusiveWarning: false,
    witnessMatched: standing.witnessMatched,
    witnessTotal: standing.witnessTotal,
    ...(standing.invariantId === undefined ? {} : { invariantId: standing.invariantId }),
  };
}


function splitSymbolSubtokens(symbol: string): readonly string[] {
  const split = symbol
    .replace(/([a-z0-9])([A-Z])/gu, "$1 $2")
    .replace(/([A-Z]+)([A-Z][a-z])/gu, "$1 $2")
    .toLowerCase()
    .split(/[^a-z0-9]+/u);
  const out: string[] = [];
  for (const part of split) {
    if (part.length >= 2 && !out.includes(part)) out.push(part);
  }
  return out;
}

function extractRecordSymbolSubtokens(record: MemoryRecord): readonly (readonly string[])[] | undefined {
  if (record.kind !== "rationale") return undefined;
  const groups: Array<readonly string[]> = [];
  if (record.claimSymbols !== undefined && record.claimSymbols.length > 0) {
    for (const sym of record.claimSymbols) {
      const sub = splitSymbolSubtokens(sym);
      if (sub.length >= 2) groups.push(sub);
    }
    return groups.length > 0 ? groups : undefined;
  }
  const excerpt = record.excerpt;
  if (!excerpt) return undefined;
  const seen = new Set<string>();
  for (const m of excerpt.matchAll(/\b[A-Za-z_]\w{4,95}\b/gu)) {
    const word = m[0]!;
    if (!/[a-z][A-Z]|_/u.test(word) || seen.has(word)) continue;
    seen.add(word);
    const sub = splitSymbolSubtokens(word);
    if (sub.length >= 2) groups.push(sub);
    if (groups.length >= 4) break;
  }
  return groups.length > 0 ? groups : undefined;
}

function singleSymbolCohesionBonus(
  queryTokenList: readonly string[],
  queryIdf: readonly number[],
  queryIdfSum: number,
  symGroups: readonly (readonly string[])[],
): number {
  const qLen = queryTokenList.length;
  if (qLen < 2 || symGroups.length === 0) return 0;
  let maxBonus = 0;
  for (let g = 0; g < symGroups.length; g += 1) {
    const symTokens = symGroups[g]!;
    let matchedInSym = 0;
    let matchedIdf = 0;
    for (let qi = 0; qi < qLen; qi += 1) {
      if (symTokens.includes(queryTokenList[qi]!)) {
        matchedInSym += 1;
        matchedIdf += queryIdf[qi]!;
      }
    }
    if (matchedInSym < 2) continue;
    const cov = matchedInSym / qLen;
    if (cov < 0.5) continue;
    const prec = matchedInSym / symTokens.length;
    const f1 = (2 * cov * prec) / (cov + prec);
    const idfRatio = queryIdfSum > 0 ? matchedIdf / queryIdfSum : cov;
    const bonus = cov === 1
      ? 0.22 * (0.5 + 0.5 * prec)
      : 0.10 * cov * f1 * idfRatio;
    if (bonus > maxBonus) maxBonus = bonus;
  }
  return maxBonus;
}

interface LexicalInvertedIndex {
  entries: readonly MemoryRecord[];
  migration: FingerprintMigrationIndex;
  tokenCounts: Uint32Array;
  postings: Map<string, number[]>;
  docFreq: Map<string, number>;
  symbolSubtokens: Array<readonly (readonly string[])[] | undefined>;
}

interface StoreKnowledgeIndex {
  readonly unique: readonly MemoryRecord[];
  readonly maxRecordTs: number;
  readonly allOperational: boolean;
  readonly lifecycle: Map<string, LifecycleState>;
  readonly replacementByTarget: Map<string, RationaleRecord[]>;
  readonly knownTripleIds: Set<string>;
  readonly knownFailureIds: Set<string>;
  readonly hasLinkedRationales: boolean;
  readonly allCompoundCandidates: readonly RationaleRecord[];
  readonly compoundById: Map<string, RationaleRecord>;
  readonly citedByPath: Map<string, RationaleRecord[]>;
  readonly graphFileToCandidates: Map<string, RationaleRecord[]>;
  exactWordToCandidates?: Map<string, RationaleRecord[]>;
  readonly lexicalByKind: Map<string, LexicalInvertedIndex>;
}

const storeKnowledgeIndexCache = new WeakMap<readonly MemoryRecord[], StoreKnowledgeIndex>();

function buildStoreKnowledgeIndex(records: readonly MemoryRecord[]): StoreKnowledgeIndex {
  const unique: MemoryRecord[] = [];
  const seenIds = new Set<string>();
  let maxRecordTs = 0;
  let allOperational = true;
  const knownTripleIds = new Set<string>();
  const knownFailureIds = new Set<string>();
  const replacementByTarget = new Map<string, RationaleRecord[]>();
  const allCompoundCandidates: RationaleRecord[] = [];
  const compoundById = new Map<string, RationaleRecord>();
  const citedByPath = new Map<string, RationaleRecord[]>();
  const graphFileToCandidates = new Map<string, RationaleRecord[]>();

  for (let i = 0; i < records.length; i += 1) {
    const raw = records[i]!;
    if (!Number.isSafeInteger(raw.ts)) {
      allOperational = false;
    } else if (raw.ts > maxRecordTs) {
      maxRecordTs = raw.ts;
    }
    if (seenIds.has(raw.id)) continue;
    seenIds.add(raw.id);
    const rec = raw.kind === "triple" ? boundTripleRecord(raw) : raw;
    unique.push(rec);
    if (rec.kind === "triple") knownTripleIds.add(rec.id);
    else if (rec.kind === "failure") knownFailureIds.add(rec.id);
  }

  const lifecycle = foldRationaleLifecycle(unique);
  let hasLinkedRationales = false;
  const seenGraphPaths = new Set<string>();
  for (let i = 0; i < unique.length; i += 1) {
    const rec = unique[i]!;
    if (rec.kind !== "rationale") continue;
    if (isLifecycleRationaleSource(rec.source)) continue;
    if (
      (rec.links?.tripleId !== undefined && knownTripleIds.has(rec.links.tripleId))
      || (rec.links?.failureId !== undefined && knownFailureIds.has(rec.links.failureId))
    ) {
      hasLinkedRationales = true;
    }
    if (rec.source === "propose") {
      if (rec.proposedSupersedes !== undefined) {
        const list = replacementByTarget.get(rec.proposedSupersedes);
        if (list === undefined) replacementByTarget.set(rec.proposedSupersedes, [rec]);
        else list.push(rec);
      }
      if (rec.anchors?.length || rec.citations?.length) {
        allCompoundCandidates.push(rec);
        compoundById.set(rec.id, rec);
        seenGraphPaths.clear();
        if (rec.citations !== undefined) {
          for (const c of rec.citations) {
            const norm = normalizeGraphRelPath(c.path);
            const cited = citedByPath.get(norm);
            if (cited === undefined) citedByPath.set(norm, [rec]);
            else if (cited[cited.length - 1] !== rec) cited.push(rec);
            seenGraphPaths.add(norm);
          }
        }
        if (rec.anchors !== undefined) {
          for (const a of rec.anchors) seenGraphPaths.add(normalizeGraphRelPath(a.path));
        }
        if (rec.files !== undefined) {
          for (const f of rec.files) seenGraphPaths.add(normalizeGraphRelPath(f));
        }
        for (const p of seenGraphPaths) {
          const list = graphFileToCandidates.get(p);
          if (list === undefined) graphFileToCandidates.set(p, [rec]);
          else list.push(rec);
        }
      }
    }
  }

  return {
    unique,
    maxRecordTs,
    allOperational,
    lifecycle,
    replacementByTarget,
    knownTripleIds,
    knownFailureIds,
    hasLinkedRationales,
    allCompoundCandidates,
    compoundById,
    citedByPath,
    graphFileToCandidates,
    lexicalByKind: new Map(),
  };
}

function getStoreKnowledgeIndex(records: readonly MemoryRecord[], now: number): StoreKnowledgeIndex | undefined {
  if (!Object.isFrozen(records)) return undefined;
  let idx = storeKnowledgeIndexCache.get(records);
  if (idx === undefined) {
    idx = buildStoreKnowledgeIndex(records);
    storeKnowledgeIndexCache.set(records, idx);
  }
  if (!idx.allOperational || now < idx.maxRecordTs) return undefined;
  return idx;
}

function getExactWordMap(storeIdx: StoreKnowledgeIndex): Map<string, RationaleRecord[]> {
  if (storeIdx.exactWordToCandidates !== undefined) return storeIdx.exactWordToCandidates;
  const map = new Map<string, RationaleRecord[]>();
  const addWord = (wordLower: string, rec: RationaleRecord): void => {
    const list = map.get(wordLower);
    if (list === undefined) map.set(wordLower, [rec]);
    else if (list[list.length - 1] !== rec) list.push(rec);
  };
  for (const r of storeIdx.allCompoundCandidates) {
    if (r.claimSymbols !== undefined) {
      for (const s of r.claimSymbols) addWord(s.toLowerCase(), r);
    }
    const words = r.excerpt.match(/\b[A-Za-z_]\w{2,95}\b/g);
    if (words !== null) {
      for (let i = 0; i < words.length; i += 1) {
        addWord(words[i]!.toLowerCase(), r);
      }
    }
  }
  storeIdx.exactWordToCandidates = map;
  return map;
}

function normalizeGraphRelPath(path: string): string {
  return path.replace(/\\/gu, "/").replace(/^\.\//u, "");
}

function recordMatchesDiffusedSymbol(
  record: RationaleRecord,
  relPath: string,
  symbol: string,
  symLower: string,
): boolean {
  if (record.claimSymbols?.some((s) => s.toLowerCase() === symLower)) return true;
  if (record.citations?.some((c) =>
    normalizeGraphRelPath(c.path) === relPath
    && c.witnessTokens.some((w) => w.toLowerCase() === symLower),
  )) return true;
  return hasWholeWord(record.excerpt, symbol);
}

function applyGraphDiffusion(
  allCandidates: readonly RationaleRecord[],
  query: string,
  queryCwd: string,
  fileCache: Map<string, CachedFileRead>,
  strengths: Map<string, number>,
  graphFileToCandidates?: ReadonlyMap<string, readonly RationaleRecord[]>,
): boolean {
  const seeds = extractGraphSeedSymbols(query);
  if (seeds.length === 0) return false;
  const reached = diffuseSymbolGraph(queryCwd, seeds, fileCache);
  if (reached.length === 0) return false;

  const reachedByFile = new Map<string, DiffusedSymbolHit[]>();
  for (const node of reached) {
    const list = reachedByFile.get(node.file);
    if (list === undefined) reachedByFile.set(node.file, [node]);
    else list.push(node);
  }

  const exactMatches = new Map<string, number>();
  const fileFallbackMatches = new Map<string, number>();
  const scoreRecord = (r: RationaleRecord, relPath: string, nodes: readonly DiffusedSymbolHit[]): void => {
    if (!sameCwd(r.cwd, queryCwd, process.platform)) return;
    for (const node of nodes) {
      const confidence = Math.max(0.5, Math.min(1, node.mass));
      const symLower = node.symbol.toLowerCase();
      if (recordMatchesDiffusedSymbol(r, relPath, node.symbol, symLower)) {
        const score = (0.94 - 0.02 * node.hops) * confidence;
        const prev = exactMatches.get(r.id);
        if (prev === undefined || score > prev) exactMatches.set(r.id, score);
      } else if (exactMatches.size === 0) {
        const score = (0.80 - 0.02 * node.hops) * confidence;
        const prev = fileFallbackMatches.get(r.id);
        if (prev === undefined || score > prev) fileFallbackMatches.set(r.id, score);
      }
    }
  };

  if (graphFileToCandidates !== undefined) {
    for (const [relPath, nodes] of reachedByFile) {
      const candidates = graphFileToCandidates.get(relPath);
      if (candidates === undefined) continue;
      for (const r of candidates) scoreRecord(r, relPath, nodes);
    }
  } else {
    const recordFiles = new Set<string>();
    for (const r of allCandidates) {
      if (!sameCwd(r.cwd, queryCwd, process.platform)) continue;
      recordFiles.clear();
      if (r.citations) for (const c of r.citations) recordFiles.add(normalizeGraphRelPath(c.path));
      if (r.anchors) for (const a of r.anchors) recordFiles.add(normalizeGraphRelPath(a.path));
      if (r.files) for (const f of r.files) recordFiles.add(normalizeGraphRelPath(f));
      for (const relPath of recordFiles) {
        const nodes = reachedByFile.get(relPath);
        if (nodes !== undefined) scoreRecord(r, relPath, nodes);
      }
    }
  }

  const chosen = exactMatches.size > 0 ? exactMatches : fileFallbackMatches;
  if (chosen.size === 0) return false;
  for (const [id, score] of chosen) {
    const prev = strengths.get(id);
    if (prev === undefined || score > prev) strengths.set(id, score);
  }
  return true;
}

/** Most notes about one symbol that a search checks before it decides that none is visible. */
const MAX_VISIBILITY_CHECKS = 32;

function rankKnowledge(
  records: readonly MemoryRecord[],
  input: KnowledgeSearchQuery,
  maxHits?: number,
  includeLinkedRationale?: (record: RationaleRecord) => boolean,
  inspect?: () => ReturnType<typeof nearbySources>,
  fileCache?: Map<string, CachedFileRead>,
  providedStoreIdx?: StoreKnowledgeIndex,
  isVisible: (record: RationaleRecord) => boolean = () => true,
): RankedKnowledge {
  const rationales = new Map<string, RationaleRecord>();
  const limit = Math.min(Math.max(input.limit ?? 10, 1), Math.max(records.length, 1));
  const now = input.now ?? Date.now();
  const storeIdx = providedStoreIdx ?? getStoreKnowledgeIndex(records, now);
  const queryTokenSet = queryTokens(input.query);
  const hits: KnowledgeSearchHit[] = [];
  const wants = (kind: KnowledgeSearchHit["kind"]): boolean => input.kind === undefined || input.kind === kind;

  let knownTripleIds: Set<string>;
  let knownFailureIds: Set<string>;
  if (storeIdx !== undefined) {
    knownTripleIds = storeIdx.knownTripleIds;
    knownFailureIds = storeIdx.knownFailureIds;
  } else {
    knownTripleIds = new Set<string>();
    knownFailureIds = new Set<string>();
    for (const record of records) {
      if (isOperationalMemoryRecord(record, now)) {
        if (record.kind === "triple") knownTripleIds.add(record.id);
        if (record.kind === "failure") knownFailureIds.add(record.id);
      }
    }
  }

  const linkedRationalesByTriple = new Map<string, string[]>();
  const linkedRationalesByFailure = new Map<string, string[]>();
  const excludedLinkedIds = new Set<string>();
  const canSkipLinkedScan = storeIdx !== undefined && !storeIdx.hasLinkedRationales;
  if ((wants("triple") || wants("failure")) && !canSkipLinkedScan) {
    const sourceUnique = storeIdx !== undefined ? storeIdx.unique : uniqueRecords(records);
    for (const record of sourceUnique) {
      if (record.kind !== "rationale" || !record.excerpt) continue;
      if (!isOperationalMemoryRecord(record, now) || isLifecycleRationaleSource(record.source)) continue;
      const tripleParent = wants("triple") && record.links?.tripleId && knownTripleIds.has(record.links.tripleId)
        ? record.links.tripleId
        : undefined;
      const failureParent = wants("failure") && record.links?.failureId && knownFailureIds.has(record.links.failureId)
        ? record.links.failureId
        : undefined;
      if (tripleParent === undefined && failureParent === undefined) continue;
      if (includeLinkedRationale !== undefined && !includeLinkedRationale(record)) {
        excludedLinkedIds.add(record.id);
        continue;
      }
      if (tripleParent !== undefined) {
        const list = linkedRationalesByTriple.get(tripleParent) ?? [];
        list.push(record.excerpt);
        linkedRationalesByTriple.set(tripleParent, list);
      }
      if (failureParent !== undefined) {
        const list = linkedRationalesByFailure.get(failureParent) ?? [];
        list.push(record.excerpt);
        linkedRationalesByFailure.set(failureParent, list);
      }
    }
  }

  const buildEntries = (): MemoryRecord[] => {
    const out: MemoryRecord[] = [];
    const sourceUnique = storeIdx !== undefined ? storeIdx.unique : uniqueRecords(records);
    for (const sourceRecord of sourceUnique) {
      const record = storeIdx !== undefined || sourceRecord.kind !== "triple"
        ? sourceRecord
        : boundTripleRecord(sourceRecord);
      if (storeIdx === undefined && !isOperationalMemoryRecord(record, now)) continue;
      // Lifecycle events (retire, accept, supersede, promote) change standing; they are not reasons themselves.
      if (record.kind === "rationale" && isLifecycleRationaleSource(record.source)) continue;
      if (record.kind === "failure" && wants("failure")) {
        out.push(record);
      } else if (record.kind === "fix" && wants("fix")) {
        out.push(record);
      } else if (record.kind === "triple" && wants("triple")) {
        out.push(record);
      } else if (record.kind === "note" && wants("note")) {
        out.push(record);
      } else if (record.kind === "rationale" && wants("rationale")) {
        const isLinkedToKnownParent = (record.links?.tripleId && knownTripleIds.has(record.links.tripleId))
          || (record.links?.failureId && knownFailureIds.has(record.links.failureId));
        // A file-scoped reason is its own answer even when it also joins a parent's snippet.
        // A hidden/stale linked rationale was kept out of its parent's snippet, so let it enter
        // ranking so standing evaluation can drop it and still account for `hiddenStale`.
        const fileScoped = Array.isArray(record.files) && record.files.length > 0;
        if (!isLinkedToKnownParent || excludedLinkedIds.has(record.id) || fileScoped || input.kind === "rationale") {
          out.push(record);
        }
      } else if (record.kind === "explain" && wants("explain")) {
        out.push(record);
      }
    }
    return out;
  };

  // A concrete compound identifier gives a stronger evidence requirement
  // than the ordinary bag of words. Keep plain prose and human notes intact.
  const identifiers = input.query.match(/\b[A-Za-z_]\w{2,95}\b/g) ?? [];
  const focus = identifiers.find((x) => /[a-z][A-Z]|_/.test(x)) ?? (identifiers.length === 1 ? identifiers[0] : undefined);
  const compoundFocus = focus !== undefined && /[a-z][A-Z]|_/.test(focus);
  // Words in other scripts make a question too, although they are not identifiers.
  const isQuestion = identifiers.length > 1 || (focus !== undefined
    && /[^\x00-\x7F]/u.test(input.query) && /\p{L}{2,}/u.test(input.query.replace(focus, " ")));

  const canUseLexicalIndex = storeIdx !== undefined
    && !storeIdx.hasLinkedRationales
    && excludedLinkedIds.size === 0;
  const kindKey = input.kind ?? "*";

  let entries: readonly MemoryRecord[];
  let allCompoundCandidates: readonly RationaleRecord[];
  if (storeIdx !== undefined && canUseLexicalIndex && storeIdx.lexicalByKind.has(kindKey)) {
    entries = storeIdx.lexicalByKind.get(kindKey)!.entries;
    allCompoundCandidates = inspect && focus && wants("rationale") ? storeIdx.allCompoundCandidates : [];
  } else {
    entries = buildEntries();
    allCompoundCandidates = inspect && focus && wants("rationale")
      ? (storeIdx !== undefined
        ? storeIdx.allCompoundCandidates
        : entries.filter((r): r is RationaleRecord =>
          r.kind === "rationale" && r.source === "propose" && Boolean(r.anchors?.length || r.citations?.length)))
      : [];
  }

  const buildSnippet = (record: MemoryRecord): string => {
    if (record.kind === "failure") {
      const parts = [record.cmd];
      if (record.excerpt) parts.push(record.excerpt);
      const linked = linkedRationalesByFailure.get(record.id);
      if (linked && linked.length > 0) parts.push(linked.join(" | "));
      return extractRelevantSnippet(parts.join(" — "), queryTokenSet, 500);
    }
    if (record.kind === "fix") {
      return extractRelevantSnippet(record.cmd, queryTokenSet, 500);
    }
    if (record.kind === "triple") {
      const parts: string[] = [];
      const linked = linkedRationalesByTriple.get(record.id);
      const hasLinked = Boolean(linked && linked.length > 0);
      const hasRationale = Boolean(record.rationale?.text || hasLinked);
      if (record.intent?.text && !isAgentEnvelopeText(record.intent.text)) {
        const intent = record.intent.text;
        parts.push(hasRationale && intent.length > 180 ? extractRelevantSnippet(intent, queryTokenSet, 180) : intent);
      }
      if (record.rationale?.text) {
        const rat = record.rationale.text;
        parts.push(`Rationale: ${hasLinked && rat.length > 220 ? extractRelevantSnippet(rat, queryTokenSet, 220) : rat}`);
      }
      if (linked && linked.length > 0) {
        parts.push(`Notes: ${linked.join(" | ")}`);
      }
      if (parts.length === 0 && record.mechanism.files.length > 0) {
        parts.push(record.mechanism.files.map((f) => f.path).join(", "));
      }
      const rawSnippet = parts.join(" — ") || record.intent?.text || "triple";
      return extractRelevantSnippet(rawSnippet, queryTokenSet, 500);
    }
    if (record.kind === "note") {
      return extractRelevantSnippet(`${record.subject}: ${record.answer}`, queryTokenSet, 500);
    }
    if (record.kind === "rationale") {
      const parts: string[] = [];
      if (record.excerpt) parts.push(record.excerpt);
      if (record.files && record.files.length > 0) parts.push(record.files.join(", "));
      const rawSnippet = parts.join(" — ") || record.excerpt || "rationale";
      return extractRelevantSnippet(rawSnippet, queryTokenSet, 500);
    }
    if (record.kind === "explain") {
      const parts: string[] = [];
      if (record.path) parts.push(record.path);
      if (record.code) parts.push(`Code: ${record.code}`);
      if (record.business) parts.push(`Business: ${record.business}`);
      if (record.snippet) parts.push(record.snippet);
      const rawSnippet = parts.join(" — ") || `${record.code} — ${record.business}`;
      return extractRelevantSnippet(rawSnippet, queryTokenSet, 500);
    }
    return "";
  };
  // Unlinked searches already retain an inverted index for subsequent requests.
  const failureTokens = !canUseLexicalIndex && wants("failure") ? failureTokenCache(records) : undefined;
  const knowledgeTokens = (record: MemoryRecord, target: Set<string>): void => {
    target.clear();
    if (record.kind === "failure") {
      fillFailureTokens(record, target, failureTokens);
      const linked = linkedRationalesByFailure.get(record.id)?.join(" ");
      if (linked) {
        const scratch = new Set<string>();
        fillRetrievalTokens(linked, scratch);
        for (const token of scratch) target.add(token);
      }
    } else if (record.kind === "fix") {
      fillRetrievalTokens(record.cmd, target);
    } else if (record.kind === "triple") {
      // Step 0 of the retrieval-quality spec: an agent-envelope intent is
      // machinery, not rationale — indexing it makes the record match every
      // query. Read-side policy only; the stored record stays whole.
      const intentText = record.intent !== undefined && !isAgentEnvelopeText(record.intent.text)
        ? record.intent.text
        : "";
      const files = record.mechanism?.files?.map((file) => file.path.replace(/[\\/]/g, " ")).join(" ") ?? "";
      const rationaleText = record.rationale?.text ?? "";
      const tags = record.rationale?.tags?.join(" ") ?? "";
      const linked = linkedRationalesByTriple.get(record.id)?.join(" ") ?? "";
      fillRetrievalTokens(`${intentText} ${files} ${rationaleText} ${tags} ${linked}`, target);
    } else if (record.kind === "note") {
      const file = record.file.replace(/[\\/]/g, " ");
      fillRetrievalTokens(`${record.cmd} ${file} ${record.subject} ${record.answer}`, target);
    } else if (record.kind === "rationale") {
      const files = (record.files ?? []).map((f) => f.replace(/[\\/]/g, " ")).join(" ");
      fillRetrievalTokens(`${record.excerpt ?? ""} ${files}`, target);
    } else if (record.kind === "explain") {
      const path = (record.path ?? "").replace(/[\\/]/g, " ");
      fillRetrievalTokens(`${path} ${record.code ?? ""} ${record.business ?? ""} ${record.snippet ?? ""}`, target);
    }
  };
  // When every entry in the search space is an anchored/cited propose rationale and the query
  // has a compound focus identifier, the compound-identifier pass below completely replaces all
  // lexical scores for those entries; skip the throwaway tokenization pass in that exact case.
  const skipLexicalForCompound = compoundFocus && !isQuestion && allCompoundCandidates.length > 0 && allCompoundCandidates.length === entries.length;
  const queryTokenList = [...queryTokenSet];
  const scoredRecords: Array<{ record: MemoryRecord; score: number }> = [];

  if (queryTokenSet.size > 0 && !skipLexicalForCompound) {
    if (canUseLexicalIndex && storeIdx !== undefined) {
      let lex = storeIdx.lexicalByKind.get(kindKey);
      if (lex === undefined) {
        const entryList = entries;
        const migration = fingerprintMigrationIndex(
          entryList.filter((record): record is FailureRecord => record.kind === "failure"),
        );
        const tokenCounts = new Uint32Array(entryList.length);
        const postings = new Map<string, number[]>();
        const docFreq = new Map<string, number>();
        const failureTokenDocs = new Map<string, Set<string>>();
        const symbolSubtokens = new Array<readonly (readonly string[])[] | undefined>(entryList.length);
        const scratch = new Set<string>();
        const repByKey = new Map<string, { record: FailureRecord; tokens: string[] }>();

        for (let idx = 0; idx < entryList.length; idx += 1) {
          const record = entryList[idx]!;
          symbolSubtokens[idx] = extractRecordSymbolSubtokens(record);
          if (record.kind === "failure") {
            const key = knowledgeFailureKey(record, migration);
            const rep = repByKey.get(key);
            if (rep !== undefined && sameRetrievalEvidence(rep.record, record)) {
              tokenCounts[idx] = rep.tokens.length;
              for (let ti = 0; ti < rep.tokens.length; ti += 1) {
                const token = rep.tokens[ti]!;
                const list = postings.get(token);
                if (list === undefined) postings.set(token, [idx]);
                else list.push(idx);
              }
              continue;
            }
            knowledgeTokens(record, scratch);
            const tokens = [...scratch];
            tokenCounts[idx] = tokens.length;
            if (rep === undefined) repByKey.set(key, { record, tokens });
            for (let ti = 0; ti < tokens.length; ti += 1) {
              const token = tokens[ti]!;
              const list = postings.get(token);
              if (list === undefined) postings.set(token, [idx]);
              else list.push(idx);
              let seenFail = failureTokenDocs.get(token);
              if (seenFail === undefined) {
                seenFail = new Set([key]);
                failureTokenDocs.set(token, seenFail);
                docFreq.set(token, (docFreq.get(token) ?? 0) + 1);
              } else if (!seenFail.has(key)) {
                seenFail.add(key);
                docFreq.set(token, (docFreq.get(token) ?? 0) + 1);
              }
            }
          } else {
            knowledgeTokens(record, scratch);
            tokenCounts[idx] = scratch.size;
            for (const token of scratch) {
              const list = postings.get(token);
              if (list === undefined) postings.set(token, [idx]);
              else list.push(idx);
              docFreq.set(token, (docFreq.get(token) ?? 0) + 1);
            }
          }
        }
        lex = { entries: entryList, migration, tokenCounts, postings, docFreq, symbolSubtokens };
        storeIdx.lexicalByKind.set(kindKey, lex);
      }

      const nEntries = lex.entries.length;
      const qLen = queryTokenList.length;
      const rareFrequency = nEntries >= 10 ? Math.min(8, Math.max(2, Math.ceil(nEntries * 0.05))) : 1;
      const queryIdf = new Array<number>(qLen);
      let queryIdfSum = 0;
      const queryIsRare = new Array<boolean>(qLen);
      for (let qi = 0; qi < qLen; qi += 1) {
        const token = queryTokenList[qi]!;
        const df = lex.docFreq.get(token) ?? 0;
        const idf = Math.log((nEntries + 1) / (df + 1)) + 1;
        queryIdf[qi] = idf;
        queryIdfSum += idf;
        queryIsRare[qi] = distinctiveToken(token) && df <= rareFrequency;
      }

      const matchCounts = new Uint16Array(nEntries);
      const rareMatched = new Uint8Array(nEntries);
      const touched: number[] = [];
      for (let qi = 0; qi < qLen; qi += 1) {
        const list = lex.postings.get(queryTokenList[qi]!);
        if (list === undefined) continue;
        const isRare = queryIsRare[qi]!;
        for (let pi = 0; pi < list.length; pi += 1) {
          const idx = list[pi]!;
          if (matchCounts[idx] === 0) touched.push(idx);
          matchCounts[idx] = matchCounts[idx]! + 1;
          if (isRare) rareMatched[idx] = 1;
        }
      }

      const failureHits = new Map<string, { record: FailureRecord; score: number; current: boolean }>();
      for (let ti = 0; ti < touched.length; ti += 1) {
        const idx = touched[ti]!;
        const inter = matchCounts[idx]!;
        const candSize = lex.tokenCounts[idx]!;
        if (candSize === 0 || inter === 0) continue;
        const jaccard = inter / (qLen + candSize - inter);
        const coverage = inter / qLen;
        const base = 0.5 * jaccard + 0.5 * coverage;
        let score = rareMatched[idx] === 1 ? Math.min(1, Math.max(base, 0.06)) : base;
        if (qLen >= 2 && inter >= 2) {
          const symGroups = lex.symbolSubtokens[idx];
          if (symGroups !== undefined) {
            const bonus = singleSymbolCohesionBonus(queryTokenList, queryIdf, queryIdfSum, symGroups);
            if (bonus > 0) score = Math.min(0.95, score + bonus);
          }
        }
        if (score <= 0) continue;
        const record = lex.entries[idx]!;
        if (record.kind === "failure") {
          const key = knowledgeFailureKey(record, lex.migration);
          const previous = failureHits.get(key);
          const current = record.fingerprintV === 2;
          if (previous === undefined ||
            (current && !previous.current) ||
            (current === previous.current && (score > previous.score ||
              (score === previous.score && record.ts > previous.record.ts)))) {
            failureHits.set(key, { record, score, current });
          }
        } else {
          scoredRecords.push({ record, score });
        }
      }
      for (const { record, score } of failureHits.values()) {
        scoredRecords.push({ record, score });
      }
    } else {
      const asciiAlphaQueryTokens = queryTokenList;
      const canAsciiPrefilter = asciiAlphaQueryTokens.length > 0
        && asciiAlphaQueryTokens.every((t) => /^[a-z]{3,}$/.test(t));

      const migration = fingerprintMigrationIndex(
        entries.filter((record): record is FailureRecord => record.kind === "failure"),
      );
      const documentFrequency = new Map<string, Set<string>>();
      const knowledgeScratch = new Set<string>();
      const knowledgeRepByKey = new Map<string, { record: FailureRecord; tokenCount: number; matched: string[] }>();
      const matchedEntries: Array<{ record: MemoryRecord; tokenCount: number; matched: string[] }> = [];
      for (const record of entries) {
        if (record.kind === "failure") {
          const key = knowledgeFailureKey(record, migration);
          const representative = knowledgeRepByKey.get(key);
          if (representative !== undefined && sameRetrievalEvidence(representative.record, record)) {
            if (representative.matched.length > 0) {
              matchedEntries.push({ record, tokenCount: representative.tokenCount, matched: representative.matched });
            }
            continue;
          }
        } else if (record.kind === "rationale" && canAsciiPrefilter) {
          const rawExcerpt = record.excerpt ?? "";
          const rawFiles = record.files?.join(" ") ?? "";
          const combined = rawFiles.length > 0 ? `${rawExcerpt} ${rawFiles}` : rawExcerpt;
          if (!combined.includes("\u001b") && !/[^\x00-\x7F]/.test(combined)) {
            const lower = combined.toLowerCase();
            let anyHit = false;
            for (let qi = 0; qi < asciiAlphaQueryTokens.length; qi += 1) {
              if (lower.includes(asciiAlphaQueryTokens[qi]!)) { anyHit = true; break; }
            }
            if (!anyHit) continue;
          }
        }
        knowledgeTokens(record, knowledgeScratch);
        const tokenCount = knowledgeScratch.size;
        const matched: string[] = [];
        for (const token of queryTokenSet) {
          if (knowledgeScratch.has(token)) matched.push(token);
        }
        if (record.kind === "failure") {
          const key = knowledgeFailureKey(record, migration);
          if (!knowledgeRepByKey.has(key)) knowledgeRepByKey.set(key, { record, tokenCount, matched });
        }
        if (matched.length === 0) continue;
        const docId = record.kind === "failure"
          ? knowledgeFailureKey(record, migration)
          : `${record.kind}:${record.id}`;
        for (const token of matched) {
          const seenIds = documentFrequency.get(token);
          if (seenIds === undefined) documentFrequency.set(token, new Set([docId]));
          else seenIds.add(docId);
        }
        matchedEntries.push({ record, tokenCount, matched });
      }
      const qLen = queryTokenList.length;
      const queryIdf = new Array<number>(qLen);
      let queryIdfSum = 0;
      if (qLen >= 2) {
        for (let qi = 0; qi < qLen; qi += 1) {
          const df = documentFrequency.get(queryTokenList[qi]!)?.size ?? 0;
          const idf = Math.log((entries.length + 1) / (df + 1)) + 1;
          queryIdf[qi] = idf;
          queryIdfSum += idf;
        }
      }
      const failureHits = new Map<string, { record: FailureRecord; score: number; current: boolean }>();
      for (const { record, tokenCount, matched } of matchedEntries) {
        let score = semanticScoreFromMatched(queryTokenSet.size, tokenCount, matched, documentFrequency, entries.length);
        if (qLen >= 2 && matched.length >= 2 && record.kind === "rationale") {
          const symGroups = extractRecordSymbolSubtokens(record);
          if (symGroups !== undefined) {
            const bonus = singleSymbolCohesionBonus(queryTokenList, queryIdf, queryIdfSum, symGroups);
            if (bonus > 0) score = Math.min(0.95, score + bonus);
          }
        }
        if (score <= 0) continue;
        if (record.kind === "failure") {
          const key = knowledgeFailureKey(record, migration);
          const previous = failureHits.get(key);
          const current = record.fingerprintV === 2;
          if (previous === undefined ||
            (current && !previous.current) ||
            (current === previous.current && (score > previous.score ||
              (score === previous.score && record.ts > previous.record.ts)))) {
            failureHits.set(key, { record, score, current });
          }
        } else {
          scoredRecords.push({ record, score });
        }
      }
      for (const { record, score } of failureHits.values()) {
        scoredRecords.push({ record, score });
      }
    }
  }
  if (inspect && focus && wants("rationale")) {
    const allCandidates = allCompoundCandidates;
    const strengths = new Map<string, number>();
    const focusLower = focus.toLowerCase();
    const compound = compoundFocus;
    const here = input.cwd ?? process.cwd();
    // The strongest match the reader can see in this checkout. A retired or stale note, or one from
    // another checkout, must not stop the lookups or push out weaker matches.
    const strongestVisible = (among: { has(id: string): boolean; size: number } = strengths): number | undefined => {
      if (among.size === 0) return undefined;
      const best = allCandidates
        .filter((r) => among.has(r.id) && sameCwd(r.cwd, here, process.platform))
        .sort((a, b) => strengths.get(b.id)! - strengths.get(a.id)! || b.ts - a.ts)
        .slice(0, MAX_VISIBILITY_CHECKS)
        .find(isVisible);
      return best === undefined ? undefined : strengths.get(best.id);
    };
    // True when the best visible match only has a similar name.
    let similarOnly = false;
    // Notes that name the symbol or follow its rename, unlike notes on code that it calls or imports.
    const aboutSymbol = new Set<string>();
    const addStrength = (id: string, strength: number): void => {
      strengths.set(id, Math.max(strength, strengths.get(id) ?? 0));
    };
    // Pass 1: exact verbatim symbol match across ALL propose rationales (no -512 cliff).
    const exactBucket = storeIdx !== undefined
      ? getExactWordMap(storeIdx).get(focusLower)
      : allCandidates;
    for (const r of exactBucket ?? []) {
      const exactClaimSymbol = r.claimSymbols?.some((s) => s.toLowerCase() === focusLower) ?? false;
      const exactExcerpt = !exactClaimSymbol && (hasWholeWord(r.excerpt, focus) || (r.excerpt.toLowerCase().includes(focusLower) && identifierMatch(focus, r.excerpt) === 1));
      if (exactClaimSymbol || exactExcerpt) {
        addStrength(r.id, 1);
        aboutSymbol.add(r.id);
      }
    }
    // Pass 2: only when no visible verbatim match exists, check in-place rename, symbol-tracked graph diffusion, then fuzzy fallback.
    if (allCandidates.length > 0 && strongestVisible() === undefined) {
      if (identifiers.length === 1 && compound && fileCache !== undefined) {
        for (const id of findInPlaceRenamedRecords(allCandidates, focus, here, fileCache, storeIdx?.citedByPath)) {
          addStrength(id, 1);
          aboutSymbol.add(id);
        }
      }
      if (fileCache !== undefined && strongestVisible() === undefined) {
        applyGraphDiffusion(allCandidates, input.query, here, fileCache, strengths, storeIdx?.graphFileToCandidates);
      }
      if (strongestVisible() === undefined) {
        for (const r of allCandidates.slice(-512)) {
          const match = identifierMatch(focus, r.excerpt + " " + (r.files ?? []).join(" "));
          if (match > 0) addStrength(r.id, match);
        }
        if (strongestVisible() !== 1) {
          const nearby = inspect();
          const edges = resolveCallEdges(nearby.files, focus);
          for (const r of allCandidates) {
            if (!sameCwd(r.cwd, here, process.platform)) continue;
            const isRenamed = r.citations?.length
              ? r.citations.some((c) => {
                const live = nearby.files.get(c.path);
                return live !== undefined && matchInPlaceRename(r, c, { exists: true, content: live }, focus) !== undefined;
              })
              : r.anchors?.some((a) => nearby.files.get(a.path)?.includes(focus))
                && matchingAnchor(r, nearby)?.renamed === focus;
            if (isRenamed) aboutSymbol.add(r.id);
            if (isRenamed || r.anchors?.some((a) => edges.has(a.path))) addStrength(r.id, 1);
          }
        }
        similarOnly = strongestVisible() !== 1;
      }
    }
    if ((compound || strengths.size > 0) && allCandidates.length > 0) {
      const visible = strongestVisible();
      const threshold = (visible ?? Math.max(0, ...strengths.values())) * 0.9;
      const isStrong = (id: string): boolean => (strengths.get(id) ?? -1) >= threshold;
      // A plain word is no symbol, and a longer question keeps its word matches unless a note
      // that the reader can see here is about the symbol.
      const keepWordMatches = !compound || (isQuestion && (visible === undefined || similarOnly));
      // A note on a neighbour says little about the question, so notes that share two words with it stay.
      const neighbourOnly = !keepWordMatches && isQuestion && strongestVisible(aboutSymbol) === undefined;
      const recordWords = new Set<string>();
      const sharesTwoWords = (record: MemoryRecord): boolean => {
        knowledgeTokens(record, recordWords);
        return [...queryTokenSet].filter((token) => recordWords.has(token)).length >= 2;
      };
      // A question can name more than one symbol, and a note that names another one stays.
      const otherSymbols = identifiers.filter((x) => x !== focus && /[a-z][A-Z]|_/.test(x));
      const namesOther = (record: MemoryRecord): boolean => record.kind === "rationale"
        && otherSymbols.some((x) => hasWholeWord(record.excerpt, x));
      if (scoredRecords.length > 0) {
        const considered = storeIdx !== undefined
          ? storeIdx.compoundById
          : new Set(allCandidates.map((r) => r.id));
        for (let i = scoredRecords.length - 1; i >= 0; i -= 1) {
          const { record } = scoredRecords[i]!;
          if (!considered.has(record.id)) continue;
          // A strong match is added again below with its own score.
          const keep = !isStrong(record.id)
            && (keepWordMatches || namesOther(record) || (neighbourOnly && sharesTwoWords(record)));
          if (!keep) scoredRecords.splice(i, 1);
        }
      }
      if (strengths.size > 0) {
        if (storeIdx !== undefined) {
          for (const [id, strength] of strengths) {
            if (strength < threshold) continue;
            const r = storeIdx.compoundById.get(id);
            if (r !== undefined) scoredRecords.push({ record: r, score: strength });
          }
        } else {
          for (const r of allCandidates) {
            const strength = strengths.get(r.id);
            if (strength !== undefined && strength >= threshold) scoredRecords.push({ record: r, score: strength });
          }
        }
      }
    }
  }
  scoredRecords.sort((a, b) => b.score - a.score || b.record.ts - a.record.ts);
  const topScored = maxHits === undefined ? scoredRecords : scoredRecords.slice(0, maxHits);
  for (const { record, score } of topScored) {
    const snippet = buildSnippet(record);
    if (record.kind === "failure") {
      hits.push({
        id: record.id, ts: record.ts, kind: "failure", snippet, score,
        source: record.origin ?? "run",
      });
    } else if (record.kind === "fix") {
      hits.push({
        id: record.id,
        ts: record.ts,
        kind: "fix",
        snippet,
        score,
        source: "fix",
      });
    } else if (record.kind === "triple") {
      const complete = completeTriple(record);
      const hit: KnowledgeSearchHit = {
        id: record.id,
        ts: record.ts,
        kind: "triple",
        snippet,
        score,
        agent: record.agent,
        source: record.origin,
        filesCovered: record.mechanism.files.map((file) => file.path),
        truncatedFiles: record.mechanism.truncatedFiles,
        complete,
        coverageStatus: record.mechanism.coverageStatus,
      };
      if (complete) {
        // Brand only an immutable canonical projection. A caller can copy
        // the fields, but cannot mutate a branded object into proof for a
        // different record or coverage state.
        Object.freeze(hit.filesCovered);
        Object.freeze(hit);
        canonicalKnowledgeProof.add(hit);
      }
      hits.push(hit);
    } else if (record.kind === "note") {
      hits.push({ id: record.id, ts: record.ts, kind: "note", snippet, score, source: "note" });
    } else if (record.kind === "rationale") {
      rationales.set(record.id, record);
      hits.push({
        id: record.id,
        ts: record.ts,
        kind: "rationale",
        snippet,
        score,
        agent: record.agent === "claude-code" || record.agent === "codex" ? record.agent : undefined,
        source: record.source,
        filesCovered: record.files ? [...record.files] : undefined,
      });
    } else if (record.kind === "explain") {
      hits.push({
        id: record.id,
        ts: record.ts,
        kind: "explain",
        snippet,
        score,
        source: record.source || "explain",
        filesCovered: record.path ? [record.path] : undefined,
      });
    }
  }

  return { hits, limit, rationales };
}

export function fetchRecord(records: readonly MemoryRecord[], id: string): MemoryRecord | undefined {
  const record = records.find((candidate) => candidate.id === id);
  return record?.kind === "triple" ? boundTripleRecord(record) : record;
}

function safeCoverageAdd(left: number, right: number): number {
  if (!Number.isSafeInteger(left) || left < 0 || !Number.isSafeInteger(right) || right < 0) return Number.MAX_SAFE_INTEGER;
  const sum = left + right;
  return Number.isSafeInteger(sum) ? sum : Number.MAX_SAFE_INTEGER;
}

function rawTripleFiles(record: TripleRecord): string[] {
  const mechanism = record?.mechanism;
  if (typeof mechanism !== "object" || mechanism === null || Array.isArray(mechanism) ||
      !Array.isArray((mechanism as unknown as { files?: unknown }).files)) return [];
  const seen = new Set<string>();
  const paths: string[] = [];
  try {
    const platform = record.platform ?? "unknown";
    const files = (mechanism as unknown as { files: unknown[] }).files;
    const length = files.length;
    if (!Number.isSafeInteger(length) || length < 0) return [];
    const bound = Math.min(length, MAX_RAW_TRIPLE_FILES);
    for (let index = 0; index < bound; index += 1) {
      const value = files[index];
      if (typeof value !== "object" || value === null || Array.isArray(value)) continue;
      const path = canonicalPath(
        typeof (value as { path?: unknown }).path === "string" ? (value as { path: string }).path : "",
        { platform, cwd: record.cwd },
      );
      if (path && !seen.has(path)) {
        seen.add(path);
        paths.push(path);
      }
    }
  } catch {
    return [];
  }
  return paths;
}

interface WhyFilePathMatch {
  triple: TripleRecord;
  exact: boolean;
  suffix: boolean;
  identity: string;
}

/** Shared origin-aware path relation used by core, CLI rendering, and MCP. */
export interface WhyFilePathRelation {
  exact: boolean;
  suffix: boolean;
  suffixIdentities: readonly string[];
  witness?: TripleRecord["mechanism"]["files"][number];
  witnessIdentity?: string;
}

function absolutePathRoot(value: string): boolean {
  return value.startsWith("/") || /^[A-Za-z]:\//u.test(value);
}

/**
 * Resolve one triple's path relation without granting a suffix across roots.
 * Hash identity is the strongest witness and wins the display witness too.
 */
export function whyFilePathRelation(triple: TripleRecord, path: string): WhyFilePathRelation {
  try {
    const platform = triple.platform ?? "unknown";
    const targetDisplay = canonicalPath(path, { platform });
    const targetIdentity = canonicalPath(path, { platform, cwd: triple.cwd });
    if (!targetDisplay || !targetIdentity) return { exact: false, suffix: false, suffixIdentities: [] };
    const targetHash = pathIdentityHash(targetIdentity, { platform, canonical: true });
    const knownRoot = canonicalPath(triple.cwd, { platform });
    const rootAbsolute = absolutePathRoot(knownRoot);
    const trustedRoot = triple.platform !== undefined && rootAbsolute;
    const hashWitnesses: Array<{ file: TripleRecord["mechanism"]["files"][number]; identity: string }> = [];
    const pathWitnesses: Array<{ file: TripleRecord["mechanism"]["files"][number]; identity: string }> = [];
    const suffixWitnesses: Array<{ file: TripleRecord["mechanism"]["files"][number]; identity: string }> = [];
    const suffixIdentities = new Set<string>();
    for (const file of triple.mechanism.files) {
      const candidateDisplay = canonicalPath(file.path, { platform });
      const candidateIdentity = canonicalPath(file.path, { platform, cwd: triple.cwd });
      if (!candidateDisplay || !candidateIdentity) continue;
      const hashValid = typeof file.identityHash === "string" && /^[0-9a-f]{32}$/u.test(file.identityHash);
      const hashExact = hashValid && file.identityHash === targetHash;
      const hashMismatch = hashValid && file.identityHash !== targetHash;
      const exact = hashExact || (!hashMismatch && (candidateDisplay === targetDisplay || candidateIdentity === targetIdentity));
      const identity = hashMismatch ? `hash:${file.identityHash}` : candidateIdentity;
      if (exact) {
        (hashExact ? hashWitnesses : pathWitnesses).push({ file, identity });
        continue;
      }
      const relativeEscapesRoot = !candidateDisplay.startsWith("/") && !/^[A-Za-z]:\//u.test(candidateDisplay)
        && (candidateDisplay === ".." || candidateDisplay.startsWith("../"));
      const candidateWithinRoot = !relativeEscapesRoot && (!rootAbsolute || candidateIdentity === knownRoot
        || candidateIdentity.startsWith(`${knownRoot}/`));
      const targetWithinRoot = !rootAbsolute || targetIdentity === knownRoot
        || targetIdentity.startsWith(`${knownRoot}/`);
      const suffix = targetDisplay.length > 0 && candidateWithinRoot && targetWithinRoot
        && candidateDisplay.endsWith(`/${targetDisplay}`);
      if (!suffix) continue;
      suffixIdentities.add(identity);
      if (!trustedRoot) suffixWitnesses.push({ file, identity });
    }
    const exactWitness = hashWitnesses[0] ?? pathWitnesses[0];
    if (exactWitness !== undefined) {
      return {
        exact: true,
        suffix: false,
        suffixIdentities: [],
        witness: exactWitness.file,
        witnessIdentity: exactWitness.identity,
      };
    }
    const suffixWitness = suffixWitnesses[0];
    return {
      exact: false,
      suffix: suffixWitness !== undefined,
      suffixIdentities: [...suffixIdentities],
      ...(suffixWitness === undefined ? {} : { witness: suffixWitness.file, witnessIdentity: suffixWitness.identity }),
    };
  } catch {
    return { exact: false, suffix: false, suffixIdentities: [] };
  }
}

export const MAX_WHY_RECORDS = 20_000;
const MAX_RAW_TRIPLE_FILES = 256;

interface SafeTripleCollection {
  triples: TripleRecord[];
  complete: boolean;
}

/** Normalize hostile direct/custom records before any matching traversal. */
function safeTripleCollection(records: unknown): SafeTripleCollection {
  const triples: TripleRecord[] = [];
  let complete = true;
  try {
    if (!Array.isArray(records)) return { triples, complete: false };
    const length = records.length;
    if (!Number.isSafeInteger(length) || length < 0) return { triples, complete: false };
    if (length > MAX_WHY_RECORDS) complete = false;
    const bounded = Math.min(length, MAX_WHY_RECORDS);
    for (let index = 0; index < bounded; index += 1) {
      try {
        const value = records[index] as unknown;
        if (typeof value !== "object" || value === null || Array.isArray(value)) {
          complete = false;
          continue;
        }
        const candidate = value as MemoryRecord;
        if (candidate.kind !== "triple") {
          continue;
        }
        if (typeof candidate.id !== "string" || candidate.id.length === 0 || candidate.id.length > 512
            || /[\u0000-\u001f\u007f-\u009f]/u.test(candidate.id)
            || typeof candidate.ts !== "number" || !Number.isSafeInteger(candidate.ts) || candidate.ts < 0
            || typeof candidate.cwd !== "string"
            || !isTripleAgent(candidate.agent)
            || candidate.origin !== "agent-hook") {
          complete = false;
          continue;
        }
        const boundedRecord = boundTripleRecord(candidate);
        if (boundedRecord.mechanism.files.length === 0 && candidate.mechanism !== undefined) complete = false;
        triples.push(boundedRecord);
      } catch {
        complete = false;
      }
    }
  } catch {
    complete = false;
  }
  return { triples, complete };
}

function whyFilePathMatches(records: readonly MemoryRecord[], path: string, limit = 5, requireComplete = true, now = Date.now()): {
  matches: TripleRecord[];
  suffixAmbiguous: boolean;
  traversalIncomplete: boolean;
} {
  const candidates: WhyFilePathMatch[] = [];
  const suffixIdentities = new Set<string>();
  const collection = safeTripleCollection(records);
  for (const triple of collection.triples.filter((record) => isOperationalMemoryRecord(record, now))) {
    const relation = whyFilePathRelation(triple, path);
    for (const identity of relation.suffixIdentities) suffixIdentities.add(identity);
    if (relation.witness === undefined || relation.witnessIdentity === undefined) continue;
    candidates.push({
      triple,
      exact: relation.exact,
      suffix: relation.suffix,
      identity: relation.witnessIdentity,
    });
  }
  const exact = candidates.filter((candidate) => candidate.exact);
  const suffixCandidates = candidates.filter((candidate) => candidate.suffix);
  const selected = exact.length > 0
    ? (requireComplete ? exact.filter((candidate) => completeTriple(candidate.triple)) : exact)
    : (requireComplete
      ? suffixCandidates.filter((candidate) => completeTriple(candidate.triple))
      : suffixCandidates.filter((candidate) => candidate.triple.mechanism.truncatedFiles === 0));
  if (exact.length === 0) {
    const distinctSuffixes = new Set([
      ...suffixCandidates.map((candidate) => candidate.identity),
      ...suffixIdentities,
    ]);
    if (distinctSuffixes.size > 1) return { matches: [], suffixAmbiguous: true, traversalIncomplete: !collection.complete };
  }
  const seen = new Set<string>();
  const matches: TripleRecord[] = [];
  for (const candidate of selected.sort((a, b) => b.triple.ts - a.triple.ts)) {
    if (seen.has(candidate.triple.id)) continue;
    seen.add(candidate.triple.id);
    matches.push(candidate.triple);
  }
  return { matches: matches.slice(0, limit), suffixAmbiguous: false, traversalIncomplete: !collection.complete };
}

function worstCoverageStatus(current: KnowledgeCoverageSummary["status"], next: KnowledgeCoverageSummary["status"]): KnowledgeCoverageSummary["status"] {
  if (current === "unknown" || next === "unknown") return "unknown";
  if (current === "truncated" || next === "truncated") return "truncated";
  return "complete";
}

export function whyFileEvidence(records: readonly MemoryRecord[], path: string, limit = 5, now = Date.now()): WhyFileEvidence {
  const sourceCollection = safeTripleCollection(records);
  const operational = sourceCollection.triples.filter((record) => isOperationalMemoryRecord(record, now));
  const strictMatches = whyFilePathMatches(operational, path, limit, true, now);
  const matches = strictMatches.matches.slice(0, limit);
  const boundedMatches = new Set(matches.map((record) => record.id));
  const possible: WhyFilePossible[] = [];
  let status: KnowledgeCoverageSummary["status"] = sourceCollection.complete ? "complete" : "unknown";
  let filesCovered = 0;
  let truncatedFiles = 0;
  let hasIncomplete = !sourceCollection.complete || strictMatches.traversalIncomplete;
  let sawTriple = false;
  const collection = safeTripleCollection(operational);
  for (const source of collection.triples) {
    sawTriple = true;
    try {
      const bounded = boundTripleRecord(source);
      const relation = whyFilePathRelation(bounded, path);
      const rawPaths = rawTripleFiles(source);
      const platform = bounded.platform ?? "unknown";
      const targetIdentity = canonicalPath(path, { platform, cwd: bounded.cwd });
      const boundedPaths = new Set(bounded.mechanism.files.map((file) => canonicalPath(file.path, {
        platform, cwd: bounded.cwd,
      })).filter(Boolean));
      const rawContainsTarget = targetIdentity.length > 0 && rawPaths.includes(targetIdentity);
      const boundedContainsTarget = targetIdentity.length > 0 && boundedPaths.has(targetIdentity);
      const sourceStatus = bounded.mechanism.coverageStatus ?? "unknown";
      const sourceIncomplete = !completeTriple(bounded)
        || sourceStatus !== "complete"
        || bounded.mechanism.truncatedFiles !== 0
        || rawPaths.length > bounded.mechanism.files.length;
      if (sourceIncomplete) {
        hasIncomplete = true;
        status = worstCoverageStatus(status, sourceStatus);
        // A complete marker without baseline/provenance is an evidence-proof
        // gap, not a known file omission. Keep it explicitly unknown instead
        // of fabricating a truncation count.
        if (sourceStatus === "complete" && !completeTriple(bounded)) status = "unknown";
        else if (sourceStatus === "truncated") status = worstCoverageStatus(status, "truncated");
        truncatedFiles = safeCoverageAdd(truncatedFiles, bounded.mechanism.truncatedFiles);
        const pathRelated = relation.exact || relation.suffix || relation.suffixIdentities.length > 0
          || bounded.mechanism.truncatedFiles > 0;
        if (pathRelated && (!boundedContainsTarget || (rawContainsTarget && !boundedContainsTarget) || !boundedMatches.has(source.id))
            && possible.length < limit) {
          possible.push({ id: source.id, ts: source.ts, source: source.origin, reason: "path_may_be_omitted" });
        }
      }
      filesCovered = Math.max(filesCovered, bounded.mechanism.files.length);
    } catch {
      hasIncomplete = true;
      status = "unknown";
    }
  }
  if (!sawTriple || strictMatches.suffixAmbiguous || !sourceCollection.complete || !collection.complete
      || strictMatches.matches.length === 0) {
    hasIncomplete = true;
    status = worstCoverageStatus(status, "unknown");
  }
  const coverage: KnowledgeCoverageSummary = {
    status,
    complete: !hasIncomplete && status === "complete" && truncatedFiles === 0,
    filesCovered,
    truncatedFiles,
  };
  return {
    matches,
    possible,
    coverage,
    coverageIncomplete: !coverage.complete,
    ...(strictMatches.suffixAmbiguous ? { ambiguousPath: true } : {}),
  };
}

export function whyFile(records: readonly MemoryRecord[], path: string, limit = 5, now = Date.now()): TripleRecord[] {
  return whyFilePathMatches(records, path, limit, false, now).matches;
}

export const LINK_WINDOW_MS = 1000 * 60 * 60 * 8;

export interface UnresolvedLink { failure: FailureRecord; basis: LinkBasis; confidence: LinkConfidence }

export interface PossibleFix {
  cmd: string;
  ts: number;
  cwd: string;
  basis: LinkBasis;
  fromElsewhere: boolean;
}

/**
 * Weak-evidence companion to `getFix`: surfaces
 * `AssociationRecord` candidates linked to `failure` when no `FixRecord`
 * exists yet. Pure read — writes nothing, touches no pending marker,
 * changes no `stats` number. Newest first, tie-broken by `linkBasisRank`
 * (lower/stronger wins), capped at 3.
 *
 * NOTE for `rocky brief`: the "failure/fix linked from
 * memory within window" section of `brief` must read through this function
 * rather than `FixRecord` alone, so association-only evidence is not
 * silently dropped there either.
 */
export function possibleFixesForFailure(
  records: readonly MemoryRecord[],
  failure: FailureRecord,
  now = Date.now(),
): PossibleFix[] {
  const candidates: PossibleFix[] = [];
  for (const record of uniqueRecords(records)) {
    if (record.kind !== "association" || !isOperationalMemoryRecord(record, now)) continue;
    const link = record.links.find((entry) => entry.id === failure.id);
    // A match through either field counts; `links` carries the basis, so a
    // candidate found only via `candidateFailureIds` falls to the weakest
    // (unrecognized) rank rather than inventing a stronger one.
    if (link === undefined && !record.candidateFailureIds.includes(failure.id)) continue;
    candidates.push({
      cmd: record.cmd,
      ts: record.ts,
      cwd: record.cwd,
      basis: link?.basis ?? "unknown",
      fromElsewhere: !sameCwd(record.cwd, failure.cwd, process.platform),
    });
  }
  return candidates
    .sort((a, b) => b.ts - a.ts || linkBasisRank(a.basis) - linkBasisRank(b.basis))
    .slice(0, 3);
}

function bestPossibleFix(associations: AssociationIndex, failure: FailureRecord): PossibleFix | undefined {
  const entries = associations.byFailureId.get(failure.id);
  if (entries === undefined || entries.length === 0) return undefined;
  let best: IndexedAssociation | undefined;
  let bestRank = Number.POSITIVE_INFINITY;
  for (const entry of entries) {
    const rank = linkBasisRank(entry.basis);
    if (
      best === undefined
      || entry.record.ts > best.record.ts
      || (entry.record.ts === best.record.ts && rank < bestRank)
    ) {
      best = entry;
      bestRank = rank;
    }
  }
  if (best === undefined) return undefined;
  return {
    cmd: best.record.cmd,
    ts: best.record.ts,
    cwd: best.record.cwd,
    basis: best.basis,
    fromElsewhere: !sameCwd(best.record.cwd, failure.cwd, process.platform),
  };
}

/** An older occurrence can carry the only association for this error. */
function possibleForOccurrences(occurrences: readonly FailureRecord[], associations: AssociationIndex): PossibleFix | undefined {
  for (let index = occurrences.length - 1; index >= 0; index -= 1) {
    const possible = bestPossibleFix(associations, occurrences[index]!);
    if (possible !== undefined) return possible;
  }
  return undefined;
}

function withPossibleFix(hit: RecallHit, occurrences: readonly FailureRecord[], associations: AssociationIndex): RecallHit {
  if (hit.fix) return hit;
  const possible = possibleForOccurrences(occurrences, associations);
  return possible === undefined ? hit : { ...hit, possible };
}

export function recentUnresolvedFailures(
  records: readonly MemoryRecord[],
  command: string,
  input: LinkQuery,
): UnresolvedLink[] {
  const currentIdentity = commandIdentity(command);
  const base = currentIdentity.base;
  const now = input.now ?? Date.now();
  const cutoff = now - (input.windowMs ?? LINK_WINDOW_MS);
  return uniqueRecords(records)
    .filter((record): record is FailureRecord =>
      record.kind === "failure" && !record.resolvedBy && record.ts >= cutoff &&
      record.ts <= now &&
      sameCwd(record.cwd, input.cwd, process.platform) && recordBase(record) === base &&
      !differentAgentSession(record.agent, input.agent)
    )
    .map((failure) => {
      const priorIdentity = identityForFailure(failure);
      const confirmed = currentIdentity.reliable && priorIdentity.reliable && priorIdentity.value === currentIdentity.value;
      return {
        failure,
        basis: confirmed ? "identity" as const : "program" as const,
        confidence: confirmed ? "confirmed" as const : "possible" as const,
      };
    });
}

function tokenDocumentFrequency(tokenSets: readonly Set<string>[]): Map<string, number> {
  const frequency = new Map<string, number>();
  for (const tokenSet of tokenSets) {
    for (const token of tokenSet) frequency.set(token, (frequency.get(token) ?? 0) + 1);
  }
  return frequency;
}

const NON_DISTINCTIVE_TOKENS = new Set([
  "line", "pid", "time", "timestamp", "date", "error", "exception", "fail", "failed", "failure",
  "http", "status", "code", "port", "connect", "refused", "request", "response",
]);

function distinctiveToken(token: string): boolean {
  if (token.startsWith("<") || token.startsWith("#")) return false;
  if (NON_DISTINCTIVE_TOKENS.has(token)) return false;
  // Short non-ASCII words can carry meaning (e.g. CJK); ASCII stop words are
  // already filtered by the tokenizer and this guard keeps generic 3-letter
  // command fragments from receiving a boost.
  return token.length >= 3 || /[^\x00-\x7F]/u.test(token);
}

function semanticScoreFromMatched(
  queryTokenSize: number,
  candidateTokenSize: number,
  matched: readonly string[],
  documentFrequency: ReadonlyMap<string, ReadonlySet<string>>,
  candidateCount: number,
): number {
  const inter = matched.length;
  if (queryTokenSize === 0 || candidateTokenSize === 0 || inter === 0) return 0;
  const jaccard = inter / (queryTokenSize + candidateTokenSize - inter);
  const coverage = inter / queryTokenSize;
  const base = 0.5 * jaccard + 0.5 * coverage;
  const rareFrequency = candidateCount >= 10
    ? Math.min(8, Math.max(2, Math.ceil(candidateCount * 0.05)))
    : 1;
  const rareExact = matched.some((token) =>
    distinctiveToken(token) && (documentFrequency.get(token)?.size ?? 0) <= rareFrequency,
  );
  if (!rareExact) return base;
  return Math.min(1, Math.max(base, 0.06));
}

/** Hybrid Jaccard + query coverage score plus an exact rare-token floor. */
function semanticScore(
  queryTokens: Set<string>,
  candidateTokens: Set<string>,
  // A set of document identities per token (finding 1), not a raw count --
  // see the call site in `searchKnowledge` for what an identity is per kind.
  documentFrequency: ReadonlyMap<string, ReadonlySet<string>>,
  candidateCount: number,
): number {
  if (queryTokens.size === 0 || candidateTokens.size === 0) return 0;
  let inter = 0;
  for (const t of queryTokens) if (candidateTokens.has(t)) inter++;
  if (inter === 0) return 0;
  const jaccard = inter / (queryTokens.size + candidateTokens.size - inter);
  const coverage = inter / queryTokens.size;
  const base = 0.5 * jaccard + 0.5 * coverage;
  const rareFrequency = candidateCount >= 10
    ? Math.min(8, Math.max(2, Math.ceil(candidateCount * 0.05)))
    : 1;
  const rareExact = [...queryTokens].some((token) =>
    distinctiveToken(token) && candidateTokens.has(token) && (documentFrequency.get(token)?.size ?? 0) <= rareFrequency,
  );
  if (!rareExact) return base;
  return Math.min(1, Math.max(base, 0.06));
}

function identityForFailure(failure: FailureRecord): { value: string; reliable: boolean; base: string } {
  if (failure.identityV === 1 && failure.commandIdentity !== undefined) {
    const derived = commandIdentity(failure.cmd, { platform: failure.platform ?? "unknown" });
    return {
      value: failure.commandIdentity,
      reliable: failure.identityReliable === true && derived.reliable && failure.commandIdentity === derived.value,
      base: derived.base,
    };
  }
  return commandIdentity(failure.cmd, { platform: failure.platform ?? "unknown" });
}

function recordBase(failure: FailureRecord): string {
  return identityForFailure(failure).base || commandBase(failure.cmd);
}

export function createMemoryQueries(load: () => MemoryRecord[] = loadMemory): MemoryQueries {
  const durableLoader = load === loadMemory;
  let lastCoverage: MemoryCoverage | undefined;
  const loadRecords = (requestedNow = Date.now()): MemoryRecord[] => {
    if (!durableLoader) return load();
    const loaded = loadMemoryChecked(undefined, requestedNow);
    lastCoverage = loaded.coverage;
    return loaded.records;
  };
  const queries: MemoryQueries = {
    recall: (input) => queryRecall(loadRecords(input.now), input),
    recentFailures: (input = {}) => queryRecentFailures(loadRecords(input.now), input),
    stats: (input = {}) => queryStats(loadRecords(input.now), input),
    searchKnowledge: (input) => durableLoader
      ? searchKnowledgeWithStanding(loadRecords(input.now), { ...input, cwd:input.cwd ?? process.cwd() }).hits
      : searchKnowledge(loadRecords(input.now), input),
    fetchRecord: (id) => fetchRecord(loadRecords(), id),
    whyFile: (path, limit = 5, now = Date.now()) => whyFile(loadRecords(now), path, limit, now),
    whyFileEvidence: (path, limit = 5) => {
      const now = Date.now();
      const records = loadRecords(now);
      const evidence = whyFileEvidence(records, path, limit, now);
      // A strict pass may report an incomplete possible association while a
      // legacy provider still has an exact bounded witness. Prefer exact
      // legacy evidence when strict matches are empty; never let a possible
      // item suppress that compatibility fallback.
      if (evidence.matches.length > 0) return evidence;
      // Keep the pre-evidence query contract usable for legacy triples that
      // have an exact file witness but lack the new baseline/provenance proof.
      // The fallback is deliberately conservative: it retains the item only
      // as an incomplete match, never upgrades coverage to complete.
      const legacyMatches = whyFile(records, path, limit, now);
      if (legacyMatches.length === 0) return evidence;
      return {
        ...evidence,
        matches: legacyMatches,
        coverage: { ...evidence.coverage, status: "unknown" as const, complete: false },
        coverageIncomplete: true,
      };
    },
    ...(durableLoader ? {
      coverage: () => {
        // Coverage belongs to most recent answer. Do not reload here: a
        // transient read-race followed by a file replacement must not pair a
        // clean scan with an answer produced from an empty fallback. A later
        // query intentionally obtains a fresh snapshot and replaces marker.
        if (lastCoverage !== undefined) return lastCoverage;
        loadRecords();
        return lastCoverage!;
      },
    } : {}),
  };
  Object.freeze(queries);
  canonicalMemoryQueries.add(queries);
  if (durableLoader) {
    durableMemorySnapshotLoaders.set(queries, (requestedNow = Date.now()) => {
      const records = loadRecords(requestedNow);
      const coverage = lastCoverage;
      if (coverage === undefined) throw new Error("Rocky durable snapshot coverage unavailable");
      return { records, coverage };
    });
  }
  return queries;
}
