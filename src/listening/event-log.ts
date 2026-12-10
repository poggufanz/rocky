/**
 * Append-only listening event log: the durable truth.
 * The graph/index is a rebuildable projection (graph-store.ts).
 * Separate from memory.jsonl/journal.jsonl. Write side only:
 * MCP must never import this module (see mcp-import-boundary.test.ts).
 */
import {
  closeSync,
  constants,
  fstatSync,
  lstatSync,
  mkdirSync,
  openSync,
  readFileSync,
  readdirSync,
  renameSync,
  rmSync,
  unlinkSync,
  writeFileSync,
  writeSync,
} from "node:fs";
import { createHash, randomUUID } from "node:crypto";
import { join } from "node:path";
import { Buffer } from "node:buffer";
import type {
  EventEnvelope,
  HarnessId,
  ListeningEdge,
  ListeningNodeKind,
} from "./types.js";
import {
  isHarnessId,
  isV1LinkBasis,
  isV1NodeKind,
  PROPOSAL_MAX_EVENT_STORE_BYTES_PER_REPO,
  PROPOSAL_MAX_FILE_VERSION_BYTES,
  PROPOSAL_MAX_OBJECT_STORE_BYTES_PER_REPO,
} from "./types.js";
import {
  eventsPath,
  hostEventsPath,
  hostNativeIdsDir,
  listeningHome,
  nativeIdsDir,
  objectsDir,
  objectsUsagePath,
  repoDir,
} from "./store-paths.js";
import { isRepoCaptureAllowed } from "./repo-consent-read.js";
import { listeningStoreUsage } from "./event-log-read.js";
import { parseListeningEventLine } from "./event-codec.js";

export type AppendResult =
  | { ok: true; eventId: string }
  | { ok: false; reason: string };

export type ObjectResult =
  | { ok: true; ref: string; evicted: number }
  | { ok: false; reason: string };

/** Internal hard cap per event line. PROPOSAL-adjacent; fixed for durability. */
export const LISTENING_MAX_EVENT_BYTES = 64 * 1024;

function noFollowAppendFlags(): number {
  const noFollow = process.platform === "win32" ? 0 : constants.O_NOFOLLOW;
  return constants.O_WRONLY | constants.O_APPEND | constants.O_CREAT | noFollow;
}

function noFollowReadFlags(): number {
  const noFollow = process.platform === "win32" ? 0 : constants.O_NOFOLLOW;
  return constants.O_RDONLY | noFollow;
}

function readRegularFileUtf8(path: string): string | undefined {
  try {
    const existing = lstatSync(path);
    if (!existing.isFile() || existing.isSymbolicLink()) return undefined;
  } catch {
    return undefined;
  }
  let fd = -1;
  try {
    fd = openSync(path, noFollowReadFlags());
    const opened = fstatSync(fd);
    if (!opened.isFile() || opened.isSymbolicLink()) return undefined;
    return readFileSync(fd, "utf8");
  } catch {
    return undefined;
  } finally {
    if (fd >= 0) {
      try {
        closeSync(fd);
      } catch {
        // Never leak the descriptor.
      }
    }
  }
}

function fileExistsRegular(path: string): boolean {
  try {
    const stats = lstatSync(path);
    return stats.isFile() && !stats.isSymbolicLink();
  } catch {
    return false;
  }
}

function writeJsonAtomic(targetPath: string, data: unknown): boolean {
  try {
    const existing = lstatSync(targetPath);
    if (!existing.isFile() || existing.isSymbolicLink()) return false;
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code !== "ENOENT") return false;
  }
  const tmp = `${targetPath}.${process.pid}.${randomUUID()}.tmp`;
  try {
    writeFileSync(tmp, `${JSON.stringify(data)}\n`, { mode: 0o600 });
    renameSync(tmp, targetPath);
    return true;
  } catch {
    try {
      unlinkSync(tmp);
    } catch {
      // Best-effort temp cleanup.
    }
    return false;
  }
}

