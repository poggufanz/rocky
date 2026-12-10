import {
  closeSync,
  constants,
  fstatSync,
  lstatSync,
  openSync,
  readSync,
  realpathSync,
  type BigIntStats,
  type Stats,
} from "node:fs";
import { posix, win32 } from "node:path";

export function isStrictlyUnder(child: string, parent: string, platform: NodeJS.Platform = process.platform): boolean {
  const api = platform === "win32" ? win32 : posix;
  const relative = api.relative(parent, child);
  return relative !== "" && relative !== ".." && !relative.startsWith(`..${api.sep}`) && !api.isAbsolute(relative);
}

/**
 * Node exposes O_NOFOLLOW on POSIX but not on native Windows.  Keep this
 * capability decision in one place so every bounded local writer applies the
 * same policy.  Callers must still compare lstat/fstat identities before and
 * after a read or mutation; a zero Windows flag is never treated as proof of
 * reparse safety.
 *
 * Documented platform boundary: native Windows offers
 * no path-only Node API that atomically excludes ancestor-directory reparse
 * or replacement races.  The implemented policy is bounded before/after
 * identity checking — capture parent and target BigInt identities, mutate,
 * then recheck — which detects but cannot atomically prevent a race in the
 * window between checks.  When no usable descriptor identity exists the
 * operation fails closed; a pathname statSync fallback is forbidden because
 * it follows reparse points.
 */
export const NO_FOLLOW_FLAG = process.platform === "win32" ? 0 : constants.O_NOFOLLOW;
export const NO_BLOCK_FLAG = process.platform === "win32" ? 0 : constants.O_NONBLOCK;
export const WINDOWS_REPARSE_PROOF = process.platform !== "win32";

type FilesystemStats = Stats | BigIntStats;

export function regularDescriptorSafe(stats: FilesystemStats | undefined): boolean {
  return stats !== undefined && stats.isFile() && !stats.isSymbolicLink();
}

function filesystemNodeSafe(stats: FilesystemStats | undefined): boolean {
  return stats !== undefined && (stats.isFile() || stats.isDirectory()) && !stats.isSymbolicLink();
}

export function filesystemIdentity(stats: FilesystemStats | undefined): readonly [bigint, bigint] | undefined {
  if (stats === undefined || !filesystemNodeSafe(stats)) return undefined;
  const dev = typeof stats.dev === "bigint"
    ? stats.dev
    : Number.isSafeInteger(stats.dev) ? BigInt(stats.dev) : undefined;
  const ino = typeof stats.ino === "bigint"
    ? stats.ino
    : Number.isSafeInteger(stats.ino) ? BigInt(stats.ino) : undefined;
  if (dev === undefined || ino === undefined || dev < 0n || ino < 0n || (dev === 0n && ino === 0n)) return undefined;
  return [dev, ino];
}

export function sameFilesystemIdentity(left: FilesystemStats | undefined, right: FilesystemStats | undefined): boolean {
  const leftIdentity = filesystemIdentity(left);
  const rightIdentity = filesystemIdentity(right);
  if (leftIdentity !== undefined && rightIdentity !== undefined) {
    return leftIdentity[0] === rightIdentity[0] && leftIdentity[1] === rightIdentity[1];
  }
  // Native Windows may expose coarse/unsafe inode fields.  Callers must not
  // use a pathname-only mutation in that case; fail closed at the boundary.
  return false;
}

export interface ConfineCanonicalOptions {
  platform?: NodeJS.Platform;
  resolveRealpath?: (path: string) => string;
}

/**
 * Returns true when `candidate` equals or sits strictly under `root` on the
 * given platform. Both paths are normalized with the platform path API and
 * case-folded on win32 so drive letters and case differences do not split
 * valid repo paths.
 */
export function isSameOrUnder(
  candidate: string,
  root: string,
  platform: NodeJS.Platform = process.platform,
): boolean {
  const api = platform === "win32" ? win32 : posix;
  const fold = (value: string): string => {
    const resolved = api.resolve(value);
    return platform === "win32" ? resolved.toLowerCase() : resolved;
  };
  const normRoot = fold(root);
  const normCandidate = fold(candidate);
  if (normCandidate === normRoot) return true;
  const rel = api.relative(normRoot, normCandidate);
  return rel !== "" && rel !== ".." && !rel.startsWith(`..${api.sep}`) && !api.isAbsolute(rel);
}

