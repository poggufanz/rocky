/**
 * `rocky search [--kind failure|fix|triple|note|rationale|explain] [--limit 1..20] [--all] [--] <query...>`
 *
 * Full-knowledge deterministic search across Rocky's local memory (CLI parity
 * with MCP `search_knowledge`). Finds file-scoped rationales, failures, fixes,
 * triples, notes, and explain records by keyword even before you know which
 * file owns a convention. Rationale hits rank by derived standing (human and
 * test-anchored before agent candidates); reasons whose quoted code is gone are
 * hidden behind one line unless `--all`.
 */

import { describeMemoryCoverage } from "../core/coverage.js";
import {
  isCompleteMemoryCoverage,
  isLifecycleRationaleSource,
  isOperationalMemoryRecord,
  loadMemoryChecked,
  type MemoryCoverage,
  type MemoryRecord,
} from "../core/memory-read.js";
import {
  searchKnowledgeWithStanding,
  type KnowledgeSearchHit,
  type KnowledgeSearchQuery,
} from "../core/memory-query.js";
import { sanitizeTestimony } from "../core/redact.js";
import { resolveRockyPaths } from "../core/state-paths.js";
import { truncateUtf8 } from "../mcp/privacy.js";
import { detail, elapsed, heading, isVerbose, say } from "../ui/rocky.js";
import { safeTerminalLine } from "../ui/sanitize.js";
import { CliUsageError, reportCliUsage } from "./cli-args.js";
import { rationaleStandingNotes, rationaleTierLabel, REPO_INVARIANT_EVIDENCE } from "./dictionary.js";
import {
  consumeQueryFilterOption,
  createQueryFilterMatcher,
  hasRecordQueryFilters,
  validateQueryFilters,
  type QueryFilters,
} from "./query-filters.js";

export type SearchKind = NonNullable<KnowledgeSearchQuery["kind"]>;

const SEARCH_KINDS: ReadonlySet<string> = new Set([
  "failure",
  "fix",
  "triple",
  "note",
  "rationale",
  "explain",
]);

const DEFAULT_LIMIT = 5;
const MIN_LIMIT = 1;
const MAX_LIMIT = 20;
const MAX_OUTPUT_LINE_BYTES = 512;
const MAX_SNIPPET_BYTES = 440;
const MAX_FILES_DISPLAY_BYTES = 220;

export const SEARCH_USAGE =
  "rocky search [--kind failure|fix|triple|note|rationale|explain] [--cwd <path>] [--exit <code>] [--since|--after <time>] [--before <time>] [--limit 1..20] [--all] [--json] [--] <query...>";

export interface ParsedSearchArgs extends Omit<QueryFilters, "limit"> {
  query: string;
  kind?: SearchKind;
  limit: number;
  /** Present only when `--all` was given. */
  all?: true;
}

export interface SearchCommandDeps {
  load?: () => { records: readonly MemoryRecord[]; coverage?: MemoryCoverage };
  say?: (line: string) => void;
  out?: (line: string) => void;
  head?: (line: string) => void;
  stdout?: (line: string) => void;
  now?: number;
}

export function parseSearchArgs(argv: readonly string[], now = Date.now()): ParsedSearchArgs {
  let terminated = false;
  let kind: SearchKind | undefined;
  let all = false;
  const filters: QueryFilters = {};
  const query: string[] = [];
  const createError = (message: string): CliUsageError => new CliUsageError(message, SEARCH_USAGE);

  for (let i = 0; i < argv.length; i += 1) {
    const token = argv[i]!;
    if (!terminated && token === "--") {
      terminated = true;
      continue;
    }
    if (!terminated && token === "--kind") {
      if (kind !== undefined || query.length > 0) {
        throw createError("unexpected option: --kind");
      }
      const value = argv[i + 1];
      if (value === undefined || !SEARCH_KINDS.has(value)) {
        throw createError("--kind must be one of failure, fix, triple, note, rationale, explain");
      }
      kind = value as SearchKind;
      i += 1;
      continue;
    }
    if (!terminated && token === "--all") {
      if (all || query.length > 0) {
        throw createError("unexpected option: --all");
      }
      all = true;
      continue;
    }
    if (!terminated && query.length === 0) {
      const consumed = consumeQueryFilterOption(argv, i, filters, {
        minLimit: MIN_LIMIT,
        maxLimit: MAX_LIMIT,
        now,
        createError,
      });
      if (consumed > 0) {
        i += consumed - 1;
        continue;
      }
    }
    if (!terminated && token.startsWith("-")) {
      throw createError(`unexpected option: ${token}`);
    }
    query.push(token);
  }

  validateQueryFilters(filters, createError);

  const { limit, ...extraFilters } = filters;
  return {
    query: query.join(" ").trim(),
    ...(kind === undefined ? {} : { kind }),
    limit: limit ?? DEFAULT_LIMIT,
    ...(all ? { all: true as const } : {}),
    ...extraFilters,
  };
}

