/**
 * `rocky watch "<command>" [--quiet]`
 *
 * For the commands you walk away from: runs `cmd` exactly like `rocky run`
 * does — same streaming, same fingerprinting, same fix-linking, same
 * cross-directory admission — plus three things a long, unattended process
 * needs: a periodic idle line while stderr stays silent, a saved stderr tail
 * on failure (`~/.rocky/watch/`), and a notification (or a bell) when it's
 * done. `--quiet` keeps the recording but drops every commentary line, every
 * idle line, and the notification — stderr gets plain facts only.
 */

import { closeSync, constants, fstatSync, lstatSync, openSync, readSync, type BigIntStats } from "node:fs";
import { fingerprintCandidates } from "../core/fingerprint.js";
import { describeMemoryCoverage } from "../core/coverage.js";
import { CANCEL_CODES, failureDiagnosticText, runProcess, type ExecOptions, type ExecResult } from "../core/exec.js";
import { resolveRockyPaths } from "../core/state-paths.js";
import { boundCommand, recordWatchFailure, type MemoryRecord } from "../core/memory.js";
import { loadMemoryChecked, tailReadable, type MemoryCoverage } from "../core/memory-read.js";
import { DEFAULT_WATCH_NOTIFY, loadConfig } from "../core/config-read.js";
import { formatDuration, notify as realNotify, spokenDuration, type NotifyInput } from "../core/notify.js";
import { watchLogName, writeWatchLog } from "../core/watch-log.js";
import { prepareLaneOneNote, type PreparedLaneOneNote } from "./attempt-note-lane.js";
import { cmdExeHint, linkFixOnSuccess, speakFailureMemory } from "./run.js";
import { detail, isVerbose, phrase, say, writeRockyStderr } from "../ui/rocky.js";
import { safeTerminalBlock, safeTerminalLine } from "../ui/sanitize.js";
import { NO_FOLLOW_FLAG, regularDescriptorSafe, sameFilesystemIdentity } from "../core/fs-safety.js";

export interface ParsedWatch { quiet: boolean; cmd: string }

/**
 * Options are honoured wherever they appear, not only before the command.
 *
 * `rocky --help --all` documents `rocky watch "<command>" [--quiet]` — the
 * trailing form. Stopping option parsing at the first positional appended
 * `--quiet` to the command string instead, so `rocky watch "sleep 1" --quiet`
 * really ran `sleep 1 --quiet`: a wrapped exit 0 became 1 and a failure that
 * never happened entered memory. rocky must never change the command it was
 * handed.
 *
 * `--` still ends option parsing, so a command that genuinely needs a literal
 * `--flag` token stays expressible.
 */
export function parseWatchArgs(argv: readonly string[]): ParsedWatch {
  let quiet = false;
  let parsingOptions = true;
  const cmdParts: string[] = [];

  for (const token of argv) {
    if (parsingOptions && token === "--") {
      parsingOptions = false;
      continue;
    }
    if (parsingOptions && token === "--quiet") {
      quiet = true;
      continue;
    }
    if (parsingOptions && token.startsWith("--")) throw new Error(`unknown option: ${token}`);
    cmdParts.push(token);
  }

  return { quiet, cmd: cmdParts.join(" ") };
}

export const WATCH_IDLE_MS = 1000 * 60 * 10;
export const WATCH_LABEL_POLL_MS = 1000;

const MAX_LABEL_FILE_BYTES = 64 * 1024;
const MAX_LABEL_LINES = 10;
const MAX_LABEL_CHARS = 400;
const NO_FOLLOW = NO_FOLLOW_FLAG;
type WatchTimer = ReturnType<typeof setInterval>;

/** Return new non-empty labels in file order and remember them for this watch session. */
export function unseenLabels(seen: Set<string>, fileContent: string): string[] {
  const unseen: string[] = [];
  for (const line of fileContent.split(/\r\n|\n|\r/)) {
    if (line.length === 0 || seen.has(line)) continue;
    seen.add(line);
    unseen.push(line);
  }
  return unseen;
}

