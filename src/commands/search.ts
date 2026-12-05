/**
 * `rocky search [--kind failure|fix|triple|note|rationale|explain] [--limit 1..20] [--] <query...>`
 *
 * Full-knowledge deterministic search across Rocky's local memory (CLI parity
 * with MCP `search_knowledge`). Finds file-scoped rationales, failures, fixes,
 * triples, notes, and explain records by keyword even before you know which
 * file owns a convention.
 */

import { describeMemoryCoverage } from "../core/coverage.js";
import {
  isCompleteMemoryCoverage,
  isOperationalMemoryRecord,
  loadMemoryChecked,
  type MemoryCoverage,
  type MemoryRecord,
} from "../core/memory-read.js";
import {
  searchKnowledge,
  type KnowledgeSearchHit,
  type KnowledgeSearchQuery,
} from "../core/memory-query.js";
import { resolveRockyPaths } from "../core/state-paths.js";
import { truncateUtf8 } from "../mcp/privacy.js";
import { detail, elapsed, heading, isVerbose, say } from "../ui/rocky.js";
import { safeTerminalLine } from "../ui/sanitize.js";
import { CliUsageError, reportCliUsage } from "./cli-args.js";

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
  "rocky search [--kind failure|fix|triple|note|rationale|explain] [--limit 1..20] [--] <query...>";

export interface ParsedSearchArgs {
  query: string;
  kind?: SearchKind;
  limit: number;
}

export interface SearchCommandDeps {
  load?: () => { records: readonly MemoryRecord[]; coverage?: MemoryCoverage };
  say?: (line: string) => void;
  out?: (line: string) => void;
  head?: (line: string) => void;
  now?: number;
}

export function parseSearchArgs(argv: readonly string[]): ParsedSearchArgs {
  let terminated = false;
  let kind: SearchKind | undefined;
  let limit: number | undefined;
  const query: string[] = [];

  for (let i = 0; i < argv.length; i += 1) {
    const token = argv[i]!;
    if (!terminated && token === "--") {
      terminated = true;
      continue;
    }
    if (!terminated && token === "--kind") {
      if (kind !== undefined || query.length > 0) {
        throw new CliUsageError("unexpected option: --kind", SEARCH_USAGE);
      }
      const value = argv[i + 1];
      if (value === undefined || !SEARCH_KINDS.has(value)) {
        throw new CliUsageError(
          "--kind must be one of failure, fix, triple, note, rationale, explain",
          SEARCH_USAGE,
        );
      }
      kind = value as SearchKind;
      i += 1;
      continue;
    }
    if (!terminated && token === "--limit") {
      if (limit !== undefined || query.length > 0) {
        throw new CliUsageError("unexpected option: --limit", SEARCH_USAGE);
      }
      const value = argv[i + 1];
      if (value === undefined || !/^\d+$/u.test(value)) {
        throw new CliUsageError(`--limit must be an integer from ${MIN_LIMIT} to ${MAX_LIMIT}`, SEARCH_USAGE);
      }
      const parsed = Number(value);
      if (!Number.isSafeInteger(parsed) || parsed < MIN_LIMIT || parsed > MAX_LIMIT) {
        throw new CliUsageError(`--limit must be an integer from ${MIN_LIMIT} to ${MAX_LIMIT}`, SEARCH_USAGE);
      }
      limit = parsed;
      i += 1;
      continue;
    }
    if (!terminated && token.startsWith("-")) {
      throw new CliUsageError(`unexpected option: ${token}`, SEARCH_USAGE);
    }
    query.push(token);
  }

  return {
    query: query.join(" ").trim(),
    ...(kind === undefined ? {} : { kind }),
    limit: limit ?? DEFAULT_LIMIT,
  };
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

export function searchCommand(argv: readonly string[], deps: SearchCommandDeps = {}): number {
  const speak = deps.say ?? say;
  const support = deps.out ?? detail;
  const head = deps.head ?? heading;

  let parsed: ParsedSearchArgs;
  try {
    parsed = parseSearchArgs(argv);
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

  const now = deps.now ?? Date.now();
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
  const hits = searchKnowledge(records, {
    query: parsed.query,
    ...(parsed.kind === undefined ? {} : { kind: parsed.kind }),
    limit: parsed.limit,
    now,
  });

  if (incomplete && coverage !== undefined) {
    support(coverageLine(coverage, records.length));
  }

  if (hits.length === 0) {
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
    head(terminalSafe(`${index + 1}. [${hit.kind}] ${snippet}`, MAX_OUTPUT_LINE_BYTES));
    support(formatMeta(hit, now));
  }
  return 0;
}
