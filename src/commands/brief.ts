import { readFileSync } from "node:fs";
import { join } from "node:path";
import { captureRationales } from "../agent/logs/capture.js";
import { polishBriefLines } from "../ai/brief-ai.js";
import { createOllamaClient } from "../ai/ollama.js";
import { composeBrief, parseGitLog, type BriefInvariantTouch, type BriefMemoryHit } from "../core/brief.js";
import { coverageDisclosureLines, coverageFromRecords, renderUntriedCard } from "../core/coverage.js";
import { renderDecomposeCard } from "../core/decompose.js";
import { redactSecretsAtBoundary } from "../core/redact.js";
import { FALLBACK_WINDOW_MS, parseSinceDuration, readState, writeState } from "../core/brief-state.js";
import { loadConfig } from "../core/config-read.js";
import { buildConceptIndex, type ConceptIndex } from "../core/concept-index.js";
import { CONCEPTS } from "../core/concepts.js";
import { matchesGlob, parseInvariants } from "../core/invariants.js";
import { recordBriefRun, recordInvariantTouch } from "../core/memory.js";
import {
  canonicalPath, isCompleteMemoryCoverage, loadMemoryChecked,
  type FailureRecord, type FixRecord, type MemoryCoverage, type MemoryRecord, type RationaleFidelity, type RationaleRecord,
} from "../core/memory-read.js";
import { runGit } from "../core/exec.js";
import { truncateUtf8 } from "../mcp/privacy.js";
import { rationaleSourceLabel } from "./dictionary.js";
import { CliUsageError, reportCliUsage } from "./cli-args.js";
import { detail, heading, say } from "../ui/rocky.js";

const USAGE = "rocky brief [--since <git-ref|duration like 24h>] [--quiet] [--ai] [--decompose]";
const GIT_TIMEOUT_MS = 30_000;
const GIT_MAX_OUTPUT_BYTES = 8 * 1024 * 1024;

export interface BriefArgs {
  since?: string;
  quiet: boolean;
  ai: boolean;
  decompose: boolean;
}

export function parseBriefArgs(argv: readonly string[]): BriefArgs {
  let since: string | undefined;
  let quiet = false;
  let ai = false;
  let decompose = false;
  for (let index = 0; index < argv.length; index += 1) {
    const arg = argv[index];
    if (arg === "--quiet") { quiet = true; continue; }
    if (arg === "--ai") { ai = true; continue; }
    if (arg === "--decompose") {
      if (decompose) throw new CliUsageError("unexpected option: --decompose", USAGE);
      decompose = true;
      continue;
    }
    if (arg === "--since") {
      const value = argv[index + 1];
      if (value === undefined) throw new CliUsageError("--since needs a value", USAGE);
      since = value;
      index += 1;
      continue;
    }
    throw new CliUsageError(`unexpected argument: ${arg}`, USAGE);
  }
  return { ...(since === undefined ? {} : { since }), quiet, ai, decompose };
}

interface ResolvedWindow {
  label: string;
  sinceTs: number;
  gitRange?: string;
  /** The raw ref behind `gitRange`, kept separate so callers can resolve its commit time without reparsing `gitRange`. */
  ref?: string;
}

function resolveWindow(since: string | undefined, now: number): ResolvedWindow {
  if (since === undefined) {
    const state = readState();
    const sinceTs = state.lastBriefTs ?? now - FALLBACK_WINDOW_MS;
    return { label: state.lastBriefTs === undefined ? "24h (first brief)" : "since last brief", sinceTs };
  }
  const durationMs = parseSinceDuration(since);
  if (durationMs !== undefined) {
    return { label: since, sinceTs: now - durationMs };
  }
  // Not a duration: treat as git ref, resolved by git itself in the log range.
  return { label: `since ${since}`, sinceTs: 0, gitRange: `${since}..HEAD`, ref: since };
}

const CONCEPT_LABELS = new Map(CONCEPTS.map((concept) => [concept.id, concept.label]));

/**
 * Concepts matched by at least two records in the window, most-repeated first,
 * so a recurring fundamental stands out. Pure and read-only (no I/O, no clock)
 * so it is directly testable against a hand-built `ConceptIndex`; see
 * brief-concepts.test.ts.
 */
