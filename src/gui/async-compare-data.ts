/**
 * Async counterparts to the diff resolution and caching helpers in
 * `src/core/compare-data.ts` for GUI HTTP routes. Uses `node:fs/promises`,
 * non-blocking `spawn` gated by `gitConcurrencyPool`, and in-flight promise
 * coalescing so parallel cache misses never spawn duplicate git lookups.
 */
import { access } from "node:fs/promises";
import {
  AFTER_CAP_MS,
  parsePatch,
  type CompareRec,
  type DiffResult,
  type DiffRow,
} from "../core/compare-data.js";
import { GIT_DIFF_MAX_BYTES, type GitDiffResult } from "../core/git-diff.js";
import { redactSecretsAtBoundary } from "../core/redact.js";
import {
  firstShaAfterAsyncWithMeta,
  resolveGitDiffAsyncWithMeta,
  runGitSafeAsync,
  type ConcurrencyPool,
} from "./async-git-diff.js";

const LS_FILES_TIMEOUT_MS = 8000;
const LS_FILES_MAX_BYTES = 1024 * 1024;
const SHA_BEFORE_TIMEOUT_MS = 4000;

export interface AsyncDiffIo {
  exists(p: string): Promise<boolean>;
  lsFiles(root: string): Promise<string[]>;
  resolve(opts: { ts: number; head?: string; file: string; cwd: string }): Promise<GitDiffResult | undefined>;
  lastShaBefore(root: string, rel: string, tsIso: string): Promise<string>;
  firstShaAfter(root: string, rel: string, opts: { base?: string; ts: number; capMs: number }): Promise<string>;
}

/** Async counterpart to `gitRootFor` in `src/core/compare-data.ts`. */
export async function gitRootForAsync(
  absPath: string,
  exists: (p: string) => Promise<boolean>,
): Promise<string | undefined> {
  const p = absPath.replace(/\\/g, "/");
  const lastSlash = p.lastIndexOf("/");
  if (lastSlash === -1) return undefined;
  let dir = lastSlash === 0 ? "/" : p.slice(0, lastSlash);

  // Skip nonexistent child directories first
  while (dir && dir !== "/" && !/^[a-zA-Z]:\/?$/.test(dir) && !(await exists(dir))) {
    const idx = dir.lastIndexOf("/");
    if (idx <= 0) {
      dir = idx === 0 ? "/" : "";
      break;
    }
    dir = dir.slice(0, idx);
  }

  let cur = dir;
  while (cur && cur.length > 0) {
    const gitDir = cur === "/" ? "/.git" : `${cur}/.git`;
    if (await exists(gitDir)) return cur;
    if (cur === "/" || /^[a-zA-Z]:\/?$/.test(cur)) break;
    const idx = cur.lastIndexOf("/");
    if (idx <= 0) {
      if (idx === 0) {
        cur = "/";
        if (await exists("/.git")) return "/";
      }
      break;
    }
    cur = cur.slice(0, idx);
  }
  return undefined;
}

const lsFilesCacheAsync = new Map<string, Map<string, string>>();
const lsFilesInFlight = new Map<string, Promise<Map<string, string>>>();

export function clearAsyncTrueCaseCache(): void {
  lsFilesCacheAsync.clear();
  lsFilesInFlight.clear();
}

/**
 * Async counterpart to `trueCaseRel` with in-flight promise coalescing so
 * parallel lookups for the same repo root execute `ls-files` only once.
 */
export async function trueCaseRelAsync(
  root: string,
  rel: string,
  lsFiles: (root: string) => Promise<string[]>,
): Promise<string> {
  const normRoot = root.replace(/\\/g, "/").replace(/\/+$/, "");
  let map = lsFilesCacheAsync.get(normRoot);
  if (!map) {
    let pending = lsFilesInFlight.get(normRoot);
    if (!pending) {
      pending = Promise.resolve().then(async () => {
        try {
          const built = new Map<string, string>();
          const files = await lsFiles(normRoot);
          for (const f of files) {
            if (f) {
              const normF = f.replace(/\\/g, "/");
              built.set(normF.toLowerCase(), normF);
            }
          }
          lsFilesCacheAsync.set(normRoot, built);
          return built;
        } finally {
          if (lsFilesInFlight.get(normRoot) === pending) {
            lsFilesInFlight.delete(normRoot);
          }
        }
      });
      lsFilesInFlight.set(normRoot, pending);
    }
    try {
      map = await pending;
    } catch {
      map = new Map<string, string>();
    }
  }
  const normRel = rel.replace(/\\/g, "/");
  return map.get(normRel.toLowerCase()) ?? rel;
}