function ensureListeningDir(dir: string): void {
  let stats;
  try {
    stats = lstatSync(dir);
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code !== "ENOENT") throw error;
    mkdirSync(dir, { recursive: true, mode: 0o700 });
    return;
  }
  if (!stats.isDirectory() || stats.isSymbolicLink()) {
    throw new Error("listening store must be a real directory");
  }
}

/** Open for append, verifying the descriptor is a regular file (no-follow). */
function openAppendVerified(path: string): number {
  try {
    const existing = lstatSync(path);
    if (!existing.isFile() || existing.isSymbolicLink()) return -1;
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code !== "ENOENT") return -1;
  }
  let fd = -1;
  try {
    fd = openSync(path, noFollowAppendFlags(), 0o600);
    const opened = fstatSync(fd);
    if (!opened.isFile() || opened.isSymbolicLink()) {
      closeSync(fd);
      return -1;
    }
    return fd;
  } catch {
    if (fd >= 0) {
      try {
        closeSync(fd);
      } catch {
        // Descriptor already failed; nothing durable to protect.
      }
    }
    return -1;
  }
}

function appendLine(path: string, line: string): boolean {
  const encoded = Buffer.from(line, "utf8");
  let fd = -1;
  try {
    ensureListeningDir(join(path, ".."));
  } catch {
    return false;
  }
  fd = openAppendVerified(path);
  if (fd < 0) return false;
  try {
    let offset = 0;
    while (offset < encoded.byteLength) {
      const written = writeSync(fd, encoded, offset, encoded.byteLength - offset);
      if (written <= 0) return false;
      offset += written;
    }
    return true;
  } catch {
    return false;
  } finally {
    try {
      closeSync(fd);
    } catch {
      // Append already succeeded or failed; never leak the descriptor.
    }
  }
}

/** Line parsing lives in event-codec.ts so readers avoid this writer module. */

function hasCompleteTestClaim(e: EventEnvelope): boolean {
  return e.testClaim !== undefined
    && typeof e.testClaim.commandIdentity === "string"
    && e.testClaim.commandIdentity.length > 0
    && (e.testClaim.outcome === "pass" || e.testClaim.outcome === "fail")
    && typeof e.testClaim.testedVersion === "string"
    && e.testClaim.testedVersion.length > 0;
}

function validateEnvelope(e: EventEnvelope): string | undefined {
  if (e.v !== 1) return "bad-version";
  if (typeof e.eventId !== "string" || e.eventId.length === 0) return "bad-event-id";
  if (e.source !== "watcher" && e.source !== "adapter" && e.source !== "git" && e.source !== "hook") {
    return "bad-source";
  }
  if (typeof e.ts !== "number" || !Number.isSafeInteger(e.ts) || e.ts < 0) return "bad-ts";
  if (typeof e.adapterVersion !== "string" || e.adapterVersion.length === 0) return "bad-adapter-version";
  if (e.harnessId !== undefined && !isHarnessId(e.harnessId)) return "bad-harness-id";
  if (e.node !== undefined && !isV1NodeKind(e.node as ListeningNodeKind)) return "bad-node";
  if (e.edge !== undefined) {
    const edge = e.edge as ListeningEdge;
    if (!isV1LinkBasis(edge.basis)) return "forbidden-basis";
    if (typeof edge.kind !== "string" || typeof edge.from !== "string" || typeof edge.to !== "string") {
      return "bad-edge";
    }
  }
  if (e.node === "test_run" && !hasCompleteTestClaim(e)) return "test-claim-required";
  return undefined;
}

function nativeIdMarkerPath(markerDir: string, nativeId: string): string {
  const hash = createHash("sha256").update(nativeId, "utf8").digest("hex");
  return join(markerDir, `${hash}.json`);
}

