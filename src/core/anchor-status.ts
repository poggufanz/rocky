import { createHash } from "node:crypto";
import { readFileSync, statSync } from "node:fs";
import { isAbsolute, relative, resolve } from "node:path";
import { isSafeRepoRelativePath, type RationaleFileAnchor } from "./memory-read.js";

/** Write-time cap: larger files are not hashed, so they get no anchor. */
export const MAX_ANCHOR_HASH_BYTES = 1024 * 1024;

/** sha256/32 of one repo-relative regular file under `cwd`; undefined when unsafe, unreadable, or over the cap. */
export function computeFileAnchor(cwd: string, relPath: string): RationaleFileAnchor | undefined {
  if (!isSafeRepoRelativePath(relPath)) return undefined;
  const abs = resolve(cwd, relPath);
  const rel = relative(resolve(cwd), abs);
  if (rel.length === 0 || rel.startsWith("..") || isAbsolute(rel)) return undefined;
  try {
    const st = statSync(abs);
    if (!st.isFile() || st.size > MAX_ANCHOR_HASH_BYTES) return undefined;
    const bytes = readFileSync(abs);
    // The file can grow between stat and read.
    if (bytes.length > MAX_ANCHOR_HASH_BYTES) return undefined;
    return { path: relPath, digest: createHash("sha256").update(bytes).digest("hex").slice(0, 32) };
  } catch {
    // ponytail: unreadable file means no anchor; the reason is still recorded.
    return undefined;
  }
}

/** Anchors for every readable named file, or undefined when none was named or none could be hashed. */
export function captureFileAnchors(cwd: string, files: readonly string[] | undefined): RationaleFileAnchor[] | undefined {
  if (files === undefined) return undefined;
  const anchors = files.flatMap((file) => computeFileAnchor(cwd, file) ?? []);
  return anchors.length === 0 ? undefined : anchors;
}
