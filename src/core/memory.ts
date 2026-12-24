/** Rocky's append-only memory writers and pending-state helpers. */

import {
  chmodSync,
  closeSync,
  constants,
  existsSync,
  fchmodSync,
  fstatSync,
  lstatSync,
  mkdirSync,
  openSync,
  opendirSync,
  readdirSync,
  readFileSync,
  renameSync,
  readSync,
  rmSync,
  statSync,
  unlinkSync,
  writeFileSync,
  writeSync,
  type BigIntStats,
  type Stats,
} from "node:fs";
import { createHash, randomBytes, randomUUID } from "node:crypto";
import { Buffer } from "node:buffer";
import { performance } from "node:perf_hooks";
import { basename, dirname, join } from "node:path";
import {
  FINGERPRINT_ALGORITHM_VERSION,
  commandFingerprint,
  commandIdentity,
  fingerprint,
  firstSignalLine,
  normalizeLine,
  signatureLines,
  stripAnsi,
} from "./fingerprint.js";
import { resolveRockyPaths } from "./state-paths.js";
import type { RockyPaths } from "./state-paths.js";
import { boundTripleMechanism, differentAgentSession, getMemoryRecordOffsets, isCompleteMemoryCoverage, isKnownPathPlatform, isSafeNonNegativeInteger, loadMemoryChecked, MAX_MEMORY_FILE_BYTES, MAX_RATIONALE_FILES, MAX_RATIONALE_FILE_CHARS, MAX_MEMORY_LINE_BYTES, MAX_MEMORY_RECORDS, maxSupportedMemoryRecords, MEMORY_FORMAT_VERSION, sameCwd, tailReadable, windowCovered } from "./memory-read.js";
import type { AgentStamp, AliasRecord, AssociationRecord, BriefRunRecord, ExplainRecord, FailureRecord, FixRecord, GeminiLifecycleRecord, GuardOutcome, GuardRecord, InvariantTouchRecord, KnownRationaleSource, MemoryCoverage, MemoryLoadResult, MemoryRecord, NoteRecord, RationaleRecord, TripleRecord } from "./memory-read.js";
import { MAX_EXPECTED_COMMAND_CODE_POINTS, MAX_GIT_SNAPSHOT_CHARS, MAX_GIT_SNAPSHOT_PRE_REDACT_CHARS, parseExpectedCommand, type GitAnchor } from "./memory-read.js";
import { HEX_32_PATTERN, isSafeRepoRelativePath, MAX_CLAIM_SYMBOLS, MAX_RATIONALE_CITATIONS, MAX_WITNESS_TOKEN_CHARS, MAX_WITNESS_TOKENS, SAFE_ID_PATTERN, type CodeCitation, type PredicateSignature, type RationaleFileAnchor } from "./memory-read.js";
import { flattenControls, redactSecretsAtBoundary } from "./redact.js";
import { plausibleFilePath } from "./compare-data.js";
import { utf8Slice, utf8SliceFromEnd } from "./utf8.js";
import { LINK_WINDOW_MS, recentUnresolvedFailures, type UnresolvedLink } from "./memory-query.js";
import { writeSidecarBestEffort } from "./memory-index.js";
import type { MemoryIndexRow } from "./memory-index.js";

export type { AssociationRecord, BriefRunRecord, ExplainRecord, FailureRecord, FixRecord, GitAnchor, GuardOutcome, GuardRecord, InvariantTouchRecord, MemoryCoverage, MemoryRecord, NoteRecord, TripleFile, TripleRecord } from "./memory-read.js";
export {
  boundTripleMechanism,
  boundTripleRecord,
  loadMemory,
  MEMORY_FORMAT_VERSION,
  MAX_MEMORY_FILE_BYTES,
  parseMemoryRecord,
  MAX_MEMORY_LINE_BYTES,
  MAX_MEMORY_RECORDS,
  MAX_SUPPORTED_MEMORY_RECORDS,
  MAX_TRIPLE_FILES,
} from "./memory-read.js";

export function memoryPath(): string {
  return resolveRockyPaths().memory;
}

function ensureDir(home: string): void {
  let stats;
  try {
    stats = lstatSync(home);
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code !== "ENOENT") throw error;
    mkdirSync(home, { recursive: true, mode: 0o700 });
    stats = lstatSync(home);
  }
  if (!stats.isDirectory() || stats.isSymbolicLink()) {
    throw new Error("Rocky home must be a real directory");
  }
  try {
    chmodSync(home, 0o700);
  } catch (error) {
    if (process.platform !== "win32") throw error;
  }
}

interface AppendResult {
  offset: number;
  bytesWritten: number;
}

function descriptorNeedsLeadingNewline(fd: number, size: number): boolean {
  if (size <= 0) return false;
  const lastByte = Buffer.allocUnsafe(1);
  const read = readSync(fd, lastByte, 0, 1, size - 1);
  if (read !== 1) {
    throw new Error("Rocky memory boundary check could not read trailing byte");
  }
  return lastByte[0] !== 0x0a;
}

function memoryNeedsLeadingNewline(path: string): boolean {
  let fd = -1;
  try {
    const existing = lstatSync(path);
    if (!existing.isFile() || existing.isSymbolicLink() || existing.size === 0) return false;
    const noFollow = process.platform === "win32" ? 0 : constants.O_NOFOLLOW;
    fd = openSync(path, constants.O_RDONLY | noFollow);
    const opened = fstatSync(fd);
    if (!opened.isFile() || opened.isSymbolicLink() || opened.size === 0) return false;
    return descriptorNeedsLeadingNewline(fd, opened.size);
  } catch {
    return true;
  } finally {
    if (fd >= 0) {
      try {
        closeSync(fd);
      } catch {
        // Best effort descriptor close.
      }
    }
  }
}

function appendUnlocked(record: MemoryRecord, paths: RockyPaths): AppendResult {
  const line = `${JSON.stringify(record)}\n`;
  const encoded = Buffer.from(line, "utf8");
  if (encoded.byteLength > MAX_MEMORY_LINE_BYTES) {
    throw new Error("Rocky memory record exceeds line limit");
  }

  ensureDir(paths.home);
  try {
    const existing = lstatSync(paths.memory);
    if (!existing.isFile() || existing.isSymbolicLink()) {
      throw new Error("Rocky memory must be a regular file");
    }
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code !== "ENOENT") throw error;
  }

  const noFollow = process.platform === "win32" ? 0 : constants.O_NOFOLLOW;
  const flags = constants.O_RDWR | constants.O_APPEND | constants.O_CREAT | noFollow;
  let fd = -1;
  try {
    fd = openSync(paths.memory, flags, 0o600);
    const opened = fstatSync(fd);
    if (!opened.isFile() || opened.isSymbolicLink()) {
      throw new Error("Rocky memory must be a regular file");
    }
    try {
      fchmodSync(fd, 0o600);
    } catch (error) {
      if (process.platform !== "win32") throw error;
    }
    if (process.platform !== "win32" && (fstatSync(fd).mode & 0o777) !== 0o600) {
      throw new Error("Rocky memory must be private");
    }

    const needsSeparator = descriptorNeedsLeadingNewline(fd, opened.size);
    const separatorBytes = needsSeparator ? 1 : 0;
    let recordOffset = Number.isSafeInteger(opened.size) && opened.size >= 0 ? opened.size : -1;
    if (needsSeparator && recordOffset >= 0) recordOffset += 1;

    const payload = separatorBytes === 1
      ? Buffer.concat([Buffer.from([0x0a]), encoded])
      : encoded;
    let offset = 0;
    while (offset < payload.byteLength) {
      const written = writeSync(fd, payload, offset, payload.byteLength - offset);
      if (written <= 0) throw new Error("Rocky memory write made no progress");
      offset += written;
    }
    return { offset: recordOffset, bytesWritten: payload.byteLength };
  } finally {
    if (fd >= 0) {
      try {
        closeSync(fd);
      } catch {
        // The append result is already durable or already failed; never leak fd.
      }
    }
  }
}

const TRIPLE_LOCK_SUFFIX = ".triple.lock";
const TRIPLE_LOCK_TOKEN_BYTES = 16;
const TRIPLE_LOCK_MAX_BYTES = 160;
const TRIPLE_LOCK_WAIT_MS = 5_000;
const TRIPLE_LOCK_STALE_MS = 10 * 60 * 1000;
const TRIPLE_LOCK_TICKET_STALE_MS = 60_000;
const TRIPLE_LOCK_HEAD_STALL_MS = 150;
/**
 * Reclaim cleanup is best-effort housekeeping. Keep it bounded by directory
 * entries and a cooperative monotonic deadline; synchronous Node filesystem
 * calls cannot be preempted, so later mutations can sweep residual claims.
 */
export const RECLAIM_CLAIM_SCAN_MAX_ENTRIES = 64;
export const RECLAIM_CLAIM_SCAN_MAX_MS = 100;

interface TripleLockMetadata {
  pid: number;
  token: string;
}

interface TripleLock {
  path: string;
  token: string;
  stats: Stats;
}

interface TripleReclaimElection {
  path: string;
  token: string;
  stats: Stats;
}

function tripleIdentityKnown(stats: Stats): boolean {
  return Number.isFinite(stats.dev) && Number.isFinite(stats.ino)
    && (stats.dev !== 0 || stats.ino !== 0);
}

function sameTripleIdentity(left: Stats, right: Stats): boolean {
  return tripleIdentityKnown(left) && tripleIdentityKnown(right)
    && left.dev === right.dev && left.ino === right.ino;
}

function differentTripleIdentity(left: Stats, right: Stats): boolean {
  return tripleIdentityKnown(left) && tripleIdentityKnown(right) && !sameTripleIdentity(left, right);
}

function lockReadFlags(): number {
  const noFollow = process.platform === "win32" || !("O_NOFOLLOW" in constants) ? 0 : constants.O_NOFOLLOW;
  const nonblock = process.platform === "win32" || !("O_NONBLOCK" in constants) ? 0 : constants.O_NONBLOCK;
  return constants.O_RDONLY | noFollow | nonblock;
}

function readEmptyTripleLock(path: string): Stats | undefined {
  let fd = -1;
  try {
    const initial = lstatSync(path);
    if (!initial.isFile() || initial.isSymbolicLink() || initial.size !== 0) return undefined;
    fd = openSync(path, lockReadFlags());
    const opened = fstatSync(fd);
    if (!opened.isFile() || opened.isSymbolicLink() || opened.size !== 0
      || differentTripleIdentity(initial, opened)) return undefined;
    const after = fstatSync(fd);
    if (!after.isFile() || after.isSymbolicLink() || after.size !== 0
      || differentTripleIdentity(opened, after)) return undefined;
    return after;
  } catch {
    return undefined;
  } finally {
    if (fd >= 0) {
      try { closeSync(fd); } catch { /* best effort */ }
    }
  }
}

function staleEmptyTripleLock(path: string, now = Date.now()): Stats | undefined {
  const stats = readEmptyTripleLock(path);
  if (!stats || !Number.isFinite(stats.mtimeMs) || now - stats.mtimeMs < TRIPLE_LOCK_STALE_MS) return undefined;
  return stats;
}

function parseTripleLockMetadata(bytes: Buffer): TripleLockMetadata | undefined {
  try {
    const value: unknown = JSON.parse(bytes.toString("utf8"));
    if (!value || typeof value !== "object" || Array.isArray(value)) return undefined;
    const record = value as Record<string, unknown>;
    if (typeof record.pid !== "number" || !Number.isSafeInteger(record.pid) || record.pid <= 0 ||
        typeof record.token !== "string" || !/^[a-f0-9]{32}$/u.test(record.token)) return undefined;
    return { pid: record.pid, token: record.token };
  } catch {
    return undefined;
  }
}

