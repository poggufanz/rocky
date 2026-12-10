import { createHash } from "node:crypto";
import { join } from "node:path";
import { resolveRockyPaths } from "../core/state-paths.js";
import { canonicalPath } from "../core/memory-read.js";

/**
 * Pure listening store-path derivation. Zero node:fs imports:
 * computing a path never touches the disk. eviction/compaction lives in
 * event-log.ts; reads live in event-log-read.ts.
 */

export function listeningHome(home?: string): string {
  if (home !== undefined) return join(home, "listening");
  return join(resolveRockyPaths().home, "listening");
}

/**
 * Stable per-repo directory name. Hash, never the raw root (no traversal).
 * Hashes the canonical spelling so watcher (realpath), hook ingress
 * (canonical key), and GUI reads (typed path) land in one directory.
 */
export function repoSlug(canonicalRoot: string): string {
  return createHash("sha256").update(canonicalPath(canonicalRoot), "utf8").digest("hex").slice(0, 32);
}

export function repoDir(canonicalRoot: string, home?: string): string {
  return join(listeningHome(home), "repos", repoSlug(canonicalRoot));
}

export function eventsPath(canonicalRoot: string, home?: string): string {
  return join(repoDir(canonicalRoot, home), "events.jsonl");
}

export function nativeIdsDir(canonicalRoot: string, home?: string): string {
  return join(repoDir(canonicalRoot, home), "native-ids");
}

export function objectsDir(canonicalRoot: string, home?: string): string {
  return join(repoDir(canonicalRoot, home), "objects");
}

export function objectsUsagePath(canonicalRoot: string, home?: string): string {
  return join(repoDir(canonicalRoot, home), "objects-usage.json");
}

export function collectorPath(canonicalRoot: string, home?: string): string {
  return join(repoDir(canonicalRoot, home), "collector.json");
}

export function hostEventsPath(harnessId: string, home?: string): string {
  const safe = harnessId.replace(/[^a-z0-9-]/g, "");
  return join(listeningHome(home), "hosts", `${safe}.jsonl`);
}

export function hostNativeIdsDir(harnessId: string, home?: string): string {
  const safe = harnessId.replace(/[^a-z0-9-]/g, "");
  return join(listeningHome(home), "hosts", `${safe}.native-ids`);
}

export function consentsPath(home?: string): string {
  return join(listeningHome(home), "repo-consents.json");
}
