/**
 * Installed syntax dictionary packs.
 *
 * A pack is data only: one `manifest.json` and one `concepts.json`, each capped
 * at the same 64 KiB bound the daemon uses. `packs/packs.lock.json` inside the
 * installed npm package pins every released version by file sha256. This module
 * installs from that bundled copy, verifies bytes before anything visible is
 * replaced, and records one schema-1 `installed.json` marker that `rockyd` reads.
 *
 * A `--from <dir>` install skips locking on purpose: the source is a local
 * development directory, so it is recorded as unpinned under the `dev`
 * directory and its manifest is preserved byte for byte. Content rules stay in
 * `rockyd`; this module checks identity, layout, size, and pinned bytes only.
 *
 * Mutation is serialized by the `<ROCKY_HOME>/packs/.lock` directory. A complete
 * staged generation directory holding one `<pid>-<token>` owner entry is
 * published by rename, so a live generation can never be replaced: POSIX
 * refuses to replace a non-empty directory, and Windows refuses to replace any
 * existing directory. A releaser or stale reclaimer removes only the exact
 * owner entry it saw and then tries a nonrecursive `rmdir`, which fails against
 * a live successor's non-empty generation. Staged bytes are written under a
 * unique `.part-` name inside the pack id directory (same volume), verified
 * again after the write, and only then moved over the active version. The marker
 * is published by rename. When anything fails before the marker rename, the
 * previous marker and pack bytes stay usable.
 */

import { createHash, randomBytes } from "node:crypto";
import {
  lstatSync,
  mkdirSync,
  opendirSync,
  readFileSync,
  readdirSync,
  renameSync,
  rmdirSync,
  rmSync,
  writeFileSync,
} from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { resolveRockyPaths } from "./state-paths.js";

/** One pack JSON file is read at most this many bytes, matching `rockyd`. */
export const MAX_PACK_FILE_BYTES = 64 * 1024;

const DATA_FILES = ["manifest.json", "concepts.json"] as const;
const MARKER_FILE = "installed.json";
const LOCK_FILE = ".lock";
const DEV_VERSION = "dev";
/** The bundled lock generator's single-component pack id rule. */
const PACK_ID_PATTERN = /^[a-z0-9][a-z0-9-]*$/u;
const VERSION_PATTERN = /^\d+\.\d+\.\d+$/u;
const HASH_PATTERN = /^[0-9a-f]{64}$/u;
const TEMP_DIRECTORY_PATTERN = /^(?:dev|\d+\.\d+\.\d+)\.(?:part|old|staged)-[0-9a-z-]+$/u;
const OWNER_NAME_PATTERN = /^([1-9][0-9]*)-[0-9a-f]{12}$/u;
const LOCK_WAIT_MS = 5_000;
const LOCK_POLL_MS = 25;
const MAX_MARKER_BYTES = 64 * 1024;

export interface PackStatus {
  id: string;
  version: string;
  pinned: boolean;
}

export interface PackSummary {
  id: string;
  name: string;
  version: string;
  language: string;
  concept_count: number;
  installed: boolean;
  installed_version: string | null;
}

/** An install result; `repaired` reports that a malformed marker was rebuilt. */
export interface InstalledPackStatus extends PackStatus {
  repaired: boolean;
}

interface PackEntry {
  version: string;
  pinned: boolean;
}

interface PackMarker {
  schema: 1;
  packs: Record<string, PackEntry>;
}

interface LockedPack {
  latest: string;
  versions: Record<string, Record<string, string>>;
}

interface PackLockFile {
  schema: number;
  packs: Record<string, LockedPack>;
}

interface PackSource {
  version: string;
  pinned: boolean;
  files: Map<string, Buffer>;
}

type MarkerRead =
  | { kind: "ok"; marker: PackMarker }
  | { kind: "missing" }
  | { kind: "malformed" };

/** One failed pack command: a sentence for the user plus an optional detail line. */
export class PackCommandError extends Error {
  constructor(
    message: string,
    readonly detailLine?: string,
    readonly exitCode = 1,
  ) {
    super(message);
    this.name = "PackCommandError";
  }
}

/**
 * Pack maps hold user- and lock-provided keys. A null prototype keeps names
 * such as `constructor` or `__proto__` from resolving inherited properties or
 * mutating a prototype when the map is rebuilt.
 */
function emptyRecord<T>(): Record<string, T> {
  return Object.create(null) as Record<string, T>;
}

function hasOwnEntry<T>(record: Record<string, T>, key: string): boolean {
  return Object.hasOwn(record, key);
}

function errorCode(error: unknown): string | undefined {
  if (typeof error !== "object" || error === null || !("code" in error)) return undefined;
  const code = (error as { code?: unknown }).code;
  return typeof code === "string" ? code : undefined;
}

function sha256Hex(bytes: Buffer): string {
  return createHash("sha256").update(bytes).digest("hex");
}

function uniqueSuffix(): string {
  return `${process.pid}-${randomBytes(6).toString("hex")}`;
}

function sleepSync(ms: number): void {
  Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, ms);
}

