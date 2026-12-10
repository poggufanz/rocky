/**
 * Non-blocking async git diff helpers with bounded subprocess concurrency for
 * the localhost GUI server. Kept under `src/gui/` so the MCP read-only import
 * graph never pulls in `node:child_process.spawn`.
 */
import { spawn } from "node:child_process";
import {
  GIT_DIFF_MAX_BYTES,
  GIT_DIFF_TIMEOUT_MS,
  extractPatchText,
  firstShaFromOutput,
  isValidGitRef,
  type GitDiffOptions,
  type GitDiffResult,
} from "../core/git-diff.js";
import { redactSecretsAtBoundary } from "../core/redact.js";

export const DEFAULT_GIT_CONCURRENCY = 4;

export interface ConcurrencyPool {
  readonly limit: number;
  readonly active: number;
  readonly queued: number;
  run<T>(task: () => Promise<T>): Promise<T>;
}

/**
 * Bounded async task pool that caps concurrent child processes across all
 * GUI diff endpoints (`/api/bundles`, `/api/compare`, `/api/moments`).
 */
export function createConcurrencyPool(limit = DEFAULT_GIT_CONCURRENCY): ConcurrencyPool {
  const cap = Math.max(1, Math.floor(limit));
  let active = 0;
  const queue: Array<() => void> = [];

  const pump = (): void => {
    while (active < cap && queue.length > 0) {
      const start = queue.shift()!;
      start();
    }
  };

  return {
    get limit() {
      return cap;
    },
    get active() {
      return active;
    },
    get queued() {
      return queue.length;
    },
    run<T>(task: () => Promise<T>): Promise<T> {
      return new Promise<T>((resolve, reject) => {
        const execute = (): void => {
          active += 1;
          Promise.resolve()
            .then(task)
            .then(resolve, reject)
            .finally(() => {
              active -= 1;
              pump();
            });
        };
        if (active < cap) {
          execute();
        } else {
          queue.push(execute);
        }
      });
    },
  };
}

/** Shared server-wide pool gating all GUI async git subprocess spawns. */
export const gitConcurrencyPool: ConcurrencyPool = createConcurrencyPool(DEFAULT_GIT_CONCURRENCY);

export interface RunGitSafeAsyncOptions {
  timeoutMs?: number;
  maxOutputBytes?: number;
  cwd?: string;
  pool?: ConcurrencyPool;
}

export interface RunGitSafeResult {
  code: number;
  stdout: string;
  timedOut: boolean;
  truncated: boolean;
}

function spawnGitSafe(
  args: readonly string[],
  options: { timeoutMs: number; maxOutputBytes: number; cwd?: string },
): Promise<RunGitSafeResult> {
  return new Promise<RunGitSafeResult>((resolve) => {
    let settled = false;
    let timedOut = false;
    let truncated = false;
    let totalBytes = 0;
    const chunks: Buffer[] = [];
    let timer: ReturnType<typeof setTimeout> | undefined;

    const finish = (result: RunGitSafeResult): void => {
      if (settled) return;
      settled = true;
      if (timer !== undefined) {
        clearTimeout(timer);
        timer = undefined;
      }
      resolve(result);
    };

    let child: ReturnType<typeof spawn>;
    try {
      child = spawn("git", args, {
        shell: false,
        stdio: ["ignore", "pipe", "ignore"],
        env: { ...process.env, LC_ALL: "C", LANG: "C" },
        ...(options.cwd !== undefined ? { cwd: options.cwd } : {}),
      });
    } catch {
      finish({ code: 1, stdout: "", timedOut: false, truncated: false });
      return;
    }

    const terminate = (force = false): void => {
      try {
        if (!child.killed) {
          child.kill(force ? "SIGKILL" : undefined);
        }
      } catch {
        // Process may already have exited.
      }
    };

    if (options.timeoutMs > 0) {
      timer = setTimeout(() => {
        timedOut = true;
        terminate(true);
        child.stdout?.destroy();
        const stdout = chunks.length > 0 ? Buffer.concat(chunks, totalBytes).toString("utf8") : "";
        finish({ code: 1, stdout, timedOut: true, truncated });
      }, options.timeoutMs);
    }

    child.stdout?.on("data", (chunk: Buffer) => {
      if (settled || truncated) return;
      if (totalBytes + chunk.length >= options.maxOutputBytes) {
        const remaining = options.maxOutputBytes - totalBytes;
        if (remaining > 0) {
          chunks.push(chunk.subarray(0, remaining));
          totalBytes += remaining;
        }
        truncated = true;
        terminate(false);
        child.stdout?.destroy();
        return;
      }
      chunks.push(chunk);
      totalBytes += chunk.length;
    });

    child.on("error", () => {
      finish({ code: 1, stdout: "", timedOut: false, truncated: false });
    });

    child.on("close", (code) => {
      const stdout = chunks.length > 0 ? Buffer.concat(chunks, totalBytes).toString("utf8") : "";
      const effectiveTruncated = truncated || stdout.length >= options.maxOutputBytes - 1;
      finish({
        code: code ?? 1,
        stdout,
        timedOut,
        truncated: effectiveTruncated,
      });
    });
  });
}

