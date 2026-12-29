/**
 * Process spawning for `rocky run` (and, later, `rocky watch`).
 *
 * Streams a child's stdout/stderr through untouched, same as before, but
 * keeps only a bounded tail of stderr in memory instead of concatenating
 * the whole stream: 200 MB of stderr used to mean 297 MB of peak RSS,
 * growing linearly with the child's output. `runProcess` never lets stored
 * stderr grow past `tailLines` lines of at most `maxLineBytes` bytes each.
 */

import { spawn, spawnSync } from "node:child_process";
import { existsSync, statSync } from "node:fs";
import { constants } from "node:os";
import { isAbsolute } from "node:path";
import type { Readable, Writable } from "node:stream";
import { StringDecoder } from "node:string_decoder";
import { commandIdentity, firstSignalLine } from "./fingerprint.js";
import { trackChildStderr } from "../ui/rocky.js";

export const TAIL_LINES = 200;
export const MAX_LINE_BYTES = 4096;

/**
 * Exit codes that mean "the user cancelled", not "the command failed":
 * 130 = SIGINT (Ctrl-C), 143 = SIGTERM. A cancelled run is not a memory
 * event — no record, no speaking. Deliberately NOT generalized further;
 * any other code needs its own evidence.
 */
export const CANCEL_CODES: ReadonlySet<number> = new Set([130, 143]);

export interface ExecOptions {
  tailLines?: number; // default TAIL_LINES
  maxLineBytes?: number; // default MAX_LINE_BYTES
  /** Shell mode for the child; defaults to bash on POSIX when available, else true. */
  shell?: boolean | string;
  /** Optional argv following the executable when shell is false. */
  args?: readonly string[];
  /**
   * Capture a bounded tail of stdout while streaming it through untouched.
   * Defaults to `!process.stdout.isTTY` so interactive TTYs keep native TTY
   * behavior while piped/agent shells capture stdout-only errors (e.g. `tsc`,
   * `node --test`).
   */
  captureStdout?: boolean;
  /** Silence threshold. undefined = no timer at all (the `run` behavior). */
  idleMs?: number;
  /** Called every time the threshold is crossed again; ms since last stderr. */
  onIdle?: (elapsedMs: number) => void;
}

export interface ExecResult {
  /** True only after Node reports that the child process was spawned. */
  started: boolean;
  code: number;
  /** The bounded stderr tail joined with "\n". */
  stderr: string;
  /** The bounded stderr tail, newest last. */
  tail: string[];
  /** Bounded stdout tail when captured (non-TTY or captureStdout: true). */
  stdout?: string;
  /** Bounded stdout tail lines, newest last, when captured. */
  stdoutTail?: string[];
  durationMs: number;
}

export interface GitResult {
  code: number;
  stdout: string;
  stderr: string;
  timedOut: boolean;
  outputLimitExceeded: boolean;
}

export interface GitOptions {
  /** Opt-in deadline. Omitted callers retain the prior unlimited behavior. */
  timeoutMs?: number;
  /** Opt-in combined stdout/stderr memory cap. The child is killed as soon as it is exceeded. */
  maxOutputBytes?: number;
  /** Working directory for the git child process. */
  cwd?: string;
}

interface GitTestShim {
  executable: string;
  script: string;
}

interface GitSpawnCommand {
  command: string;
  prefix: string[];
}

/**
 * Resolve the bounded process-test seam. Normal invocations always execute
 * the `git` executable from PATH. Tests may provide an explicit absolute
 * executable plus script together with the explicit test-mode marker; both
 * are validated as regular files and argv stays separate from the command, so
 * this cannot become a shell injection path or an ambient production override.
 */
function gitSpawnCommand(): GitSpawnCommand | null {
  const raw = process.env.ROCKY_GIT_TEST_SHIM;
  if (raw === undefined || process.env.ROCKY_GIT_TEST_MODE !== "1") {
    return { command: "git", prefix: [] };
  }
  try {
    const parsed: unknown = JSON.parse(raw);
    if (typeof parsed !== "object" || parsed === null) return null;
    const candidate = parsed as Partial<GitTestShim>;
    if (typeof candidate.executable !== "string" || typeof candidate.script !== "string"
      || !isAbsolute(candidate.executable) || !isAbsolute(candidate.script)
      || !statSync(candidate.executable).isFile() || !statSync(candidate.script).isFile()) {
      return null;
    }
    return { command: candidate.executable, prefix: [candidate.script] };
  } catch {
    return null;
  }
}