function packsRoot(env: NodeJS.ProcessEnv): string {
  return join(resolveRockyPaths(env).home, "packs");
}

/**
 * The bundled `packs/` directory. Compiled code lives in
 * `<package>/dist/core/packs.js`, so the package root is two levels up.
 * `ROCKY_PACK_SOURCE_DIR` redirects it only under the test seam, which lets a
 * test copy the bundled data, change one byte, and exercise the checksum path.
 */
function bundledPacksRoot(env: NodeJS.ProcessEnv): string {
  const seam = env.ROCKY_TEST_SEAMS === "1" ? env.ROCKY_PACK_SOURCE_DIR : undefined;
  return seam === undefined || seam === ""
    ? join(resolve(dirname(fileURLToPath(import.meta.url)), "..", ".."), "packs")
    : resolve(seam);
}

function isSafeVersion(version: string): boolean {
  return VERSION_PATTERN.test(version);
}

function isEntryShapeValid(entry: PackEntry): boolean {
  return entry.pinned ? isSafeVersion(entry.version) : entry.version === DEV_VERSION;
}

function lockedFiles(value: unknown): Record<string, string> | undefined {
  if (typeof value !== "object" || value === null || Array.isArray(value)) return undefined;
  const record = value as Record<string, unknown>;
  const files = emptyRecord<string>();
  for (const name of DATA_FILES) {
    const hash = record[name];
    if (typeof hash !== "string" || !HASH_PATTERN.test(hash)) return undefined;
    files[name] = hash;
  }
  return Object.keys(record).length === DATA_FILES.length ? files : undefined;
}

function parsePackLock(raw: string): PackLockFile | undefined {
  let parsed: unknown;
  try {
    parsed = JSON.parse(raw);
  } catch {
    return undefined;
  }
  if (typeof parsed !== "object" || parsed === null || Array.isArray(parsed)) return undefined;
  const value = parsed as Record<string, unknown>;
  if (value.schema !== 1 || typeof value.packs !== "object" || value.packs === null || Array.isArray(value.packs)) {
    return undefined;
  }
  const packs = emptyRecord<LockedPack>();
  for (const [id, pack] of Object.entries(value.packs as Record<string, unknown>)) {
    if (!PACK_ID_PATTERN.test(id)) return undefined;
    if (typeof pack !== "object" || pack === null || Array.isArray(pack)) return undefined;
    const record = pack as Record<string, unknown>;
    if (typeof record.latest !== "string" || !isSafeVersion(record.latest)) return undefined;
    if (typeof record.versions !== "object" || record.versions === null || Array.isArray(record.versions)) {
      return undefined;
    }
    const versions = emptyRecord<Record<string, string>>();
    for (const [version, files] of Object.entries(record.versions as Record<string, unknown>)) {
      if (!isSafeVersion(version)) return undefined;
      const hashes = lockedFiles(files);
      if (hashes === undefined) return undefined;
      versions[version] = hashes;
    }
    if (!hasOwnEntry(versions, record.latest)) return undefined;
    packs[id] = { latest: record.latest, versions };
  }
  return { schema: 1, packs };
}

function readPackLock(env: NodeJS.ProcessEnv): PackLockFile {
  const path = join(bundledPacksRoot(env), "packs.lock.json");
  let raw: string;
  try {
    const stat = lstatSync(path);
    if (stat.isSymbolicLink() || !stat.isFile() || stat.size > MAX_PACK_FILE_BYTES) {
      throw new PackCommandError("Pack lock is invalid. Reinstall Rocky to restore it.", path);
    }
    raw = readFileSync(path, "utf8");
  } catch (error) {
    if (error instanceof PackCommandError) throw error;
    throw new PackCommandError(
      "Pack lock is unavailable. Reinstall Rocky to restore it.",
      `${path}: ${errorCode(error) ?? "unknown error"}`,
    );
  }
  const lock = parsePackLock(raw);
  if (lock === undefined) {
    throw new PackCommandError("Pack lock is invalid. Reinstall Rocky to restore it.", path);
  }
  return lock;
}

function availableIds(lock: PackLockFile): string[] {
  return Object.keys(lock.packs).sort();
}

function requireLockedPack(lock: PackLockFile, id: string): LockedPack {
  const pack = hasOwnEntry(lock.packs, id) ? lock.packs[id] : undefined;
  if (pack === undefined) {
    throw new PackCommandError(`Unknown pack "${id}". Available: ${availableIds(lock).join(", ")}.`);
  }
  return pack;
}

/** The sorted pack ids named by the bundled lock. */
export function availablePackIds(env: NodeJS.ProcessEnv): string[] {
  return availableIds(readPackLock(env));
}

function packDisplayName(id: string): string {
  if (id === "typescript") return "TypeScript";
  if (id === "rust") return "Rust";
  return id.length === 0 ? id : `${id[0]!.toUpperCase()}${id.slice(1)}`;
}