async function diffForAsyncInternal(
  filePath: string,
  rec: CompareRec,
  io: AsyncDiffIo,
): Promise<{ result: DiffResult; transientError: boolean }> {
  const buildMsgRows = (messages: string[]): DiffRow[] => {
    const rows: DiffRow[] = messages.map((t) => ({ k: "m" as const, t }));
    if (rec.excerpt) {
      rows.push(
        { k: "m", t: "" },
        { k: "m", t: "Excerpt recorded by rocky:" },
        ...String(rec.excerpt)
          .split(/\r?\n/)
          .slice(0, 20)
          .map((t) => ({ k: "x" as const, t: redactSecretsAtBoundary(t) })),
      );
    }
    return rows;
  };

  let transientError = false;

  try {
    if (typeof rec.snapshot === "string" && rec.snapshot.trim().length > 0) {
      const shortBase = typeof rec.baseHead === "string" && /^[0-9a-fA-F]{4,128}$/.test(rec.baseHead)
        ? rec.baseHead.slice(0, 7)
        : undefined;
      return {
        result: {
          ...(shortBase === undefined ? {} : { commit: shortBase }),
          stored: true,
          rows: parsePatch(rec.snapshot),
        },
        transientError: false,
      };
    }

    let abs = filePath.replace(/\\/g, "/");
    if (/[a-zA-Z]:[^/]/.test(abs)) {
      return {
        result: { rows: buildMsgRows(["(malformed file path)"]) },
        transientError: false,
      };
    }
    if (!/^[a-zA-Z]:\//.test(abs) && !abs.startsWith("/") && rec.cwd) {
      abs = rec.cwd.replace(/\\/g, "/").replace(/\/+$/, "") + "/" + abs;
    }

    const root = await gitRootForAsync(abs, io.exists);
    if (!root) {
      return {
        result: { rows: buildMsgRows(["(no .git above this file —", " rocky cannot scope a diff to it)"]) },
        transientError: false,
      };
    }

    const relPath = root.endsWith("/") ? abs.slice(root.length) : abs.slice(root.length + 1);
    if (/^[a-zA-Z]:/.test(relPath) || relPath.startsWith("../")) {
      return {
        result: { rows: buildMsgRows(["(file outside git repository)"]) },
        transientError: false,
      };
    }
    const rel = await trueCaseRelAsync(root, relPath, io.lsFiles);

    const res = await io.resolve({ ts: rec.ts, head: rec.head, file: rel, cwd: root });
    if (res && res.diff) {
      return { result: { commit: res.commit, rows: parsePatch(res.diff) }, transientError: false };
    }
    if (rec.head && /^[0-9a-fA-F]{4,128}$/.test(rec.head) && rec.kind !== "rationale") {
      return {
        result: { rows: buildMsgRows(["(no change to this file in this commit)"]) },
        transientError: false,
      };
    }

    const tryAfter = async (): Promise<DiffResult | undefined> => {
      let child = "";
      try {
        child = (await io.firstShaAfter(root, rel, { base: rec.head ?? rec.baseHead, ts: rec.ts, capMs: AFTER_CAP_MS })) || "";
      } catch {
        transientError = true;
        child = "";
      }
      const after = child ? await io.resolve({ ts: rec.ts, head: child, file: rel, cwd: root }) : undefined;
      if (after && after.diff) {
        return { commit: after.commit, after: true, rows: parsePatch(after.diff) };
      }
      return undefined;
    };

    if (rec.kind === "rationale") {
      const after = await tryAfter();
      if (after) return { result: after, transientError: false };
    }

    const until = new Date(rec.ts).toISOString();
    let sha = "";
    try {
      sha = (await io.lastShaBefore(root, rel, until)) || "";
    } catch {
      transientError = true;
      sha = "";
    }

    const prior = sha ? await io.resolve({ ts: rec.ts, head: sha, file: rel, cwd: root }) : undefined;
    if (prior && prior.diff) {
      return { result: { commit: prior.commit, prior: true, rows: parsePatch(prior.diff) }, transientError: false };
    }

    if (rec.kind !== "rationale") {
      const after = await tryAfter();
      if (after) return { result: after, transientError: false };
    }

    return {
      result: { rows: buildMsgRows(["(no change to this file before this moment)"]) },
      transientError,
    };
  } catch {
    return {
      result: { rows: buildMsgRows(["(git diff unavailable)"]) },
      transientError: true,
    };
  }
}

/**
 * Async counterpart to `diffFor` in `src/core/compare-data.ts`.
 * Preserves exact attribution precedence, message rows, and secret redaction.
 */
export async function diffForAsync(
  filePath: string,
  rec: CompareRec,
  io: AsyncDiffIo,
): Promise<DiffResult> {
  const { result } = await diffForAsyncInternal(filePath, rec, io);
  return result;
}

const resolveCacheAsync = new Map<string, GitDiffResult | undefined>();
const resolveInFlight = new Map<string, Promise<GitDiffResult | undefined>>();
const shaBeforeCacheAsync = new Map<string, string>();
const shaBeforeInFlight = new Map<string, Promise<string>>();
const shaAfterCacheAsync = new Map<string, string>();
const shaAfterInFlight = new Map<string, Promise<string>>();
const diffCacheAsync = new Map<string, DiffResult>();
const diffInFlight = new Map<string, Promise<DiffResult>>();

export function clearAsyncDiffCache(): void {
  diffCacheAsync.clear();
  diffInFlight.clear();
  resolveCacheAsync.clear();
  resolveInFlight.clear();
  shaBeforeCacheAsync.clear();
  shaBeforeInFlight.clear();
  shaAfterCacheAsync.clear();
  shaAfterInFlight.clear();
}