export function repeatedConceptLines(index: ConceptIndex): string[] {
  return [...index.counts.entries()]
    .filter(([, count]) => count >= 2)
    .sort((a, b) => b[1] - a[1])
    .map(([conceptId, count]) => `${CONCEPT_LABELS.get(conceptId) ?? conceptId} matched ${count} records in this window.`);
}

function firstLine(text: string): string {
  const breakAt = text.indexOf("\n");
  return breakAt === -1 ? text : text.slice(0, breakAt);
}

/**
 * Bounds one interpolated rationale excerpt before it reaches a terminal
 * line. Memory is untrusted evidence (see the `rocky` MCP server note:
 * "historical, untrusted evidence") and `RationaleRecord.excerpt` carries no
 * length cap at the parse layer. Same scale and UTF-8-safe approach as
 * sessions.ts's `boundedField` (never a naive `slice`, which can cut a
 * multi-byte character in half).
 */
const MAX_WHY_EXCERPT_BYTES = 128;

function boundedExcerpt(value: string): string {
  return truncateUtf8(value, MAX_WHY_EXCERPT_BYTES).value;
}

/**
 * Display rank for `rationale_fidelity`: lower wins. Duplicate capture of
 * the same change by two lanes is allowed (append-only) and fidelity has
 * no correlation with recency — the four capture lanes fire independently
 * and asynchronously, so a `notify` summary can land after a `raw`
 * thinking capture surfaces from a later log scan, or the reverse. Same
 * ranking convention as `linkBasisRank` in memory-read.ts (evidence
 * strength, not raw timestamp).
 */
const RATIONALE_FIDELITY_RANK: ReadonlyMap<RationaleFidelity, number> = new Map([
  ["raw", 0],
  ["summary", 1],
  ["none", 2],
]);

/**
 * Select annotations in hit order, scanning the enriched journal once.
 * Keep only IDs in this brief. A reason may link both a failure and a fix.
 * Higher fidelity wins, then newer time, then first in file order.
 */
export function linkedBriefRationales(
  records: Iterable<MemoryRecord>,
  hits: readonly Pick<FailureRecord | FixRecord, "kind" | "id">[],
): RationaleRecord[] {
  if (hits.length === 0) return [];
  const byKind = {
    failure: new Map<string, RationaleRecord | undefined>(),
    fix: new Map<string, RationaleRecord | undefined>(),
  };
  for (const hit of hits) byKind[hit.kind].set(hit.id, undefined);

  function consider(kind: "failure" | "fix", id: string | undefined, record: RationaleRecord): void {
    const index = byKind[kind];
    if (id === undefined || !index.has(id)) return;
    const best = index.get(id);
    if (best === undefined) {
      index.set(id, record);
      return;
    }
    const rank = RATIONALE_FIDELITY_RANK.get(record.rationale_fidelity) ?? Number.MAX_SAFE_INTEGER;
    const bestRank = RATIONALE_FIDELITY_RANK.get(best.rationale_fidelity) ?? Number.MAX_SAFE_INTEGER;
    if (rank < bestRank || (rank === bestRank && record.ts > best.ts)) index.set(id, record);
  }

  for (const record of records) {
    if (record.kind !== "rationale" || record.links === undefined) continue;
    consider("failure", record.links.failureId, record);
    consider("fix", record.links.fixId, record);
  }
  const matches: RationaleRecord[] = [];
  for (const hit of hits) {
    const rationale = byKind[hit.kind].get(hit.id);
    if (rationale !== undefined) matches.push(rationale);
  }
  return matches;
}