export interface WatchDependencies {
  notify: (input: NotifyInput) => void;
  runProcess?: (cmd: string, options: ExecOptions) => Promise<ExecResult>;
  /** Test seams; omitted callers retain the real read, timer, and output behavior. */
  readLabels?: (path: string) => string;
  setInterval?: (callback: () => void, delayMs: number) => WatchTimer;
  clearInterval?: (timer: WatchTimer) => void;
  say?: (line: string) => void;
  labelPollMs?: number;
}

function defaultWatchDependencies(): WatchDependencies {
  return { notify: realNotify };
}

function closeQuietly(fd: number): void {
  try {
    closeSync(fd);
  } catch {
    // Best effort at this private read boundary.
  }
}

/** Read labels without following links, writing, or retaining an unbounded queue. */
function readLabelsFile(path: string): string {
  let initial: BigIntStats;
  try {
    initial = lstatSync(path, { bigint: true });
  } catch {
    return "";
  }
  if (!regularDescriptorSafe(initial) || !sameFilesystemIdentity(initial, initial)
      || initial.size > BigInt(MAX_LABEL_FILE_BYTES)) return "";

  let fd = -1;
  try {
    fd = openSync(path, constants.O_RDONLY | NO_FOLLOW);
    const opened = fstatSync(fd, { bigint: true });
    if (!regularDescriptorSafe(opened) || !sameFilesystemIdentity(initial, opened)
        || opened.size > BigInt(MAX_LABEL_FILE_BYTES)) return "";
    const bytes = Buffer.alloc(MAX_LABEL_FILE_BYTES + 1);
    const count = readSync(fd, bytes, 0, bytes.length, 0);
    const after = fstatSync(fd, { bigint: true });
    if (!regularDescriptorSafe(after) || !sameFilesystemIdentity(opened, after)
        || !sameFilesystemIdentity(initial, after) || BigInt(count) !== after.size || count > MAX_LABEL_FILE_BYTES) return "";

    const content = bytes.subarray(0, count).toString("utf8");
    // Labels are user-visible terminal text. Strip escape/control payloads
    // before splitting lines so a multi-line OSC cannot leak its payload.
    const sanitized = safeTerminalBlock(content.replace(/\r\n?/gu, "\n"))
      .replace(/[\u200b\u2060\ufeff]/gu, "");
    const lines = sanitized.split("\n")
      .filter((line) => line.trim().length > 0)
      .slice(-MAX_LABEL_LINES);
    return lines.map((line) => line.slice(0, MAX_LABEL_CHARS)).join("\n");
  } catch {
    return "";
  } finally {
    if (fd >= 0) closeQuietly(fd);
  }
}

function unrefTimer(timer: WatchTimer): void {
  try {
    (timer as unknown as { unref?: () => void }).unref?.();
  } catch {
    // A polling timer is best effort and must never alter wrapped-command behavior.
  }
}

/**
 * Equivalent of `run.ts`'s read guard, adapted for `--quiet`: reading still
 * always happens (exposure evaluation needs the pre-append snapshot even when
 * `--quiet` suppresses commentary), while all stderr disclosures stay silent
 * under `--quiet`.
 */
function readMemory(quiet: boolean): { records: MemoryRecord[]; coverage: MemoryCoverage; historyMayStartEarlier: boolean; linesSkipped: boolean } | undefined {
  try {
    const loaded = loadMemoryChecked();
    const coverageDiagnostic = (): string => {
      const words = describeMemoryCoverage(loaded.coverage, loaded.records.length, { counts: false });
      return !isVerbose() && words !== undefined
        ? words
        : `memory coverage incomplete: version ${loaded.coverage.version}; scanned ${loaded.coverage.scanned}; skipped ${loaded.coverage.skipped}; truncated ${loaded.coverage.truncated}${loaded.coverage.reason === undefined ? "" : `; reason ${loaded.coverage.reason}`}`;
    };
    if (!tailReadable(loaded.coverage)) {
      if (!quiet) {
        say("Memory coverage is incomplete, so no earlier fix is claimed. Check the memory file.");
        detail(`    ${coverageDiagnostic()}`);
      }
      return undefined;
    }
    if (loaded.coverage.skipped > 0 && !quiet) {
      detail(`    ${coverageDiagnostic()}`);
    }
    return {
      records: loaded.records,
      coverage: loaded.coverage,
      historyMayStartEarlier: loaded.coverage.window === "tail",
      linesSkipped: loaded.coverage.skipped > 0,
    };
  } catch {
    if (!quiet) {
      say("Memory file could not be opened. No records were read.");
      detail(`    memory: ${resolveRockyPaths().memory}`);
    }
    return undefined;
  }
}

