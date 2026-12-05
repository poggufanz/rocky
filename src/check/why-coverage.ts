import { evaluateRationaleStanding, foldRationaleLifecycle, type CachedFileRead } from "../core/anchor-status.js";
import { canonicalPath, isLifecycleRationaleSource, sameCwd, type MemoryRecord } from "../core/memory-read.js";

/**
 * How fresh "why" evidence must be to count for the pre-push nudge. Matches
 * the gate's evidence window so the two surfaces never disagree about the
 * same record.
 */
export const WHY_COVERAGE_WINDOW_MS = 8 * 60 * 60 * 1000;

/** Cap how many uncovered paths the nudge names before eliding. */
export const MAX_NAMED_MISSING = 3;

/**
 * Canonical identities that carry fresh "why" evidence: rationale records'
 * bounded `files` lists (notify lane) and triples' observed mechanism files
 * (log/agent-hook lane). Derived at read time, never written back.
 */
export function coveredWhyIdentities(records: readonly MemoryRecord[], now: number): Set<string> {
  const covered = new Set<string>();
  for (const record of records) {
    if (now - record.ts > WHY_COVERAGE_WINDOW_MS) continue;
    if (record.kind === "rationale" && record.files !== undefined) {
      for (const file of record.files) covered.add(canonicalPath(file, { cwd: record.cwd }));
    }
    if (record.kind === "triple") {
      const files = (record as unknown as { mechanism?: { files?: Array<{ path?: unknown }> } }).mechanism?.files;
      if (Array.isArray(files)) {
        for (const file of files) {
          if (typeof file?.path === "string" && file.path.length > 0) {
            covered.add(canonicalPath(file.path, { cwd: record.cwd }));
          }
        }
      }
    }
  }
  covered.delete("");
  return covered;
}

/**
 * True when memory shows any fresh agent activity (a triple or rationale
 * inside the window). The nudge is contextual: a repo where no agent has
 * recorded anything recently gets silence, never nagging — same shape as changesets'
 * bot, which only comments where changesets are in use.
 */
export function hasFreshAgentEvidence(records: readonly MemoryRecord[], now: number): boolean {
  return records.some((record) =>
    (record.kind === "rationale" || record.kind === "triple")
    && now - record.ts <= WHY_COVERAGE_WINDOW_MS);
}

/**
 * Changed paths with no fresh why evidence, original order preserved.
 * Pure: caller supplies the changed list and the memory slice.
 */
export function missingWhyPaths(
  changedPaths: readonly string[],
  records: readonly MemoryRecord[],
  cwd: string,
  now: number,
): string[] {
  const covered = coveredWhyIdentities(records, now);
  return changedPaths.filter((path) => {
    const identity = canonicalPath(path, { cwd });
    return identity.length > 0 && !covered.has(identity);
  });
}

/** Longest why nudge line; a longer name list is cut with an ellipsis. */
export const MAX_WHY_NUDGE_CHARS = 220;

const WHY_NUDGE_LEAD = "Changed files without a recorded reason: ";
const WHY_NUDGE_HINT =
  'Record an evidence-backed reason with rocky why --propose "<claim>" --files <file> --quote "<file>:<snippet>".';

/** One non-blocking nudge line, or undefined when covered. */
export function whyNudgeLine(missing: readonly string[]): string | undefined {
  if (missing.length === 0) return undefined;
  const elided = missing.length > MAX_NAMED_MISSING ? ",…" : "";
  let named = `${missing.slice(0, MAX_NAMED_MISSING).join(",")}${elided}`;
  const room = MAX_WHY_NUDGE_CHARS - WHY_NUDGE_LEAD.length - ". ".length - WHY_NUDGE_HINT.length;
  if (named.length > room) named = `${named.slice(0, room - 1)}…`;
  return `${WHY_NUDGE_LEAD}${named}. ${WHY_NUDGE_HINT}`;
}

/** An active recorded reason whose cited code this push touched and which no longer stands. */
export interface StaleCitationNudge { id: string; file: string }

/** True when memory holds any non-lifecycle reason in `cwd` with citations or anchors: the only ones that can go stale. */
export function hasCitedReasons(records: readonly MemoryRecord[], cwd: string): boolean {
  return records.some((record) =>
    record.kind === "rationale"
    && !isLifecycleRationaleSource(record.source)
    && sameCwd(record.cwd, cwd, process.platform)
    && ((record.citations?.length ?? 0) > 0 || (record.anchors?.length ?? 0) > 0));
}

function slashPath(path: string): string {
  return path.replace(/\\/gu, "/").replace(/^\.\//u, "");
}

/**
 * Active (not retired, superseded, or promoted) reasons recorded in `cwd`
 * whose citations or anchors name a touched path and whose live standing is
 * `stale`. Read-only: one shared file cache, so each cited file is read at
 * most once; nothing is written back.
 */
export function staleCitationNudges(
  touchedPaths: readonly string[],
  records: readonly MemoryRecord[],
  cwd: string,
): StaleCitationNudge[] {
  const touched = new Set(touchedPaths.map(slashPath));
  if (touched.size === 0) return [];
  const lifecycle = foldRationaleLifecycle(records);
  const fileCache = new Map<string, CachedFileRead>();
  const nudges: StaleCitationNudge[] = [];
  for (const record of records) {
    if (record.kind !== "rationale" || isLifecycleRationaleSource(record.source)) continue;
    if (!sameCwd(record.cwd, cwd, process.platform)) continue;
    const life = lifecycle.get(record.id);
    if (life?.retired === true || life?.promoted === true) continue;
    const cited = [
      ...(record.citations ?? []).map((citation) => citation.path),
      ...(record.anchors ?? []).map((anchor) => anchor.path),
    ];
    const file = cited.find((path) => touched.has(slashPath(path)));
    if (file === undefined) continue;
    if (evaluateRationaleStanding(record, lifecycle, cwd, fileCache).status === "stale") {
      nudges.push({ id: record.id, file });
    }
  }
  return nudges;
}

/** One non-blocking line naming stale cited reasons, or undefined when there are none. */
export function staleCitationNudgeLine(nudges: readonly StaleCitationNudge[]): string | undefined {
  const first = nudges[0];
  if (first === undefined) return undefined;
  if (nudges.length === 1) {
    return `This push changes code cited by recorded reason ${first.id} (${first.file}). `
      + `Retire or replace it: rocky why --retire ${first.id}.`;
  }
  return `This push changes code cited by ${nudges.length} recorded reasons `
    + `(${first.id} in ${first.file}, +${nudges.length - 1} more). Retire stale ones with rocky why --retire <id>.`;
}