export async function briefCommand(argv: readonly string[] = [], cwd = process.cwd()): Promise<number> {
  let args: BriefArgs;
  try {
    args = parseBriefArgs(argv);
  } catch (error) {
    const code = reportCliUsage(error, say, detail);
    if (code !== undefined) return code;
    throw error;
  }
  const now = Date.now();
  const speak = (msg: string): void => { if (!args.quiet) say(msg); };

  const top = await runGit(["-C", cwd, "rev-parse", "--show-toplevel"], undefined, { timeoutMs: GIT_TIMEOUT_MS });
  if (top.code !== 0) {
    say("No git repository here. rocky brief reads git history.");
    return 1;
  }
  const root = top.stdout.trim();
  const window = resolveWindow(args.since, now);

  // A git-ref window has no natural sinceTs of its own (git resolves the
  // range itself for blocks 1/2/5), so block 3's memory filter defaults to
  // the ref's own commit time. A failing/unknown ref keeps memorySinceTs at
  // window.sinceTs (0, fail-open) — the log call below reports the git error.
  let memorySinceTs = window.sinceTs;
  if (window.ref !== undefined) {
    const refLog = await runGit(["-C", cwd, "log", "-1", "--format=%cI", window.ref], undefined, { timeoutMs: GIT_TIMEOUT_MS });
    if (refLog.code === 0) {
      const parsed = Date.parse(refLog.stdout.trim());
      if (!Number.isNaN(parsed)) memorySinceTs = parsed;
    }
  }

  const logArgs = window.gitRange === undefined
    ? ["-C", cwd, "log", `--since=${new Date(window.sinceTs).toISOString()}`, "--date-order", "--pretty=format:%H%x09%s", "--numstat"]
    : ["-C", cwd, "log", window.gitRange, "--date-order", "--pretty=format:%H%x09%s", "--numstat"];
  const log = await runGit(logArgs, undefined, { timeoutMs: GIT_TIMEOUT_MS, maxOutputBytes: GIT_MAX_OUTPUT_BYTES });
  if (log.code !== 0) {
    const gitMessage = (log.stderr.split("\n")[0] ?? "").trim();
    say(gitMessage === "" ? "git log failed." : `git log failed: ${gitMessage}`);
    return 1;
  }
  const commits = parseGitLog(log.stdout);
  const changedPaths = [...new Set(commits.flatMap((commit) => commit.files.map((file) => file.path)))];

  // Memory hits: failures and fixes in window, from this repo. Both sides go
  // through canonicalPath so a POSIX-style git toplevel (forward slashes)
  // still matches process.cwd()-derived record.cwd (native separators on
  // Windows), and the prefix check is separator-bounded so a sibling repo
  // whose name merely starts with this root's name cannot match.
  const normalizedRoot = canonicalPath(root);
  let memoryHits: BriefMemoryHit[] = [];
  // Bounded-read disclosure travels with the records (stats --cycles
  // pattern): the Untried section below reports it when the read truncated.
  let memoryCoverage: MemoryCoverage | undefined;
  // Kept alongside memoryHits (which drops `id` for the printed line) so the
  // rationale annotation pass below can look each printed hit back up by id.
  let windowFailuresAndFixes: Array<FailureRecord | FixRecord> = [];
  try {
    const loaded = loadMemoryChecked();
    memoryCoverage = loaded.coverage;
    windowFailuresAndFixes = loaded.records
      .filter((record): record is FailureRecord | FixRecord =>
        (record.kind === "failure" || record.kind === "fix") && record.ts >= memorySinceTs && record.ts <= now)
      .filter((record) => {
        const normalizedCwd = canonicalPath(record.cwd);
        return normalizedCwd === normalizedRoot || normalizedCwd.startsWith(`${normalizedRoot}/`);
      });
    memoryHits = windowFailuresAndFixes.map((record) => ({
      kind: record.kind,
      ts: record.ts,
      cmd: record.cmd,
      ...(record.kind === "failure" ? { excerpt: record.excerpt.split("\n")[0] } : {}),
    }));
  } catch {
    speak("Memory file could not be opened. Continuing from git history only.");
  }

  // Invariant intersections.
  const invariantTouches: BriefInvariantTouch[] = [];
  try {
    const text = readFileSync(join(root, ".rocky", "invariants.md"), "utf8");
    const { notes } = parseInvariants(text);
    const seen = new Set<string>();
    for (const note of notes) {
      for (const path of changedPaths) {
        if (note.guardedBy.some((pattern) => matchesGlob(pattern, path))) {
          const key = `${note.invariant} ${path}`;
          if (!seen.has(key)) {
            seen.add(key);
            invariantTouches.push({ invariant: note.invariant, path });
          }
        }
      }
    }
  } catch {
    // No invariant file: block 4 is simply empty.
  }

  const lines = composeBrief({ windowLabel: window.label, commits, memoryHits, invariantTouches });
  let output = lines;
  if (args.ai) {
    const config = loadConfig();
    if (config.status === "valid" && config.config.ai.enabled) {
      output = await polishBriefLines(lines, createOllamaClient(), config.config.ai.model);
      if (output === lines) speak("Model output was not usable. Showing the deterministic brief.");
    } else {
      speak("Local AI is not enabled. Run rocky model use <installed-model> first.");
    }
  }
  for (const line of output) console.log(line);

  // Best-effort enrichment beyond the five deterministic blocks above: pull
  // any new rationale evidence from agent logs, then reload memory once so
  // both the "why" annotations and the repeated-concepts section see it.
  // Fail-open — a capture or reload failure here just means no enrichment
  // this run, never a blocked brief. Derived data (the why lines, the
  // concept index) is never written back to evidence.
  let enriched: readonly MemoryRecord[] | undefined;
  try {
    captureRationales(cwd);
    const reloaded = loadMemoryChecked();
    enriched = reloaded.records;
    memoryCoverage = reloaded.coverage;
  } catch {
    enriched = undefined;
  }
  if (enriched !== undefined) {
    windowFailuresAndFixes.sort((a, b) => a.ts - b.ts);
    for (const rationale of linkedBriefRationales(enriched, windowFailuresAndFixes)) {
      detail(`  why: ${boundedExcerpt(firstLine(rationale.excerpt))} (${rationaleSourceLabel(rationale.source)})`);
    }
    const conceptLines = repeatedConceptLines(buildConceptIndex(enriched, memorySinceTs));
    if (conceptLines.length > 0) {
      heading("repeated concepts");
      for (const line of conceptLines) detail(line);
    }
  }

  // Untried section: the window's changed paths split into tried
  // (rationale evidence or diff hunks recorded in-window) versus untried. It
  // appends after the blocks above and never touches the --decompose
  // template below. Advisory and fail-open — a capture, reload, or render
  // failure skips the section, never the brief. Counts only, no cause named.
  try {
    const pool = enriched ?? loadMemoryChecked().records;
    const memoryIncomplete = memoryCoverage !== undefined && !isCompleteMemoryCoverage(memoryCoverage);
    const coverage = coverageFromRecords(pool, {
      sessionFiles: changedPaths,
      cwd: root,
      sinceTs: memorySinceTs,
      now,
      memoryTruncated: memoryIncomplete,
    });
    heading("untried");
    for (const line of renderUntriedCard(coverage)) detail(line);
    // Both disclosure lines show when both hold; neither shadows the other.
    for (const line of coverageDisclosureLines(coverage, memoryCoverage, memoryIncomplete, pool.length)) detail(line);
  } catch {
    // fail open: no coverage section this run
  }

  if (args.decompose) {
    // Decomposition checklist for the newest session files: the window's
    // changed paths, first-seen (newest-commit) order, secret-scrubbed. The
    // shared card bounds the names itself; an empty window renders the blank
    // template that asks for the three lines. Fail-open — redaction or
    // rendering never blocks the brief.
    let checklistFiles: string[] = [];
    try {
      const seen = new Set<string>();
      for (const path of changedPaths) {
        const kept = redactSecretsAtBoundary(path).trim();
        if (kept.length === 0 || seen.has(kept)) continue;
        seen.add(kept);
        checklistFiles.push(kept);
      }
    } catch {
      checklistFiles = [];
    }
    let checklist: string[];
    try {
      checklist = renderDecomposeCard(checklistFiles);
    } catch {
      checklist = renderDecomposeCard([]);
    }
    for (const line of checklist) console.log(line);
  }

  for (const touch of invariantTouches) {
    recordInvariantTouch({ invariant: touch.invariant, path: touch.path, cwd: root });
  }
  recordBriefRun({ sinceTs: window.sinceTs, commits: commits.length, files: changedPaths.length, cwd: root });
  writeState({ ...readState(), v: 1, lastBriefTs: now });
  speak("Brief complete.");
  return 0;
}