/** Execute git with argv boundaries intact and capture its output. */
export function runGit(
  args: readonly string[],
  input?: string,
  options: GitOptions = {},
): Promise<GitResult> {
  return new Promise((resolve) => {
    // Git's fatal messages are the only way to tell "no repository here" from
    // "this repository is broken" — both exit 128 — so the locale is pinned
    // rather than left to whatever the user's shell exports.
    const command = gitSpawnCommand();
    if (command === null) {
      resolve({
        code: 127,
        stdout: "",
        stderr: "invalid ROCKY_GIT_TEST_SHIM; git process not started",
        timedOut: false,
        outputLimitExceeded: false,
      });
      return;
    }
    const child = spawn(command.command, [...command.prefix, ...args], {
      shell: false,
      windowsHide: true,
      stdio: ["pipe", "pipe", "pipe"],
      env: { ...process.env, LC_ALL: "C", LANG: "C" },
      ...(options.cwd !== undefined ? { cwd: options.cwd } : {}),
    });
    const stdout: Buffer[] = [];
    const stderr: Buffer[] = [];
    let outputBytes = 0;
    let timedOut = false;
    let outputLimitExceeded = false;
    let settled = false;
    let timer: NodeJS.Timeout | undefined;
    const finish = (code: number): void => {
      if (settled) return;
      settled = true;
      if (timer !== undefined) clearTimeout(timer);
      resolve({
        code,
        stdout: Buffer.concat(stdout).toString("utf8"),
        stderr: Buffer.concat(stderr).toString("utf8"),
        timedOut,
        outputLimitExceeded,
      });
    };

    const keepOutput = (target: Buffer[], chunk: Buffer): void => {
      const limit = options.maxOutputBytes;
      if (limit === undefined) {
        target.push(chunk);
        return;
      }
      const remaining = Math.max(0, limit - outputBytes);
      if (remaining > 0) {
        const kept = chunk.length <= remaining ? chunk : chunk.subarray(0, remaining);
        target.push(kept);
        outputBytes += kept.length;
      }
      if (chunk.length > remaining) {
        outputLimitExceeded = true;
        child.kill("SIGKILL");
      }
    };

    child.stdout.on("data", (chunk: Buffer) => keepOutput(stdout, chunk));
    child.stderr.on("data", (chunk: Buffer) => keepOutput(stderr, chunk));
    child.stdin.on("error", () => { /* spawn failure is reported by the child itself */ });
    child.on("error", (error) => {
      stderr.push(Buffer.from(error.message));
      finish(127);
    });
    child.on("close", (code, signal) => finish(code ?? signalExit(signal)));
    if (options.timeoutMs !== undefined) {
      timer = setTimeout(() => {
        timedOut = true;
        child.kill("SIGKILL");
      }, options.timeoutMs);
    }
    child.stdin.end(input);
  });
}

/** Synchronous git execution with argv boundaries intact, bounded by timeout and buffer limits. */
export function runGitSync(
  args: readonly string[],
  input?: string,
  options: GitOptions = {},
): GitResult {
  const command = gitSpawnCommand();
  if (command === null) {
    return {
      code: 127,
      stdout: "",
      stderr: "invalid ROCKY_GIT_TEST_SHIM; git process not started",
      timedOut: false,
      outputLimitExceeded: false,
    };
  }
  const result = spawnSync(command.command, [...command.prefix, ...args], {
    shell: false,
    windowsHide: true,
    input,
    stdio: ["pipe", "pipe", "pipe"],
    encoding: "utf8",
    maxBuffer: options.maxOutputBytes ?? 32768,
    timeout: options.timeoutMs ?? 5000,
    env: { ...process.env, LC_ALL: "C", LANG: "C" },
    ...(options.cwd !== undefined ? { cwd: options.cwd } : {}),
  });
  const timedOut = result.error !== undefined && (result.error as any).code === "ETIMEDOUT";
  const outputLimitExceeded = result.error !== undefined && (result.error as any).code === "ENOBUFS";
  return {
    code: result.status ?? (result.error ? 1 : 0),
    stdout: result.stdout ?? "",
    stderr: result.stderr ?? "",
    timedOut,
    outputLimitExceeded,
  };
}

/** Exported for tests: the ring buffer, independent of any child process. */
export interface TailBuffer {
  push(chunk: string): void;
  end(): string[];
}

/**
 * Truncate to at most `maxBytes` UTF-8 bytes, keeping the leading bytes.
 * `Buffer.write` stops before a multi-byte character it can't fit whole, so
 * this never emits a split/corrupted character at the cut point.
 */
function truncateBytes(line: string, maxBytes: number): string {
  if (Buffer.byteLength(line, "utf8") <= maxBytes) return line;
  const buf = Buffer.alloc(maxBytes);
  const written = buf.write(line, 0, maxBytes, "utf8");
  return buf.toString("utf8", 0, written);
}