/** The one line that stands in for matching reasons hidden because their quoted code is gone. */
function hiddenStaleSearchLine(count: number, query: string): string {
  const one = count === 1;
  return `${count} matching recorded reason${one ? "" : "s"} ${one ? "quotes" : "quote"} code that is no longer present. Run rocky search --all ${query} to see ${one ? "it" : "them"}.`;
}

function terminalSafe(value: string, maximumBytes: number): string {
  const clean = safeTerminalLine(value)
    .replace(/[\u200b-\u200f\u2060-\u206f\ufeff]/gu, " ")
    .replace(/[?？\uFF1F]/gu, " ")
    .replace(/\s+/gu, " ")
    .trim();
  return truncateUtf8(clean, maximumBytes).value;
}

function coverageLine(coverage: MemoryCoverage, recordCount: number): string {
  const words = describeMemoryCoverage(coverage, recordCount, { counts: false });
  if (!isVerbose() && words !== undefined) return words;
  return `memory coverage incomplete: version ${coverage.version}; scanned ${coverage.scanned}; skipped ${coverage.skipped}; truncated ${coverage.truncated}; bytes ${coverage.bytesScanned}/${coverage.bytesTotal}${coverage.reason === undefined ? "" : `; reason ${coverage.reason}`}`;
}

function formatMeta(hit: KnowledgeSearchHit, now: number): string {
  const span = elapsed(Math.max(0, now - hit.ts));
  const when = span === "just now" ? span : `${span} ago`;
  const parts: string[] = [when];
  if (hit.source) parts.push(hit.source);
  if (hit.agent && hit.agent !== hit.source) parts.push(hit.agent);
  let line = `(${parts.join(", ")}`;
  if (hit.filesCovered && hit.filesCovered.length > 0) {
    const filesText = terminalSafe(hit.filesCovered.join(", "), MAX_FILES_DISPLAY_BYTES);
    if (filesText.length > 0) line += `; files: ${filesText}`;
  }
  line += ")";
  return `    ${terminalSafe(line, MAX_OUTPUT_LINE_BYTES - 4)}`;
}

function recordCwd(record: MemoryRecord | undefined): string | undefined {
  if (record === undefined) return undefined;
  return "cwd" in record && typeof record.cwd === "string" ? record.cwd : undefined;
}

function recordExitCode(record: MemoryRecord | undefined): number | undefined {
  if (record === undefined) return undefined;
  return "exitCode" in record && typeof record.exitCode === "number" ? record.exitCode : undefined;
}

function formatSearchJsonHit(hit: KnowledgeSearchHit, sourceRecord: MemoryRecord | undefined): Record<string, unknown> {
  const cwd = recordCwd(sourceRecord);
  const exitCode = recordExitCode(sourceRecord);
  return {
    id: hit.id,
    ts: hit.ts,
    kind: hit.kind,
    snippet: sanitizeTestimony(hit.snippet),
    score: hit.score,
    ...(cwd === undefined ? {} : { cwd: sanitizeTestimony(cwd) }),
    ...(exitCode === undefined ? {} : { exitCode }),
    ...(hit.source === undefined ? {} : { source: sanitizeTestimony(hit.source) }),
    ...(hit.agent === undefined ? {} : { agent: hit.agent }),
    ...(hit.filesCovered === undefined ? {} : { filesCovered: hit.filesCovered.map((file) => sanitizeTestimony(file)) }),
    ...(hit.tier === undefined ? {} : { tier: hit.tier }),
    ...(hit.anchorStatus === undefined ? {} : { anchorStatus: hit.anchorStatus }),
  };
}