function writeNativeIdMarker(markerDir: string, nativeId: string, eventId: string): void {
  try {
    ensureListeningDir(markerDir);
  } catch {
    return;
  }
  writeJsonAtomic(nativeIdMarkerPath(markerDir, nativeId), { nativeId, eventId });
}

function clearStaleMarkerDir(markerDir: string): void {
  try {
    const stats = lstatSync(markerDir);
    if (!stats.isDirectory() || stats.isSymbolicLink()) return;
    rmSync(markerDir, { recursive: true, force: true });
  } catch {
    // Missing or inaccessible; nothing to clear.
  }
}

function scanNativeIdFromLog(path: string, nativeId: string): string | undefined {
  const raw = readRegularFileUtf8(path);
  if (raw === undefined) return undefined;
  for (const line of raw.split("\n")) {
    if (line.length === 0) continue;
    const parsed = parseListeningEventLine(line);
    if (parsed?.nativeId === nativeId) return parsed.eventId;
  }
  return undefined;
}

function backfillNativeIdMarkers(path: string, markerDir: string): Map<string, string> {
  const seen = new Map<string, string>();
  const raw = readRegularFileUtf8(path);
  if (raw === undefined) return seen;
  for (const line of raw.split("\n")) {
    if (line.length === 0) continue;
    const parsed = parseListeningEventLine(line);
    if (parsed?.nativeId !== undefined && !seen.has(parsed.nativeId)) {
      seen.set(parsed.nativeId, parsed.eventId);
    }
  }
  try {
    ensureListeningDir(markerDir);
  } catch {
    return seen;
  }
  for (const [nativeId, eventId] of seen) {
    writeJsonAtomic(nativeIdMarkerPath(markerDir, nativeId), { nativeId, eventId });
  }
  return seen;
}

function existingNativeId(path: string, markerDir: string, nativeId: string): string | undefined {
  try {
    const logStats = lstatSync(path);
    if (!logStats.isFile() || logStats.isSymbolicLink()) return undefined;
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code === "ENOENT") {
      clearStaleMarkerDir(markerDir);
    }
    return undefined;
  }
  try {
    const dirStats = lstatSync(markerDir);
    if (!dirStats.isDirectory() || dirStats.isSymbolicLink()) {
      return scanNativeIdFromLog(path, nativeId);
    }
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code === "ENOENT") {
      return backfillNativeIdMarkers(path, markerDir).get(nativeId);
    }
    return scanNativeIdFromLog(path, nativeId);
  }
  const markerPath = nativeIdMarkerPath(markerDir, nativeId);
  try {
    const markerStats = lstatSync(markerPath);
    if (!markerStats.isFile() || markerStats.isSymbolicLink()) {
      return scanNativeIdFromLog(path, nativeId);
    }
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code === "ENOENT") return undefined;
    return scanNativeIdFromLog(path, nativeId);
  }
  const rawMarker = readRegularFileUtf8(markerPath);
  if (rawMarker !== undefined) {
    try {
      const parsed = JSON.parse(rawMarker) as { nativeId?: unknown; eventId?: unknown };
      if (
        parsed !== null
        && typeof parsed === "object"
        && parsed.nativeId === nativeId
        && typeof parsed.eventId === "string"
        && parsed.eventId.length > 0
      ) {
        return parsed.eventId;
      }
    } catch {
      // Corrupt marker; recover below from disk.
    }
  }
  const found = scanNativeIdFromLog(path, nativeId);
  if (found !== undefined) {
    writeJsonAtomic(markerPath, { nativeId, eventId: found });
  } else {
    try {
      const stats = lstatSync(markerPath);
      if (stats.isFile() && !stats.isSymbolicLink()) unlinkSync(markerPath);
    } catch {
      // Best-effort cleanup of corrupt marker.
    }
  }
  return found;
}