export function createTailBuffer(
  tailLines: number = TAIL_LINES,
  maxLineBytes: number = MAX_LINE_BYTES,
): TailBuffer {
  const lines: string[] = [];
  let partial = "";

  function pushLine(line: string): void {
    lines.push(truncateBytes(line, maxLineBytes));
    if (lines.length > tailLines) lines.shift();
  }

  return {
    push(chunk: string): void {
      partial += chunk;
      const parts = partial.split("\n");
      partial = parts.pop() ?? "";
      for (const line of parts) pushLine(line);
      // Cap the still-accumulating, not-yet-terminated line on every call —
      // not just at end() — so a single huge line with no newline is never
      // held in full in memory.
      if (Buffer.byteLength(partial, "utf8") > maxLineBytes) {
        partial = truncateBytes(partial, maxLineBytes);
      }
    },
    end(): string[] {
      if (partial.length > 0) pushLine(partial);
      partial = "";
      return lines;
    },
  };
}

/** Shell convention: a command killed by signal N exits with 128 + N. */
export function signalExit(signal: NodeJS.Signals | null): number {
  if (!signal) return 1;
  const number = constants.signals[signal];
  return typeof number === "number" ? 128 + number : 1;
}

/**
 * Select the diagnostic text for fingerprinting and failure excerpts.
 *
 * `stderr` stays authoritative whenever it carries an error signal or stdout is
 * empty. When `stderr` is empty — or carries no error signal while `stdout`
 * does (e.g. `tsc` and `node --test`, which print diagnostics to stdout) —
 * fall back to the bounded `stdout` tail so distinct failures do not collapse
 * onto an empty-stderr command fingerprint.
 */
export function failureDiagnosticText(result: Pick<ExecResult, "stderr" | "stdout">): string {
  const stderr = result.stderr;
  const stdout = result.stdout ?? "";
  if (stdout.trim().length === 0) return stderr;
  if (stderr.trim().length === 0) return stdout;
  if (firstSignalLine(stderr) === undefined && firstSignalLine(stdout) !== undefined) {
    return stdout;
  }
  return stderr;
}

const NO_MATCH_SEARCH_COMMANDS = new Set(["rg", "grep", "egrep", "fgrep", "ag", "ack", "findstr"]);
const GIT_FLAGS_WITH_VALUE = new Set(["-C", "-c", "--git-dir", "--work-tree", "--namespace", "--super-prefix", "--config-env"]);

/** True if the raw shell string contains an unquoted composition/pipe/newline operator. */
function hasUnquotedShellComposition(cmd: string): boolean {
  let quote: "'" | '"' | undefined;
  for (let i = 0; i < cmd.length; i++) {
    const ch = cmd[i]!;
    if (quote !== undefined) {
      if (ch === quote) quote = undefined;
      else if (ch === "\\" && quote === '"' && (cmd[i + 1] === '"' || cmd[i + 1] === "\\")) i++;
      continue;
    }
    if (ch === "'" || ch === '"') { quote = ch; continue; }
    if (ch === "\\" && i + 1 < cmd.length) { i++; continue; }
    if (ch === "|" || ch === "&" || ch === ";" || ch === "\n" || ch === "\r") return true;
  }
  return false;
}

function isGitGrepCommand(tokens: readonly string[]): boolean {
  if (tokens[0]?.toLowerCase() !== "git") return false;
  for (let i = 1; i < tokens.length; i++) {
    const tok = tokens[i]!;
    if (tok === "--") return false;
    if (GIT_FLAGS_WITH_VALUE.has(tok)) { i++; continue; }
    if (tok.startsWith("-")) continue;
    return tok === "grep";
  }
  return false;
}

/**
 * Search tools (`rg`, `grep`, `git grep`, etc.) use exit code 1 to mean
 * "zero matches found" rather than an execution error (real errors exit >= 2
 * or print diagnostics). Skip failure recording only when exit is 1 AND both
 * stderr and stdout are completely empty AND the command is a standalone search
 * invocation without shell chaining.
 */
export function isBenignNoMatchExit(cmd: string, exitCode: number, stderr: string, stdout = ""): boolean {
  if (exitCode !== 1) return false;
  if (stderr.trim().length > 0 || stdout.trim().length > 0) return false;
  if (hasUnquotedShellComposition(cmd)) return false;
  const identity = commandIdentity(cmd);
  const base = identity.base.toLowerCase().replace(/\.exe$/u, "");
  if (NO_MATCH_SEARCH_COMMANDS.has(base)) return true;
  if (base === "git") {
    try {
      const parsed = JSON.parse(identity.value) as unknown;
      if (Array.isArray(parsed)) {
        const withoutMeta = parsed.filter(
          (entry): entry is string => typeof entry === "string" && !entry.startsWith("env:") && !entry.startsWith("wrapper:") && !entry.startsWith("wrapper-arg:"),
        );
        return isGitGrepCommand(withoutMeta);
      }
    } catch {
      return false;
    }
  }
  return false;
}