/** "Still waiting: 10 minutes." Composed because the duration varies. */
export function idleLine(elapsedMs: number): string {
  const minutes = Math.round(elapsedMs / 60000);
  return `Still waiting: ${minutes} minute${minutes === 1 ? "" : "s"}.`;
}

/** "Command finished. Took 812 seconds." / "Command failed. Took 812 seconds." */
function outcomeLine(ok: boolean, durationMs: number): string {
  return `${phrase(ok ? "watch-ok" : "watch-fail")} Took ${spokenDuration(durationMs)}.`;
}

function notifyEnabled(): boolean {
  const loaded = loadConfig();
  if (loaded.status !== "valid") return DEFAULT_WATCH_NOTIFY;
  return loaded.config.watch?.notify ?? DEFAULT_WATCH_NOTIFY;
}

/** `--quiet`'s entire output: no commentary, just the facts, written directly (not through `say`). */
function plainFacts(result: ExecResult, logPath: string | undefined): void {
  writeRockyStderr(`duration: ${formatDuration(result.durationMs)}\n`);
  writeRockyStderr(`exit: ${result.code}\n`);
  if (logPath !== undefined) writeRockyStderr(`log: ${safeTerminalLine(logPath)}\n`);
}

function onWatchSuccess(cmd: string, cwd: string, quiet: boolean, result: ExecResult): void {
  if (!quiet) say(outcomeLine(true, result.durationMs));
  linkFixOnSuccess(cmd, cwd, quiet);
}

/**
 * Returns the log path writeWatchLog produced, or undefined when it
 * couldn't write. The log write always runs, even when recordWatchFailure
 * throws (e.g. memory.jsonl unreadable) — the watch log is independent of
 * memory and is the whole point of `watch` on failure, so a memory-write
 * failure must not cost it.
 */
function onWatchFailure(cmd: string, cwd: string, quiet: boolean, result: ExecResult): string | undefined {
  let preparedNote: PreparedLaneOneNote | undefined;
  let noteDelivered = false;
  const diagnostic = failureDiagnosticText(result);
  if (!quiet) say(outcomeLine(false, result.durationMs));
  const memory = readMemory(quiet);
  if (memory !== undefined) {
    // ponytail: lookup must hash the bounded command form that recordWatchFailure stores.
    const fingerprints = fingerprintCandidates(diagnostic, boundCommand(cmd), result.code);
    const now = Date.now();
    try {
      preparedNote = prepareLaneOneNote({
        lane: "watch",
        records: memory.records,
        coverage: memory.coverage,
        fingerprints,
        cwd,
        now,
        env: process.env,
        home: resolveRockyPaths().home,
        quiet,
      });
    } catch {
      preparedNote = undefined;
    }
    if (!quiet) {
      speakFailureMemory(
        memory.records,
        fingerprints,
        cmd,
        result.code,
        cwd,
        { historyMayStartEarlier: memory.historyMayStartEarlier, linesSkipped: memory.linesSkipped },
        now,
      );
      if (preparedNote?.text !== undefined) {
        try {
          say(preparedNote.text);
          noteDelivered = true;
        } catch {
          // Fail open: note output must never disrupt a watched command.
        }
      }
    }
  }
  if (!quiet) {
    // Same disclosure as `run`. It sits in this non-quiet block because `--quiet`
    // prints plain facts only. `watch` never overrides runProcess's default shell.
    const hint = cmdExeHint(result.stderr, process.platform, true);
    if (hint !== undefined) say(hint);
  }

  let recordedId: string | null = null;
  try {
    const rec = recordWatchFailure(cmd, result.code, diagnostic, cwd);
    recordedId = rec.id;
  } catch {
    if (!quiet) {
      say("Could not write to memory, so this run is not recorded.");
      detail(`    memory: ${resolveRockyPaths().memory}`);
    }
  }
  try {
    preparedNote?.finish(recordedId, noteDelivered);
  } catch {
    // Fail open: exposure logging must never disrupt a watched command.
  }

  const logTail = diagnostic !== result.stderr && result.stdoutTail !== undefined ? result.stdoutTail : result.tail;
  const logPath = writeWatchLog(resolveRockyPaths().watchDir, watchLogName(Date.now(), cmd), logTail);
  if (!quiet) {
    if (logPath !== undefined) {
      detail(`    log: ${logPath}`);
    } else {
      say(phrase("watch-log-unwritable"));
    }
  }
  return logPath;
}