function readTripleLock(path: string): { metadata: TripleLockMetadata; stats: Stats } | undefined {
  let fd = -1;
  try {
    const initial = lstatSync(path);
    if (!initial.isFile() || initial.isSymbolicLink() || initial.size === 0 || initial.size > TRIPLE_LOCK_MAX_BYTES) return undefined;
    fd = openSync(path, lockReadFlags());
    const opened = fstatSync(fd);
    if (!opened.isFile() || opened.isSymbolicLink() || opened.size === 0 || opened.size > TRIPLE_LOCK_MAX_BYTES
      || differentTripleIdentity(initial, opened)) return undefined;
    const bytes = Buffer.alloc(TRIPLE_LOCK_MAX_BYTES + 1);
    const count = readSync(fd, bytes, 0, bytes.length, 0);
    const after = fstatSync(fd);
    if (count !== after.size || after.size > TRIPLE_LOCK_MAX_BYTES || differentTripleIdentity(opened, after)) return undefined;
    const metadata = parseTripleLockMetadata(bytes.subarray(0, count));
    return metadata ? { metadata, stats: after } : undefined;
  } catch {
    return undefined;
  } finally {
    if (fd >= 0) {
      try { closeSync(fd); } catch { /* best effort */ }
    }
  }
}

function tripleOwnerAlive(pid: number): boolean | undefined {
  if (pid === process.pid) return true;
  try {
    process.kill(pid, 0);
    return true;
  } catch (error) {
    const code = (error as NodeJS.ErrnoException).code;
    if (code === "ESRCH") return false;
    return undefined;
  }
}

function tryTripleLock(path: string): TripleLock | undefined {
  let fd = -1;
  let created = false;
  let createdStats: Stats | undefined;
  let succeeded = false;
  try {
    fd = openSync(path, "wx", 0o600);
    created = true;
    createdStats = fstatSync(fd);
    if (!createdStats.isFile() || createdStats.isSymbolicLink()) return undefined;
    const token = randomBytes(TRIPLE_LOCK_TOKEN_BYTES).toString("hex");
    const encoded = Buffer.from(JSON.stringify({ pid: process.pid, token }), "utf8");
    if (encoded.byteLength > TRIPLE_LOCK_MAX_BYTES) return undefined;
    let offset = 0;
    while (offset < encoded.byteLength) {
      const written = writeSync(fd, encoded, offset, encoded.byteLength - offset);
      if (written <= 0) return undefined;
      offset += written;
    }
    try { fchmodSync(fd, 0o600); } catch { /* mode is best effort on Windows */ }
    const after = fstatSync(fd);
    const named = lstatSync(path);
    if (!after.isFile() || after.isSymbolicLink() || after.size !== encoded.byteLength ||
        !named.isFile() || named.isSymbolicLink() || !sameTripleIdentity(after, named)) return undefined;
    succeeded = true;
    return { path, token, stats: after };
  } catch {
    return undefined;
  } finally {
    if (fd >= 0) {
      try { closeSync(fd); } catch { /* best effort */ }
    }
    if (created && !succeeded && createdStats) {
      // Self-owned: this attempt's own just-created lock file. No litter.
      reclaimTriplePath(path, createdStats, true, (tombstonePath) => {
        const verify = lstatSync(tombstonePath);
        return verify.isFile() && !verify.isSymbolicLink() && sameTripleIdentity(createdStats!, verify);
      });
    }
  }
}

function releaseTripleLock(lock: TripleLock): boolean {
  const current = readTripleLock(lock.path);
  if (!current || current.metadata.pid !== process.pid || current.metadata.token !== lock.token) return false;
  if (differentTripleIdentity(lock.stats, current.stats)) return false;
  // Self-owned: this process's own lock, being released. No litter.
  return reclaimTriplePath(lock.path, current.stats, true, (tombstonePath) => {
    const verify = readTripleLock(tombstonePath);
    return verify !== undefined && verify.metadata.pid === process.pid && verify.metadata.token === lock.token &&
      sameTripleIdentity(lock.stats, verify.stats);
  });
}

/**
 * Move one canonical regular path to a unique same-directory tombstone, then
 * validate the moved inode. `unlinkOnSuccess` is an explicit, non-defaulted
 * choice at every call site, because the two policies are not
 * interchangeable and a default would silently re-merge them for whichever
 * caller forgets to think about it:
 *   - Self-owned artifacts — a lock or election guard this same operation
 *     just created, reclaimed, or is releasing — leave no litter on success.
 *     Nothing outside this operation ever needs to observe them, so pass
 *     `true`.
 *   - A foreign residual claim — a hard-link left behind by a *different*,
 *     already-dead reclaimer, reclaimed via `pruneDeadReclaimClaims` — must
 *     leave evidence that recovery happened. Pass `false` so the tombstone is
 *     preserved.
 * On every failure path the tombstone is preserved regardless of the flag —
 * a hostile same-user replacement after validation is indistinguishable
 * through Node's portable path API, so preservation is the only safe outcome
 * there. Preserved tombstones are non-blocking housekeeping evidence;
 * leftovers are swept later by `sweepReclaimTombstones`.
 */
function reclaimTriplePath(
  path: string,
  expected: Stats,
  unlinkOnSuccess: boolean,
  validateClaim: (tombstonePath: string) => boolean,
): boolean {
  if (!tripleIdentityKnown(expected)) return false;
  const tombstonePath = `${path}.reclaim.tombstone.${process.pid}.${randomBytes(TRIPLE_LOCK_TOKEN_BYTES).toString("hex")}`;
  try {
    const current = lstatSync(path);
    if (!current.isFile() || current.isSymbolicLink() || !sameTripleIdentity(expected, current)) return false;
    renameSync(path, tombstonePath);
    const movedStats = lstatSync(tombstonePath);
    if (!movedStats.isFile() || movedStats.isSymbolicLink() || !sameTripleIdentity(expected, movedStats) ||
        !validateClaim(tombstonePath)) return false;
    const verified = lstatSync(tombstonePath);
    if (!verified.isFile() || verified.isSymbolicLink() || !sameTripleIdentity(expected, verified) ||
        !validateClaim(tombstonePath)) return false;
    if (unlinkOnSuccess) {
      try { unlinkSync(tombstonePath); } catch { /* leftover swept later */ }
    }
    return true;
  } catch {
    return false;
  }
}

/**
 * Housekeeping for tombstones left behind by crashed or contested reclaims.
 * Only tombstone-marked entries older than `TOMBSTONE_SWEEP_MAX_AGE_MS` are
 * unlinked — a young tombstone may still be evidence of an in-flight reclaim —
 * and each run removes at most `TOMBSTONE_SWEEP_MAX_REMOVALS` so a hostile
 * flood cannot pin a writer in an unbounded loop. Never throws; returns the
 * number actually removed.
 */
export const TOMBSTONE_SWEEP_MAX_AGE_MS = 24 * 60 * 60 * 1000;
export const TOMBSTONE_SWEEP_MAX_REMOVALS = 100;

const RECLAIM_TOMBSTONE_MARKER_RE = /\.reclaim\.tombstone\./u;

export function sweepReclaimTombstones(dir: string, now = Date.now()): number {
  let removed = 0;
  try {
    for (const name of readdirSync(dir)) {
      if (removed >= TOMBSTONE_SWEEP_MAX_REMOVALS) break;
      if (!RECLAIM_TOMBSTONE_MARKER_RE.test(name)) continue;
      const tombstonePath = join(dir, name);
      try {
        const stats = statSync(tombstonePath);
        if (!stats.isFile()) continue;
        if (now - stats.mtimeMs <= TOMBSTONE_SWEEP_MAX_AGE_MS) continue;
        unlinkSync(tombstonePath);
        removed++;
      } catch {
        // A concurrent sweep, removal, or replacement is a conservative no-op.
      }
    }
  } catch {
    // An unreadable or missing directory means nothing to sweep.
  }
  return removed;
}

export function countReclaimTombstones(dir: string): number {
  try {
    return readdirSync(dir).filter((name) => RECLAIM_TOMBSTONE_MARKER_RE.test(name)).length;
  } catch {
    return 0;
  }
}

let tombstoneSweepDone = false;

/**
 * A deterministic regular sidecar elects one reclaimer before primary
 * recovery. Legacy hard-link claims are housekeeping only, never a
 * correctness dependency. The sidecar is metadata-validated and fail-closed
 * for live/unknown owners.
 */
function tryTripleReclaimElection(path: string): TripleReclaimElection | undefined {
  const electionPath = `${path}.reclaim.guard`;
  let fd = -1;
  let token: string | undefined;
  let createdStats: Stats | undefined;
  let created = false;
  let succeeded = false;
  try {
    token = randomBytes(TRIPLE_LOCK_TOKEN_BYTES).toString("hex");
    fd = openSync(electionPath, "wx", 0o600);
    created = true;
    createdStats = fstatSync(fd);
    if (!createdStats.isFile() || createdStats.isSymbolicLink()) return undefined;
    const encoded = Buffer.from(JSON.stringify({ pid: process.pid, token }), "utf8");
    if (encoded.byteLength > TRIPLE_LOCK_MAX_BYTES) return undefined;
    let offset = 0;
    while (offset < encoded.byteLength) {
      const written = writeSync(fd, encoded, offset, encoded.byteLength - offset);
      if (written <= 0) return undefined;
      offset += written;
    }
    try { fchmodSync(fd, 0o600); } catch { /* mode is best effort on Windows */ }
    const after = fstatSync(fd);
    const named = lstatSync(electionPath);
    if (!after.isFile() || after.isSymbolicLink() || after.size !== encoded.byteLength ||
        !named.isFile() || named.isSymbolicLink() || !sameTripleIdentity(after, named)) return undefined;
    succeeded = true;
    return { path: electionPath, token, stats: after };
  } catch {
    // Existing guard: only a definitely dead, metadata-valid owner may be
    // reclaimed. Symlinks, unknown files, live owners, and unknown owners stay.
    const current = readTripleLock(electionPath);
    if (current && tripleOwnerAlive(current.metadata.pid) === false) {
      // Self-owned housekeeping: the election guard sidecar, not a residual
      // claim seen by other processes. No litter.
      reclaimTriplePath(electionPath, current.stats, true, (claimPath) => {
        const verify = readTripleLock(claimPath);
        return verify !== undefined && verify.metadata.pid === current.metadata.pid &&
          verify.metadata.token === current.metadata.token && sameTripleIdentity(current.stats, verify.stats) &&
          tripleOwnerAlive(verify.metadata.pid) === false;
      });
    } else {
      // A reclaimer can crash after creating the guard but before writing
      // metadata. Recover only an old regular empty/torn guard; unknown files
      // and symlinks remain fail-closed.
      try {
        const now = Date.now();
        const stale = staleEmptyTripleLock(electionPath, now) ?? staleMalformedTripleLock(electionPath, now);
        if (stale !== undefined) {
          reclaimTriplePath(electionPath, stale, true, (claimPath) => {
            const confirmedStale = staleEmptyTripleLock(claimPath, Date.now()) ?? staleMalformedTripleLock(claimPath, Date.now());
            return confirmedStale !== undefined && sameTripleIdentity(stale, confirmedStale);
          });
        }
      } catch {
        // A concurrent replacement or removal is a conservative no-op.
      }
    }
    return undefined;
  } finally {
    if (fd >= 0) {
      try { closeSync(fd); } catch { /* best effort */ }
    }
    if (created && !succeeded && createdStats) {
      // Self-owned: this attempt's own just-created guard file. No litter.
      reclaimTriplePath(electionPath, createdStats, true, (claimPath) => {
        const verify = lstatSync(claimPath);
        return verify.isFile() && !verify.isSymbolicLink() && sameTripleIdentity(createdStats!, verify);
      });
    }
  }
}