function countBundledConcepts(env: NodeJS.ProcessEnv, id: string, version: string): number {
  const conceptsPath = join(bundledPacksRoot(env), id, version, "concepts.json");
  try {
    const stat = lstatSync(conceptsPath);
    if (stat.isSymbolicLink() || !stat.isFile() || stat.size > MAX_PACK_FILE_BYTES) return 0;
    const parsed = JSON.parse(readFileSync(conceptsPath, "utf8")) as { entries?: unknown };
    return Array.isArray(parsed.entries) ? parsed.entries.length : 0;
  } catch {
    return 0;
  }
}

/** Summarize every bundled pack in `packs.lock.json` along with local install state. */
export function summarizePacks(env: NodeJS.ProcessEnv): PackSummary[] {
  const lock = readPackLock(env);
  const installedById = new Map<string, PackStatus>();
  for (const status of listPacks(env)) {
    installedById.set(status.id, status);
  }
  return availableIds(lock).map((id) => {
    const locked = lock.packs[id]!;
    const installed = installedById.get(id);
    return {
      id,
      name: packDisplayName(id),
      version: locked.latest,
      language: id,
      concept_count: countBundledConcepts(env, id, locked.latest),
      installed: installed !== undefined,
      installed_version: installed?.version ?? null,
    };
  });
}

function parseMarker(raw: string): PackMarker | undefined {
  let parsed: unknown;
  try {
    parsed = JSON.parse(raw);
  } catch {
    return undefined;
  }
  if (typeof parsed !== "object" || parsed === null || Array.isArray(parsed)) return undefined;
  const value = parsed as Record<string, unknown>;
  if (value.schema !== 1) return undefined;
  const rawPacks = value.packs;
  if (rawPacks === undefined) return { schema: 1, packs: emptyRecord<PackEntry>() };
  if (typeof rawPacks !== "object" || rawPacks === null || Array.isArray(rawPacks)) return undefined;
  const packs = emptyRecord<PackEntry>();
  for (const [id, entry] of Object.entries(rawPacks as Record<string, unknown>)) {
    if (typeof entry !== "object" || entry === null || Array.isArray(entry)) return undefined;
    const record = entry as Record<string, unknown>;
    if (typeof record.version !== "string") return undefined;
    if (record.pinned !== undefined && typeof record.pinned !== "boolean") return undefined;
    packs[id] = { version: record.version, pinned: record.pinned === true };
  }
  return { schema: 1, packs };
}

function readMarker(root: string): MarkerRead {
  const path = join(root, MARKER_FILE);
  const stat = lstatOrUndefined(path);
  if (stat === undefined) return { kind: "missing" };
  if (stat.isSymbolicLink() || !stat.isFile()) {
    throw new PackCommandError(
      "Pack state could not be read. Nothing changed.",
      "installed.json: not a regular file",
    );
  }
  if (stat.size > MAX_MARKER_BYTES) return { kind: "malformed" };
  let raw: string;
  try {
    raw = readFileSync(path, "utf8");
  } catch (error) {
    throw new PackCommandError(
      "Pack state could not be read. Nothing changed.",
      `installed.json: ${errorCode(error) ?? "unknown error"}`,
    );
  }
  if (raw.length > MAX_MARKER_BYTES) return { kind: "malformed" };
  const marker = parseMarker(raw);
  return marker === undefined ? { kind: "malformed" } : { kind: "ok", marker };
}

function normalizedEntries(
  marker: PackMarker,
  lock: PackLockFile,
): Record<string, PackEntry> {
  const entries = emptyRecord<PackEntry>();
  for (const id of Object.keys(marker.packs).sort()) {
    const entry = marker.packs[id];
    if (entry === undefined || !hasOwnEntry(lock.packs, id) || !isEntryShapeValid(entry)) continue;
    entries[id] = { version: entry.version, pinned: entry.pinned };
  }
  return entries;
}

function writeMarkerAtomic(root: string, entries: Record<string, PackEntry>): void {
  const marker: PackMarker = { schema: 1, packs: entries };
  const path = join(root, MARKER_FILE);
  const temporary = join(root, `.${MARKER_FILE}.${uniqueSuffix()}.tmp`);
  try {
    writeFileSync(temporary, `${JSON.stringify(marker, null, 2)}\n`, { encoding: "utf8", flag: "wx" });
    renameSync(temporary, path);
  } catch {
    try {
      rmSync(temporary, { force: true });
    } catch {
      // A leftover temp file is harmless; the next marker write uses a new name.
    }
    throw new Error("installed.json could not be updated");
  }
}

function removeTreeQuiet(path: string): void {
  try {
    rmSync(path, { recursive: true, force: true });
  } catch {
    // Best effort; a later command sweeps the same managed directory name.
  }
}

function removeDirectoryIfEmpty(path: string): void {
  try {
    if (readdirSync(path).length === 0) rmdirSync(path);
  } catch {
    // Missing or busy directories stay for the next command.
  }
}

function lstatOrUndefined(path: string): ReturnType<typeof lstatSync> | undefined {
  try {
    return lstatSync(path);
  } catch (error) {
    if (errorCode(error) === "ENOENT") return undefined;
    throw new PackCommandError(
      "Pack state could not be read. Nothing changed.",
      `${path}: ${errorCode(error) ?? "unknown error"}`,
    );
  }
}