function pruneNativeIdMarkers(markerDir: string, droppedLines: string[]): void {
  try {
    const dirStats = lstatSync(markerDir);
    if (!dirStats.isDirectory() || dirStats.isSymbolicLink()) return;
  } catch {
    return;
  }
  for (const line of droppedLines) {
    if (line.length === 0) continue;
    const parsed = parseListeningEventLine(line);
    if (parsed?.nativeId === undefined) continue;
    const markerPath = nativeIdMarkerPath(markerDir, parsed.nativeId);
    const rawMarker = readRegularFileUtf8(markerPath);
    if (rawMarker === undefined) continue;
    try {
      const marker = JSON.parse(rawMarker) as { nativeId?: unknown; eventId?: unknown };
      if (marker.nativeId === parsed.nativeId && marker.eventId === parsed.eventId) {
        unlinkSync(markerPath);
      }
    } catch {
      // Corrupt marker; leave recovery to next lookup.
    }
  }
}

function compactEventFile(path: string, markerDir?: string): void {
  try {
    const stats = lstatSync(path);
    if (!stats.isFile() || stats.isSymbolicLink()) return;
    if (stats.size <= PROPOSAL_MAX_EVENT_STORE_BYTES_PER_REPO) return;
  } catch {
    return;
  }
  const raw = readRegularFileUtf8(path);
  if (raw === undefined) return;
  if (Buffer.byteLength(raw, "utf8") <= PROPOSAL_MAX_EVENT_STORE_BYTES_PER_REPO) return;
  const lines = raw.split("\n").filter((line) => line.length > 0);
  const keptRev: string[] = [];
  let keptBytes = 0;
  let dropped = 0;
  for (let index = lines.length - 1; index >= 0; index -= 1) {
    const bytes = Buffer.byteLength(lines[index], "utf8") + 1;
    if (keptBytes + bytes > PROPOSAL_MAX_EVENT_STORE_BYTES_PER_REPO) {
      dropped = index + 1;
      break;
    }
    keptRev.push(lines[index]);
    keptBytes += bytes;
  }
  keptRev.reverse();
  const tombstone = JSON.stringify({
    v: 1,
    eventId: `gap-${randomUUID()}`,
    source: "watcher",
    ts: Date.now(),
    adapterVersion: "listening-store/1",
    coverage: "partial",
    consent: { host: false, repo: true, rawTrace: false },
    redaction: { applied: false, truncated: false },
    refs: {},
    gapEvicted: dropped,
  });
  const kept = [tombstone, ...keptRev];
  const tmp = `${path}.${process.pid}.${randomUUID()}.tmp`;
  try {
    writeFileSync(tmp, `${kept.join("\n")}\n`, { mode: 0o600 });
    renameSync(tmp, path);
  } catch {
    try {
      unlinkSync(tmp);
    } catch {
      // Best-effort temp cleanup.
    }
    // Compaction is best-effort; the uncompacted file stays readable.
    return;
  }
  if (markerDir !== undefined && dropped > 0) {
    pruneNativeIdMarkers(markerDir, lines.slice(0, dropped));
  }
}