export async function watch(
  argv: readonly string[],
  dependencies: WatchDependencies = defaultWatchDependencies(),
): Promise<number> {
  let parsed: ParsedWatch;
  try {
    parsed = parseWatchArgs(argv);
  } catch (error) {
    say("Invalid option for watch.");
    detail(error instanceof Error ? error.message : "unknown option");
    return 2;
  }

  const { quiet, cmd } = parsed;
  if (!cmd || cmd.trim().length === 0) {
    say("No command given. Pass the command to run.");
    return 2;
  }

  const cwd = process.cwd();
  const seen = new Set<string>();
  const labelsPath = resolveRockyPaths().labels;
  const readLabels = dependencies.readLabels ?? readLabelsFile;
  const execute = dependencies.runProcess ?? runProcess;
  const schedulePoll = dependencies.setInterval ?? setInterval;
  const cancelPoll = dependencies.clearInterval ?? clearInterval;
  const speakLabel = dependencies.say ?? say;
  let labelTimer: WatchTimer | undefined;
  let result: ExecResult;

  const pollLabels = (): void => {
    let content = "";
    try {
      content = readLabels(labelsPath);
    } catch {
      // Missing, unsafe, or unreadable labels are an empty queue for this tick.
      return;
    }
    try {
      for (const line of unseenLabels(seen, content)) speakLabel(safeTerminalLine(line));
    } catch {
      // Label output is best effort and must not alter wrapped-command behavior.
    }
  };

  try {
    if (!quiet) {
      pollLabels();
      try {
        labelTimer = schedulePoll(pollLabels, dependencies.labelPollMs ?? WATCH_LABEL_POLL_MS);
        unrefTimer(labelTimer);
      } catch {
        // A polling setup failure must not prevent the command from running.
        labelTimer = undefined;
      }
    }
    result = await execute(cmd, {
      idleMs: WATCH_IDLE_MS,
      onIdle: quiet ? undefined : (elapsedMs: number) => say(idleLine(elapsedMs)),
    });
  } finally {
    if (labelTimer !== undefined) {
      try {
        cancelPoll(labelTimer);
      } catch {
        // Timer cleanup is best effort after the child has settled.
      }
    }
  }

  if (CANCEL_CODES.has(result.code)) return result.code;

  // Memory/log bookkeeping must never change what the wrapped command did —
  // same contract as run.ts — so a storage failure is reported and swallowed.
  let logPath: string | undefined;
  if (result.started) {
    try {
      if (result.code === 0) {
        onWatchSuccess(cmd, cwd, quiet, result);
      } else {
        logPath = onWatchFailure(cmd, cwd, quiet, result);
      }
    } catch {
      if (!quiet) {
        say("Could not write to memory, so this run is not recorded.");
        detail(`    memory: ${resolveRockyPaths().memory}`);
      }
    }
  }

  if (quiet) plainFacts(result, logPath);
  if (!quiet && notifyEnabled()) {
    dependencies.notify({ cmd, ok: result.code === 0, durationMs: result.durationMs });
  }

  return result.code;
}