function ensureRoot(root: string): void {
  try {
    mkdirSync(root, { recursive: true });
  } catch (error) {
    throw new PackCommandError(
      "Pack state could not be written. Nothing changed.",
      `${root}: ${errorCode(error) ?? "unknown error"}`,
    );
  }
  const stat = lstatOrUndefined(root);
  if (stat === undefined || stat.isSymbolicLink() || !stat.isDirectory()) {
    throw new PackCommandError("Pack state is not a regular directory. Nothing changed.", root);
  }
}

function existingIdDirectory(root: string, id: string): string | undefined {
  const rootStat = lstatOrUndefined(root);
  if (rootStat === undefined) return undefined;
  if (rootStat.isSymbolicLink() || !rootStat.isDirectory()) {
    throw new PackCommandError("Pack state is not a regular directory. Nothing changed.", root);
  }
  const path = join(root, id);
  const stat = lstatOrUndefined(path);
  if (stat === undefined) return undefined;
  if (stat.isSymbolicLink() || !stat.isDirectory()) {
    throw new PackCommandError("Pack directory is not a regular directory. Nothing changed.", path);
  }
  return path;
}

function ensureIdDirectory(root: string, id: string): string {
  try {
    mkdirSync(join(root, id));
  } catch (error) {
    if (errorCode(error) !== "EEXIST") {
      throw new PackCommandError(
        "Pack files could not be written. Nothing changed.",
        `${join(root, id)}: ${errorCode(error) ?? "unknown error"}`,
      );
    }
  }
  const path = existingIdDirectory(root, id);
  if (path === undefined) {
    throw new PackCommandError("Pack files could not be written. Nothing changed.", join(root, id));
  }
  return path;
}

function processAlive(pid: number): boolean {
  if (!Number.isSafeInteger(pid) || pid <= 0) return false;
  try {
    process.kill(pid, 0);
    return true;
  } catch (error) {
    return errorCode(error) !== "ESRCH";
  }
}

type LockInspection =
  | { kind: "missing" }
  | { kind: "empty" }
  | { kind: "owner"; ownerName: string; ownerPid: number }
  | { kind: "unsafe"; detail: string };

/**
 * Classify the shared lock directory without following links and without
 * trusting file contents. A generation is complete before it is published, so
 * anything other than zero entries or one well-formed owner entry is state this
 * process must never reclaim.
 */
function inspectLock(lockPath: string): LockInspection {
  let stat: ReturnType<typeof lstatSync>;
  try {
    stat = lstatSync(lockPath);
  } catch (error) {
    if (errorCode(error) === "ENOENT") return { kind: "missing" };
    return { kind: "unsafe", detail: errorCode(error) ?? "unknown error" };
  }
  if (stat.isSymbolicLink() || !stat.isDirectory()) {
    return { kind: "unsafe", detail: "lock path is not a regular directory" };
  }
  let directory;
  try {
    directory = opendirSync(lockPath);
  } catch (error) {
    if (errorCode(error) === "ENOENT") return { kind: "missing" };
    return { kind: "unsafe", detail: errorCode(error) ?? "unknown error" };
  }
  try {
    const first = directory.readSync();
    if (first === null) return { kind: "empty" };
    if (directory.readSync() !== null) {
      return { kind: "unsafe", detail: "lock directory holds more than one entry" };
    }
    const match = OWNER_NAME_PATTERN.exec(first.name);
    if (match === null) {
      return { kind: "unsafe", detail: "lock directory holds an unrecognized entry" };
    }
    const pid = Number(match[1]);
    if (!Number.isSafeInteger(pid) || pid <= 0) {
      return { kind: "unsafe", detail: "lock directory holds an unrecognized entry" };
    }
    const entry = lstatOrUndefined(join(lockPath, first.name));
    if (entry === undefined) return { kind: "empty" };
    if (entry.isSymbolicLink() || !entry.isFile()) {
      return { kind: "unsafe", detail: "lock owner is not a regular file" };
    }
    return { kind: "owner", ownerName: first.name, ownerPid: pid };
  } catch (error) {
    return { kind: "unsafe", detail: errorCode(error) ?? "unknown error" };
  } finally {
    try {
      directory.closeSync();
    } catch {
      // A directory handle that is already closed needs no cleanup.
    }
  }
}

/**
 * Remove one stale generation. Deleting only the exact owner-name entry keeps a
 * live successor safe: its generation holds a different entry name, so the
 * nonrecursive `rmdir` below fails instead of taking the successor's lock.
 */
function reclaimStaleLock(lockPath: string, ownerName: string): boolean {
  try {
    rmSync(join(lockPath, ownerName), { force: true });
  } catch {
    return false;
  }
  try {
    rmdirSync(lockPath);
    return true;
  } catch {
    return false;
  }
}