function releaseTripleReclaimElection(election: TripleReclaimElection): void {
  // Self-owned: this process's own election guard, being released. No litter.
  reclaimTriplePath(election.path, election.stats, true, (claimPath) => {
    const current = readTripleLock(claimPath);
    return current !== undefined && current.metadata.pid === process.pid && current.metadata.token === election.token &&
      sameTripleIdentity(election.stats, current.stats);
  });
}

interface TripleLockTicket {
  path: string;
  name: string;
}

/**
 * Arrival-order tickets are an advisory fairness gate ahead of canonical lock
 * attempts. Mutual exclusion never depends on them: on any ticket failure,
 * unreadable directory, stale entry, or unverifiable owner, waiters degrade to
 * plain lock contention, which stays safe but loses fairness. Without this
 * gate, many waiters polling the canonical lock can starve the current owner
 * of CPU and I/O on small hosts until every waiter exhausts the shared
 * deadline.
 */
function createTripleLockTicket(path: string): TripleLockTicket | undefined {
  for (let attempt = 0; attempt < 8; attempt++) {
    const name = `${basename(path)}.ticket.${String(Date.now() + attempt).padStart(15, "0")}.${process.pid}`;
    const ticketPath = join(dirname(path), name);
    let fd = -1;
    try {
      fd = openSync(ticketPath, "wx", 0o600);
      return { path: ticketPath, name };
    } catch {
      // A same-millisecond collision retries with a bumped stamp.
    } finally {
      if (fd >= 0) {
        try { closeSync(fd); } catch { /* best effort */ }
      }
    }
  }
  return undefined;
}

function removeTripleLockTicket(ticket: TripleLockTicket | undefined): void {
  if (ticket === undefined) return;
  try { unlinkSync(ticket.path); } catch { /* best effort */ }
}

interface TripleLockQueueView {
  head: string;
  position: number;
}

/**
 * The queue head is the earliest live ticket; `position` counts live tickets
 * ahead of this waiter. Tickets older than the stale bound are ignored because
 * a PID may have been reused since the writer crashed; verifiably dead owners
 * are swept, unknown owners never block.
 */
function tripleLockTicketQueue(path: string, ticket: TripleLockTicket, now = Date.now()): TripleLockQueueView {
  const directory = dirname(path);
  const prefix = `${basename(path)}.ticket.`;
  let names: string[];
  try {
    names = readdirSync(directory);
  } catch {
    return { head: ticket.name, position: 0 };
  }
  const entries: Array<{ name: string; ms: number; pid: number }> = [];
  for (const name of names) {
    if (!name.startsWith(prefix)) continue;
    const match = /^(\d{1,15})\.([1-9][0-9]{0,9})$/u.exec(name.slice(prefix.length));
    if (!match) continue;
    const ms = Number(match[1]);
    const pid = Number(match[2]);
    if (!Number.isSafeInteger(ms) || !Number.isSafeInteger(pid)) continue;
    entries.push({ name, ms, pid });
  }
  entries.sort((left, right) => left.ms - right.ms || left.pid - right.pid || (left.name < right.name ? -1 : 1));
  let head: string | undefined;
  let position = 0;
  for (const entry of entries) {
    if (entry.name === ticket.name) return { head: head ?? ticket.name, position };
    if (now - entry.ms > TRIPLE_LOCK_TICKET_STALE_MS) continue;
    if (entry.pid !== process.pid) {
      const alive = tripleOwnerAlive(entry.pid);
      if (alive === false) {
        try { unlinkSync(join(directory, entry.name)); } catch { /* best effort */ }
        continue;
      }
      if (alive !== true) continue;
    }
    head ??= entry.name;
    position++;
  }
  return { head: ticket.name, position: 0 };
}

type TripleLockDeadlineMode = "progress" | "absolute";

function acquireTripleLock(
  paths: RockyPaths,
  lockWaitMs: number,
  deadlineMode: TripleLockDeadlineMode,
  monotonicNow: () => number,
): TripleLock {
  if (deadlineMode === "absolute" && !(lockWaitMs > 0)) {
    throw new Error("Rocky triple lock is busy");
  }
  const path = `${paths.memory}${TRIPLE_LOCK_SUFFIX}`;
  const wallStarted = Date.now();
  const monotonicStarted = monotonicNow();
  const ticket = createTripleLockTicket(path);
  try {
    return acquireTripleLockQueued(path, ticket, wallStarted, monotonicStarted, lockWaitMs, deadlineMode, monotonicNow);
  } finally {
    removeTripleLockTicket(ticket);
  }
}

function tripleLockPathIdentity(path: string): string {
  try {
    const stats = lstatSync(path);
    return `${stats.dev}:${stats.ino}:${stats.isSymbolicLink() ? "link" : "file"}`;
  } catch (error) {
    return (error as NodeJS.ErrnoException).code === "ENOENT" ? "absent" : "unknown";
  }
}

function acquireTripleLockQueued(
  path: string,
  ticket: TripleLockTicket | undefined,
  started: number,
  startedMonotonic: number,
  lockWaitMs: number,
  deadlineMode: TripleLockDeadlineMode,
  monotonicNow: () => number,
): TripleLock {
  let wallStarted = started;
  let monotonicStarted = startedMonotonic;
  const absoluteDeadline = startedMonotonic + lockWaitMs;
  const remainingWaitMs = (): number => {
    if (deadlineMode === "absolute") {
      return absoluteDeadline - monotonicNow();
    }
    return Math.min(
      lockWaitMs - (Date.now() - wallStarted),
      lockWaitMs - (monotonicNow() - monotonicStarted),
    );
  };
  const signal = new Int32Array(new SharedArrayBuffer(4));
  const initialWaitMs = 5 + (process.pid % 7);
  let waitMs = initialWaitMs;
  let observedOwner: string | undefined;
  let observedHead: string | undefined;
  let observedIdentity: string | undefined;
  let deferReference = monotonicNow();
  for (;;) {
    if (deadlineMode === "absolute" && !(remainingWaitMs() > 0)) {
      throw new Error("Rocky triple lock is busy");
    }
    // In progress mode, the deadline bounds time WITHOUT progress, not time in
    // queue: a stuck or starved lock still fails in lockWaitMs, while honest
    // ownership turnover among queued writers must never convert into spurious
    // busy errors just because the queue is long. In absolute mode, the
    // monotonic deadline never resets.
    const identity = tripleLockPathIdentity(path);
    if (observedIdentity !== undefined && observedIdentity !== identity) {
      if (deadlineMode === "progress") {
        wallStarted = Date.now();
        monotonicStarted = monotonicNow();
      }
      deferReference = monotonicNow();
    }
    observedIdentity = identity;
    if (ticket !== undefined) {
      const queue = tripleLockTicketQueue(path, ticket);
      if (queue.head !== ticket.name) {
        // A waiting non-head leaves the canonical lock alone so the owner
        // keeps its CPU and I/O; polling coarsens with queue position. If the
        // lock stays absent too long the head is stalled, and this waiter
        // falls through to plain contention rather than queueing forever.
        if (observedHead !== queue.head) {
          observedHead = queue.head;
          waitMs = initialWaitMs;
          deferReference = monotonicNow();
        }
        if (identity !== "absent") deferReference = monotonicNow();
        const stalled = monotonicNow() - deferReference > TRIPLE_LOCK_HEAD_STALL_MS;
        if (!stalled) {
          const nonHeadRemaining = remainingWaitMs();
          if (!(nonHeadRemaining > 0)) {
            throw new Error("Rocky triple lock is busy");
          }
          const nonHeadCap = Math.min(250, 25 + queue.position * 5);
          Atomics.wait(signal, 0, 0, Math.min(waitMs, nonHeadRemaining));
          waitMs = Math.min(waitMs + 5, nonHeadCap);
          continue;
        }
      } else if (observedHead !== ticket.name) {
        observedHead = ticket.name;
        waitMs = Math.min(waitMs, initialWaitMs);
      }
    }
    if (deadlineMode === "absolute" && !(remainingWaitMs() > 0)) {
      throw new Error("Rocky triple lock is busy");
    }
    const lock = tryTripleLock(path);
    if (lock) {
      return lock;
    }
    const current = readTripleLock(path);
    if (current) {
      const owner = `${current.metadata.pid}:${current.metadata.token}`;
      if (observedOwner !== undefined && observedOwner !== owner) waitMs = initialWaitMs;
      observedOwner = owner;
      const alive = tripleOwnerAlive(current.metadata.pid);
      if (alive === undefined) throw new Error("Rocky triple lock owner cannot be verified");
      if (!alive) {
        const reclaimed = reclaimTripleLock(path, current.stats, (claimPath) => {
          const verify = readTripleLock(claimPath);
          return verify !== undefined && verify.metadata.pid === current.metadata.pid &&
            verify.metadata.token === current.metadata.token && sameTripleIdentity(current.stats, verify.stats) &&
            tripleOwnerAlive(verify.metadata.pid) === false;
        });
        if (reclaimed) continue;
      }
    } else {
      const now = Date.now();
      const staleEmpty = staleEmptyTripleLock(path, now);
      if (staleEmpty && reclaimTripleLock(path, staleEmpty, (claimPath) => {
        const verify = staleEmptyTripleLock(claimPath, now);
        return verify !== undefined && sameTripleIdentity(staleEmpty, verify);
      })) continue;

      const staleMalformed = staleMalformedTripleLock(path, now);
      if (staleMalformed && reclaimTripleLock(path, staleMalformed, (claimPath) => {
        const verify = staleMalformedTripleLock(claimPath, now);
        return verify !== undefined && sameTripleIdentity(staleMalformed, verify);
      })) continue;

      let pathAbsent = false;
      try {
        if (lstatSync(path).isSymbolicLink()) throw new Error("Rocky triple lock target is unsafe");
      } catch (error) {
        if ((error as NodeJS.ErrnoException).code === "ENOENT") pathAbsent = true;
        else throw error;
      }
      if (pathAbsent) {
        observedOwner = undefined;
        waitMs = initialWaitMs;
      }
    }
    const remaining = remainingWaitMs();
    if (!(remaining > 0)) {
      throw new Error("Rocky triple lock is busy");
    }
    Atomics.wait(signal, 0, 0, Math.min(waitMs, remaining));
    waitMs = Math.min(waitMs + 5, 50);
  }
}

/** A bounded, stable read of an old non-empty lock whose metadata is torn. */
function staleMalformedTripleLock(path: string, now = Date.now()): Stats | undefined {
  let fd = -1;
  try {
    const initial = lstatSync(path);
    if (!initial.isFile() || initial.isSymbolicLink() || initial.size === 0 || initial.size > TRIPLE_LOCK_MAX_BYTES ||
        !Number.isFinite(initial.mtimeMs) || now - initial.mtimeMs < TRIPLE_LOCK_STALE_MS) return undefined;
    fd = openSync(path, lockReadFlags());
    const opened = fstatSync(fd);
    if (!opened.isFile() || opened.isSymbolicLink() || opened.size === 0 || opened.size > TRIPLE_LOCK_MAX_BYTES ||
        differentTripleIdentity(initial, opened)) return undefined;
    const bytes = Buffer.alloc(TRIPLE_LOCK_MAX_BYTES + 1);
    const count = readSync(fd, bytes, 0, bytes.length, 0);
    const after = fstatSync(fd);
    if (count !== after.size || after.size === 0 || after.size > TRIPLE_LOCK_MAX_BYTES ||
        differentTripleIdentity(opened, after) || !Number.isFinite(after.mtimeMs) ||
        now - after.mtimeMs < TRIPLE_LOCK_STALE_MS) return undefined;
    return parseTripleLockMetadata(bytes.subarray(0, count)) === undefined ? after : undefined;
  } catch {
    return undefined;
  } finally {
    if (fd >= 0) {
      try { closeSync(fd); } catch { /* best effort */ }
    }
  }
}