/** Durable repo-event append. Idempotent on nativeId; repo consent required. */
export function appendListeningEvent(
  repoRoot: string,
  e: EventEnvelope,
  obj?: { bytes: Uint8Array; kind: "snapshot" | "diff" },
  home?: string,
): AppendResult {
  if (!isRepoCaptureAllowed(repoRoot, home)) return { ok: false, reason: "repo-consent-required" };
  const invalid = validateEnvelope(e);
  if (invalid !== undefined) return { ok: false, reason: invalid };
  if (typeof repoRoot !== "string" || repoRoot.length === 0) return { ok: false, reason: "bad-repo-root" };
  const path = eventsPath(repoRoot, home);
  const markerDir = nativeIdsDir(repoRoot, home);
  if (e.nativeId !== undefined) {
    const existing = existingNativeId(path, markerDir, e.nativeId);
    if (existing !== undefined) return { ok: true, eventId: existing };
  }
  if (obj !== undefined) {
    const stored = storeListeningObject(repoRoot, obj.bytes, home);
    if (!stored.ok) return stored;
  }
  const line = `${JSON.stringify(e)}\n`;
  if (Buffer.byteLength(line, "utf8") > LISTENING_MAX_EVENT_BYTES) {
    return { ok: false, reason: "event-oversized" };
  }
  try {
    ensureListeningDir(repoDir(repoRoot, home));
  } catch {
    return { ok: false, reason: "store-unavailable" };
  }
  const existedBefore = fileExistsRegular(path);
  if (!existedBefore) clearStaleMarkerDir(markerDir);
  if (!appendLine(path, line)) return { ok: false, reason: "append-failed" };
  if (e.nativeId !== undefined) {
    writeNativeIdMarker(markerDir, e.nativeId, e.eventId);
  } else if (!existedBefore) {
    try {
      ensureListeningDir(markerDir);
    } catch {
      // Best-effort marker directory initialization.
    }
  }
  compactEventFile(path, markerDir);
  return { ok: true, eventId: e.eventId };
}

/** Durable host-scoped event append (no repo store). Requires host consent flag. */
export function appendHostEvent(
  harnessId: HarnessId,
  e: EventEnvelope,
  home?: string,
  hostConsent = true,
): AppendResult {
  if (!isHarnessId(harnessId)) return { ok: false, reason: "bad-harness-id" };
  if (!hostConsent) return { ok: false, reason: "host-consent-required" };
  const invalid = validateEnvelope(e);
  if (invalid !== undefined) return { ok: false, reason: invalid };
  const path = hostEventsPath(harnessId, home);
  const markerDir = hostNativeIdsDir(harnessId, home);
  if (e.nativeId !== undefined) {
    const existing = existingNativeId(path, markerDir, e.nativeId);
    if (existing !== undefined) return { ok: true, eventId: existing };
  }
  const line = `${JSON.stringify(e)}\n`;
  if (Buffer.byteLength(line, "utf8") > LISTENING_MAX_EVENT_BYTES) {
    return { ok: false, reason: "event-oversized" };
  }
  try {
    ensureListeningDir(join(listeningHome(home), "hosts"));
  } catch {
    return { ok: false, reason: "store-unavailable" };
  }
  const existedBefore = fileExistsRegular(path);
  if (!existedBefore) clearStaleMarkerDir(markerDir);
  if (!appendLine(path, line)) return { ok: false, reason: "append-failed" };
  if (e.nativeId !== undefined) {
    writeNativeIdMarker(markerDir, e.nativeId, e.eventId);
  } else if (!existedBefore) {
    try {
      ensureListeningDir(markerDir);
    } catch {
      // Best-effort marker directory initialization.
    }
  }
  return { ok: true, eventId: e.eventId };
}

function readObjectsUsage(usagePath: string): number | undefined {
  const raw = readRegularFileUtf8(usagePath);
  if (raw === undefined) return undefined;
  try {
    const parsed = JSON.parse(raw) as { totalBytes?: unknown };
    if (
      parsed !== null
      && typeof parsed === "object"
      && typeof parsed.totalBytes === "number"
      && Number.isSafeInteger(parsed.totalBytes)
      && parsed.totalBytes >= 0
    ) {
      return parsed.totalBytes;
    }
  } catch {
    // Corrupt sidecar; caller rebuilds from disk.
  }
  return undefined;
}

function writeObjectsUsage(usagePath: string, totalBytes: number): void {
  writeJsonAtomic(usagePath, { totalBytes });
}