/**
 * Default shell for `runProcess`: preserve Node's `shell: true` (`%ComSpec%`)
 * on Windows; on POSIX prefer `/bin/bash` when available so bash syntax common
 * in interactive and agent workflows (brace expansion, `[[ ]]`, `pipefail`)
 * works instead of failing under `/bin/sh` (dash).
 */
export function defaultRunShell(platform: NodeJS.Platform = process.platform): boolean | string {
  if (platform === "win32") return true;
  return existsSync("/bin/bash") ? "/bin/bash" : true;
}

/** Pause only the stream that filled its destination. A downstream reader
 * can disappear instead of draining (e.g. head); keep consuming the child's
 * diagnostics in that case and never end the parent's own streams. */
function forwardChunk(source: Readable, destination: Writable, chunk: Buffer): void {
  if (destination.destroyed || destination.writableEnded || destination.write(chunk)) return;
  source.pause();
  const resume = (): void => {
    destination.off("drain", resume);
    destination.off("close", resume);
    destination.off("finish", resume);
    source.off("close", resume);
    if (!source.destroyed) source.resume();
  };
  destination.once("drain", resume);
  destination.once("close", resume);
  destination.once("finish", resume);
  source.once("close", resume);
}

export function runProcess(cmd: string, options: ExecOptions = {}): Promise<ExecResult> {
  const start = Date.now();
  const buffer = createTailBuffer(options.tailLines, options.maxLineBytes);
  const decoder = new StringDecoder("utf8");
  const captureStdout = options.captureStdout ?? !process.stdout.isTTY;
  const stdoutBuffer = captureStdout ? createTailBuffer(options.tailLines, options.maxLineBytes) : undefined;
  const stdoutDecoder = captureStdout ? new StringDecoder("utf8") : undefined;
  let lastActivity = start;

  return new Promise((resolve) => {
    // console kept: runs the user's own command
    const child = spawn(cmd, options.args ?? [], {
      shell: options.shell ?? defaultRunShell(),
      stdio: ["inherit", captureStdout ? "pipe" : "inherit", "pipe"],
    });
    let started = false;
    let settled = false;
    let idleTimer: NodeJS.Timeout | undefined;

    child.once("spawn", () => { started = true; });

    const finish = (code: number, tail: string[], stderr: string, stdoutTail?: string[]): void => {
      if (settled) return;
      settled = true;
      if (idleTimer) clearInterval(idleTimer);
      resolve({
        started,
        code,
        stderr,
        tail,
        ...(stdoutTail === undefined ? {} : { stdout: stdoutTail.join("\n"), stdoutTail }),
        durationMs: Date.now() - start,
      });
    };

    // Repeating, not one-shot: with the child silent, every idleMs tick's
    // elapsed-since-activity keeps clearing the threshold again (idleMs,
    // 2*idleMs, 3*idleMs, ...), so onIdle fires on each crossing. unref()
    // so this never holds the process open; cleared on both close and error
    // so it can never fire after runProcess has already resolved.
    if (options.idleMs !== undefined) {
      const idleMs = options.idleMs;
      idleTimer = setInterval(() => {
        const elapsed = Date.now() - lastActivity;
        if (elapsed >= idleMs) options.onIdle?.(elapsed);
      }, idleMs);
      idleTimer.unref();
    }

    const stdout = child.stdout;
    stdout?.on("data", (chunk: Buffer) => {
      if (stdoutBuffer && stdoutDecoder) {
        stdoutBuffer.push(stdoutDecoder.write(chunk));
      }
      forwardChunk(stdout, process.stdout, chunk);
    });

    const stderr = child.stderr;
    stderr?.on("data", (chunk: Buffer) => {
      lastActivity = Date.now();
      buffer.push(decoder.write(chunk));
      trackChildStderr(chunk);
      forwardChunk(stderr, process.stderr, chunk);
    });

    child.on("close", (code, signal) => {
      buffer.push(decoder.end());
      const tail = buffer.end();
      let stdoutTail: string[] | undefined;
      if (stdoutBuffer && stdoutDecoder) {
        stdoutBuffer.push(stdoutDecoder.end());
        stdoutTail = stdoutBuffer.end();
      }
      finish(code ?? signalExit(signal), tail, tail.join("\n"), stdoutTail);
    });

    child.on("error", (err) => {
      const message = `${err.message}\n`;
      trackChildStderr(Buffer.from(message));
      process.stderr.write(message);
      buffer.push(decoder.end());
      buffer.push(message);
      const tail = buffer.end();
      let stdoutTail: string[] | undefined;
      if (stdoutBuffer && stdoutDecoder) {
        stdoutBuffer.push(stdoutDecoder.end());
        stdoutTail = stdoutBuffer.end();
      }
      finish(127, tail, tail.join("\n"), stdoutTail);
    });
  });
}