/** Reclaim a dead/stale primary while one guard owns the election. */
function reclaimTripleLock(
  path: string,
  expected: Stats,
  validateClaim: (tombstonePath: string) => boolean,
): boolean {
  if (!tripleIdentityKnown(expected)) return false;
  const election = tryTripleReclaimElection(path);
  if (election === undefined) return false;
  try {
    // Revalidate guard ownership immediately before moving primary. A delayed
    // observer that finds a replacement guard aborts and preserves evidence.
    const verifiedElection = readTripleLock(election.path);
    if (!verifiedElection || verifiedElection.metadata.pid !== process.pid ||
        verifiedElection.metadata.token !== election.token ||
        differentTripleIdentity(election.stats, verifiedElection.stats)) return false;
    // Self-owned: the primary lock is being reclaimed into this process's
    // own ownership right now. No litter.
    return reclaimTriplePath(path, expected, true, validateClaim);
  } finally {
    releaseTripleReclaimElection(election);
  }
}

/** Move only hard-link claims whose owning reclaimer is definitely dead. */
function pruneDeadReclaimClaims(path: string, expected?: Stats): void {
  const directory = dirname(path);
  const prefix = `${basename(path)}.reclaim.`;
  const started = performance.now();
  let directoryHandle: ReturnType<typeof opendirSync> | undefined;
  try {
    // `opendirSync` plus one-entry reads avoids materializing an arbitrary
    // directory listing. The batch cap is deliberate: claim cleanup may be
    // incomplete, but memory mutation must stay bounded and safe.
    directoryHandle = opendirSync(directory, { bufferSize: 1 });
  } catch {
    return;
  }
  try {
    for (let examined = 0; examined < RECLAIM_CLAIM_SCAN_MAX_ENTRIES; examined++) {
      if (performance.now() - started >= RECLAIM_CLAIM_SCAN_MAX_MS) break;
      let entry;
      try {
        entry = directoryHandle.readSync();
      } catch {
        break;
      }
      if (entry === null) break;
      const name = entry.name;
      if (!name.startsWith(prefix)) continue;
      const match = /^(\d+)\.([a-f0-9]{32})$/u.exec(name.slice(prefix.length));
      if (!match) continue;
      const pid = Number(match[1]);
      if (!Number.isSafeInteger(pid) || pid <= 0 || tripleOwnerAlive(pid) !== false) continue;
      const claimPath = join(directory, name);
      try {
        const claim = lstatSync(claimPath);
        if (!claim.isFile() || claim.isSymbolicLink() || !tripleIdentityKnown(claim)) continue;
        if (expected !== undefined && !sameTripleIdentity(expected, claim)) continue;
        // A primary-less non-empty claim has no inode to compare against.
        // Require its immutable lock metadata to parse and its original owner
        // to be definitely dead, so a regular file merely wearing a claim-
        // shaped name remains untouched.  Zero-byte claims are the deliberate
        // stale-empty-lock recovery case, which has no metadata to parse.
        const metadata = readTripleLock(claimPath);
        if (metadata !== undefined) {
          if (tripleOwnerAlive(metadata.metadata.pid) !== false) continue;
        } else if (expected === undefined && claim.size !== 0) {
          continue;
        }

        let primary: Stats | undefined;
        try {
          primary = lstatSync(path);
          if (!primary.isFile() || primary.isSymbolicLink() || !tripleIdentityKnown(primary)) continue;
        } catch (error) {
          if ((error as NodeJS.ErrnoException).code !== "ENOENT") continue;
        }
        // A claim that still names the current primary lock is not orphaned.
        // When reclaiming a known stale primary (`expected`), that same inode
        // is precisely the claim we may prune; otherwise only an absent or
        // replaced primary permits cleanup.
        if (primary !== undefined && sameTripleIdentity(primary, claim) && expected === undefined) continue;

        // Revalidate the claim immediately before moving it. This claim is
        // foreign residual evidence — a hard-link left by a different,
        // already-dead reclaimer, not something this operation owns — so
        // unlike the self-owned reclaim/release/election-guard paths above,
        // its tombstone is preserved on success (unlinkOnSuccess: false
        // below), never unlinked by this housekeeping. Residual tombstones
        // are safe evidence for a later bounded/manual sweep.
        const verifiedClaim = lstatSync(claimPath);
        if (!verifiedClaim.isFile() || verifiedClaim.isSymbolicLink() ||
            !sameTripleIdentity(claim, verifiedClaim)) continue;
        if (primary !== undefined) {
          const verifiedPrimary = lstatSync(path);
          if (!verifiedPrimary.isFile() || verifiedPrimary.isSymbolicLink() ||
              !tripleIdentityKnown(verifiedPrimary)) continue;
          if (expected !== undefined && !sameTripleIdentity(expected, verifiedPrimary)) continue;
          if (expected === undefined && sameTripleIdentity(verifiedPrimary, verifiedClaim)) continue;
        } else {
          try {
            lstatSync(path);
            continue;
          } catch (error) {
            if ((error as NodeJS.ErrnoException).code !== "ENOENT") continue;
          }
        }
        // Do not begin another destructive operation once the cooperative
        // budget has elapsed. A syscall already in progress cannot be stopped
        // by Node; this check bounds all work that follows the syscall.
        if (performance.now() - started >= RECLAIM_CLAIM_SCAN_MAX_MS) continue;
        reclaimTriplePath(claimPath, verifiedClaim, false, (tombstonePath) => {
          const verify = readTripleLock(tombstonePath);
          if (verify !== undefined) return tripleOwnerAlive(verify.metadata.pid) === false;
          const stale = lstatSync(tombstonePath);
          return stale.isFile() && !stale.isSymbolicLink() && stale.size === 0;
        });
      } catch {
        // A concurrent sweep or namespace change is a conservative no-op.
      }
      if (performance.now() - started >= RECLAIM_CLAIM_SCAN_MAX_MS) break;
    }
  } finally {
    try { directoryHandle.closeSync(); } catch { /* best effort */ }
  }
}

/**
 * One cooperative critical section for every mutation of a memory file.
 * `records` is loaded only after ownership is established; `reload()` keeps
 * multi-step decisions (fix append then pending reconciliation) on that same
 * owned state. The historical `.triple.lock` name is retained so interrupted
 * v0.5 writers remain recoverable after upgrade.
 */
export interface MemoryTransaction {
  readonly paths: RockyPaths;
  /** One in-lock wall-clock reference for loader, links, and reconciliation. */
  readonly now: number;
  readonly records: readonly MemoryRecord[];
  /** False when the loader could not prove the snapshot complete. */
  readonly complete: boolean;
  readonly coverage: MemoryCoverage;
  append(record: MemoryRecord): void;
  reload(): readonly MemoryRecord[];
  /** Reload and require `windowCovered(coverage, now, windowMs)` for link/pending reconciliation. */
  reloadWindow(windowMs: number): readonly MemoryRecord[];
  /** True only when this append can still be reloaded as a complete snapshot. */
  canAppendComplete(records: readonly MemoryRecord[]): boolean;
  /** True when fix attribution can append under complete or window-covered tail coverage. */
  canAppendLinked(records: readonly MemoryRecord[], windowMs: number): boolean;
}

export interface MemoryTransactionOptions {
  now?: number;
  /**
   * When set, enforces an absolute monotonic lock-wait deadline (never reset by
   * ownership turnover). When omitted, keeps the default 5 s progress-based wait.
   */
  lockWaitMs?: number;
  /** Injectable monotonic clock for deterministic lock-deadline tests. */
  monotonicNow?: () => number;
}

export function withMemoryTransaction<T>(
  operation: (transaction: MemoryTransaction) => T,
  paths: RockyPaths = resolveRockyPaths(),
  options: MemoryTransactionOptions = {},
): T {
  ensureDir(paths.home);
  if (!tombstoneSweepDone) {
    // Tombstones are only created on this writer path, so one best-effort
    // sweep per process here covers every producer without touching the CLI
    // entry or read-only commands.
    tombstoneSweepDone = true;
    sweepReclaimTombstones(dirname(paths.memory));
  }
  const monotonicNow = options.monotonicNow ?? (() => performance.now());
  const lock = options.lockWaitMs === undefined
    ? acquireTripleLock(paths, TRIPLE_LOCK_WAIT_MS, "progress", monotonicNow)
    : acquireTripleLock(paths, options.lockWaitMs, "absolute", monotonicNow);
  const now = options.now ?? Date.now();
  const initial = loadMemoryChecked(paths.memory, now);
  let records = initial.records;
  let complete = initial.complete;
  let coverage = initial.coverage;
  let bytesTotal = initial.coverage.bytesTotal;
  // Writer-side sidecar tracking: file offsets parallel to `records`, seeded
  // from the initial pure load. Appends only ever add at the tail under the
  // triple lock, so old offsets stay valid. Undefined means untrackable: skip
  // maintenance rather than publish a prefix as complete.
  const seededOffsets = getMemoryRecordOffsets(initial.records);
  let allOffsets: number[] | undefined = seededOffsets === undefined
    ? (initial.records.length === 0 ? [] : undefined)
    : [...seededOffsets];
  let appendedCount = 0;
  let sinceReload = 0;
  const noteAppendedOffset = (offset: number): void => {
    if (allOffsets === undefined) return;
    if (!Number.isSafeInteger(offset) || offset < 0) {
      allOffsets = undefined;
      return;
    }
    allOffsets.push(offset);
  };
  const maintainSidecar = (): void => {
    try {
      if (appendedCount === 0 || allOffsets === undefined) return;
      if (!initial.complete || !complete) return;
      const maxRecords = maxSupportedMemoryRecords();
      if (records.length > maxRecords) return;
      let post: Stats;
      try {
        post = statSync(paths.memory);
      } catch {
        return;
      }
      if (!post.isFile() || post.size > MAX_MEMORY_FILE_BYTES) return;
      if (allOffsets.length !== records.length) return;
      const rows: MemoryIndexRow[] = [];
      let hasLegacy = false;
      for (let index = 0; index < records.length; index += 1) {
        const record = records[index]!;
        if (record.kind !== "failure") continue;
        if (record.fingerprintV !== 2 || !/^[0-9a-f]{16}$/u.test(record.fingerprint)) hasLegacy = true;
        const offset = allOffsets[index] ?? -1;
        if (!Number.isSafeInteger(offset) || offset < 0) continue;
        rows.push({
          fp: record.fingerprint,
          offset,
          id: record.id,
          ts: record.ts,
          hasFix: record.resolvedBy !== undefined,
        });
      }
      let bigStats: BigIntStats;
      try {
        bigStats = lstatSync(paths.memory, { bigint: true });
      } catch {
        return;
      }
      writeSidecarBestEffort(paths.memory, bigStats, rows, {
        version: MEMORY_FORMAT_VERSION,
        fpVersion: FINGERPRINT_ALGORITHM_VERSION,
        scanned: coverage.scanned + sinceReload,
        skipped: coverage.skipped,
        complete: true,
        hasLegacy,
        maxBytes: MAX_MEMORY_FILE_BYTES,
        maxRecords,
      });
    } catch { /* advisory only; never fails the transaction */ }
  };
  const applyReloaded = (loaded: MemoryLoadResult): readonly MemoryRecord[] => {
    records = loaded.records;
    complete = loaded.complete;
    coverage = loaded.coverage;
    sinceReload = 0;
    bytesTotal = loaded.coverage.bytesTotal;
    const fresh = getMemoryRecordOffsets(loaded.records);
    allOffsets = fresh === undefined ? (loaded.records.length === 0 ? [] : undefined) : [...fresh];
    return records;
  };
  const transaction: MemoryTransaction = {
    paths,
    now,
    get records() { return records; },
    get complete() { return complete; },
    get coverage() { return coverage; },
    append(record) {
      const appended = appendUnlocked(record, paths);
      sinceReload += 1;
      records = [...records, record];
      appendedCount += 1;
      bytesTotal = bytesTotal > Number.MAX_SAFE_INTEGER - appended.bytesWritten
        ? Number.MAX_SAFE_INTEGER
        : bytesTotal + appended.bytesWritten;
      noteAppendedOffset(appended.offset);
    },
    reload() {
      const loaded = loadMemoryChecked(paths.memory, now);
      if (!loaded.complete) throw new Error("Rocky memory reload is incomplete");
      return applyReloaded(loaded);
    },
    reloadWindow(windowMs) {
      const loaded = loadMemoryChecked(paths.memory, now);
      if (!windowCovered(loaded.coverage, now, windowMs)) {
        throw new Error("Rocky memory reload does not cover link window");
      }
      return applyReloaded(loaded);
    },
    canAppendComplete(nextRecords) {
      if (!complete || !isCompleteMemoryCoverage(coverage)) return false;
      if (records.length + nextRecords.length > maxSupportedMemoryRecords()) return false;
      const addedBytes = nextRecords.reduce((total, record) => {
        const encoded = Buffer.byteLength(`${JSON.stringify(record)}\n`, "utf8");
        return total > Number.MAX_SAFE_INTEGER - encoded ? Number.MAX_SAFE_INTEGER : total + encoded;
      }, 0);
      if (bytesTotal > MAX_MEMORY_FILE_BYTES) return false;
      const remaining = MAX_MEMORY_FILE_BYTES - bytesTotal;
      if (addedBytes > remaining) return false;
      if (nextRecords.length > 0 && bytesTotal > 0 && addedBytes === remaining) {
        return !memoryNeedsLeadingNewline(paths.memory);
      }
      return true;
    },
    canAppendLinked(nextRecords, windowMs) {
      return transaction.canAppendComplete(nextRecords) || windowCovered(coverage, now, windowMs);
    },
  };
  try {
    const result = operation(transaction);
    maintainSidecar();
    return result;
  } finally {
    if (releaseTripleLock(lock)) {
      // Sweep legacy claims only after the canonical lock is verified absent.
      // Recovery never depends on finding or deleting one.
      pruneDeadReclaimClaims(lock.path);
    }
  }
}