function releaseMutationLock(lockPath: string, ownerName: string): void {
  try {
    rmSync(join(lockPath, ownerName), { force: true });
  } catch {
    return;
  }
  try {
    rmdirSync(lockPath);
  } catch {
    // A live successor published a new generation; it stays in place.
  }
}

function acquireMutationLock(root: string): () => void {
  ensureRoot(root);
  const lockPath = join(root, LOCK_FILE);
  const ownerName = `${process.pid}-${randomBytes(6).toString("hex")}`;
  const staged = join(root, `${LOCK_FILE}.part-${uniqueSuffix()}`);
  try {
    mkdirSync(staged);
    writeFileSync(join(staged, ownerName), "", { flag: "wx" });
  } catch (error) {
    removeTreeQuiet(staged);
    throw new PackCommandError(
      "Pack state is not writable. Nothing changed.",
      `${staged}: ${errorCode(error) ?? "unknown error"}`,
    );
  }
  const deadline = Date.now() + LOCK_WAIT_MS;
  try {
    while (Date.now() < deadline) {
      const observed = inspectLock(lockPath);
      if (observed.kind === "unsafe") {
        throw new PackCommandError(
          "Pack state is not writable. Nothing changed.",
          `${lockPath}: ${observed.detail}`,
        );
      }
      try {
        renameSync(staged, lockPath);
        return () => releaseMutationLock(lockPath, ownerName);
      } catch {
        // The destination exists or cannot be replaced on this platform.
      }
      const lock = inspectLock(lockPath);
      if (lock.kind === "unsafe") {
        throw new PackCommandError(
          "Pack state is not writable. Nothing changed.",
          `${lockPath}: ${lock.detail}`,
        );
      }
      if (lock.kind === "owner" && !processAlive(lock.ownerPid)) {
        if (!reclaimStaleLock(lockPath, lock.ownerName)) sleepSync(LOCK_POLL_MS);
        continue;
      }
      if (lock.kind === "empty") {
        // POSIX can replace an empty directory by rename; Windows cannot, so an
        // abandoned empty generation is removed before the next attempt.
        try {
          rmdirSync(lockPath);
        } catch {
          sleepSync(LOCK_POLL_MS);
        }
        continue;
      }
      sleepSync(LOCK_POLL_MS);
    }
  } finally {
    // A successful publish consumed the staged directory.
    removeTreeQuiet(staged);
  }
  throw new PackCommandError("Pack state is busy. Another pack command is running. Try again.");
}

function readSourceDirectory(directory: string, label: string): Map<string, Buffer> {
  const stat = lstatOrUndefined(directory);
  if (stat === undefined) {
    throw new PackCommandError("Pack source is missing. Nothing changed.", `${label}: ${directory}`);
  }
  if (stat.isSymbolicLink() || !stat.isDirectory()) {
    throw new PackCommandError("Pack source must be a regular directory. Nothing changed.", `${label}: ${directory}`);
  }

  let names: string[];
  try {
    names = readdirSync(directory).sort();
  } catch (error) {
    throw new PackCommandError(
      "Pack source could not be read. Nothing changed.",
      `${label}: ${errorCode(error) ?? "unknown error"}`,
    );
  }
  if (names.length !== DATA_FILES.length || !DATA_FILES.every((name) => names.includes(name))) {
    throw new PackCommandError(
      "Pack source must hold exactly manifest.json and concepts.json.",
      `${label}: ${names.length === 0 ? "empty directory" : names.join(", ")}`,
    );
  }

  const files = new Map<string, Buffer>();
  for (const name of DATA_FILES) {
    const path = join(directory, name);
    const fileStat = lstatOrUndefined(path);
    if (fileStat === undefined) {
      throw new PackCommandError("Pack source is missing. Nothing changed.", `${label}/${name}`);
    }
    if (fileStat.isSymbolicLink() || !fileStat.isFile()) {
      throw new PackCommandError("Pack source file is not a regular file.", `${label}/${name}`);
    }
    if (fileStat.size > MAX_PACK_FILE_BYTES) {
      throw new PackCommandError(`Pack source file is larger than ${MAX_PACK_FILE_BYTES} bytes.`, `${label}/${name}`);
    }
    let bytes: Buffer;
    try {
      bytes = readFileSync(path);
    } catch (error) {
      throw new PackCommandError(
        "Pack source could not be read. Nothing changed.",
        `${label}/${name}: ${errorCode(error) ?? "unknown error"}`,
      );
    }
    if (bytes.length > MAX_PACK_FILE_BYTES) {
      throw new PackCommandError(`Pack source file is larger than ${MAX_PACK_FILE_BYTES} bytes.`, `${label}/${name}`);
    }
    files.set(name, bytes);
  }
  return files;
}

interface ManifestShape {
  id: string;
  version: string;
  files: string[];
}