/**
 * Non-blocking counterpart to `runGitSafe` in `src/core/git-diff.ts`.
 * Enforces `shell: false`, `LC_ALL=C`, `LANG=C`, `GIT_DIFF_TIMEOUT_MS`,
 * `GIT_DIFF_MAX_BYTES`, and shared bounded concurrency.
 */
export function runGitSafeAsync(
  args: readonly string[],
  options: RunGitSafeAsyncOptions = {},
): Promise<RunGitSafeResult> {
  const timeoutMs = options.timeoutMs ?? GIT_DIFF_TIMEOUT_MS;
  const maxOutputBytes = options.maxOutputBytes ?? GIT_DIFF_MAX_BYTES;
  const pool = options.pool ?? gitConcurrencyPool;
  return pool.run(() =>
    spawnGitSafe(args, {
      timeoutMs,
      maxOutputBytes,
      ...(options.cwd !== undefined ? { cwd: options.cwd } : {}),
    }),
  );
}

export interface GitDiffAsyncOptions extends GitDiffOptions {
  pool?: ConcurrencyPool;
}

/**
 * Async counterpart to `resolveGitDiff` in `src/core/git-diff.ts`.
 * Preserves the exact 3-stage correlation precedence and secret redaction.
 */
export async function resolveGitDiffAsyncWithMeta(
  options: GitDiffAsyncOptions,
): Promise<{ result: GitDiffResult | undefined; timedOut: boolean }> {
  const timeoutMs = options.timeoutMs ?? GIT_DIFF_TIMEOUT_MS;
  const maxOutputBytes = options.maxOutputBytes ?? GIT_DIFF_MAX_BYTES;
  const cwd = options.cwd ?? process.cwd();
  const file = options.file;
  const pool = options.pool;
  let anyTimedOut = false;

  // 1. Commit SHA/ref
  const head = options.head;
  if (isValidGitRef(head)) {
    try {
      const args = ["diff-tree", "-p", "-U2", head, ...(file ? ["--", file] : [])];
      const result = await runGitSafeAsync(args, { timeoutMs, maxOutputBytes, cwd, pool });
      if (result.timedOut) anyTimedOut = true;
      if (result.code === 0 && !result.timedOut && result.stdout.trim().length > 0) {
        const patch = extractPatchText(result.stdout);
        if (patch.length > 0) {
          const redacted = redactSecretsAtBoundary(patch);
          const commit = head.length > 7 ? head.slice(0, 7) : head;
          return { result: { commit, diff: redacted }, timedOut: false };
        }
      }
    } catch {
      // Fail open
    }
    return { result: undefined, timedOut: anyTimedOut };
  }

  // 2. Time-window lookup
  const ts = options.ts;
  if (typeof ts === "number" && Number.isSafeInteger(ts) && ts > 0) {
    try {
      const since = new Date(Math.max(0, ts - 60_000)).toISOString();
      const until = new Date(ts + 60_000).toISOString();
      const args = ["log", "-n", "1", `--since=${since}`, `--until=${until}`, "-p", "-U2", ...(file ? ["--", file] : [])];
      const result = await runGitSafeAsync(args, { timeoutMs, maxOutputBytes, cwd, pool });
      if (result.timedOut) anyTimedOut = true;
      if (result.code === 0 && !result.timedOut && result.stdout.trim().length > 0) {
        const commitMatch = /^commit\s+([0-9a-fA-F]+)/m.exec(result.stdout);
        const commit = commitMatch ? commitMatch[1].slice(0, 7) : undefined;
        const patch = extractPatchText(result.stdout);
        if (patch.length > 0) {
          const redacted = redactSecretsAtBoundary(patch);
          return { result: { commit, diff: redacted }, timedOut: false };
        }
      }
    } catch {
      // Fail open
    }
  }

  // 3. Working tree uncommitted changes (only for current/live moments)
  if (options.ts === undefined || Math.abs(Date.now() - options.ts) < 10 * 60_000) {
    try {
      const diffArgs = ["diff", "-U2", "HEAD", ...(file ? ["--", file] : [])];
      let result = await runGitSafeAsync(diffArgs, { timeoutMs, maxOutputBytes, cwd, pool });
      if (result.timedOut) anyTimedOut = true;
      if (result.code !== 0 && !result.timedOut) {
        result = await runGitSafeAsync(["diff", "-U2", ...(file ? ["--", file] : [])], {
          timeoutMs,
          maxOutputBytes,
          cwd,
          pool,
        });
        if (result.timedOut) anyTimedOut = true;
      }
      if (result.code === 0 && !result.timedOut && result.stdout.trim().length > 0) {
        const patch = extractPatchText(result.stdout);
        if (patch.length > 0) {
          const redacted = redactSecretsAtBoundary(patch);
          return { result: { commit: "uncommitted", diff: redacted }, timedOut: false };
        }
      }
    } catch {
      // Fail open
    }
  }

  return { result: undefined, timedOut: anyTimedOut };
}