export function recordFailure(rawCmd: string, exitCode: number, stderr: string, agent?: AgentStamp): FailureRecord {
  if (!Number.isSafeInteger(exitCode)) throw new RangeError("exitCode must be a safe integer");
  const cmd = boundCommand(rawCmd);
  const identity = commandIdentity(cmd);
  const ts = Date.now();
  const rec: FailureRecord = {
    kind: "failure", id: randomUUID(), ts, cwd: process.cwd(), cmd, exitCode,
    fingerprint: fingerprint(stderr, cmd, exitCode), fingerprintV: FINGERPRINT_ALGORITHM_VERSION,
    signature: signatureLines(stderr), excerpt: failureExcerpt(stderr),
    ...(agent === undefined ? {} : { agent }),
    commandIdentity: identity.value, identityV: identity.version, identityReliable: identity.reliable, platform: process.platform,
  };
  withMemoryTransaction((transaction) => {
    transaction.append(rec);
    touchPendingUnlocked(transaction.paths);
  }, resolveRockyPaths(), { now: ts });
  return rec;
}

export function recordWatchFailure(rawCmd: string, exitCode: number, stderr: string, cwd = process.cwd()): FailureRecord {
  if (!Number.isSafeInteger(exitCode)) throw new RangeError("exitCode must be a safe integer");
  const cmd = boundCommand(rawCmd);
  const identity = commandIdentity(cmd);
  const ts = Date.now();
  const rec: FailureRecord = {
    kind: "failure", id: randomUUID(), ts, cwd, cmd, exitCode,
    fingerprint: fingerprint(stderr, cmd, exitCode), fingerprintV: FINGERPRINT_ALGORITHM_VERSION,
    signature: signatureLines(stderr), excerpt: failureExcerpt(stderr), origin: "watch",
    commandIdentity: identity.value, identityV: identity.version, identityReliable: identity.reliable, platform: process.platform,
  };
  withMemoryTransaction((transaction) => {
    transaction.append(rec);
    touchPendingUnlocked(transaction.paths);
  }, resolveRockyPaths(), { now: ts });
  return rec;
}

export interface AgentFailureInput {
  cmd: string;
  exitCode: number;
  body: string;
  cwd: string;
  agent: AgentStamp;
}

export type AgentFailureResult<N> =
  | { status: "written"; record: FailureRecord; observed: N }
  | { status: "skipped"; reason: "hook-duplicate" | "coverage" };

export const HOOK_DUPLICATE_WINDOW_MS = 5_000;

export function recordAgentFailure<N>(
  input: AgentFailureInput,
  options: {
    lockWaitMs: number;
    now?: number;
    monotonicNow?: () => number;
    observe: (snapshot: { records: readonly MemoryRecord[]; coverage: MemoryCoverage; fingerprint: string }) => N;
  },
): AgentFailureResult<N> {
  if (!Number.isSafeInteger(input.exitCode)) throw new RangeError("exitCode must be a safe integer");
  const cmd = boundCommand(input.cmd);
  const identity = commandIdentity(cmd);
  const ts = options.now ?? Date.now();
  const rec: FailureRecord = {
    kind: "failure", id: randomUUID(), ts, cwd: input.cwd, cmd, exitCode: input.exitCode,
    fingerprint: fingerprint(input.body, cmd, input.exitCode), fingerprintV: FINGERPRINT_ALGORITHM_VERSION,
    signature: signatureLines(input.body), excerpt: failureExcerpt(input.body), origin: "agent",
    agent: input.agent,
    commandIdentity: identity.value, identityV: identity.version, identityReliable: identity.reliable, platform: process.platform,
  };
  return withMemoryTransaction<AgentFailureResult<N>>((transaction) => {
    if (!windowCovered(transaction.coverage, ts, HOOK_DUPLICATE_WINDOW_MS)) {
      return { status: "skipped", reason: "coverage" };
    }
    if (identity.reliable) {
      const minTs = ts - HOOK_DUPLICATE_WINDOW_MS;
      const maxTs = ts + HOOK_DUPLICATE_WINDOW_MS;
      const duplicate = transaction.records.some((record) => {
        if (record.kind !== "failure" || record.origin !== "hook") return false;
        if (record.ts < minTs || record.ts > maxTs) return false;
        if (!sameCwd(record.cwd, input.cwd, process.platform)) return false;
        const existing = record.commandIdentity !== undefined && record.identityReliable !== undefined
          ? { value: record.commandIdentity, reliable: record.identityReliable }
          : commandIdentity(record.cmd, { platform: record.platform ?? process.platform });
        return existing.reliable && existing.value === identity.value;
      });
      if (duplicate) return { status: "skipped", reason: "hook-duplicate" };
    }
    const observed = options.observe({
      records: transaction.records,
      coverage: transaction.coverage,
      fingerprint: rec.fingerprint,
    });
    transaction.append(rec);
    touchPendingUnlocked(transaction.paths);
    return { status: "written", record: rec, observed };
  }, resolveRockyPaths(), { now: ts, lockWaitMs: options.lockWaitMs, monotonicNow: options.monotonicNow });
}

/**
 * One success does not meaningfully fix thousands of failures, and a record
 * past `MAX_MEMORY_LINE_BYTES` is skipped by every later read — so it would be
 * written, counted as remembered, and then silently lost forever. Measured: at
 * ~9 400 linked failures the single fix line passed 1 MB, `recordFix` still
 * reported the fix as remembered, while `stats` reported "0 have fix".
 * Keep the newest links, and shrink until the line actually fits.
 */
export const MAX_FIX_LINKS = 200;

interface WrittenFixRecords {
  fix?: FixRecord;
  association?: AssociationRecord;
}

function alreadyAssociatedFailureIds(
  records: readonly MemoryRecord[],
  storedCmd: string,
  identity: ReturnType<typeof commandIdentity>,
  cwd: string,
  now: number,
  windowMs: number,
  agent?: AgentStamp,
): Set<string> {
  const cutoff = now - windowMs;
  const covered = new Set<string>();
  for (const record of records) {
    if (record.kind !== "association" || record.ts < cutoff || record.ts > now) continue;
    if (!sameCwd(record.cwd, cwd, process.platform)) continue;
    if (differentAgentSession(record.agent, agent)) continue;
    const sameCmd = record.cmd === storedCmd || (
      identity.reliable
      && record.identityReliable === true
      && record.commandIdentity === identity.value
    );
    if (!sameCmd) continue;
    for (const id of record.candidateFailureIds) covered.add(id);
  }
  return covered;
}

function appendFixRecordsUnlocked(
  transaction: MemoryTransaction,
  cmd: string,
  links: readonly UnresolvedLink[],
  cwd: string,
  now: number,
  windowMs: number,
  dedupeAssociations: boolean,
  agent?: AgentStamp,
): WrittenFixRecords {
  // Fix attribution proves absence/resolution across the link window. A
  // skipped, raced, or insufficiently deep tail read may still accept new
  // failure/note evidence, but must not append a FixRecord.
  if (!windowCovered(transaction.coverage, now, windowMs)) return {};
  // Storage only: `links` were already matched on the raw command by the
  // caller. Redacting on the matching side would make `deploy "ghp_A"` and
  // `deploy "ghp_B"` the same command. Here the record gets the same bounded,
  // redacted form and identity that `recordFailure` stores.
  const storedCmd = boundCommand(cmd);
  const identity = commandIdentity(storedCmd);
  const chosen = links.slice(-MAX_FIX_LINKS);
  const confirmed = chosen.filter((link) => link.confidence === "confirmed");
  const rawPossible = chosen.filter((link) => link.confidence === "possible");
  const covered = dedupeAssociations && rawPossible.length > 0
    ? alreadyAssociatedFailureIds(transaction.records, storedCmd, identity, cwd, now, windowMs, agent)
    : undefined;
  const possible = covered === undefined
    ? rawPossible
    : rawPossible.filter((link) => !covered.has(link.failure.id));
  const metadata = {
    ts: now, cwd, cmd: storedCmd,
    ...(agent === undefined ? {} : { agent }),
    commandIdentity: identity.value, identityV: identity.version, identityReliable: identity.reliable, platform: process.platform,
  } as const;

  let fix: FixRecord | undefined;
  if (confirmed.length > 0) {
    let selected = confirmed;
    const buildFix = (): FixRecord => ({
      kind: "fix", id: randomUUID(), ...metadata,
      failureIds: selected.map((link) => link.failure.id),
      links: selected.map((link) => ({ id: link.failure.id, basis: "identity", confidence: "confirmed" })),
    });
    fix = buildFix();
    while (selected.length > 1 && Buffer.byteLength(JSON.stringify(fix) + "\n", "utf8") > MAX_MEMORY_LINE_BYTES) {
      selected = selected.slice(Math.ceil(selected.length / 2));
      fix = buildFix();
    }
  }
  let association: AssociationRecord | undefined;
  if (possible.length > 0) {
    let selected = possible;
    const buildAssociation = (): AssociationRecord => ({
      kind: "association", id: randomUUID(), ...metadata,
      candidateFailureIds: selected.map((link) => link.failure.id),
      links: selected.map((link) => ({ id: link.failure.id, basis: "program", confidence: "possible" })),
    });
    association = buildAssociation();
    while (selected.length > 1 && Buffer.byteLength(JSON.stringify(association) + "\n", "utf8") > MAX_MEMORY_LINE_BYTES) {
      selected = selected.slice(Math.ceil(selected.length / 2));
      association = buildAssociation();
    }
  }
  const pending = [
    ...(fix === undefined ? [] : [fix]),
    ...(association === undefined ? [] : [association]),
  ];
  if (pending.length === 0) return {};
  // Never append when neither full-snapshot nor covered-window reload holds.
  if (!transaction.canAppendLinked(pending, windowMs)) return {};
  for (const record of pending) transaction.append(record);
  return {
    ...(fix === undefined ? {} : { fix }),
    ...(association === undefined ? {} : { association }),
  };
}