/**
 * Resolves both `root` and `candidate` through `realpathSync` and verifies
 * that the canonical candidate equals or sits strictly under the canonical
 * `root`. Fails closed (`undefined`) on missing targets, dangling symlinks,
 * symlink escapes, or any `realpathSync` error.
 */
export function confineCanonicalPath(
  root: string,
  candidate: string,
  options: ConfineCanonicalOptions = {},
): string | undefined {
  if (typeof root !== "string" || root.length === 0 || typeof candidate !== "string") return undefined;
  const platform = options.platform ?? process.platform;
  const api = platform === "win32" ? win32 : posix;
  const resolveReal = options.resolveRealpath ?? realpathSync;
  try {
    const canonicalRoot = resolveReal(api.resolve(root));
    const joined = api.resolve(root, candidate);
    const canonicalCandidate = resolveReal(joined);
    if (!isSameOrUnder(canonicalCandidate, canonicalRoot, platform)) return undefined;
    return canonicalCandidate;
  } catch {
    return undefined;
  }
}

/**
 * Opens a regular, non-symlink file with `NO_FOLLOW_FLAG`, verifies `lstat` vs
 * `fstat` identity and `maxBytes`, and reads at most `maxBytes` bytes.
 * Fails closed (`undefined`) on symlinks, directories, FIFOs, oversize files,
 * races, or any I/O error.
 */
export function readRegularFileBufferBounded(filePath: string, maxBytes: number): Buffer | undefined {
  if (typeof filePath !== "string" || filePath.length === 0 || !Number.isFinite(maxBytes) || maxBytes < 0) {
    return undefined;
  }
  const limit = Math.floor(maxBytes);
  let fd = -1;
  try {
    const before = lstatSync(filePath, { bigint: true });
    if (!regularDescriptorSafe(before) || before.size > BigInt(limit)) return undefined;
    fd = openSync(filePath, constants.O_RDONLY | NO_FOLLOW_FLAG | NO_BLOCK_FLAG);
    const opened = fstatSync(fd, { bigint: true });
    if (!regularDescriptorSafe(opened) || !sameFilesystemIdentity(before, opened) || opened.size > BigInt(limit)) {
      return undefined;
    }
    const chunks: Buffer[] = [];
    let total = 0;
    const chunkSize = Math.min(64 * 1024, Math.max(1, limit + 1));
    const buf = Buffer.allocUnsafe(chunkSize);
    for (;;) {
      const remaining = limit + 1 - total;
      const toRead = Math.min(buf.length, remaining);
      const count = readSync(fd, buf, 0, toRead, null);
      if (count === 0) break;
      total += count;
      if (total > limit) return undefined;
      chunks.push(Buffer.from(buf.subarray(0, count)));
    }
    const after = fstatSync(fd, { bigint: true });
    if (!regularDescriptorSafe(after) || !sameFilesystemIdentity(before, after)) return undefined;
    return chunks.length === 1 ? chunks[0]! : Buffer.concat(chunks, total);
  } catch {
    return undefined;
  } finally {
    if (fd >= 0) {
      try {
        closeSync(fd);
      } catch {
        // ignore close errors
      }
    }
  }
}

export function readRegularFileBounded(filePath: string, maxBytes: number): string | undefined {
  const buf = readRegularFileBufferBounded(filePath, maxBytes);
  return buf === undefined ? undefined : buf.toString("utf8");
}

export function readConfinedFileBuffer(
  root: string,
  candidate: string,
  maxBytes: number,
  options?: ConfineCanonicalOptions,
): Buffer | undefined {
  const canonical = confineCanonicalPath(root, candidate, options);
  if (canonical === undefined) return undefined;
  return readRegularFileBufferBounded(canonical, maxBytes);
}

export function readConfinedFile(
  root: string,
  candidate: string,
  maxBytes: number,
  options?: ConfineCanonicalOptions,
): string | undefined {
  const canonical = confineCanonicalPath(root, candidate, options);
  if (canonical === undefined) return undefined;
  return readRegularFileBounded(canonical, maxBytes);
}