export async function resolveGitDiffAsync(options: GitDiffAsyncOptions): Promise<GitDiffResult | undefined> {
  const { result } = await resolveGitDiffAsyncWithMeta(options);
  return result;
}

/**
 * Async counterpart to `firstShaAfter` in `src/core/git-diff.ts`.
 */
export async function firstShaAfterAsyncWithMeta(
  root: string,
  rel: string,
  opts: { base?: string; ts: number; capMs?: number; pool?: ConcurrencyPool },
): Promise<{ sha: string; timedOut: boolean }> {
  const runOpts: RunGitSafeAsyncOptions = {
    timeoutMs: GIT_DIFF_TIMEOUT_MS,
    maxOutputBytes: GIT_DIFF_MAX_BYTES,
    cwd: root,
    pool: opts.pool,
  };
  const base = opts.base;
  if (typeof base === "string" && base !== "unborn" && isValidGitRef(base)) {
    const res = await runGitSafeAsync(["log", "--reverse", "--format=%H", `${base}..HEAD`, "--", rel], runOpts);
    if (res.timedOut) return { sha: "", timedOut: true };
    if (res.code !== 0) return { sha: "", timedOut: false };
    return { sha: firstShaFromOutput(res.stdout), timedOut: false };
  }
  if (typeof opts.ts !== "number" || !Number.isSafeInteger(opts.ts) || opts.ts <= 0) {
    return { sha: "", timedOut: false };
  }
  const cap = typeof opts.capMs === "number" && Number.isSafeInteger(opts.capMs) && opts.capMs > 0
    ? opts.capMs
    : 8 * 60 * 60 * 1000;
  const since = new Date(opts.ts + 1000).toISOString();
  const until = new Date(opts.ts + cap).toISOString();
  const res = await runGitSafeAsync(
    ["log", "--reverse", "--format=%H", `--since=${since}`, `--until=${until}`, "--", rel],
    runOpts,
  );
  if (res.timedOut) return { sha: "", timedOut: true };
  if (res.code !== 0) return { sha: "", timedOut: false };
  return { sha: firstShaFromOutput(res.stdout), timedOut: false };
}

export async function firstShaAfterAsync(
  root: string,
  rel: string,
  opts: { base?: string; ts: number; capMs?: number; pool?: ConcurrencyPool },
): Promise<string> {
  const { sha } = await firstShaAfterAsyncWithMeta(root, rel, opts);
  return sha;
}