function parseManifest(bytes: Buffer): ManifestShape | undefined {
  let parsed: unknown;
  try {
    parsed = JSON.parse(bytes.toString("utf8"));
  } catch {
    return undefined;
  }
  if (typeof parsed !== "object" || parsed === null || Array.isArray(parsed)) return undefined;
  const value = parsed as Record<string, unknown>;
  if (value.schema !== 1 || typeof value.id !== "string" || typeof value.version !== "string") {
    return undefined;
  }
  if (!Array.isArray(value.files) || value.files.some((name) => typeof name !== "string")) {
    return undefined;
  }
  return { id: value.id, version: value.version, files: value.files as string[] };
}

function validateManifest(files: Map<string, Buffer>, id: string, version: string, pinned: boolean): void {
  const manifestBytes = files.get("manifest.json");
  const manifest = manifestBytes === undefined ? undefined : parseManifest(manifestBytes);
  if (manifest === undefined) {
    throw new PackCommandError("Pack source manifest is not a schema 1 pack.", "manifest.json");
  }
  if (manifest.id !== id) {
    throw new PackCommandError(`Pack source manifest.json id "${manifest.id}" does not match "${id}".`);
  }
  if (manifest.files.length !== 1 || manifest.files[0] !== "concepts.json") {
    throw new PackCommandError(
      "Pack source manifest is not a schema 1 pack.",
      'manifest.json files must be exactly ["concepts.json"]',
    );
  }
  if (pinned && manifest.version !== version) {
    throw new PackCommandError("Pack source manifest version does not match the lock.", "manifest.json");
  }
}

function readBundledSource(env: NodeJS.ProcessEnv, id: string, lock: PackLockFile): PackSource {
  const pack = requireLockedPack(lock, id);
  const version = pack.latest;
  const hashes = pack.versions[version];
  if (hashes === undefined) {
    throw new PackCommandError("Pack lock is invalid. Reinstall Rocky to restore it.", `${id}@${version}`);
  }
  const directory = join(bundledPacksRoot(env), id, version);
  const files = readSourceDirectory(directory, `${id}/${version}`);
  for (const name of DATA_FILES) {
    const bytes = files.get(name);
    if (bytes === undefined || sha256Hex(bytes) !== hashes[name]) {
      throw new PackCommandError("Pack source failed verification. Nothing changed.", `${id}@${version}/${name}`);
    }
  }
  validateManifest(files, id, version, true);
  return { version, pinned: true, files };
}

function readDevSource(from: string | undefined, id: string): PackSource {
  if (from === undefined || from === "") {
    throw new PackCommandError("Pack source directory is missing. Nothing changed.");
  }
  const directory = resolve(from);
  const files = readSourceDirectory(directory, "from");
  validateManifest(files, id, DEV_VERSION, false);
  return { version: DEV_VERSION, pinned: false, files };
}

function directoryMatches(directory: string, files: Map<string, Buffer>): boolean {
  let names: string[];
  try {
    names = readdirSync(directory);
  } catch {
    return false;
  }
  if (names.length !== DATA_FILES.length) return false;
  for (const name of DATA_FILES) {
    const expected = files.get(name);
    const stat = lstatOrUndefined(join(directory, name));
    if (expected === undefined || stat === undefined) return false;
    if (stat.isSymbolicLink() || !stat.isFile() || stat.size > MAX_PACK_FILE_BYTES) return false;
    let bytes: Buffer;
    try {
      bytes = readFileSync(join(directory, name));
    } catch {
      return false;
    }
    if (!bytes.equals(expected)) return false;
  }
  return true;
}

function writeStagedVersion(idDirectory: string, version: string, files: Map<string, Buffer>): string {
  const staged = join(idDirectory, `${version}.part-${uniqueSuffix()}`);
  try {
    mkdirSync(staged);
    for (const name of DATA_FILES) {
      const bytes = files.get(name);
      if (bytes === undefined) throw new Error(`missing ${name}`);
      writeFileSync(join(staged, name), bytes, { flag: "wx" });
    }
  } catch (error) {
    removeTreeQuiet(staged);
    throw new PackCommandError(
      "Pack files could not be written. Nothing changed.",
      errorCode(error) ?? "unknown error",
    );
  }
  let matches: boolean;
  try {
    matches = directoryMatches(staged, files);
  } catch (error) {
    removeTreeQuiet(staged);
    throw error;
  }
  if (!matches) {
    removeTreeQuiet(staged);
    throw new PackCommandError("Pack files failed verification after writing. Nothing changed.", `${version}`);
  }
  return staged;
}

interface PublishedVersion {
  target: string;
  backup?: string;
  /** False when the installed bytes already matched and nothing was replaced. */
  created: boolean;
}

/**
 * Publish verified staged bytes over `<id>/<version>`. The previous directory is
 * renamed aside first and restored if the second rename fails, so a reader never
 * sees a half-written version. The caller keeps `backup` until the marker is
 * committed and removes it only after that succeeds.
 */
function publishVersion(
  id: string,
  idDirectory: string,
  version: string,
  staged: string,
  files: Map<string, Buffer>,
): PublishedVersion {
  try {
    return publishVersionBytes(id, idDirectory, version, staged, files);
  } catch (error) {
    removeTreeQuiet(staged);
    throw error;
  }
}