export function createDiffIoAsync(pool?: ConcurrencyPool): AsyncDiffIo {
  return {
    exists: async (p: string): Promise<boolean> => {
      try {
        await access(p);
        return true;
      } catch {
        return false;
      }
    },
    lsFiles: async (root: string): Promise<string[]> => {
      const res = await runGitSafeAsync(["-C", root, "ls-files"], {
        timeoutMs: LS_FILES_TIMEOUT_MS,
        maxOutputBytes: LS_FILES_MAX_BYTES,
        pool,
      });
      if (res.timedOut) throw new Error("git ls-files timed out");
      if (res.code !== 0) return [];
      return res.stdout.split(/\r?\n/);
    },
    resolve: (opts: { ts: number; head?: string; file: string; cwd: string }): Promise<GitDiffResult | undefined> => {
      const key = opts.head ? `${opts.cwd}::${opts.file}::${opts.head}` : `${opts.cwd}::${opts.file}::${opts.ts}`;
      if (resolveCacheAsync.has(key)) {
        return Promise.resolve(resolveCacheAsync.get(key));
      }
      const existing = resolveInFlight.get(key);
      if (existing) return existing;

      const pending = Promise.resolve().then(async () => {
        try {
          const { result, timedOut } = await resolveGitDiffAsyncWithMeta({ ...opts, pool });
          if (timedOut) {
            throw new Error("git diff timed out");
          }
          resolveCacheAsync.set(key, result);
          return result;
        } finally {
          if (resolveInFlight.get(key) === pending) {
            resolveInFlight.delete(key);
          }
        }
      });
      resolveInFlight.set(key, pending);
      return pending;
    },
    lastShaBefore: (root: string, rel: string, tsIso: string): Promise<string> => {
      const key = `${root}::${rel}::${tsIso}`;
      if (shaBeforeCacheAsync.has(key)) {
        return Promise.resolve(shaBeforeCacheAsync.get(key)!);
      }
      const existing = shaBeforeInFlight.get(key);
      if (existing) return existing;

      const pending = Promise.resolve().then(async () => {
        try {
          const res = await runGitSafeAsync(
            ["-C", root, "log", "-n", "1", "--format=%H", `--until=${tsIso}`, "--", rel],
            { timeoutMs: SHA_BEFORE_TIMEOUT_MS, maxOutputBytes: GIT_DIFF_MAX_BYTES, pool },
          );
          if (res.timedOut) {
            throw new Error("git log --until timed out");
          }
          const sha = res.code === 0 ? res.stdout.trim() : "";
          shaBeforeCacheAsync.set(key, sha);
          return sha;
        } finally {
          if (shaBeforeInFlight.get(key) === pending) {
            shaBeforeInFlight.delete(key);
          }
        }
      });
      shaBeforeInFlight.set(key, pending);
      return pending;
    },
    firstShaAfter: (root: string, rel: string, opts: { base?: string; ts: number; capMs: number }): Promise<string> => {
      const key = `${root}::${rel}::${opts.base ?? opts.ts}`;
      if (shaAfterCacheAsync.has(key)) {
        return Promise.resolve(shaAfterCacheAsync.get(key)!);
      }
      const existing = shaAfterInFlight.get(key);
      if (existing) return existing;

      const pending = Promise.resolve().then(async () => {
        try {
          const { sha, timedOut } = await firstShaAfterAsyncWithMeta(root, rel, { ...opts, pool });
          if (timedOut) {
            throw new Error("git log firstShaAfter timed out");
          }
          shaAfterCacheAsync.set(key, sha);
          return sha;
        } finally {
          if (shaAfterInFlight.get(key) === pending) {
            shaAfterInFlight.delete(key);
          }
        }
      });
      shaAfterInFlight.set(key, pending);
      return pending;
    },
  };
}

export const defaultDiffIoAsync: AsyncDiffIo = createDiffIoAsync();

/**
 * Async counterpart to `getCachedDiff` in `src/core/compare-data.ts`.
 * Coalesces concurrent cache misses via `diffInFlight` and evicts the
 * in-flight entry in `finally` so transient errors/timeouts never poison
 * future calls.
 */
export function getCachedDiffAsync(
  filePath: string,
  rec: CompareRec,
  io: AsyncDiffIo = defaultDiffIoAsync,
): Promise<DiffResult> {
  const key = rec.head ? `${filePath}@head:${rec.head}` : `${filePath}@${rec.ts}`;
  const cached = diffCacheAsync.get(key);
  if (cached !== undefined) {
    return Promise.resolve(cached);
  }
  const existing = diffInFlight.get(key);
  if (existing !== undefined) {
    return existing;
  }

  const pending = Promise.resolve().then(async () => {
    try {
      const { result, transientError } = await diffForAsyncInternal(filePath, rec, io);
      if (!transientError) {
        diffCacheAsync.set(key, result);
      }
      return result;
    } finally {
      if (diffInFlight.get(key) === pending) {
        diffInFlight.delete(key);
      }
    }
  });
  diffInFlight.set(key, pending);
  return pending;
}