export function recordFix(cmd: string, links: readonly UnresolvedLink[], cwd = process.cwd()): FixRecord | AssociationRecord {
  return withMemoryTransaction((transaction) => {
    const eligible = links.filter((link) => link.failure.ts <= transaction.now);
    const written = appendFixRecordsUnlocked(transaction, cmd, eligible, cwd, transaction.now, LINK_WINDOW_MS, false);
    if (written.fix) return written.fix;
    if (written.association) return written.association;
    throw new Error("Rocky fix attribution requires at least one link");
  });
}

export interface ResolveFixOptions {
  /** Stable test/selected-window clock. Normal callers capture `Date.now()` after locking. */
  now?: number;
  windowMs?: number;
  agent?: AgentStamp;
  /**
   * When set, enforces an absolute monotonic lock-wait deadline (never reset by
   * ownership turnover). When omitted, keeps the default 5 s progress-based wait.
   */
  lockWaitMs?: number;
}

export interface ResolveFixResult extends WrittenFixRecords {
  confirmedResolved: number;
  possibleAssociated: number;
  pausedReason?: "coverage";
  pausedDetail?: { recordsRead: number; shortTail: boolean; tail: boolean; pendingWaiting: boolean };
}

function hasConfirmedResolutionForCommand(
  records: readonly MemoryRecord[],
  coverage: MemoryCoverage,
  cmd: string,
  cwd: string,
  now: number,
  windowMs: number,
): boolean {
  if (!windowCovered(coverage, now, windowMs)) return false;
  const currentIdentity = commandIdentity(cmd);
  if (!currentIdentity.reliable) return false;
  const fixesById = new Map<string, FixRecord>();
  for (const record of records) {
    if (record.kind === "fix" && !fixesById.has(record.id)) fixesById.set(record.id, record);
  }
  return records.some((record) => {
    if (record.kind !== "failure" || !sameCwd(record.cwd, cwd, process.platform) || record.ts > now || record.resolvedBy === undefined) return false;
    const fix = fixesById.get(record.resolvedBy);
    if (fix === undefined || !sameCwd(fix.cwd, cwd, process.platform) || fix.ts > now || fix.ts < record.ts || !fix.failureIds.includes(record.id)) return false;
    const fixIdentity = commandIdentity(fix.cmd, { platform: fix.platform ?? process.platform });
    if (!fixIdentity.reliable || fixIdentity.value !== currentIdentity.value) return false;
    const failureIdentity = commandIdentity(record.cmd, { platform: record.platform ?? process.platform });
    return failureIdentity.reliable && failureIdentity.value === currentIdentity.value;
  });
}

function hasRecentConfirmedResolution(
  records: readonly MemoryRecord[],
  windowMs: number,
  now: number,
): boolean {
  const cutoff = now - windowMs;
  const fixes = new Map<string, FixRecord>();
  for (const record of records) {
    if (record.kind === "fix" && record.ts >= cutoff && record.ts <= now && !fixes.has(record.id)) {
      fixes.set(record.id, record);
    }
  }
  return records.some((record) => {
    if (record.kind !== "failure" || record.ts > now || record.resolvedBy === undefined) return false;
    const fix = fixes.get(record.resolvedBy);
    return fix !== undefined && fix.ts >= record.ts && fix.failureIds.includes(record.id);
  });
}

/** Reload, attribute, append, and reconcile pending under one per-memory lock. */
export function resolveFixOnSuccess(
  cmd: string,
  cwd = process.cwd(),
  options: ResolveFixOptions = {},
): ResolveFixResult {
  const paths = resolveRockyPaths();
  return withMemoryTransaction((transaction) => {
    const now = transaction.now;
    const windowMs = options.windowMs ?? LINK_WINDOW_MS;
    if (!windowCovered(transaction.coverage, now, windowMs)) {
      // No definitive fix or pending deletion without a covered window.
      // New failure/note/triple append paths remain available independently.
      return {
        confirmedResolved: 0,
        possibleAssociated: 0,
        pausedReason: "coverage",
        pausedDetail: {
          recordsRead: transaction.records.length,
          shortTail: tailReadable(transaction.coverage)
            && transaction.coverage.window === "tail"
            && transaction.coverage.oldestTs !== undefined,
          tail: transaction.coverage.window === "tail",
          pendingWaiting: existsSync(transaction.paths.pending),
        },
      };
    }
    const links = recentUnresolvedFailures(transaction.records, cmd, { cwd, now, windowMs, agent: options.agent });
    if (links.length === 0) {
      // A prior process may have durably appended its FixRecord and died
      // before pending reconciliation.  Only a loader-confirmed resolution
      // for this command can recover that state; weak associations and an
      // uncovered snapshot never clear pending.
      if (windowCovered(transaction.coverage, now, windowMs) &&
          hasConfirmedResolutionForCommand(transaction.records, transaction.coverage, cmd, cwd, now, windowMs)) {
        reconcilePendingUnlocked(transaction.records, transaction.coverage, transaction.paths, windowMs, now);
      }
      return { confirmedResolved: 0, possibleAssociated: 0 };
    }

    const written = appendFixRecordsUnlocked(transaction, cmd, links, cwd, now, windowMs, true, options.agent);
    if (written.fix) {
      // The append was preflighted against the bounded snapshot. A hostile
      // external replacement can still race the reload; retain pending and
      // return the durable attribution rather than append-then-throw.
      try {
        const latest = transaction.reloadWindow(windowMs);
        reconcilePendingUnlocked(latest, transaction.coverage, transaction.paths, windowMs, now);
      } catch {
        // Explicit degraded mode: FixRecord remains evidence, pending remains
        // present until a covered future read can reconcile it.
      }
    }
    return {
      ...written,
      confirmedResolved: written.fix?.failureIds.length ?? 0,
      possibleAssociated: written.association?.candidateFailureIds.length ?? 0,
    };
  }, paths, { now: options.now, lockWaitMs: options.lockWaitMs });
}

/** Lines of stderr tail an excerpt always keeps; the decisive line is the one extra. */
const EXCERPT_TAIL_LINES = 3;

/**
 * The stderr excerpt remembered with a failure: the first error-looking line
 * plus the last three lines. A tool's last lines are often boilerplate (npm's
 * log pointer, a stack tail) while the line that names the problem scrolled
 * above them, so the tail alone loses it. A decisive line the tail already
 * holds is not repeated: the excerpt is then simply the last four lines.
 *
 * Lines are ANSI-stripped and trimmed, the same text `firstSignalLine`
 * returns, so a colored copy of that line in the tail still counts as a
 * repeat. Secrets are redacted here, at storage, because the first error line
 * is the one most likely to echo a token. Fingerprint and signature are
 * computed from the raw stderr elsewhere, so redaction never changes identity.
 */
function failureExcerpt(stderr: string): string {
  const lines = stripAnsi(stderr).split("\n").map((line) => line.trim()).filter((line) => line.length > 0);
  const tail = lines.slice(-EXCERPT_TAIL_LINES);
  const decisive = firstSignalLine(stderr);
  const kept = decisive !== undefined && !tail.includes(decisive)
    ? [decisive, ...tail]
    : lines.slice(-(EXCERPT_TAIL_LINES + 1));
  return redactSecretsAtBoundary(kept.join("\n"));
}

export function pendingPath(): string {
  return resolveRockyPaths().pending;
}

export function guardPendingPath(home?: string): string {
  if (home !== undefined) return join(home, "guard.pending");
  return join(resolveRockyPaths().home, "guard.pending");
}

function touchPendingUnlocked(paths: RockyPaths): void {
  ensureDir(paths.home);
  writeFileSync(paths.pending, "", "utf8");
}

export function touchPending(): void {
  withMemoryTransaction((transaction) => touchPendingUnlocked(transaction.paths));
}

export function hasUnresolvedRecent(
  records: readonly MemoryRecord[],
  windowMs = LINK_WINDOW_MS,
  now = Date.now(),
): boolean {
  const cutoff = now - windowMs;
  return records.some((record) => record.kind === "failure" && !record.resolvedBy && record.ts >= cutoff && record.ts <= now);
}

function reconcilePendingUnlocked(
  records: readonly MemoryRecord[],
  coverage: MemoryCoverage,
  paths: RockyPaths,
  windowMs: number,
  now: number,
): void {
  if (!windowCovered(coverage, now, windowMs)) return;
  if (hasUnresolvedRecent(records, windowMs, now)) touchPendingUnlocked(paths);
  else rmSync(paths.pending, { force: true });
}

export function clearPendingIfResolved(
  _records: readonly MemoryRecord[],
  windowMs = LINK_WINDOW_MS,
  now?: number,
): void {
  const selectedNow = now ?? Date.now();
  withMemoryTransaction((transaction) => {
    if (!windowCovered(transaction.coverage, selectedNow, windowMs)) return;
    if (hasRecentConfirmedResolution(transaction.records, windowMs, selectedNow) &&
        !hasUnresolvedRecent(transaction.records, windowMs, selectedNow)) {
      rmSync(transaction.paths.pending, { force: true });
    }
  }, resolveRockyPaths(), { now: selectedNow });
}

export function recordHookFailure(rawCmd: string, exitCode: number, cwd: string): FailureRecord {
  if (!Number.isSafeInteger(exitCode)) throw new RangeError("exitCode must be a safe integer");
  const cmd = boundCommand(rawCmd);
  const identity = commandIdentity(cmd);
  const ts = Date.now();
  const rec: FailureRecord = {
    kind: "failure", id: randomUUID(), ts, cwd, cmd, exitCode,
    fingerprint: commandFingerprint(cmd, exitCode), fingerprintV: FINGERPRINT_ALGORITHM_VERSION,
    signature: [normalizeLine(cmd)], excerpt: `exit ${exitCode}`, origin: "hook",
    commandIdentity: identity.value, identityV: identity.version, identityReliable: identity.reliable, platform: process.platform,
  };
  withMemoryTransaction((transaction) => {
    transaction.append(rec);
    touchPendingUnlocked(transaction.paths);
  }, resolveRockyPaths(), { now: ts });
  return rec;
}

export function recordNote(input: {
  cwd: string;
  cmd: string;
  file: string;
  line: number;
  subject: string;
  answer: string;
}): void {
  const rec: NoteRecord = { kind: "note", id: randomUUID(), ts: Date.now(), ...input };
  withMemoryTransaction((transaction) => transaction.append(rec));
}

export function recordBriefRun(input: { sinceTs: number; commits: number; files: number; cwd?: string }): BriefRunRecord {
  if (!isSafeNonNegativeInteger(input.sinceTs) || !isSafeNonNegativeInteger(input.commits) || !isSafeNonNegativeInteger(input.files)) {
    throw new Error("Rocky brief_run evidence requires safe non-negative integers");
  }
  const ts = Date.now();
  const rec: BriefRunRecord = {
    v: 1, kind: "brief_run", id: randomUUID(), ts, cwd: input.cwd ?? process.cwd(),
    sinceTs: input.sinceTs, commits: input.commits, files: input.files,
  };
  withMemoryTransaction((transaction) => { transaction.append(rec); }, resolveRockyPaths(), { now: ts });
  return rec;
}

