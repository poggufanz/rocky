import { Buffer } from "node:buffer";
import { createHash } from "node:crypto";
import { closeSync, constants, fstatSync, lstatSync, openSync, readSync, realpathSync } from "node:fs";
import { isAbsolute, relative, resolve } from "node:path";
import { NO_BLOCK_FLAG, NO_FOLLOW_FLAG, regularDescriptorSafe, sameFilesystemIdentity } from "./fs-safety.js";
import { isSafeRepoRelativePath, type RationaleFileAnchor } from "./memory-read.js";

/** Write-time cap: larger files are not hashed, so they get no anchor. */
export const MAX_ANCHOR_HASH_BYTES = 1024 * 1024;

function inside(root: string, target: string): boolean {
  const rel = relative(root, target);
  return rel.length > 0 && !rel.startsWith("..") && !isAbsolute(rel);
}

/**
 * sha256/32 of one repo-relative regular file under `cwd`; undefined when the
 * path is unsafe, a symlink, resolves outside `cwd`, changes during the read,
 * or exceeds the cap. Mirrors the no-follow + identity-recheck read of
 * `readConsentedFileBytes`.
 */
export function computeFileAnchor(cwd: string, relPath: string): RationaleFileAnchor | undefined {
  if (!isSafeRepoRelativePath(relPath)) return undefined;
  try {
    const root = realpathSync(cwd);
    const target = resolve(root, relPath);
    if (!inside(root, target)) return undefined;
    const pre = lstatSync(target, { bigint: true });
    if (!regularDescriptorSafe(pre) || pre.size > BigInt(MAX_ANCHOR_HASH_BYTES)) return undefined;
    // A symlinked ancestor directory can still lead outside the root.
    if (!inside(root, realpathSync(target))) return undefined;
    const fd = openSync(target, constants.O_RDONLY | NO_FOLLOW_FLAG | NO_BLOCK_FLAG);
    try {
      const opened = fstatSync(fd, { bigint: true });
      if (!regularDescriptorSafe(opened) || !sameFilesystemIdentity(pre, opened)) return undefined;
      // One byte past the cap tells "exactly at cap" from "grew past it".
      const buf = Buffer.alloc(MAX_ANCHOR_HASH_BYTES + 1);
      let offset = 0;
      while (offset < buf.byteLength) {
        const read = readSync(fd, buf, offset, buf.byteLength - offset, null);
        if (read <= 0) break;
        offset += read;
      }
      if (offset > MAX_ANCHOR_HASH_BYTES) return undefined;
      const after = fstatSync(fd, { bigint: true });
      if (!sameFilesystemIdentity(opened, after) || after.size !== opened.size) return undefined;
      const digest = createHash("sha256").update(buf.subarray(0, offset)).digest("hex").slice(0, 32);
      return { path: relPath, digest };
    } finally {
      closeSync(fd);
    }
  } catch {
    // fail-open: an unreadable file gets no anchor; the reason is still recorded.
    return undefined;
  }
}

/** Anchors for every readable named file, or undefined when none was named or none could be hashed. */
export function captureFileAnchors(cwd: string, files: readonly string[] | undefined): RationaleFileAnchor[] | undefined {
  if (files === undefined) return undefined;
  const anchors = files.flatMap((file) => computeFileAnchor(cwd, file) ?? []);
  return anchors.length === 0 ? undefined : anchors;
}