function publishVersionBytes(
  id: string,
  idDirectory: string,
  version: string,
  staged: string,
  files: Map<string, Buffer>,
): PublishedVersion {
  const target = join(idDirectory, version);
  const existing = lstatOrUndefined(target);
  if (existing !== undefined) {
    if (existing.isSymbolicLink() || !existing.isDirectory()) {
      removeTreeQuiet(staged);
      throw new PackCommandError("Pack directory is not a regular directory. Nothing changed.", target);
    }
    if (directoryMatches(target, files)) {
      removeTreeQuiet(staged);
      return { target, created: false };
    }
    const backup = join(idDirectory, `${version}.old-${uniqueSuffix()}`);
    try {
      renameSync(target, backup);
    } catch (error) {
      removeTreeQuiet(staged);
      throw new PackCommandError(
        "Pack files could not be put in place. The previous pack remains.",
        errorCode(error) ?? "unknown error",
      );
    }
    try {
      renameSync(staged, target);
    } catch (error) {
      let restored = false;
      try {
        renameSync(backup, target);
        restored = true;
      } catch {
        // The backup stays beside the target; the next command sweeps it.
      }
      removeTreeQuiet(staged);
      throw new PackCommandError(
        restored
          ? "Pack files could not be put in place. The previous pack remains."
          : `Pack files could not be put in place. Run rocky pack add ${id} again.`,
        errorCode(error) ?? "unknown error",
      );
    }
    return { target, backup, created: true };
  }
  try {
    renameSync(staged, target);
  } catch (error) {
    removeTreeQuiet(staged);
    throw new PackCommandError(
      "Pack files could not be put in place. Nothing changed.",
      errorCode(error) ?? "unknown error",
    );
  }
  return { target, created: true };
}

interface RollbackResult {
  restored: boolean;
  detail?: string;
}

/**
 * Undo a publication whose marker never committed. The previous directory is
 * moved back when one exists; a first install removes its unreferenced version.
 * A failed rollback leaves both recoverable paths in place for the next add.
 */
function rollbackPublishedVersion(publication: PublishedVersion): RollbackResult {
  if (!publication.created) return { restored: true };
  let newRemoved = false;
  try {
    rmSync(publication.target, { recursive: true, force: true });
    newRemoved = true;
  } catch {
    // The new directory is still in place; report both paths below.
  }
  if (publication.backup === undefined) {
    return newRemoved ? { restored: true } : { restored: false, detail: `new files: ${publication.target}` };
  }
  if (!newRemoved) {
    return {
      restored: false,
      detail: `previous files: ${publication.backup}; new files: ${publication.target}`,
    };
  }
  try {
    renameSync(publication.backup, publication.target);
    return { restored: true };
  } catch {
    return { restored: false, detail: `previous files: ${publication.backup}` };
  }
}

function isManagedDirectoryName(name: string): boolean {
  return name === DEV_VERSION || isSafeVersion(name) || TEMP_DIRECTORY_PATTERN.test(name);
}

function cleanupOtherVersions(idDirectory: string, keepVersion: string): void {
  let names: string[];
  try {
    names = readdirSync(idDirectory);
  } catch {
    return;
  }
  for (const name of names) {
    if (name === keepVersion || !isManagedDirectoryName(name)) continue;
    removeTreeQuiet(join(idDirectory, name));
  }
}

interface ManagedDirectory {
  path: string;
}

interface RemovePlan {
  idDirectory?: string;
  managed: ManagedDirectory[];
}

/**
 * Read and validate every managed entry before remove mutates anything. A
 * symlink or non-directory under a managed name refuses the whole command, so
 * one bad entry cannot leave valid siblings half-deleted.
 */
function planManagedDirectories(root: string, id: string): RemovePlan {
  const idDirectory = existingIdDirectory(root, id);
  if (idDirectory === undefined) return { managed: [] };
  let names: string[];
  try {
    names = readdirSync(idDirectory);
  } catch (error) {
    throw new PackCommandError(
      "Pack state could not be read. Nothing was removed.",
      `${idDirectory}: ${errorCode(error) ?? "unknown error"}`,
    );
  }
  const managed: ManagedDirectory[] = [];
  for (const name of names) {
    if (!isManagedDirectoryName(name)) continue;
    const path = join(idDirectory, name);
    const stat = lstatOrUndefined(path);
    if (stat === undefined) continue;
    if (stat.isSymbolicLink() || !stat.isDirectory()) {
      throw new PackCommandError("Pack directory is not a regular directory. Nothing was removed.", path);
    }
    managed.push({ path });
  }
  return { idDirectory, managed };
}

/**
 * Delete the prevalidated managed directories after the marker commit. A cleanup
 * failure is reported with the id and command that retries it; the next remove
 * sees no marker entry and finishes the leftover cleanup.
 */