export function searchCommand(argv: readonly string[], deps: SearchCommandDeps = {}): number {
  const speak = deps.say ?? say;
  const support = deps.out ?? detail;
  const head = deps.head ?? heading;
  const writeStdout = deps.stdout ?? ((line: string) => {
    process.stdout.write(`${line}\n`);
  });
  const now = deps.now ?? Date.now();

  let parsed: ParsedSearchArgs;
  try {
    parsed = parseSearchArgs(argv, now);
  } catch (error) {
    const code = reportCliUsage(error, speak, support);
    if (code !== undefined) return code;
    throw error;
  }

  if (parsed.query.length === 0) {
    speak("No query given. Pass words to search memory.");
    support(`usage: ${SEARCH_USAGE}`);
    return 2;
  }

  let records: readonly MemoryRecord[];
  let coverage: MemoryCoverage | undefined;
  try {
    if (deps.load !== undefined) {
      const loaded = deps.load();
      records = loaded.records;
      coverage = loaded.coverage;
    } else {
      const loaded = loadMemoryChecked(undefined, now);
      records = loaded.records;
      coverage = loaded.coverage;
    }
  } catch {
    speak("Memory file could not be opened. No records were read.");
    support(`    memory: ${resolveRockyPaths().memory}`);
    return 1;
  }

  const incomplete = coverage !== undefined && !isCompleteMemoryCoverage(coverage);
  const includeAll = parsed.all === true;
  const hasFilters = hasRecordQueryFilters(parsed);
  const matchRecord = hasFilters ? createQueryFilterMatcher(parsed) : undefined;
  const queryRecords = matchRecord === undefined
    ? records
    : records.filter((record) => (
      (record.kind === "rationale" && isLifecycleRationaleSource(record.source))
      || matchRecord({
        ts: record.ts,
        cwd: recordCwd(record),
        exitCode: recordExitCode(record),
      })
    ));
  const searchCwd = parsed.cwd ?? process.cwd();
  const standing = searchKnowledgeWithStanding(queryRecords, {
    query: parsed.query,
    ...(parsed.kind === undefined ? {} : { kind: parsed.kind }),
    limit: parsed.limit,
    now,
    cwd: searchCwd,
    includeAll,
  });
  const hits = matchRecord === undefined
    ? standing.hits
    : standing.hits.filter((hit) => (
      hit.tier !== "repo-invariant"
      || matchRecord({ ts: hit.ts, cwd: searchCwd })
    ));
  const { hiddenStale } = standing;
  const sayHiddenStale = (): void => {
    if (hiddenStale > 0 && !includeAll) {
      speak(terminalSafe(hiddenStaleSearchLine(hiddenStale, parsed.query), MAX_OUTPUT_LINE_BYTES));
    }
  };

  if (parsed.json === true) {
    if (hits.length === 0) {
      writeStdout("[]");
      if (hiddenStale > 0 && !includeAll) return 1;
      if (incomplete) return 1;
      const hasOperational = records.some((record) => isOperationalMemoryRecord(record, now));
      return hasOperational ? 1 : 0;
    }
    const recordById = new Map(records.map((record) => [record.id, record]));
    writeStdout(JSON.stringify(hits.map((hit) => formatSearchJsonHit(hit, recordById.get(hit.id)))));
    return 0;
  }

  if (incomplete && coverage !== undefined) {
    support(coverageLine(coverage, records.length));
  }

  if (hits.length === 0) {
    // Matches were found but hidden as stale: say so even on a partial read
    // (the coverage line above already discloses it), never "no match".
    if (hiddenStale > 0 && !includeAll) {
      sayHiddenStale();
      return 1;
    }
    if (incomplete) {
      speak("Memory coverage is incomplete. No match was found, but that does not prove there is none.");
      return 1;
    }
    const hasOperational = records.some((record) => isOperationalMemoryRecord(record, now));
    if (!hasOperational) {
      speak("Memory is empty. No records stored yet.");
      return 0;
    }
    speak("No match in memory. The words may differ, or nothing covers that topic yet.");
    return 1;
  }

  speak(`Found ${hits.length} match${hits.length === 1 ? "" : "es"} in memory.`);
  for (const [index, hit] of hits.entries()) {
    const snippet = terminalSafe(hit.snippet, MAX_SNIPPET_BYTES);
    const label = hit.tier === undefined ? "" : `${rationaleTierLabel(hit.tier, hit.anchorStatus)}: `;
    head(terminalSafe(`${index + 1}. [${hit.kind}] ${label}${snippet}`, MAX_OUTPUT_LINE_BYTES));
    support(hit.tier === "repo-invariant" ? REPO_INVARIANT_EVIDENCE : formatMeta(hit, now));
    if (hit.tier !== undefined) {
      rationaleStandingNotes(support, { ...hit, status: hit.anchorStatus }, hit.standingPath);
    }
  }
  sayHiddenStale();
  return 0;
}

/** Short name for `searchCommand`. */
export const search = searchCommand;