/** Content-addressed redacted object store; oldest-first eviction with count. */
export function storeListeningObject(
  repoRoot: string,
  bytes: Uint8Array,
  home?: string,
): ObjectResult {
  if (!isRepoCaptureAllowed(repoRoot, home)) return { ok: false, reason: "repo-consent-required" };
  if (bytes.byteLength > PROPOSAL_MAX_FILE_VERSION_BYTES) return { ok: false, reason: "object-oversized" };
  const ref = createHash("sha256").update(bytes).digest("hex");
  const dir = objectsDir(repoRoot, home);
  try {
    ensureListeningDir(dir);
  } catch {
    return { ok: false, reason: "store-unavailable" };
  }
  const target = join(dir, ref);
  try {
    const existing = lstatSync(target);
    if (existing.isFile() && !existing.isSymbolicLink()) return { ok: true, ref, evicted: 0 };
    return { ok: false, reason: "object-path-blocked" };
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code !== "ENOENT") return { ok: false, reason: "store-unavailable" };
  }
  const usagePath = objectsUsagePath(repoRoot, home);
  const cachedBytes = readObjectsUsage(usagePath);
  let total: number;
  let evicted = 0;
  if (
    cachedBytes !== undefined
    && cachedBytes + bytes.byteLength <= PROPOSAL_MAX_OBJECT_STORE_BYTES_PER_REPO
  ) {
    total = cachedBytes + bytes.byteLength;
  } else {
    let names: string[];
    try {
      names = readdirSync(dir);
    } catch {
      return { ok: false, reason: "store-unavailable" };
    }
    const entries: { name: string; size: number; mtime: number }[] = [];
    let diskTotal = 0;
    for (const name of names) {
      try {
        const stats = lstatSync(join(dir, name));
        if (stats.isFile() && !stats.isSymbolicLink()) {
          entries.push({ name, size: stats.size, mtime: stats.mtimeMs });
          diskTotal += stats.size;
        }
      } catch {
        // Best-effort accounting; a raced entry is skipped, never trusted.
      }
    }
    total = diskTotal + bytes.byteLength;
    if (total > PROPOSAL_MAX_OBJECT_STORE_BYTES_PER_REPO) {
      entries.sort((left, right) => left.mtime - right.mtime);
      for (const entry of entries) {
        if (total <= PROPOSAL_MAX_OBJECT_STORE_BYTES_PER_REPO) break;
        try {
          unlinkSync(join(dir, entry.name));
          total -= entry.size;
          evicted += 1;
        } catch {
          // Raced; stop claiming eviction for this entry.
        }
      }
    }
  }
  const tmp = join(dir, `${ref}.${process.pid}.${randomUUID()}.tmp`);
  try {
    writeFileSync(tmp, bytes, { mode: 0o600 });
    renameSync(tmp, target);
  } catch {
    try {
      unlinkSync(tmp);
    } catch {
      // Best-effort temp cleanup.
    }
    if (evicted > 0) writeObjectsUsage(usagePath, Math.max(0, total - bytes.byteLength));
    return { ok: false, reason: "object-write-failed" };
  }
  writeObjectsUsage(usagePath, total);
  return { ok: true, ref, evicted };
}

/**
 * Delete one repo's whole Listening history: events, snapshot objects, and
 * collector state. Refuses while capture is still allowed, so the caller
 * revokes first and no new capture can follow. A write already past its own
 * consent check can still land one late file after this returns; rerunning
 * purge clears it. The directory name is a hash, so no input can reach
 * outside listening/repos.
 */
export function purgeListeningStore(
  repoRoot: string,
  home?: string,
): { ok: boolean; freedBytes: number; reason?: string } {
  if (isRepoCaptureAllowed(repoRoot, home)) return { ok: false, freedBytes: 0, reason: "revoke-first" };
  const usage = listeningStoreUsage(repoRoot, home);
  try {
    rmSync(repoDir(repoRoot, home), { recursive: true, force: true });
  } catch {
    return { ok: false, freedBytes: 0, reason: "store-unavailable" };
  }
  return { ok: true, freedBytes: usage.eventsBytes + usage.objectsBytes };
}