function removeManagedDirectories(plan: RemovePlan, id: string, committed: boolean): void {
  for (const entry of plan.managed) {
    try {
      rmSync(entry.path, { recursive: true, force: true });
    } catch (error) {
      throw new PackCommandError(
        committed
          ? `Pack ${id} was removed from installed.json, but some files could not be deleted. Run rocky pack remove ${id} again.`
          : `Pack files could not be deleted. Run rocky pack remove ${id} again.`,
        `${entry.path}: ${errorCode(error) ?? "unknown error"}`,
      );
    }
  }
  if (plan.idDirectory !== undefined) removeDirectoryIfEmpty(plan.idDirectory);
}

/**
 * Install the lock's latest bundled version, or an unpinned `dev` source.
 * A malformed marker is rebuilt; an unreadable marker or failed source check
 * leaves every existing pack and the previous marker untouched.
 */
export async function addPack(opts: {
  id: string;
  from?: string;
  env: NodeJS.ProcessEnv;
}): Promise<InstalledPackStatus> {
  const { id, env } = opts;
  const lock = readPackLock(env);
  requireLockedPack(lock, id);
  const root = packsRoot(env);
  const release = acquireMutationLock(root);
  let idDirectory: string | undefined;
  try {
    const state = readMarker(root);
    const source = opts.from === undefined
      ? readBundledSource(env, id, lock)
      : readDevSource(opts.from, id);
    idDirectory = ensureIdDirectory(root, id);
    const staged = writeStagedVersion(idDirectory, source.version, source.files);
    const publication = publishVersion(id, idDirectory, source.version, staged, source.files);
    const entries = state.kind === "ok" ? normalizedEntries(state.marker, lock) : emptyRecord<PackEntry>();
    entries[id] = { version: source.version, pinned: source.pinned };
    try {
      writeMarkerAtomic(root, entries);
    } catch {
      const rollback = rollbackPublishedVersion(publication);
      if (rollback.restored) {
        throw new PackCommandError("installed.json could not be updated. The previous pack state remains.");
      }
      throw new PackCommandError(
        `installed.json could not be updated and the previous pack files could not be restored. Run rocky pack add ${id} again.`,
        rollback.detail,
      );
    }
    if (publication.backup !== undefined) removeTreeQuiet(publication.backup);
    cleanupOtherVersions(idDirectory, source.version);
    return { id, version: source.version, pinned: source.pinned, repaired: state.kind === "malformed" };
  } catch (error) {
    if (idDirectory !== undefined) removeDirectoryIfEmpty(idDirectory);
    throw error;
  } finally {
    release();
  }
}

/**
 * List marker entries that name a known pack, carry a safe version shape, and
 * still hold the two-file layout. Byte verification stays in the daemon.
 */
export function listPacks(env: NodeJS.ProcessEnv): PackStatus[] {
  const lock = readPackLock(env);
  const root = packsRoot(env);
  const state = readMarker(root);
  if (state.kind === "missing") return [];
  if (state.kind === "malformed") {
    throw new PackCommandError(
      "Pack state is unreadable. Run rocky pack add <id> to rebuild it.",
      "installed.json: not a schema 1 marker",
    );
  }
  const statuses: PackStatus[] = [];
  for (const [id, entry] of Object.entries(state.marker.packs)) {
    if (!hasOwnEntry(lock.packs, id) || !isEntryShapeValid(entry)) continue;
    const idDirectory = existingIdDirectory(root, id);
    if (idDirectory === undefined) continue;
    const directory = join(idDirectory, entry.version);
    const stat = lstatOrUndefined(directory);
    if (stat === undefined || stat.isSymbolicLink() || !stat.isDirectory()) continue;
    let names: string[];
    try {
      names = readdirSync(directory);
    } catch {
      continue;
    }
    if (names.length !== DATA_FILES.length) continue;
    if (!DATA_FILES.every((name) => {
      const fileStat = lstatOrUndefined(join(directory, name));
      return fileStat !== undefined && !fileStat.isSymbolicLink() && fileStat.isFile()
        && fileStat.size <= MAX_PACK_FILE_BYTES;
    })) {
      continue;
    }
    statuses.push({ id, version: entry.version, pinned: entry.pinned });
  }
  return statuses.sort((left, right) => (left.id < right.id ? -1 : left.id > right.id ? 1 : 0));
}

/** Remove one pack's managed version directories and its marker entry. */
export function removePack(id: string, env: NodeJS.ProcessEnv): boolean {
  const lock = readPackLock(env);
  requireLockedPack(lock, id);
  const root = packsRoot(env);
  const release = acquireMutationLock(root);
  try {
    const state = readMarker(root);
    if (state.kind === "malformed") {
      throw new PackCommandError(
        "Pack state is unreadable. Nothing was removed.",
        "installed.json: not a schema 1 marker",
      );
    }
    const plan = planManagedDirectories(root, id);
    const present = state.kind === "ok" && hasOwnEntry(state.marker.packs, id);
    if (present) {
      const entries = normalizedEntries(state.marker, lock);
      delete entries[id];
      try {
        writeMarkerAtomic(root, entries);
      } catch {
        throw new PackCommandError("Pack state was not updated. Nothing was removed.");
      }
    }
    removeManagedDirectories(plan, id, present);
    return present;
  } finally {
    release();
  }
}