export function recordInvariantTouch(input: { invariant: string; path: string; cwd?: string }): InvariantTouchRecord {
  const ts = Date.now();
  const invariant = input.invariant.slice(0, 512);
  const path = input.path.slice(0, 512);
  if (invariant.length === 0 || path.length === 0) {
    throw new Error("Rocky invariant_touch evidence requires non-empty invariant and path");
  }
  const rec: InvariantTouchRecord = {
    v: 1, kind: "invariant_touch", id: randomUUID(), ts, cwd: input.cwd ?? process.cwd(),
    invariant, path,
  };
  withMemoryTransaction((transaction) => { transaction.append(rec); }, resolveRockyPaths(), { now: ts });
  return rec;
}

export const MAX_GUARD_RULE_CHARS = 16 * 1024;
export const MAX_GUARD_CWD_CHARS = 512;
export const MAX_GUARD_DRAIN_LINES = 500;

export function recordGuard(input: { cwd: string; cmd: string; rule: string; outcome: GuardOutcome; ts?: number }): GuardRecord {
  if (input.outcome !== "cancelled" && input.outcome !== "proceeded") {
    throw new Error("Rocky guard evidence requires outcome cancelled or proceeded");
  }
  const cmd = boundCommand(input.cmd);
  const cwd = input.cwd.slice(0, MAX_GUARD_CWD_CHARS);
  const rule = input.rule.slice(0, MAX_GUARD_RULE_CHARS);
  if (cwd.length === 0 || cmd.length === 0 || rule.length === 0) {
    throw new Error("Rocky guard evidence requires non-empty cwd, cmd, and rule");
  }
  const ts = input.ts ?? Date.now();
  const rec: GuardRecord = {
    v: 1, kind: "guard", id: randomUUID(), ts, cwd, cmd, rule, outcome: input.outcome,
  };
  withMemoryTransaction((transaction) => { transaction.append(rec); }, resolveRockyPaths(), { now: ts });
  return rec;
}

export function recordGeminiLifecycle(records: readonly GeminiLifecycleRecord[], paths?: RockyPaths): void {
  withMemoryTransaction((transaction) => {
    const known = new Set(transaction.records.filter((record) => record.kind === "lifecycle").map((record) => record.id));
    for (const record of records) {
      if (known.has(record.id)) continue;
      transaction.append(record);
      known.add(record.id);
    }
  }, paths, { lockWaitMs: 1_000 });
}

function safeTripleTimestamp(value: unknown): number {
  return isSafeNonNegativeInteger(value) ? value : Date.now();
}

function safeTriplePlatform(value: unknown): NodeJS.Platform {
  return isKnownPathPlatform(value) ? value : process.platform;
}

export function recordTriple(
  input: Omit<TripleRecord, "kind" | "id" | "ts" | "schemaV" | "origin"> & { ts?: number },
  paths?: RockyPaths,
): TripleRecord {
  const platform = safeTriplePlatform(input.platform);
  const boundedMechanism = boundTripleMechanism(input.mechanism, { platform, cwd: input.cwd });
  const durableMechanism: TripleRecord["mechanism"] = {
    ...boundedMechanism,
    // `boundTripleMechanism` keeps identity witnesses non-enumerable for the
    // normalized reader shape. Re-materialize them only for the JSONL write;
    // otherwise redacted cwd/collision identities would vanish on reload.
    files: boundedMechanism.files.map((file) => file.identityHash === undefined
      ? file
      : { ...file, identityHash: file.identityHash }),
  };
  const rec: TripleRecord = {
    kind: "triple",
    id: randomUUID(),
    ts: safeTripleTimestamp(input.ts),
    schemaV: 1,
    origin: "agent-hook",
    agent: input.agent,
    platform,
    cwd: input.cwd,
    ...(input.intent === undefined ? {} : { intent: input.intent }),
    ...(input.rationale === undefined ? {} : { rationale: input.rationale }),
    mechanism: durableMechanism,
  };
  withMemoryTransaction((transaction) => transaction.append(rec), paths ?? resolveRockyPaths());
  return { ...rec, mechanism: boundTripleMechanism(rec.mechanism, { platform: rec.platform ?? "unknown", cwd: rec.cwd }) };
}

export interface RecordTripleOnceResult {
  record: TripleRecord;
  appended: boolean;
}

export function tripleIdForClaim(claimId: string): string {
  return `triple-${createHash("sha256").update(`rocky-triple-v1:${claimId}`, "utf8").digest("hex").slice(0, 32)}`;
}

export function recordTripleOnce(
  input: Omit<TripleRecord, "kind" | "id" | "ts" | "schemaV" | "origin"> & { ts?: number },
  claimId: string,
  paths?: RockyPaths,
): RecordTripleOnceResult {
  const target = paths ?? resolveRockyPaths();
  const id = tripleIdForClaim(claimId);
  return withMemoryTransaction((transaction) => {
    if (!transaction.complete || !isCompleteMemoryCoverage(transaction.coverage)) {
      throw new Error("Rocky triple claim requires complete memory coverage");
    }
    const existing = transaction.records.find((record): record is TripleRecord => record.kind === "triple" && record.id === id);
    if (existing) return { record: existing, appended: false };

    const platform = safeTriplePlatform(input.platform);
    const boundedMechanism = boundTripleMechanism(input.mechanism, { platform, cwd: input.cwd });
    const durableMechanism: TripleRecord["mechanism"] = {
      ...boundedMechanism,
      files: boundedMechanism.files.map((file) => file.identityHash === undefined
        ? file
        : { ...file, identityHash: file.identityHash }),
    };
    const rec: TripleRecord = {
      kind: "triple",
      id,
      ts: safeTripleTimestamp(input.ts),
      schemaV: 1,
      origin: "agent-hook",
      agent: input.agent,
      platform,
      cwd: input.cwd,
      ...(input.intent === undefined ? {} : { intent: input.intent }),
      ...(input.rationale === undefined ? {} : { rationale: input.rationale }),
      mechanism: durableMechanism,
    };
    if (!transaction.canAppendComplete([rec])) {
      throw new Error("Rocky triple claim exceeds bounded memory envelope");
    }
    transaction.append(rec);
    return {
      record: { ...rec, mechanism: boundTripleMechanism(rec.mechanism, { platform: rec.platform ?? "unknown", cwd: rec.cwd }) },
      appended: true,
    };
  }, target);
}

export const MAX_RATIONALE_EXCERPT_BYTES = 1200;

/** Cap head+tail by bytes with a `…` marker; byte-safe on multi-byte UTF-8. */
function boundHeadTail(text: string, capBytes: number): string {
  if (Buffer.byteLength(text, "utf8") <= capBytes) return text;
  const half = Math.floor((capBytes - 5) / 2);
  const head = utf8Slice(text, 0, half);
  const tail = utf8SliceFromEnd(text, half);
  return `${head} … ${tail}`;
}

/** Redact secrets, flatten control characters, and cap head+tail by bytes. */
export function boundRationaleExcerpt(text: string): string {
  const clean = flattenControls(redactSecretsAtBoundary(text));
  return boundHeadTail(clean, MAX_RATIONALE_EXCERPT_BYTES);
}

export const MAX_COMMAND_BYTES = 1200;

/** Bound a remembered command exactly like an excerpt: redact, flatten, cap head+tail. */
export function boundCommand(cmd: string): string {
  const clean = flattenControls(redactSecretsAtBoundary(cmd));
  return boundHeadTail(clean, MAX_COMMAND_BYTES);
}

/** Bound the optional notify-lane files list: cap count and entry length, drop junk entries. */
function boundedRationaleFiles(files: string[] | undefined): { files: string[] } | undefined {
  if (!Array.isArray(files)) return undefined;
  const bounded = files
    .filter((f): f is string => typeof f === "string" && plausibleFilePath(f))
    .map((f) => f.slice(0, MAX_RATIONALE_FILE_CHARS))
    .slice(0, MAX_RATIONALE_FILES);
  return bounded.length === 0 ? undefined : { files: bounded };
}

function boundGitAnchor(input: GitAnchor | undefined): { git?: GitAnchor } {
  if (input === undefined) return {};
  const git: GitAnchor = {};
  if (typeof input.base === "string" && input.base.length > 0) git.base = input.base.slice(0, 256);
  if (typeof input.dirty === "boolean") git.dirty = input.dirty;
  if (typeof input.snapshot === "string" && input.snapshot.trim().length > 0) {
    const rawBounded = input.snapshot.length > MAX_GIT_SNAPSHOT_PRE_REDACT_CHARS
      ? input.snapshot.slice(0, MAX_GIT_SNAPSHOT_PRE_REDACT_CHARS)
      : input.snapshot;
    git.snapshot = redactSecretsAtBoundary(rawBounded).slice(0, MAX_GIT_SNAPSHOT_CHARS);
  }
  if (git.base === undefined && git.dirty === undefined && git.snapshot === undefined) return {};
  return { git };
}

/** Keep only well-formed anchors (safe repo-relative path, 32-hex digest), capped at MAX_RATIONALE_FILES. */
function boundRationaleAnchors(anchors: RationaleFileAnchor[] | undefined): { anchors?: RationaleFileAnchor[] } {
  if (!Array.isArray(anchors)) return {};
  const bounded = anchors
    .filter((a) => isSafeRepoRelativePath(a?.path) && typeof a.digest === "string" && HEX_32_PATTERN.test(a.digest))
    .slice(0, MAX_RATIONALE_FILES)
    .map((a) => ({ path: a.path, digest: a.digest }));
  return bounded.length === 0 ? {} : { anchors: bounded };
}

/** Redact each witness token; drop any token that carried a secret, then bound count and length. */
function boundWitnessTokens(tokens: unknown): string[] {
  if (!Array.isArray(tokens)) return [];
  return tokens
    .filter((t): t is string => typeof t === "string")
    .map((t) => flattenControls(redactSecretsAtBoundary(t)).trim())
    .filter((t) => t.length > 0 && t.length <= MAX_WITNESS_TOKEN_CHARS && !t.includes("[redacted"))
    .slice(0, MAX_WITNESS_TOKENS);
}

function boundRationaleCitations(citations: CodeCitation[] | undefined): { citations?: CodeCitation[] } {
  if (!Array.isArray(citations)) return {};
  const positive = (n: unknown): n is number => typeof n === "number" && Number.isSafeInteger(n) && n > 0;
  const bounded = citations
    .filter((c) => isSafeRepoRelativePath(c?.path) && typeof c.snippetHash === "string" && HEX_32_PATTERN.test(c.snippetHash))
    .slice(0, MAX_RATIONALE_CITATIONS)
    .map((c): CodeCitation => ({
      path: c.path,
      ...(positive(c.lineStart) ? { lineStart: c.lineStart } : {}),
      ...(positive(c.lineEnd) ? { lineEnd: c.lineEnd } : {}),
      snippetHash: c.snippetHash,
      witnessTokens: boundWitnessTokens(c.witnessTokens),
      ...(c.predicate === undefined ? {} : { predicate: boundPredicateSignature(c.predicate) }),
    }));
  return bounded.length === 0 ? {} : { citations: bounded };
}

function boundPredicateSignature(predicate: PredicateSignature): PredicateSignature {
  const bounded = (values: unknown): string[] => Array.isArray(values)
    ? values.filter((v): v is string => typeof v === "string" && v.length > 0 && v.length <= 24).slice(0, 8)
    : [];
  return {
    operators: bounded(predicate.operators),
    constants: bounded(predicate.constants),
    negated: predicate.negated === true,
    polarity: predicate.polarity === "negative" ? "negative" : "positive",
    ...(typeof predicate.boundary === "string" && predicate.boundary.length > 0 ? { boundary: predicate.boundary.slice(0, 24) } : {}),
    ...(typeof predicate.divisibility === "string" && predicate.divisibility.length > 0 ? { divisibility: predicate.divisibility.slice(0, 24) } : {}),
    ...(typeof predicate.equality === "string" && predicate.equality.length > 0 ? { equality: predicate.equality.slice(0, 24) } : {}),
  };
}

function boundClaimSymbols(symbols: string[] | undefined): { claimSymbols?: string[] } {
  if (!Array.isArray(symbols)) return {};
  const seen = new Set<string>();
  const bounded: string[] = [];
  for (const raw of symbols) {
    if (typeof raw !== "string") continue;
    const clean = flattenControls(redactSecretsAtBoundary(raw)).trim();
    if (clean.length === 0 || clean.length > MAX_WITNESS_TOKEN_CHARS || clean.includes("[redacted")) continue;
    if (!/^[A-Za-z_$][\w$]*$/u.test(clean) || seen.has(clean)) continue;
    seen.add(clean);
    bounded.push(clean);
    if (bounded.length >= MAX_CLAIM_SYMBOLS) break;
  }
  return bounded.length === 0 ? {} : { claimSymbols: bounded };
}

function boundSafeIds(
  input: Pick<RationaleRecord, "target" | "supersededBy" | "proposedSupersedes" | "invariantHash">,
): Pick<RationaleRecord, "target" | "supersededBy" | "proposedSupersedes" | "invariantHash"> {
  const id = (v: unknown): v is string => typeof v === "string" && SAFE_ID_PATTERN.test(v);
  return {
    ...(id(input.target) ? { target: input.target } : {}),
    ...(id(input.supersededBy) ? { supersededBy: input.supersededBy } : {}),
    ...(typeof input.invariantHash === "string" && HEX_32_PATTERN.test(input.invariantHash) ? { invariantHash: input.invariantHash } : {}),
    ...(id(input.proposedSupersedes) ? { proposedSupersedes: input.proposedSupersedes } : {}),
  };
}

export function buildRationale(
  input: Omit<RationaleRecord, "kind" | "id" | "ts" | "v" | "excerpt" | "source" | "anchorCorrupt"> & {
    source: KnownRationaleSource;
    text: string;
    ts?: number;
    git?: GitAnchor;
  },
): RationaleRecord {
  const ts = input.ts ?? Date.now();
  // Each code point uses at most two UTF-16 code units.
  const prefix = input.expectedCommand?.slice(0, MAX_EXPECTED_COMMAND_CODE_POINTS * 2);
  const bounded = prefix === undefined
    ? undefined
    : parseExpectedCommand([...prefix].slice(0, MAX_EXPECTED_COMMAND_CODE_POINTS).join(""));
  const rec: RationaleRecord = {
    kind: "rationale",
    id: randomUUID(),
    ts,
    v: 1,
    cwd: input.cwd,
    agent: input.agent,
    rationale_fidelity: input.rationale_fidelity,
    source: input.source,
    excerpt: boundRationaleExcerpt(input.text),
    ...(bounded === undefined ? {} : { expectedCommand: bounded }),
    ...(input.pointer === undefined ? {} : { pointer: input.pointer }),
    ...(input.links === undefined ? {} : { links: input.links }),
    ...(boundedRationaleFiles(input.files) ?? {}),
    ...boundGitAnchor(input.git),
    ...boundRationaleAnchors(input.anchors),
    ...boundRationaleCitations(input.citations),
    ...boundClaimSymbols(input.claimSymbols),
    ...boundSafeIds(input),
  };
  return rec;
}

export function recordRationale(
  input: Parameters<typeof buildRationale>[0],
  paths?: RockyPaths,
  options: { requireReadableTail?: boolean } = {},
): RationaleRecord {
  const rec = buildRationale(input);
  const ts = rec.ts;
  withMemoryTransaction((transaction) => {
    if (options.requireReadableTail === true && !tailReadable(transaction.coverage)) {
      throw new Error("Rocky rationale requires a readable memory tail");
    }
    transaction.append(rec);
  }, paths ?? resolveRockyPaths(), { now: ts });
  return rec;
}

/** Normalize then hash a hunk for content-keyed lookup. */
export function explainContentHash(snippet: string): string {
  const normalized = snippet.replace(/\s+/gu, " ").trim();
  return createHash("sha256").update(normalized, "utf8").digest("hex").slice(0, 32);
}

export function recordExplain(
  input: { cwd: string; path: string; source: string; code: string; business: string; snippet?: string; git?: GitAnchor; ts?: number },
  paths: RockyPaths = resolveRockyPaths(),
): ExplainRecord {
  const record: ExplainRecord = {
    kind: "explain", id: randomUUID(), ts: input.ts ?? Date.now(), v: 1,
    cwd: input.cwd,
    path: input.path.slice(0, MAX_RATIONALE_FILE_CHARS),
    source: input.source,
    code: boundRationaleExcerpt(input.code),
    business: boundRationaleExcerpt(input.business),
    ...boundGitAnchor(input.git),
  };
  if (input.snippet !== undefined && input.snippet.length > 0) {
    record.snippet = boundRationaleExcerpt(input.snippet);
    record.contentHash = explainContentHash(input.snippet);
  }
  withMemoryTransaction((t) => t.append(record), paths);
  return record;
}

export function recordAlias(
  input: { alias: string; concept: string; action: "add" | "retract"; ts?: number },
  paths?: RockyPaths,
): AliasRecord {
  const ts = input.ts ?? Date.now();
  const rec: AliasRecord = {
    kind: "alias",
    id: randomUUID(),
    ts,
    v: 1,
    alias: input.alias,
    concept: input.concept,
    action: input.action,
  };
  withMemoryTransaction((transaction) => { transaction.append(rec); }, paths ?? resolveRockyPaths(), { now: ts });
  return rec;
}

export interface GuardDrainResult { drained: number; skipped: number }

function redactGuardPendingLine(line: string): string {
  const parts = line.split("\t");
  if (parts.length === 5) {
    const [tsRaw, outcomeRaw, ruleRaw, cwdRaw, cmdRaw] = parts as [string, string, string, string, string];
    const redactedCmd = boundCommand(cmdRaw).replace(/[\t\r\n]/gu, " ");
    return [tsRaw, outcomeRaw, ruleRaw, cwdRaw, redactedCmd].join("\t");
  }
  return boundCommand(line).replace(/[\t\r\n]/gu, " ");
}

function writeGuardPendingPrivate(resolvedHome: string, pending: string, lines: string[]): void {
  const homeStats = lstatSync(resolvedHome);
  if (!homeStats.isDirectory() || homeStats.isSymbolicLink()) return;
  try {
    const existing = lstatSync(pending);
    if (!existing.isFile() || existing.isSymbolicLink()) return;
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code !== "ENOENT") return;
  }
  const noFollow = process.platform === "win32" || !("O_NOFOLLOW" in constants) ? 0 : constants.O_NOFOLLOW;
  const flags = constants.O_WRONLY | constants.O_CREAT | constants.O_APPEND | noFollow;
  const payload = Buffer.from(`${lines.join("\n")}\n`, "utf8");
  let fd = -1;
  try {
    fd = openSync(pending, flags, 0o600);
    const opened = fstatSync(fd);
    if (!opened.isFile() || opened.isSymbolicLink()) return;
    if (process.platform !== "win32") {
      fchmodSync(fd, 0o600);
      if ((fstatSync(fd).mode & 0o777) !== 0o600) return;
    }
    let written = 0;
    while (written < payload.byteLength) {
      written += writeSync(fd, payload, written, payload.byteLength - written);
    }
  } finally {
    if (fd >= 0) {
      try {
        closeSync(fd);
      } catch {
        // Best effort descriptor close.
      }
    }
  }
}

/**
 * Drain the bash guard pending file into memory. Atomic rename first so a
 * concurrent bash append lands in a fresh file; parse at most
 * MAX_GUARD_DRAIN_LINES per pass and leave the rest by re-appending them
 * redacted under mode 0o600 with symlink refusal.
 * Malformed lines are skipped, never thrown. Fail-silent at call sites.
 */
export function drainGuardPending(home?: string): GuardDrainResult {
  const resolvedHome = home ?? resolveRockyPaths().home;
  const paths = resolveRockyPaths();
  const scoped: RockyPaths = home === undefined
    ? paths
    : { ...paths, home: resolvedHome, memory: join(resolvedHome, "memory.jsonl") };
  try {
    const homeStats = lstatSync(resolvedHome);
    if (!homeStats.isDirectory() || homeStats.isSymbolicLink()) return { drained: 0, skipped: 0 };
  } catch {
    return { drained: 0, skipped: 0 };
  }
  const pending = join(resolvedHome, "guard.pending");
  let pendingStats;
  try {
    pendingStats = lstatSync(pending);
  } catch {
    return { drained: 0, skipped: 0 };
  }
  if (!pendingStats.isFile() || pendingStats.isSymbolicLink()) return { drained: 0, skipped: 0 };
  const drainFile = `${pending}.${randomBytes(8).toString("hex")}.drain`;
  try {
    renameSync(pending, drainFile);
  } catch {
    return { drained: 0, skipped: 0 };
  }
  let text: string;
  try {
    text = readFileSync(drainFile, "utf8");
  } catch {
    return { drained: 0, skipped: 0 };
  }
  const lines = text.split("\n").filter((line) => line.length > 0);
  const batch = lines.slice(0, MAX_GUARD_DRAIN_LINES);
  const rest = lines.slice(MAX_GUARD_DRAIN_LINES);
  let skipped = 0;
  const records: GuardRecord[] = [];
  for (const line of batch) {
    const parts = line.split("\t");
    if (parts.length !== 5) { skipped += 1; continue; }
    const [tsRaw, outcomeRaw, ruleRaw, cwdRaw, cmdRaw] = parts as [string, string, string, string, string];
    if (!/^\d{1,19}$/u.test(tsRaw)) { skipped += 1; continue; }
    const tsMs = Number(tsRaw) * 1000;
    if (!isSafeNonNegativeInteger(tsMs) || (outcomeRaw !== "cancelled" && outcomeRaw !== "proceeded")) { skipped += 1; continue; }
    if (ruleRaw.length === 0 || cwdRaw.length === 0 || cmdRaw.length === 0) { skipped += 1; continue; }
    try {
      const cmd = boundCommand(cmdRaw);
      const cwd = cwdRaw.slice(0, MAX_GUARD_CWD_CHARS);
      const rule = ruleRaw.slice(0, MAX_GUARD_RULE_CHARS);
      if (cwd.length === 0 || cmd.length === 0 || rule.length === 0) { skipped += 1; continue; }
      records.push({ v: 1, kind: "guard", id: randomUUID(), ts: tsMs, cwd, cmd, rule, outcome: outcomeRaw as GuardOutcome });
    } catch {
      skipped += 1;
      continue;
    }
  }
  let drained = 0;
  let leftover = rest;
  if (records.length > 0) {
    try {
      withMemoryTransaction((transaction) => {
        for (const record of records) transaction.append(record);
      }, scoped, { now: Date.now() });
      drained = records.length;
    } catch {
      // Append failed: put the batch back for the next pass, nothing drained.
      skipped += records.length;
      leftover = [...batch, ...rest];
    }
  }
  if (leftover.length > 0) {
    try {
      const redactedLeftover = leftover.map(redactGuardPendingLine);
      writeGuardPendingPrivate(resolvedHome, pending, redactedLeftover);
    } catch {
      // Leftover lines are best-effort; the drain file is still removed below.
    }
  }
  try {
    rmSync(drainFile, { force: true });
  } catch {
    // Best effort; a residual .drain file is inert and never re-drained.
  }
  return { drained, skipped };
}
