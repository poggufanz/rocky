import { Buffer } from "node:buffer";
import { dictionaryRankPortFromConfig, type DictionaryRankPort } from "../ai/dictionary-ai.js";
import { loadConfig } from "../core/config.js";
import { describeMemoryCoverage } from "../core/coverage.js";
import { csConceptCounts, digestBuckets, listProposalTriageEntries, queryDictionary, queryNotes, quizCandidates, rationalesForFileWithStanding, type DictionaryHit, type FileRationaleEntry, type NoteHit } from "../core/dictionary.js";
import {
  captureFileAnchors,
  createProposedReplacementFinder,
  evaluateRationaleStanding,
  foldRationaleLifecycle,
  rationaleStandingPath,
  type AnchorStatus,
  type CachedFileRead,
  type RationaleTier,
} from "../core/anchor-status.js";
import { loadRepoInvariants, promotedInvariantIds } from "../core/invariants.js";
import { isCompleteMemoryCoverage, isLifecycleRationaleSource, isOperationalMemoryRecord, loadMemoryChecked, MAX_EXPECTED_COMMAND_CODE_POINTS, SAFE_ID_PATTERN, sameCwd, tailReadable } from "../core/memory-read.js";
import type { ProposalInput } from "../core/rule-gate.js";
import { recordProposal, type ProposalOutcome } from "./propose-rule.js";
import { recordRationale } from "../core/memory.js";
import { AGENT_SESSION_ENV, agentStampFromEnv, sanitizeSessionId, personPresent } from "../core/agent-session.js";
import { headCommit } from "../listening/git-map.js";
import { LINK_WINDOW_MS, MAX_WHY_RECORDS, whyFile, whyFileEvidence, whyFilePathRelation } from "../core/memory-query.js";
import type { MemoryCoverage, MemoryRecord, RationaleLinks, RationaleRecord, RationaleSource } from "../core/memory-read.js";
import { sanitizeTestimony } from "../core/redact.js";
import { resolveRockyPaths } from "../core/state-paths.js";
import { createTtyPromptPort } from "../setup/prompt.js";
import { truncateUtf8 } from "../mcp/privacy.js";
import { ago, detail, isVerbose, phrase, prompt as rockyPrompt, say } from "../ui/rocky.js";
import { safeTerminalLine } from "../ui/sanitize.js";
import { formatGitDiffLines, resolveGitDiff, type GitDiffOptions, type GitDiffResult } from "../core/git-diff.js";
import { labelChip, promptTitle, sequenceSentenceParts } from "../desk/card-text.js";
import { cardsForFile, type CardsForFile, type StoredBlock, type StoredCard } from "../desk/cards-read.js";
import { CliUsageError, parseNoArgs, parseQueryArgs, reportCliUsage } from "./cli-args.js";

const MAX_QUERY_DISPLAY_BYTES = 160;
const MAX_SUBJECT_DISPLAY_BYTES = 120;
const MAX_PATH_DISPLAY_BYTES = 180;
const MAX_PROVENANCE_PATH_BYTES = 96;
const MAX_INTENT_DISPLAY_BYTES = 128;
const MAX_RATIONALE_DISPLAY_BYTES = 440;
const MAX_OUTPUT_LINE_BYTES = 512;
const MAX_FILE_RATIONALES = 5;
const MAX_CHANGE_CARDS = 5;
const MAX_CARD_BLOCKS = 5;
const MAX_CARD_TITLE_CHARS = 100;
const MAX_CARD_QUOTE_CHARS = 120;
const MAX_CARD_BASH_CHARS = 60;
const MAX_CARD_SYMBOL_BYTES = MAX_SUBJECT_DISPLAY_BYTES * 2 + 1;
const MIN_CARD_SYMBOL_BYTES = 96;
const MIN_CARD_CHIP_BYTES = 72;
const MIN_CARD_BASH_BYTES = 72;
const MIN_CARD_QUOTE_BYTES = 213;
const MIN_CARD_SEQ_CMD_BYTES = 64;
const MIN_CARD_SEQ_EDIT_BYTES = 96;
const MIN_CARD_SEQ_ERR_BYTES = 64;
const CARD_BLOCK_INDENT = "         ";
const CARD_BLOCK_QUOTE_PREFIX = ' Agent said: "';
const CARD_BLOCK_QUOTE_SUFFIX = '". Recorded, not verified.';
const CARD_BLOCK_BASH_PREFIX = " (via ";
const CARD_BLOCK_BASH_SUFFIX = ")";
const CARD_BLOCK_BASH_FALLBACK = " (via bash)";
const WEEK_MS = 7 * 24 * 60 * 60 * 1000;
const DAY_MS = 24 * 60 * 60 * 1000;
const EXPORT_USAGE = "Export takes --kind failure|fix|note|triple and --since 30d.";
const EXPORT_KINDS: ReadonlySet<MemoryRecord["kind"]> = new Set(["failure", "fix", "note", "triple"]);
// Default words for how far to trust one recorded change. "complete" only says
// the agent's changed-file list was whole within rocky's cap, as the agent
// reported it. It never says the agent's reason is right.
const FILES_COMPLETE_WORDS = "File list complete, as the agent reported.";
const FILES_INCOMPLETE_WORDS = "Some changed files may be missing.";
const NOTE_WORDS = "Your answer, recorded and not verified.";
// Default coverage disclosures for `why`; ROCKY_VERBOSE=1 keeps the status-word forms.
const SOME_PATH_MAY_BE_OMITTED_WORDS = "Some path may be omitted.";
const POSSIBLE_PATH_OMITTED_WORDS = "A possible path was omitted.";
const AMBIGUOUS_PATH_WORDS = "The path fits more than one file. No reason was picked.";
// Said when the memory read was incomplete: the answer cannot be confirmed either way.
const SEE_COVERAGE_LINE = "See the coverage line below.";
const COVERAGE_UNKNOWN_MATCH = `Memory coverage is incomplete, so it is not known whether anything matches. ${SEE_COVERAGE_LINE}`;
const QUIZ_NEEDS_TERMINAL = "Quiz needs an interactive terminal. Run rocky quiz from one.";

export interface DictionaryCommandDeps {
  load?: () => MemoryRecord[];
  coverage?: () => MemoryCoverage;
  say?: (line: string) => void;
  out?: (line: string) => void;
  stdout?: (line: string) => void;
  rank?: DictionaryRankPort;
  now?: number;
  gitDiff?: (options: GitDiffOptions) => GitDiffResult | undefined;
  cards?: (file: string) => CardsForFile;
  /** False when no person is at a terminal. The CLI always sets it; in-process callers are trusted. */
  interactive?: boolean;
}

interface Sinks {
  speak: (line: string) => void;
  support: (line: string) => void;
  records: () => MemoryRecord[];
  coverage: () => MemoryCoverage | undefined;
}

function resolve(deps: DictionaryCommandDeps): Sinks {
  if (deps.load !== undefined) {
    return {
      speak: deps.say ?? say,
      support: deps.out ?? detail,
      records: deps.load,
      coverage: deps.coverage ?? (() => undefined),
    };
  }
  let loaded: ReturnType<typeof loadMemoryChecked> | undefined;
  const loadOnce = (): ReturnType<typeof loadMemoryChecked> => loaded ??= loadMemoryChecked();
  return {
    speak: deps.say ?? say,
    support: deps.out ?? detail,
    // Keep argument/usage validation lazy: invalid commands must not touch
    // the memory file. All valid surfaces in one invocation share one load.
    records: () => loadOnce().records,
    coverage: deps.coverage ?? (() => loadOnce().coverage),
  };
}

function coverageIncomplete(value: MemoryCoverage | undefined): boolean {
  return value !== undefined && !isCompleteMemoryCoverage(value);
}

function coverageLine(value: MemoryCoverage, recordCount: number): string {
  const words = describeMemoryCoverage(value, recordCount, { counts: false });
  if (!isVerbose() && words !== undefined) return words;
  return `memory coverage incomplete: version ${value.version}; scanned ${value.scanned}; skipped ${value.skipped}; truncated ${value.truncated}; bytes ${value.bytesScanned}/${value.bytesTotal}${value.reason === undefined ? "" : `; reason ${value.reason}`}`;
}

type ExportCommandDeps = DictionaryCommandDeps & {
  stdout?: (line: string) => void;
  now?: number;
};

function exportUsage(speak: (line: string) => void): number {
  speak(EXPORT_USAGE);
  return 2;
}

function exportSince(value: string, now: number): number | undefined {
  const daysMatch = /^(\d+)d$/.exec(value);
  if (daysMatch !== null) {
    const days = Number(daysMatch[1]);
    const span = days * DAY_MS;
    if (!Number.isSafeInteger(days) || !Number.isFinite(span)) return undefined;
    return now - span;
  }
  const parsed = Date.parse(value);
  return Number.isFinite(parsed) ? parsed : undefined;
}

// `export` is reserved as a command name, so this function keeps the explicit suffix.
// stdout carries JSONL data; say/out remain the prefixed and supporting stderr sinks.
export function exportCommand(argv: string[], deps: ExportCommandDeps = {}): number {
  const { speak, support, records, coverage } = resolve(deps);
  const now = deps.now ?? Date.now();
  const kinds = new Set<MemoryRecord["kind"]>();
  let cutoff: number | undefined;
  let hasSince = false;

  for (let index = 0; index < argv.length; index += 1) {
    const argument = argv[index];
    if (argument === "--kind") {
      const value = argv[index + 1];
      if (value === undefined || !EXPORT_KINDS.has(value as MemoryRecord["kind"])) return exportUsage(speak);
      kinds.add(value as MemoryRecord["kind"]);
      index += 1;
      continue;
    }
    if (argument === "--since") {
      if (hasSince) return exportUsage(speak);
      const value = argv[index + 1];
      if (value === undefined) return exportUsage(speak);
      cutoff = exportSince(value, now);
      if (cutoff === undefined) return exportUsage(speak);
      hasSince = true;
      index += 1;
      continue;
    }
    return exportUsage(speak);
  }

  const scan = coverage();
  if (scan !== undefined && coverageIncomplete(scan)) {
    speak("Memory coverage is incomplete. Nothing was exported, because a partial export could pass for a complete one.");
    support(coverageLine(scan, records().length));
    return 1;
  }
  const selected = records().filter((record) => (
    (kinds.size === 0 || kinds.has(record.kind))
    && (cutoff === undefined || record.ts >= cutoff)
  ));
  const stdout = deps.stdout ?? console.log;
  for (const stored of selected) {
    // anchorCorrupt is a read-time flag, never written to memory.jsonl, so it never leaves in an export.
    const record = stored.kind === "rationale" && stored.anchorCorrupt === true
      ? (({ anchorCorrupt: _readTimeOnly, ...persisted }) => persisted)(stored)
      : stored;
    if (record.kind === "rationale" && record.source === "mcp") {
      const { excerpt, expectedCommand, ...rest } = record;
      const sanitizedExcerpt = sanitizeTestimony(excerpt) || "[redacted]";
      const sanitizedCommand = expectedCommand === undefined
        ? undefined
        : [...sanitizeTestimony(expectedCommand)].slice(0, MAX_EXPECTED_COMMAND_CODE_POINTS).join("");
      stdout(JSON.stringify({
        ...rest,
        excerpt: sanitizedExcerpt,
        ...(sanitizedCommand ? { expectedCommand: sanitizedCommand } : {}),
      }));
    } else {
      stdout(JSON.stringify(record));
    }
  }
  speak(`Exported ${selected.length} record${selected.length === 1 ? "" : "s"}.`);
  return 0;
}

function terminalSafe(value: string, maximumBytes: number): string {
  const withoutControls = safeTerminalLine(value)
    .replace(/[\u200b-\u200f\u2060-\u206f\ufeff]/gu, " ")
    .replace(/[?？]/gu, " ");
  return truncateUtf8(withoutControls.replace(/\uFF1F/gu, " "), maximumBytes).value;
}

/**
 * A rocky-authored question. The text is made terminal-safe first, which turns
 * every `?` in it into a space (recorded content never carries one into a line),
 * so the closing question mark is added afterwards and is the only one printed.
 */
function questionLine(text: string): string {
  return `${terminalSafe(text, MAX_OUTPUT_LINE_BYTES - 1)}?`;
}

function fullIdLines(value: string): string[] {
  const clean = safeTerminalLine(value)
    .replace(/[\u200b-\u200f\u2060-\u206f\ufeff]/gu, " ")
    .replace(/[?\uFF1F]/gu, " ");
  const lines: string[] = [];
  let current = "";
  for (const character of clean.replace(/\uFF1F/gu, " ")) {
    if (current && Buffer.byteLength(`${current}${character}`, "utf8") > MAX_OUTPUT_LINE_BYTES) {
      lines.push(current);
      current = "";
    }
    current += character;
  }
  if (current || lines.length === 0) lines.push(current);
  return lines;
}

interface ProvenanceFields {
  id: string;
  ts: number;
  source: string;
  agent?: string;
  fileLabel: "file" | "files";
  files: string;
  coverage: string;
  confidence: string;
  reason: string;
  /** The plain-words form of `reason`, what default output says instead of the labelled fields. */
  words: string;
  prefix?: string;
  bareId?: boolean;
}

/** Default provenance: who said it, then how far to trust it. No record id, time stamp, or label. */
function plainProvenanceLine(fields: ProvenanceFields): string {
  const agent = fields.agent === undefined ? "" : terminalSafe(fields.agent, 64).trim();
  return agent === "" ? fields.words : `by ${agent}. ${fields.words}`;
}

function provenanceLine(fields: ProvenanceFields, split = false): string {
  if (!isVerbose()) return plainProvenanceLine(fields);
  const id = split
    ? "id=split; full-id-next-line"
    : fields.bareId === true
      ? terminalSafe(fields.id, MAX_OUTPUT_LINE_BYTES)
      : `id=${terminalSafe(fields.id, MAX_OUTPUT_LINE_BYTES)}`;
  const agent = fields.agent === undefined ? "" : ` agent=${terminalSafe(fields.agent, 64)}`;
  return `${fields.prefix ?? ""}${id} ts=${fields.ts} source=${terminalSafe(fields.source, 64)}${agent} ${fields.fileLabel}=${terminalSafe(fields.files, MAX_PROVENANCE_PATH_BYTES)} coverage=${terminalSafe(fields.coverage, 32)} confidence=${terminalSafe(fields.confidence, 32)} reason=${terminalSafe(fields.reason, 180)}`;
}

/** Keep metadata labels together, then carry an exact bounded ID separately. */
function boundedProvenanceLines(fields: ProvenanceFields): string[] {
  const inline = provenanceLine(fields);
  if (Buffer.byteLength(inline, "utf8") <= MAX_OUTPUT_LINE_BYTES) return [terminalSafe(inline, MAX_OUTPUT_LINE_BYTES)];
  return [terminalSafe(provenanceLine(fields, true), MAX_OUTPUT_LINE_BYTES), ...fullIdLines(fields.id)];
}

function boundedDetailLines(content: string, fields: ProvenanceFields, suffix = ""): string[] {
  const inline = `${content} ${provenanceLine(fields)}${suffix}`;
  if (Buffer.byteLength(inline, "utf8") <= MAX_OUTPUT_LINE_BYTES) return [terminalSafe(inline, MAX_OUTPUT_LINE_BYTES)];
  return [terminalSafe(content, MAX_OUTPUT_LINE_BYTES), ...boundedProvenanceLines(fields)];
}

function subjectForTriple(triple: DictionaryHit["triple"]): string {
  const first = triple.mechanism.files[0];
  return terminalSafe(first ? first.props[0] ?? first.path : "something", MAX_SUBJECT_DISPLAY_BYTES);
}

function subjectForNote(note: NoteHit["note"]): string {
  return terminalSafe(note.subject || note.file || "your note", MAX_SUBJECT_DISPLAY_BYTES);
}

type LookupHit = DictionaryHit | NoteHit;

function subject(hit: LookupHit): string {
  return "triple" in hit ? subjectForTriple(hit.triple) : subjectForNote(hit.note);
}

function shorten(text: string): string {
  const safe = terminalSafe(text, MAX_INTENT_DISPLAY_BYTES);
  return safe.length > 40 ? `${safe.slice(0, 37)}...` : safe;
}

function tripleConfidence(triple: DictionaryHit["triple"]): { confidence: "confirmed" | "incomplete"; reason: string; words: string; coverage: string; files: string } {
  const complete = triple.mechanism.coverageStatus === "complete"
    && triple.mechanism.truncatedFiles === 0
    && triple.mechanism.baseline === "captured"
    && triple.mechanism.files.length > 0
    && triple.mechanism.files.every((file) => file.provenance === "tool-observed" || file.provenance === "git-diff-inferred");
  const first = triple.mechanism.files[0];
  const files = first === undefined ? "none" : `${triple.mechanism.files.length}; witness=${terminalSafe(first.path, 96)}`;
  return {
    confidence: complete ? "confirmed" : "incomplete",
    reason: complete ? "captured file coverage complete" : "file coverage incomplete; full change not recorded",
    words: complete ? FILES_COMPLETE_WORDS : FILES_INCOMPLETE_WORDS,
    coverage: complete ? "complete" : "incomplete",
    files,
  };
}

function noteConfidence(note: NoteHit["note"]): { confidence: "possible"; reason: string; words: string; coverage: string; files: string } {
  return {
    confidence: "possible",
    reason: "user comprehension note is a recorded answer, not verified ground truth",
    words: NOTE_WORDS,
    coverage: "single-file note",
    files: terminalSafe(note.file, MAX_PATH_DISPLAY_BYTES),
  };
}

function evidenceLines(hit: LookupHit): string[] {
  if ("note" in hit) {
    const note = hit.note;
    const metadata = noteConfidence(note);
    const subject = subjectForNote(note);
    const answer = terminalSafe(note.answer, MAX_INTENT_DISPLAY_BYTES);
    const provenance: ProvenanceFields = {
      id: note.id, ts: note.ts, source: "note", fileLabel: "file",
      files: metadata.files, coverage: metadata.coverage, confidence: metadata.confidence,
      reason: metadata.reason, words: metadata.words, prefix: "note ", bareId: true,
    };
    if (!isVerbose()) {
      const body = `note ${subject}: ${answer}  (${terminalSafe(note.file, MAX_PATH_DISPLAY_BYTES)}, ${ago(note.ts)};`;
      return boundedDetailLines(body, provenance, ")");
    }
    const line = `${provenanceLine(provenance)}; subject=${subject} answer=${answer}`;
    if (Buffer.byteLength(line, "utf8") <= MAX_OUTPUT_LINE_BYTES) return [terminalSafe(line, MAX_OUTPUT_LINE_BYTES)];
    const contentLine = `note subject=${subject} answer=${answer} file=${terminalSafe(note.file, MAX_PATH_DISPLAY_BYTES)}`;
    return [
      terminalSafe(contentLine, MAX_OUTPUT_LINE_BYTES),
      ...boundedProvenanceLines(provenance),
    ];
  }
  const triple = hit.triple;
  const first = triple.mechanism.files[0];
  if (!first || !triple.intent) return [];
  const metadata = tripleConfidence(triple);
  const body = `${shorten(triple.intent.text)} -> ${subjectForTriple(triple)}  (${terminalSafe(first.path, MAX_PATH_DISPLAY_BYTES)} +${first.plusMinus[0]} -${first.plusMinus[1]}, ${ago(triple.ts)};`;
  const provenance: ProvenanceFields = {
    id: triple.id, ts: triple.ts, source: triple.origin, agent: triple.agent, fileLabel: "files",
    files: metadata.files, coverage: metadata.coverage, confidence: metadata.confidence, reason: metadata.reason,
    words: metadata.words,
  };
  return boundedDetailLines(body, provenance, ")");
}

function evidence(hits: LookupHit[], support: (line: string) => void): void {
  for (const hit of hits) {
    for (const line of evidenceLines(hit)) support(line);
  }
}

function fileForQuery(triple: DictionaryHit["triple"], query: string): DictionaryHit["triple"]["mechanism"]["files"][number] | undefined {
  return whyFilePathRelation(triple, query).witness;
}

function reorder(hits: readonly DictionaryHit[], rankedIds: readonly string[]): DictionaryHit[] | undefined {
  const result: DictionaryHit[] = [];
  const known = new Set(hits.map((hit) => hit.triple.id));
  const seen = new Set<string>();
  for (const id of rankedIds) {
    if (!known.has(id) || seen.has(id)) return undefined;
    seen.add(id);
    const match = hits.find((hit) => hit.triple.id === id);
    if (match === undefined) return undefined;
    result.push(match);
  }
  if (result.length === 0) return undefined;
  for (const hit of hits) if (!seen.has(hit.triple.id)) result.push(hit);
  return result;
}

function copyRankHit(hit: DictionaryHit): DictionaryHit {
  const triple = hit.triple;
  return {
    score: hit.score,
    triple: {
      ...triple,
      ...(triple.intent === undefined ? {} : { intent: { ...triple.intent } }),
      ...(triple.rationale === undefined ? {} : { rationale: { ...triple.rationale, tags: [...triple.rationale.tags] } }),
      mechanism: {
        ...triple.mechanism,
        files: triple.mechanism.files.map((file) => ({
          ...file,
          plusMinus: [file.plusMinus[0], file.plusMinus[1]] as [number, number],
          props: [...file.props],
        })),
      },
    },
  };
}

function teachingHits(records: readonly MemoryRecord[], query: string, now: number): { triples: DictionaryHit[]; notes: NoteHit[]; all: LookupHit[] } {
  const triples = queryDictionary(records, query, 5, now);
  const notes = queryNotes(records, query, 5, now);
  const seen = new Set<string>();
  const all: LookupHit[] = [...triples, ...notes].filter((hit) => {
    const id = "triple" in hit ? hit.triple.id : hit.note.id;
    if (seen.has(id)) return false;
    seen.add(id);
    return true;
  });
  all.sort((a, b) => b.score - a.score || ("triple" in b ? b.triple.ts : b.note.ts) - ("triple" in a ? a.triple.ts : a.note.ts)
    || ("triple" in a ? a.triple.id : a.note.id).localeCompare("triple" in b ? b.triple.id : b.note.id));
  return { triples, notes, all: all.slice(0, 5) };
}

function mergeRankedTeaching(base: readonly LookupHit[], ranked: readonly DictionaryHit[]): LookupHit[] {
  const allowed = new Set(base
    .filter((hit): hit is DictionaryHit => "triple" in hit)
    .map((hit) => hit.triple.id));
  const order = ranked.filter((hit) => allowed.has(hit.triple.id));
  let tripleIndex = 0;
  return base.map((hit) => {
    if (!("triple" in hit)) return hit;
    return order[tripleIndex++] ?? hit;
  });
}

function futureTeachingMatch(records: readonly MemoryRecord[], query: string, now: number): boolean {
  if (records.every((record) => isOperationalMemoryRecord(record, now))) return false;
  return queryDictionary(records, query, 5, Number.MAX_SAFE_INTEGER).length > 0
    || queryNotes(records, query, 5, Number.MAX_SAFE_INTEGER).length > 0;
}

/** The answer when a complete read finds no usable record for the query. */
function noMatchLine(memory: readonly MemoryRecord[], query: string, now: number): string {
  const quoted = terminalSafe(query, MAX_QUERY_DISPLAY_BYTES);
  const line = futureTeachingMatch(memory, query, now)
    ? `No match for "${quoted}" yet. Matching evidence is dated in the future, so it was not used.`
    : `No record matches "${quoted}".`;
  return terminalSafe(line, MAX_OUTPUT_LINE_BYTES);
}

export async function what(argv: string[], deps: DictionaryCommandDeps = {}): Promise<number> {
  const { speak, support, records, coverage } = resolve(deps);
  let parsed;
  try {
    parsed = parseQueryArgs(argv, {
      allowAi: true,
      usage: "rocky what [--ai] [--] <query...>",
    });
  } catch (error) {
    const code = reportCliUsage(error, speak, support);
    if (code !== undefined) return code;
    throw error;
  }
  const { query, useAi } = parsed;
  if (!query) {
    speak('Missing query. Example: rocky what "naikin".');
    return 2;
  }
  const scan = coverage();
  const memory = records();
  const now = deps.now ?? Date.now();
  const teaching = teachingHits(memory, query, now);
  if (teaching.all.length === 0) {
    if (scan !== undefined && coverageIncomplete(scan)) {
      speak(COVERAGE_UNKNOWN_MATCH);
      support(coverageLine(scan, memory.length));
      return 0;
    }
    speak(noMatchLine(memory, query, now));
    return 0;
  }
  if (scan !== undefined && coverageIncomplete(scan)) support(coverageLine(scan, memory.length));
  let displayed = teaching.triples;
  let aiRanked = false;
  if (useAi && teaching.triples.length > 0) {
    let rank = deps.rank;
    if (rank === undefined) {
      try {
        rank = dictionaryRankPortFromConfig(loadConfig(resolveRockyPaths().config));
      } catch {
        rank = undefined;
      }
    }
    if (rank === undefined) {
      speak(phrase("ai-disabled"));
    } else {
      let rankedIds: readonly string[] | undefined;
      try {
        rankedIds = await rank.run(query, teaching.triples.map(copyRankHit), AbortSignal.timeout(10_000));
      } catch {
        rankedIds = undefined;
      }
      const ranked = Array.isArray(rankedIds) && rankedIds.every((id) => typeof id === "string")
        ? reorder(teaching.triples, rankedIds)
        : undefined;
      // No answer at all and an answer that failed the checks are different facts.
      if (ranked === undefined) speak(phrase(Array.isArray(rankedIds) ? "ai-fallback" : "ai-unavailable"));
      else {
        displayed = ranked;
        aiRanked = true;
      }
    }
  }
  const shown: LookupHit[] = aiRanked ? mergeRankedTeaching(teaching.all, displayed) : teaching.all;
  const top = shown[0] as LookupHit;
  const quoted = terminalSafe(query, MAX_QUERY_DISPLAY_BYTES);
  speak(terminalSafe("triple" in top
    ? `Possible match for "${quoted}": a recorded intent became ${subject(top)}. Check the evidence.`
    : `Possible match for "${quoted}": your note says ${subject(top)}. It is recorded, not verified. Check the evidence.`, MAX_OUTPUT_LINE_BYTES));
  evidence(shown, support);
  return 0;
}

export function how(argv: string[], deps: DictionaryCommandDeps = {}): number {
  const { speak, support, records, coverage } = resolve(deps);
  let query: string;
  let showDiff = false;
  try {
    const parsed = parseQueryArgs(argv, {
      allowDiff: true,
      usage: "rocky how [--diff] [--] <query...>",
    });
    query = parsed.query;
    showDiff = parsed.diff;
  } catch (error) {
    const code = reportCliUsage(error, speak, support);
    if (code !== undefined) return code;
    throw error;
  }
  if (!query) {
    speak('Missing query. Example: rocky how "naikin".');
    return 2;
  }
  const scan = coverage();
  const memory = records();
  const now = deps.now ?? Date.now();
  const teaching = teachingHits(memory, query, now);
  if (teaching.all.length === 0) {
    if (scan !== undefined && coverageIncomplete(scan)) {
      speak(COVERAGE_UNKNOWN_MATCH);
      support(coverageLine(scan, memory.length));
      return 0;
    }
    speak(noMatchLine(memory, query, now));
    return 0;
  }
  if (scan !== undefined && coverageIncomplete(scan)) support(coverageLine(scan, memory.length));
  const safeQuery = terminalSafe(query, MAX_QUERY_DISPLAY_BYTES);
  const first = teaching.all[0] as LookupHit;
  speak(terminalSafe("triple" in first
    ? `Last time you said "${safeQuery}", it became ${subject(first)}. You may mean ${subject(first)}.`
    : `Last time you said "${safeQuery}", your note says ${subject(first)}. It is recorded, not verified.`, MAX_OUTPUT_LINE_BYTES));
  const gitDiffFn = deps.gitDiff ?? resolveGitDiff;
  for (const hit of teaching.all) {
    for (const line of evidenceLines(hit)) support(line);
    if (showDiff && "triple" in hit) {
      const triple = hit.triple;
      const firstFile = triple.mechanism.files[0];
      let diffResult: GitDiffResult | undefined;
      try {
        diffResult = gitDiffFn({
          head: triple.mechanism.head,
          ts: triple.ts,
          file: firstFile?.path,
          cwd: triple.cwd,
        });
      } catch {
        diffResult = undefined;
      }
      for (const diffLine of formatGitDiffLines(diffResult)) {
        support(diffLine);
      }
    }
  }
  return 0;
}

/**
 * Rationale evidence is unverified until labeled: raw agent thinking, an
 * agent's final reply, an agent self-reporting via `notify`, an agent noting
 * via `mcp`, or the human typing it themselves. Exported so brief and sessions
 * label the same sources instead of re-deriving this text.
 */
export function rationaleSourceLabel(source: RationaleSource): string {
  switch (source) {
    case "log-thinking": return "captured from thinking";
    case "log-response": return "agent said in reply";
    case "notify": return "agent said";
    case "human": return "you said";
    case "mcp": return "agent noted";
    default: return `noted (${source})`;
  }
}

function capitalizeFirst(text: string): string {
  return `${text.charAt(0).toUpperCase()}${text.slice(1)}`;
}

/** Rationale records join `why` by link, not by guessing at excerpt text. */
function linkedRationales(memory: readonly MemoryRecord[], tripleId: string, now: number): RationaleRecord[] {
  return memory
    .filter((record): record is RationaleRecord =>
      record.kind === "rationale"
      && record.links?.tripleId === tripleId
      && isOperationalMemoryRecord(record, now)
      && !isLifecycleRationaleSource(record.source))
    .sort((a, b) => a.ts - b.ts);
}

/**
 * One stated reason: its excerpt, labelled by who said it, on the prefixed sink,
 * then the caller's evidence line on the support sink. Both pass through
 * `terminalSafe` here, because the excerpt is unverified and may carry anything.
 */
function sayRationale(
  speak: (line: string) => void,
  support: (line: string) => void,
  record: RationaleRecord,
  evidence: string,
): void {
  const excerpt = terminalSafe(record.excerpt, MAX_RATIONALE_DISPLAY_BYTES).trim();
  speak(terminalSafe(`${capitalizeFirst(rationaleSourceLabel(record.source))}: ${excerpt}`, MAX_OUTPUT_LINE_BYTES));
  support(terminalSafe(evidence, MAX_OUTPUT_LINE_BYTES));
}

/** When and by whom a stated reason was said. No record id. */
function reasonEvidence(record: RationaleRecord): string {
  return `  (${ago(record.ts)}, ${record.agent})`;
}

/** The evidence line of a reason linked to a printed change: id and fidelity only under ROCKY_VERBOSE. */
function linkedReasonEvidence(record: RationaleRecord): string {
  if (!isVerbose()) return reasonEvidence(record);
  return `  (rationale id=${record.id}, ${ago(record.ts)}, agent=${record.agent}, fidelity=${record.rationale_fidelity})`;
}

export const REPO_INVARIANT_LABEL = "Repo invariant (.rocky/invariants.md)";
/** Evidence line under a repo invariant: it comes from the repository file, not from memory. */
export const REPO_INVARIANT_EVIDENCE = "  (.rocky/invariants.md)";

/** Who stands behind a file-scoped reason, derived from its standing, never from a stored field. */
export function rationaleTierLabel(tier: RationaleTier, anchorStatus?: AnchorStatus): string {
  switch (tier) {
    case "repo-invariant": return REPO_INVARIANT_LABEL;
    case "human": return "You said";
    case "test-anchored":
      return anchorStatus === "fresh"
        ? "Active repo convention (quoted in test file)"
        : "Agent proposed (quoted in test file)";
    case "candidate": return "Agent proposed, not reviewed";
  }
}

/** The drift note under a reason whose anchored file no longer matches what was recorded. */
export function rationaleDriftLine(file: string, matched: number, total: number): string {
  return `  (${file} changed since recorded${total > 0 ? `; ${matched}/${total} cited tokens present` : ""})`;
}

export const RATIONALE_SCOPE_NOTE =
  "  (scope note: states an exclusive restriction without a repo invariant; check current source before omitting cases.)";

/** Drift and scope notes shared by `why` and `search`, after the reason's own evidence line. */
export function rationaleStandingNotes(
  support: (line: string) => void,
  standing: { status?: AnchorStatus; exclusiveWarning?: boolean; witnessMatched?: number; witnessTotal?: number },
  file: string | undefined,
): void {
  if ((standing.status === "drifted" || standing.status === "stale") && file !== undefined) {
    support(terminalSafe(
      rationaleDriftLine(terminalSafe(file, MAX_PATH_DISPLAY_BYTES), standing.witnessMatched ?? 0, standing.witnessTotal ?? 0),
      MAX_OUTPUT_LINE_BYTES,
    ));
  }
  if (standing.exclusiveWarning === true) support(RATIONALE_SCOPE_NOTE);
}

/** Stated reasons that name the queried file, best standing first. `why` calls this last, after every disclosure line. */
function sayFileRationales(
  speak: (line: string) => void,
  support: (line: string) => void,
  entries: readonly FileRationaleEntry[],
): void {
  for (const { record, standing, standsIn } of entries) {
    const excerpt = terminalSafe(record.excerpt, MAX_RATIONALE_DISPLAY_BYTES).trim();
    speak(terminalSafe(`${rationaleTierLabel(standing.tier, standing.status)}: ${excerpt}`, MAX_OUTPUT_LINE_BYTES));
    support(standing.tier === "repo-invariant"
      ? REPO_INVARIANT_EVIDENCE
      : terminalSafe(reasonEvidence(record), MAX_OUTPUT_LINE_BYTES));
    if (standsIn === true) support(terminalSafe(`  (recorded for ${(record.files ?? []).join(", ")})`, MAX_OUTPUT_LINE_BYTES));
    if (standing.lifecycle.supersededBy !== undefined) support("  (superseded by a newer reason)");
    rationaleStandingNotes(support, standing, rationaleStandingPath(record));
  }
}

/** The one line that stands in for file-scoped reasons hidden because their quoted code is gone. */
function hiddenStaleWhyLine(count: number, safePath: string): string {
  const one = count === 1;
  return `${count} recorded reason${one ? "" : "s"} for this file ${one ? "quotes" : "quote"} code that is no longer present. Run rocky why --all ${safePath} to see ${one ? "it" : "them"}.`;
}

/** Newest failure/fix in this cwd within the fix-linker's own window — same evidence basis, not a guess. */
function newestLinkTarget(memory: readonly MemoryRecord[], cwd: string, now: number): RationaleLinks | undefined {
  const cutoff = now - LINK_WINDOW_MS;
  let newest: Extract<MemoryRecord, { kind: "failure" | "fix" }> | undefined;
  for (const record of memory) {
    if (record.kind !== "failure" && record.kind !== "fix") continue;
    if (!sameCwd(record.cwd, cwd, process.platform) || record.ts > now || record.ts < cutoff) continue;
    if (newest === undefined || record.ts > newest.ts) newest = record;
  }
  if (newest === undefined) return undefined;
  return newest.kind === "failure" ? { failureId: newest.id } : { fixId: newest.id };
}

const WHY_ADD_USAGE = 'rocky why --add "<text>" [--files a.ts,b.ts]';
// Another `why` mode's flag after --add is a mistake, not reason text.
const WHY_ADD_CONFLICTS: ReadonlySet<string> = new Set([
  "--propose", "--proposals", "--quote", "--supersedes", "--retire", "--accept", "--supersede",
]);

/**
 * `--files <csv>` may sit anywhere in the tail; every other word still joins
 * the reason text. The comma grammar is the notify lane's, but a missing, empty,
 * or flag-shaped value is a usage error here: that lane fails open, while a
 * person at a terminal must be told that no file would be named.
 */
function parseWhyAddArgs(args: readonly string[]): { text: string; files?: string[] } {
  const words: string[] = [];
  let files: string[] | undefined;
  for (let i = 0; i < args.length; i += 1) {
    const arg = args[i];
    // After `--`, every word is reason text, even one shaped like another mode's flag.
    if (arg === "--") {
      words.push(...args.slice(i + 1));
      break;
    }
    if (WHY_ADD_CONFLICTS.has(arg)) throw new CliUsageError(`--add cannot be combined with ${arg}`, WHY_ADD_USAGE);
    if (arg !== "--files") {
      words.push(arg);
      continue;
    }
    if (files !== undefined) throw new CliUsageError("unexpected option: --files", WHY_ADD_USAGE);
    const value: string | undefined = args[i + 1];
    files = value === undefined || value.startsWith("--")
      ? []
      : value.split(",").map((entry) => entry.trim()).filter((entry) => entry.length > 0);
    if (files.length === 0) throw new CliUsageError("--files needs a path", WHY_ADD_USAGE);
    i += 1;
  }
  return { text: words.join(" ").trim(), ...(files === undefined ? {} : { files }) };
}

/**
 * Usage errors throw `CliUsageError` before memory is read or written; the
 * `index.ts` call site reports them with exit 2.
 */
function whyAdd(
  args: readonly string[],
  speak: (line: string) => void,
  records: () => MemoryRecord[],
  now: number,
  interactive: boolean,
): number {
  const { text, files } = parseWhyAddArgs(args);
  if (!text) {
    speak('Missing reason text. Example: rocky why --add "some reason".');
    return 1;
  }
  const cwd = process.cwd();
  // Named files scope the reason by themselves. Recency alone is a guess, so it
  // links only when no file was named.
  const links = files === undefined ? newestLinkTarget(records(), cwd, now) : undefined;
  // Inside an agent session the text may come from the agent, not the human:
  // record it as an unreviewed notify candidate under that agent. Without a
  // terminal nobody can be shown to have typed it, so it is a candidate too.
  const session = whyAddAgent(process.env);
  const agent = session ?? (interactive ? undefined : "generic");
  const anchors = captureFileAnchors(cwd, files);
  const base = files === undefined ? undefined : headCommit(cwd);
  const stored = recordRationale({
    cwd, agent: agent ?? "human", rationale_fidelity: "summary", source: agent === undefined ? "human" : "notify", text,
    ...(links === undefined ? {} : { links }),
    ...(files === undefined ? {} : { files }),
    ...(anchors === undefined ? {} : { anchors }),
    ...(base === undefined ? {} : { git: { base } }),
  });
  // The bounding rules can drop a legitimate path (`app/(auth)/page.tsx`), so
  // this line states only what was kept, never that a path was bad.
  const noFile = files !== undefined && stored.files === undefined;
  if (agent !== undefined && session === undefined) {
    speak(`No terminal was attached, so the reason was recorded as an unreviewed candidate.${noFile ? " No file was kept." : ""}`);
    speak(`To make it your rule, run this in a terminal: rocky why --accept ${stored.id}`);
  } else if (agent !== undefined) {
    speak(`Reason recorded under agent session as unreviewed candidate.${noFile ? " No file was kept." : ""}`);
  } else {
    speak(noFile ? "Reason recorded. No file was kept." : "Reason recorded as stated by you.");
  }
  return 0;
}

/**
 * The agent a `why --add` runs under, or undefined outside an agent session.
 * Fails closed: any non-empty ROCKY_AGENT_SESSION counts, even one the stamp
 * parser rejects, so a malformed value cannot pass agent text off as human.
 */
function whyAddAgent(env: NodeJS.ProcessEnv): Exclude<RationaleRecord["agent"], "human"> | undefined {
  // A valid session keeps its raw id so the ROCKY_WRAPPED_AGENT prefix still matches.
  let vendor = agentStampFromEnv(env)?.vendor;
  if (vendor === undefined) {
    const session = sanitizeSessionId(env[AGENT_SESSION_ENV]);
    if (session === undefined) return undefined;
    vendor = agentStampFromEnv({ ...env, [AGENT_SESSION_ENV]: session })?.vendor ?? "generic";
  }
  return vendor === "claude-code" || vendor === "codex" ? vendor : "generic";
}

const WHY_PROPOSE_USAGE = "rocky why --propose \"<claim>\" --files a.ts[,b.ts] --quote '<path>:<text>' [--quote ...] [--supersedes <id>]";
const PROPOSE_CONFLICTS: ReadonlySet<string> = new Set(["--add", "--proposals", "--retire", "--accept", "--supersede"]);

function proposeValue(args: readonly string[], index: number, message: string): string {
  const value = args[index + 1];
  if (value === undefined || value.startsWith("--")) throw new CliUsageError(message, WHY_PROPOSE_USAGE);
  return value;
}

/**
 * `--quote` splits on the first `:` only, so quoted code that holds type
 * annotations or URLs keeps every later colon. Usage errors throw before
 * memory is read.
 */
function parseWhyProposeArgs(args: readonly string[]): ProposalInput {
  const words: string[] = [];
  const quotes: { path: string; text: string }[] = [];
  let files: string[] | undefined;
  let supersedes: string | undefined;
  for (let i = 0; i < args.length; i += 1) {
    const arg = args[i];
    if (PROPOSE_CONFLICTS.has(arg)) throw new CliUsageError(`--propose cannot be combined with ${arg}`, WHY_PROPOSE_USAGE);
    if (arg === "--files") {
      if (files !== undefined) throw new CliUsageError("unexpected option: --files", WHY_PROPOSE_USAGE);
      files = proposeValue(args, i, "--files needs a path").split(",").map((entry) => entry.trim()).filter((entry) => entry.length > 0);
      if (files.length === 0) throw new CliUsageError("--files needs a path", WHY_PROPOSE_USAGE);
      i += 1;
    } else if (arg === "--quote") {
      const value = proposeValue(args, i, "--quote needs <path>:<text>");
      const colon = value.indexOf(":");
      const path = colon === -1 ? "" : value.slice(0, colon).trim();
      const text = colon === -1 ? "" : value.slice(colon + 1);
      if (path.length === 0 || text.trim().length === 0) throw new CliUsageError("--quote needs <path>:<text>", WHY_PROPOSE_USAGE);
      quotes.push({ path, text });
      i += 1;
    } else if (arg === "--supersedes") {
      if (supersedes !== undefined) throw new CliUsageError("unexpected option: --supersedes", WHY_PROPOSE_USAGE);
      supersedes = proposeValue(args, i, "--supersedes needs a reason id");
      i += 1;
    } else if (arg.startsWith("--")) {
      throw new CliUsageError(`unexpected option: ${arg}`, WHY_PROPOSE_USAGE);
    } else {
      words.push(arg);
    }
  }
  const claim = words.join(" ").trim();
  if (claim.length === 0) throw new CliUsageError("missing claim text", WHY_PROPOSE_USAGE);
  if (files === undefined) throw new CliUsageError("--files is required", WHY_PROPOSE_USAGE);
  if (quotes.length === 0) throw new CliUsageError("--quote is required", WHY_PROPOSE_USAGE);
  return { claim, files, quotes, ...(supersedes === undefined ? {} : { supersedes }) };
}

/**
 * `why --propose`: an explicit invocation, so no opt-in toggle applies, but all
 * seven gates still run. The record is an unreviewed `propose` candidate that
 * stores pointers to the quoted code, never the code itself.
 */
function whyPropose(args: readonly string[], sinks: Pick<Sinks, "speak" | "support" | "records" | "coverage">, now: number): number {
  const { speak, support } = sinks;
  let input: ProposalInput;
  try {
    input = parseWhyProposeArgs(args);
  } catch (error) {
    const code = reportCliUsage(error, speak, support);
    if (code !== undefined) return code;
    throw error;
  }
  const memory = sinks.records();
  const scan = sinks.coverage();
  if (scan !== undefined && !tailReadable(scan)) {
    speak("Memory could not be read, so the proposal was not checked or recorded.");
    support(coverageLine(scan, memory.length));
    return 1;
  }
  let outcome: ProposalOutcome;
  try {
    outcome = recordProposal(input, { cwd: process.cwd(), now, records: memory, agent: whyAddAgent(process.env) ?? "human" });
  } catch {
    speak("Memory could not be written, so the proposal was not recorded.");
    return 1;
  }
  if (!outcome.ok) {
    speak(`Rule proposal refused: ${terminalSafe(outcome.reason, MAX_RATIONALE_DISPLAY_BYTES)}.`);
    return 1;
  }
  const count = outcome.citations;
  speak(`Rule proposal recorded with ${count} citation${count === 1 ? "" : "s"}, pending review.`);
  if (outcome.exclusiveWarning === true) support(RATIONALE_SCOPE_NOTE);
  // Record ids are internal: shown only under ROCKY_VERBOSE=1, like the rest of `why`.
  if (isVerbose()) support(`Record id ${terminalSafe(outcome.record.id, MAX_OUTPUT_LINE_BYTES)}.`);
  return 0;
}

const WHY_PROPOSALS_USAGE = "rocky why --proposals [--stale] [--limit <n>] [--offset <n>] [--json]";
const DEFAULT_PROPOSALS_LIMIT = 20;
const MAX_PROPOSALS_LIMIT = 50;
const MAX_PROPOSALS_OFFSET = 500;
const MAX_PROPOSAL_JSON_FILES = 16;

interface ProposalTriageJsonEntry {
  id: string;
  tier: RationaleTier;
  anchorStatus: AnchorStatus;
  files: string[];
  excerpt: string;
  ts: number;
  exclusiveWarning?: true;
}

function parseWhyProposalsArgs(args: readonly string[]): { showStale: boolean; limit: number; offset: number; json: boolean } {
  let showStale = false;
  let json = false;
  let limit: number | undefined;
  let offset: number | undefined;
  for (let i = 0; i < args.length; i += 1) {
    const arg = args[i]!;
    if (arg === "--stale") {
      if (showStale) throw new CliUsageError("unexpected option: --stale", WHY_PROPOSALS_USAGE);
      showStale = true;
      continue;
    }
    if (arg === "--json") {
      if (json) throw new CliUsageError("unexpected option: --json", WHY_PROPOSALS_USAGE);
      json = true;
      continue;
    }
    if (arg === "--limit") {
      if (limit !== undefined) throw new CliUsageError("unexpected option: --limit", WHY_PROPOSALS_USAGE);
      const raw = args[i + 1];
      if (raw === undefined || !/^\d+$/u.test(raw)) {
        throw new CliUsageError(`--limit must be an integer between 1 and ${MAX_PROPOSALS_LIMIT}`, WHY_PROPOSALS_USAGE);
      }
      const parsed = Number(raw);
      if (!Number.isSafeInteger(parsed) || parsed < 1 || parsed > MAX_PROPOSALS_LIMIT) {
        throw new CliUsageError(`--limit must be an integer between 1 and ${MAX_PROPOSALS_LIMIT}`, WHY_PROPOSALS_USAGE);
      }
      limit = parsed;
      i += 1;
      continue;
    }
    if (arg === "--offset") {
      if (offset !== undefined) throw new CliUsageError("unexpected option: --offset", WHY_PROPOSALS_USAGE);
      const raw = args[i + 1];
      if (raw === undefined || !/^\d+$/u.test(raw)) {
        throw new CliUsageError(`--offset must be an integer between 0 and ${MAX_PROPOSALS_OFFSET}`, WHY_PROPOSALS_USAGE);
      }
      const parsed = Number(raw);
      if (!Number.isSafeInteger(parsed) || parsed < 0 || parsed > MAX_PROPOSALS_OFFSET) {
        throw new CliUsageError(`--offset must be an integer between 0 and ${MAX_PROPOSALS_OFFSET}`, WHY_PROPOSALS_USAGE);
      }
      offset = parsed;
      i += 1;
      continue;
    }
    throw new CliUsageError(arg.startsWith("--") ? `unexpected option: ${arg}` : `unexpected argument: ${arg}`, WHY_PROPOSALS_USAGE);
  }
  return { showStale, limit: limit ?? DEFAULT_PROPOSALS_LIMIT, offset: offset ?? 0, json };
}

function proposalTriageJsonEntry(entry: FileRationaleEntry): ProposalTriageJsonEntry {
  const standingPath = rationaleStandingPath(entry.record);
  const rawFiles = entry.record.files && entry.record.files.length > 0
    ? entry.record.files
    : standingPath === undefined
      ? []
      : [standingPath];
  const files = rawFiles
    .slice(0, MAX_PROPOSAL_JSON_FILES)
    .map((file) => truncateUtf8(safeTerminalLine(file).trim(), MAX_PATH_DISPLAY_BYTES).value)
    .filter((file) => file.length > 0);
  const cleanExcerpt = sanitizeTestimony(entry.record.excerpt).replace(/\s+/gu, " ").trim();
  return {
    id: truncateUtf8(safeTerminalLine(entry.record.id).trim(), MAX_OUTPUT_LINE_BYTES).value,
    tier: entry.standing.tier,
    anchorStatus: entry.standing.status,
    files,
    excerpt: truncateUtf8(safeTerminalLine(cleanExcerpt), MAX_RATIONALE_DISPLAY_BYTES).value,
    ts: entry.record.ts,
    ...(entry.standing.exclusiveWarning ? { exclusiveWarning: true as const } : {}),
  };
}

function formatProposalTriageEntry(entry: FileRationaleEntry): string[] {
  const safeId = terminalSafe(entry.record.id, MAX_OUTPUT_LINE_BYTES);
  const filesText = entry.record.files && entry.record.files.length > 0
    ? entry.record.files.join(", ")
    : (rationaleStandingPath(entry.record) ?? "(no files)");
  const safeFiles = terminalSafe(filesText, MAX_PATH_DISPLAY_BYTES);
  const safeExcerpt = terminalSafe(entry.record.excerpt.replace(/\s+/gu, " ").trim(), MAX_RATIONALE_DISPLAY_BYTES);
  return [
    terminalSafe(`  ${safeId}  [${entry.standing.tier} | ${entry.standing.status}]  ${safeFiles}`, MAX_OUTPUT_LINE_BYTES),
    terminalSafe(`          ${safeExcerpt}`, MAX_OUTPUT_LINE_BYTES),
    ...(entry.standing.exclusiveWarning ? [RATIONALE_SCOPE_NOTE] : []),
  ];
}

/**
 * `why --proposals`: read-only drain queue of unreviewed proposals and stale
 * rules in the current repository, printing record ids for direct triage.
 */
function whyProposals(
  args: readonly string[],
  sinks: Pick<Sinks, "speak" | "support" | "records" | "coverage"> & { stdout: (line: string) => void },
  now: number,
): number {
  const { speak, support, stdout } = sinks;
  let parsed: { showStale: boolean; limit: number; offset: number; json: boolean };
  try {
    parsed = parseWhyProposalsArgs(args);
  } catch (error) {
    const code = reportCliUsage(error, speak, support);
    if (code !== undefined) return code;
    throw error;
  }
  const scan = sinks.coverage();
  const memory = sinks.records();
  const cwd = process.cwd();
  const { pending, stale } = listProposalTriageEntries(memory, cwd, now, parsed.limit, { offset: parsed.offset });
  if (parsed.json) {
    stdout(JSON.stringify({
      v: 1,
      cwd,
      pending: pending.map(proposalTriageJsonEntry),
      stale: stale.map(proposalTriageJsonEntry),
    }));
    return 0;
  }
  if (scan !== undefined && coverageIncomplete(scan)) support(coverageLine(scan, memory.length));
  if (pending.length === 0 && stale.length === 0) {
    speak("No pending proposals or stale rules in this repository.");
    return 0;
  }
  if (pending.length > 0) {
    speak(`Pending proposals in this repository (${pending.length}):`);
    for (const entry of pending) {
      for (const line of formatProposalTriageEntry(entry)) support(line);
    }
  }
  if (stale.length > 0 || parsed.showStale) {
    speak(`Stale rules hidden from default reads (${stale.length}):`);
    for (const entry of stale) {
      for (const line of formatProposalTriageEntry(entry)) support(line);
    }
  }
  support("Actions: rocky why --accept <id> | rocky why --retire <id> | rocky invariants --promote <id>");
  return 0;
}

type LifecycleFlag = "--retire" | "--accept" | "--supersede";

const LIFECYCLE_USAGE: Record<LifecycleFlag, string> = {
  "--retire": 'rocky why --retire <id> [--reason "<text>"]',
  "--accept": "rocky why --accept <id>",
  "--supersede": "rocky why --supersede <old-id> <new-id>",
};

interface LifecycleArgs { target: string; supersededBy?: string; reason?: string }

function lifecycleId(value: string | undefined, usage: string): string {
  if (value === undefined || value.startsWith("--")) throw new CliUsageError("missing reason id", usage);
  if (!SAFE_ID_PATTERN.test(value)) throw new CliUsageError("invalid reason id", usage);
  return value;
}

/** Exact grammar per flag; anything else is a usage error, raised before memory is read. */
function parseLifecycleArgs(flag: LifecycleFlag, args: readonly string[]): LifecycleArgs {
  const usage = LIFECYCLE_USAGE[flag];
  const target = lifecycleId(args[0], usage);
  if (flag === "--supersede") {
    const supersededBy = lifecycleId(args[1], usage);
    if (args.length > 2) throw new CliUsageError(`unexpected argument: ${args[2]}`, usage);
    if (supersededBy === target) throw new CliUsageError("a reason cannot supersede itself", usage);
    return { target, supersededBy };
  }
  if (flag === "--retire" && args[1] === "--reason") {
    const reason = args[2]?.trim();
    if (reason === undefined || reason.length === 0 || reason.startsWith("--")) throw new CliUsageError("--reason needs text", usage);
    if (args.length > 3) throw new CliUsageError(`unexpected argument: ${args[3]}`, usage);
    return { target, reason };
  }
  if (args.length > 1) throw new CliUsageError(`unexpected argument: ${args[1]}`, usage);
  return { target };
}

/**
 * `why --retire|--accept|--supersede`: append one human lifecycle event as a
 * plain `rationale` record (no new kind), so older readers still parse it.
 * Standing is folded at read time; nothing already written is changed.
 */
function whyLifecycle(
  flag: LifecycleFlag,
  args: readonly string[],
  sinks: Pick<Sinks, "speak" | "support" | "records" | "coverage">,
  interactive: boolean,
): number {
  const { speak, support } = sinks;
  const parsed = parseLifecycleArgs(flag, args);
  // Same fail-closed guard as `why --add`: any agent session, even a malformed one, is not a human.
  if (whyAddAgent(process.env) !== undefined) {
    speak("Only a human can change the status of a recorded reason.");
    return 1;
  }
  if (!personPresent(interactive, process.env)) {
    speak("Only a human can change the status of a recorded reason. Run this in a terminal.");
    return 1;
  }
  const memory = sinks.records();
  const reasonIds = new Set(memory.flatMap((record) => (
    record.kind === "rationale" && !isLifecycleRationaleSource(record.source) ? [record.id] : []
  )));
  for (const id of [parsed.target, ...(parsed.supersededBy === undefined ? [] : [parsed.supersededBy])]) {
    if (reasonIds.has(id)) continue;
    speak(`No recorded reason found with id ${id}.`);
    const scan = sinks.coverage();
    if (scan !== undefined && coverageIncomplete(scan)) support(coverageLine(scan, memory.length));
    return 1;
  }
  const source = flag === "--retire" ? "retire" : flag === "--accept" ? "accept" : "supersede";
  const text = parsed.reason
    ?? (source === "retire" ? "Retired by a person." : source === "accept" ? "Accepted by a person." : `Superseded by ${parsed.supersededBy}.`);
  recordRationale({
    cwd: process.cwd(), agent: "human", rationale_fidelity: "none", source, text, target: parsed.target,
    ...(parsed.supersededBy === undefined ? {} : { supersededBy: parsed.supersededBy }),
  });
  speak(source === "retire"
    ? "Recorded reason retired."
    : source === "accept" ? "Recorded reason accepted." : "Recorded reason marked as superseded.");
  return 0;
}

/** Truncate raw text by Unicode code points before terminal sanitization. */
function cutChars(value: string, maxChars: number): string {
  const limit = Math.max(1, maxChars);
  const chars = Array.from(value);
  if (chars.length <= limit) return value;
  return `${chars.slice(0, limit - 1).join("")}\u2026`;
}

/** Format a card timestamp in local time as HH:MM today or YYYY-MM-DD HH:MM otherwise. */
function formatCardTime(ms: number, now: number): string {
  if (!Number.isFinite(ms)) return "--:--";
  const date = new Date(ms);
  const ref = new Date(now);
  const hm = `${String(date.getHours()).padStart(2, "0")}:${String(date.getMinutes()).padStart(2, "0")}`;
  const sameLocalDay =
    date.getFullYear() === ref.getFullYear()
    && date.getMonth() === ref.getMonth()
    && date.getDate() === ref.getDate();
  if (sameLocalDay) return hm;
  const yyyy = String(date.getFullYear()).padStart(4, "0");
  const mon = String(date.getMonth() + 1).padStart(2, "0");
  const dd = String(date.getDate()).padStart(2, "0");
  return `${yyyy}-${mon}-${dd} ${hm}`;
}

/** Format a change block symbol prefix within maxBytes UTF-8 bytes, falling back to file. */
function formatBlockSymbol(symbol: StoredBlock["symbol"], maxBytes = MAX_CARD_SYMBOL_BYTES): string {
  if (!symbol || maxBytes <= 0) return "file";
  const fullSafeName = terminalSafe(symbol.name, maxBytes);
  if (!fullSafeName) return "file";
  if (!symbol.container) return fullSafeName;
  const nameBytes = Buffer.byteLength(fullSafeName, "utf8");
  const minNameReserve = Math.min(nameBytes, Math.floor(maxBytes / 2));
  const maxContainerBytes = maxBytes - minNameReserve - 1;
  const safeContainer = maxContainerBytes > 0 ? terminalSafe(symbol.container, maxContainerBytes) : "";
  if (!safeContainer) return fullSafeName;
  const containerBytes = Buffer.byteLength(safeContainer, "utf8");
  const finalName = terminalSafe(symbol.name, maxBytes - containerBytes - 1);
  return finalName ? `${safeContainer}.${finalName}` : fullSafeName;
}

/** Distribute a byte budget across variable fields, honoring each field's floor before giving away spare bytes. */
function allocateByteBudgets(
  totalBudget: number,
  requests: readonly { desired: number; floor: number }[],
): number[] {
  const budgets = requests.map(({ desired, floor }) => Math.min(desired, floor));
  let spare = Math.max(0, totalBudget - budgets.reduce((sum, bytes) => sum + bytes, 0));
  for (let i = 0; i < requests.length && spare > 0; i += 1) {
    const request = requests[i];
    const current = budgets[i];
    if (request === undefined || current === undefined) continue;
    const extra = Math.min(spare, request.desired - current);
    budgets[i] = current + extra;
    spare -= extra;
  }
  return budgets;
}

/** Format one matched change block indented beneath its card line. */
function formatCardBlock(block: StoredBlock): string {
  const fullSymbol = formatBlockSymbol(block.symbol, MAX_CARD_SYMBOL_BYTES);
  const firstLabel = block.labels[0];
  const rawChip = firstLabel ? labelChip(firstLabel, block.symbol?.kind ?? null) : "changed";
  const fullChip = terminalSafe(rawChip || "changed", MAX_SUBJECT_DISPLAY_BYTES) || "changed";

  const rawQuote = block.quote?.text ?? "";
  const cutQuote = rawQuote.length > 0 ? cutChars(rawQuote, MAX_CARD_QUOTE_CHARS) : "";
  const fullQuote = cutQuote.length > 0 ? terminalSafe(cutQuote, MAX_OUTPUT_LINE_BYTES) : "";
  const hasQuote = fullQuote.length > 0;

  const isBash = block.via === "bash";
  const rawCmd = isBash ? (block.bash?.cmd ?? "") : "";
  const cutCmd = rawCmd.length > 0 ? cutChars(rawCmd, MAX_CARD_BASH_CHARS) : "";
  const fullCmd = cutCmd.length > 0 ? terminalSafe(cutCmd, MAX_SUBJECT_DISPLAY_BYTES) : "";
  const hasCmd = isBash && fullCmd.length > 0;

  // Reserve space for fixed wording and the Bash suffix before bounding variable
  // fields so whole-line capping never removes qualification or provenance.
  const fixedBytes = Buffer.byteLength(`${CARD_BLOCK_INDENT}: .`, "utf8")
    + (hasQuote ? Buffer.byteLength(`${CARD_BLOCK_QUOTE_PREFIX}${CARD_BLOCK_QUOTE_SUFFIX}`, "utf8") : 0)
    + (isBash
      ? Buffer.byteLength(hasCmd ? `${CARD_BLOCK_BASH_PREFIX}${CARD_BLOCK_BASH_SUFFIX}` : CARD_BLOCK_BASH_FALLBACK, "utf8")
      : 0);
  const variableBudget = Math.max(0, MAX_OUTPUT_LINE_BYTES - fixedBytes);
  const [symbolBudget = 0, chipBudget = 0, cmdBudget = 0, quoteBudget = 0] = allocateByteBudgets(variableBudget, [
    { desired: Buffer.byteLength(fullSymbol, "utf8"), floor: MIN_CARD_SYMBOL_BYTES },
    { desired: Buffer.byteLength(fullChip, "utf8"), floor: MIN_CARD_CHIP_BYTES },
    { desired: hasCmd ? Buffer.byteLength(fullCmd, "utf8") : 0, floor: hasCmd ? MIN_CARD_BASH_BYTES : 0 },
    { desired: hasQuote ? Buffer.byteLength(fullQuote, "utf8") : 0, floor: hasQuote ? MIN_CARD_QUOTE_BYTES : 0 },
  ]);

  const symbol = symbolBudget < Buffer.byteLength(fullSymbol, "utf8")
    ? formatBlockSymbol(block.symbol, symbolBudget)
    : fullSymbol;
  const chip = truncateUtf8(fullChip, chipBudget).value || "changed";
  const quoteClause = hasQuote
    ? `${CARD_BLOCK_QUOTE_PREFIX}${truncateUtf8(fullQuote, quoteBudget).value}${CARD_BLOCK_QUOTE_SUFFIX}`
    : "";
  const bashClause = isBash
    ? (hasCmd ? `${CARD_BLOCK_BASH_PREFIX}${truncateUtf8(fullCmd, cmdBudget).value}${CARD_BLOCK_BASH_SUFFIX}` : CARD_BLOCK_BASH_FALLBACK)
    : "";

  return terminalSafe(`${CARD_BLOCK_INDENT}${symbol}: ${chip}.${quoteClause}${bashClause}`, MAX_OUTPUT_LINE_BYTES);
}

/** Truncate UTF-8 text to fit maxBytes, appending a trailing ellipsis when shortened. */
function truncateUtf8WithEllipsis(value: string, maxBytes: number): string {
  if (maxBytes <= 0) return "";
  if (Buffer.byteLength(value, "utf8") <= maxBytes) return value;
  const ellipsisBytes = Buffer.byteLength("\u2026", "utf8");
  if (maxBytes < ellipsisBytes) return truncateUtf8(value, maxBytes).value;
  return `${truncateUtf8(value, maxBytes - ellipsisBytes).value}\u2026`;
}

/** Sanitize one sequence sentence field for terminal output, returning empty when stripping leaves it blank. */
function sanitizeSequenceField(value: string): string {
  const safe = terminalSafe(value, MAX_OUTPUT_LINE_BYTES);
  return safe.trim().length > 0 ? safe : "";
}

/** Format a card's sequence line within MAX_OUTPUT_LINE_BYTES without clipping fixed clauses. */
function formatCardSequence(card: StoredCard): string | undefined {
  const parts = sequenceSentenceParts(card);
  if (!parts) return undefined;

  const fullCmd = sanitizeSequenceField(parts.command);
  const fullEditHead = sanitizeSequenceField(parts.editHead);
  if (fullCmd.length === 0 || fullEditHead.length === 0) return undefined;
  const fullErr = parts.errorName !== undefined ? sanitizeSequenceField(parts.errorName) : "";
  const hasErr = fullErr.length > 0;

  const prefix = `${CARD_BLOCK_INDENT}Sequence: \``;
  const failMid = `\` failed (exit ${parts.exitCode}).`;
  const errPrefix = " The error names ";
  const errSuffix = ".";
  const editPrefix = " Edited ";
  const editMoreSuffix = parts.moreEdits > 0 ? ` and ${parts.moreEdits} more` : "";
  const editSuffix = ". `";
  const passSuffix = "` passed.";

  const fixedBytes = Buffer.byteLength(
    `${prefix}${failMid}${hasErr ? `${errPrefix}${errSuffix}` : ""}${editPrefix}${editMoreSuffix}${editSuffix}${passSuffix}`,
    "utf8",
  );
  const variableBudget = Math.max(0, MAX_OUTPUT_LINE_BYTES - fixedBytes);
  const [cmdTotalBudget = 0, editBudget = 0, errBudget = 0] = allocateByteBudgets(variableBudget, [
    { desired: Buffer.byteLength(fullCmd, "utf8") * 2, floor: MIN_CARD_SEQ_CMD_BYTES * 2 },
    { desired: Buffer.byteLength(fullEditHead, "utf8"), floor: MIN_CARD_SEQ_EDIT_BYTES },
    { desired: hasErr ? Buffer.byteLength(fullErr, "utf8") : 0, floor: hasErr ? MIN_CARD_SEQ_ERR_BYTES : 0 },
  ]);

  const cmd = truncateUtf8WithEllipsis(fullCmd, Math.floor(cmdTotalBudget / 2));
  const editHead = truncateUtf8WithEllipsis(fullEditHead, editBudget);
  const errClause = hasErr
    ? `${errPrefix}${truncateUtf8WithEllipsis(fullErr, errBudget)}${errSuffix}`
    : "";

  return terminalSafe(
    `${prefix}${cmd}${failMid}${errClause}${editPrefix}${editHead}${editMoreSuffix}${editSuffix}${cmd}${passSuffix}`,
    MAX_OUTPUT_LINE_BYTES,
  );
}

/** Format the summary line for a single change card. */
function formatCardHeader(card: StoredCard, now: number): string {
  const time = formatCardTime(card.ended_ms ?? card.started_ms, now);
  const safeTitle = terminalSafe(cutChars(promptTitle(card.prompt), MAX_CARD_TITLE_CHARS), MAX_OUTPUT_LINE_BYTES);
  const safeAgent = card.agent_type ? terminalSafe(card.agent_type, MAX_SUBJECT_DISPLAY_BYTES).trim() : "";
  const label = safeAgent.length > 0 ? `${safeAgent} \u203a ${safeTitle}` : safeTitle;
  return terminalSafe(`  ${time}  ${label}`, MAX_OUTPUT_LINE_BYTES);
}

/** Read change cards for a file, returning undefined if the card store throws. */
function readChangeCards(
  filePath: string,
  readCards?: (file: string) => CardsForFile,
): CardsForFile | undefined {
  try {
    return readCards ? readCards(filePath) : cardsForFile(filePath, { cwd: process.cwd() });
  } catch {
    return undefined;
  }
}

/** Print recent change cards affecting a file after rocky why's existing output. */
function sayChangeCards(
  result: CardsForFile | undefined,
  safePath: string,
  now: number,
  speak: (line: string) => void,
  support: (line: string) => void,
): void {
  if (result === undefined) return;
  const cards = result.cards.slice(0, MAX_CHANGE_CARDS);
  if (cards.length > 0) {
    speak(terminalSafe(`Agent changes to ${safePath} (newest first)`, MAX_OUTPUT_LINE_BYTES));
    for (const card of cards) {
      support(formatCardHeader(card, now));
      const blocks = result.matched.get(card.card_id) ?? [];
      for (const block of blocks.slice(0, MAX_CARD_BLOCKS)) {
        support(formatCardBlock(block));
      }
      if (blocks.length > MAX_CARD_BLOCKS) {
        support(`         +${blocks.length - MAX_CARD_BLOCKS} more`);
      }
      const seq = card.sequence;
      if (seq && seq.pattern === "fix_after_fail") {
        const editSet = new Set(seq.edit_seqs);
        if (blocks.some((block) => editSet.has(block.seq))) {
          const seqLine = formatCardSequence(card);
          if (seqLine !== undefined) {
            support(seqLine);
          }
        }
      }
    }
  }
  if (!result.coverage.complete) {
    const reason = result.coverage.reason
      ?? (result.coverage.skipped > 0 ? `${result.coverage.skipped} skipped` : "incomplete");
    support(terminalSafe(
      `Change cards were only partly read (${reason}); older changes may be missing.`,
      MAX_OUTPUT_LINE_BYTES,
    ));
  }
}

export function why(argv: string[], deps: DictionaryCommandDeps = {}): number {
  const { speak, support, records, coverage } = resolve(deps);
  const interactive = deps.interactive ?? true;
  if (argv[0] === "--add") {
    return whyAdd(argv.slice(1), speak, records, deps.now ?? Date.now(), interactive);
  }
  if (argv[0] === "--propose") {
    return whyPropose(argv.slice(1), { speak, support, records, coverage }, deps.now ?? Date.now());
  }
  if (argv[0] === "--proposals") {
    return whyProposals(
      argv.slice(1),
      { speak, support, records, coverage, stdout: deps.stdout ?? console.log },
      deps.now ?? Date.now(),
    );
  }
  if (argv[0] === "--retire" || argv[0] === "--accept" || argv[0] === "--supersede") {
    return whyLifecycle(argv[0], argv.slice(1), { speak, support, records, coverage }, interactive);
  }
  let path: string;
  let showDiff = false;
  let includeAll = false;
  try {
    const parsed = parseQueryArgs(argv, {
      allowDiff: true,
      allowAll: true,
      usage: "rocky why [--diff] [--all] [--] <file>",
    });
    path = parsed.query;
    showDiff = parsed.diff;
    includeAll = parsed.all === true;
  } catch (error) {
    const code = reportCliUsage(error, speak, support);
    if (code !== undefined) return code;
    throw error;
  }
  if (!path) {
    speak("Missing file. Example: rocky why src/app.css.");
    return 2;
  }
  const safePath = terminalSafe(path, MAX_PATH_DISPLAY_BYTES);
  const now = deps.now ?? Date.now();
  const scan = coverage();
  const memory = records();
  const evidenceResult = whyFileEvidence(memory, path, 5, now);
  // Disclosures that name the reader's coverage status are verbose-only text; the
  // default says the same fact without the status word.
  const coverageStatus = evidenceResult.coverage.status;
  // The one line for "the reader may have missed a path", shared by the empty and the non-empty answer.
  const someMayBeOmittedLine = terminalSafe(isVerbose()
    ? `coverage status: ${coverageStatus}; some path may be omitted.`
    : SOME_PATH_MAY_BE_OMITTED_WORDS, MAX_OUTPUT_LINE_BYTES);
  // Legacy triples may contain an exact file witness without the newer
  // baseline/provenance proof. Keep that historical explanation visible, but
  // preserve conservative coverage disclosure and never claim completeness.
  const hits = evidenceResult.matches.length > 0
    ? evidenceResult.matches
    : evidenceResult.coverageIncomplete
      ? whyFile(memory, path, 5, now)
      : evidenceResult.matches;
  // Reasons the human or an agent stated for exactly this file (`--files`). They
  // are spoken last, so no disclosure line below can be pushed out by one.
  const cwd = process.cwd();
  const fileCache = new Map<string, CachedFileRead>();
  const { entries: fileRationales, hiddenStaleIds } = rationalesForFileWithStanding(
    memory, path, cwd, now, MAX_FILE_RATIONALES, { includeAll, fileCache },
  );
  const hiddenStaleIdSet = new Set<string>(hiddenStaleIds);
  const sayHiddenStale = (): void => {
    const hiddenStale = hiddenStaleIdSet.size;
    if (hiddenStale > 0 && !includeAll) speak(terminalSafe(hiddenStaleWhyLine(hiddenStale, safePath), MAX_OUTPUT_LINE_BYTES));
  };
  const cardResult = readChangeCards(path, deps.cards);
  const hasCards = (cardResult?.cards.length ?? 0) > 0;
  if (hits.length === 0) {
    if (evidenceResult.ambiguousPath) {
      speak(terminalSafe(`"${safePath}" matches more than one path. Clarify which path you mean.`, MAX_OUTPUT_LINE_BYTES));
      support(terminalSafe(isVerbose()
        ? `coverage status: ${coverageStatus}; no silent rationale selection; confidence=incomplete reason=ambiguous path`
        : AMBIGUOUS_PATH_WORDS, MAX_OUTPUT_LINE_BYTES));
      sayChangeCards(cardResult, safePath, now, speak, support);
      return 0;
    }
    const scanIncomplete = scan !== undefined && coverageIncomplete(scan);
    const pathMayBeOmitted = evidenceResult.possible.length > 0;
    // The reader examines only its first MAX_WHY_RECORDS records, yet the loader's scan can
    // hold more: a whole scan does not mean the reader examined everything.
    const readerBounded = memory.length > MAX_WHY_RECORDS;
    if (scanIncomplete || pathMayBeOmitted || readerBounded) {
      speak(terminalSafe(
        hasCards
          ? `Memory coverage is incomplete for "${safePath}".`
          : `Coverage is incomplete, so it is not known whether an agent touched "${safePath}".`,
        MAX_OUTPUT_LINE_BYTES,
      ));
      if (scanIncomplete) support(coverageLine(scan, memory.length));
      if (pathMayBeOmitted) {
        support(terminalSafe(isVerbose()
          ? `coverage status: ${coverageStatus}; possible path omitted.`
          : POSSIBLE_PATH_OMITTED_WORDS, MAX_OUTPUT_LINE_BYTES));
      }
      if (readerBounded) support(someMayBeOmittedLine);
    } else {
      // The reader marks empty evidence incomplete by construction, so a whole scan, a reader that
      // examined every record, and no record that might hide this path still leave one fact: no
      // record names the file. Say that and no more, and not even that when a stated reason or
      // change card does.
      if (fileRationales.length === 0 && hiddenStaleIdSet.size === 0 && !hasCards) {
        speak(terminalSafe(`No record names "${safePath}". It is not known whether an agent touched it.`, MAX_OUTPUT_LINE_BYTES));
      }
    }
    sayFileRationales(speak, support, fileRationales);
    sayHiddenStale();
    sayChangeCards(cardResult, safePath, now, speak, support);
    return 0;
  }
  if (scan !== undefined && coverageIncomplete(scan)) support(coverageLine(scan, memory.length));
  if (evidenceResult.coverageIncomplete) support(someMayBeOmittedLine);
  const gitDiffFn = deps.gitDiff ?? resolveGitDiff;
  const lifecycle = foldRationaleLifecycle(memory.filter((record) => isOperationalMemoryRecord(record, now)));
  const repo = loadRepoInvariants(cwd);
  const promotedIds = promotedInvariantIds(repo?.notes);
  const activeReplacementOf = createProposedReplacementFinder(memory, lifecycle, cwd, now, fileCache, promotedIds);
  for (const triple of hits) {
    const selected = fileForQuery(triple, path);
    const where = selected
      ? `${terminalSafe(selected.path, MAX_PATH_DISPLAY_BYTES)} +${selected.plusMinus[0]} -${selected.plusMinus[1]}`
      : safePath;
    const rationale = triple.rationale ? terminalSafe(triple.rationale.text, MAX_INTENT_DISPLAY_BYTES).trim() : "";
    const metadata = tripleConfidence(triple);
    const provenance: ProvenanceFields = {
      id: triple.id, ts: triple.ts, source: triple.origin, agent: triple.agent, fileLabel: "files",
      files: metadata.files, coverage: metadata.coverage, confidence: metadata.confidence, reason: metadata.reason,
      words: metadata.words,
    };
    if (rationale) {
      speak(terminalSafe(`Agent said: ${rationale}. Recorded, not verified.`, MAX_OUTPUT_LINE_BYTES));
      const tags = triple.rationale?.tags
        .map((tag) => terminalSafe(tag, MAX_INTENT_DISPLAY_BYTES))
        .filter(Boolean)
        .join(" ");
      for (const line of boundedDetailLines(`  (${where}, ${ago(triple.ts)}${tags ? `, tags: ${tags}` : ""};`, provenance, ")")) support(line);
    } else {
      speak(terminalSafe("Change recorded. No reason recorded for this change.", MAX_OUTPUT_LINE_BYTES));
      for (const line of boundedDetailLines(`  (${where}, ${ago(triple.ts)};`, provenance, ")")) support(line);
    }
    for (const rationaleRecord of linkedRationales(memory, triple.id, now)) {
      const standing = evaluateRationaleStanding(rationaleRecord, lifecycle, rationaleRecord.cwd || cwd, fileCache);
      const promotedToRepo = promotedIds.has(rationaleRecord.id);
      if (
        !promotedToRepo
        && standing.status === "stale"
        && !standing.lifecycle.retired
        && !standing.lifecycle.promoted
        && activeReplacementOf(rationaleRecord) === undefined
      ) {
        hiddenStaleIdSet.add(rationaleRecord.id);
      }
      if ((standing.hidden || promotedToRepo) && !includeAll) continue;
      sayRationale(speak, support, rationaleRecord, linkedReasonEvidence(rationaleRecord));
      rationaleStandingNotes(support, standing, rationaleStandingPath(rationaleRecord));
    }
    if (showDiff) {
      let diffResult: GitDiffResult | undefined;
      try {
        diffResult = gitDiffFn({
          head: triple.mechanism.head,
          ts: triple.ts,
          file: selected ? selected.path : path,
          cwd: triple.cwd,
        });
      } catch {
        diffResult = undefined;
      }
      for (const diffLine of formatGitDiffLines(diffResult)) {
        support(diffLine);
      }
    }
  }
  sayFileRationales(speak, support, fileRationales);
  sayHiddenStale();
  sayChangeCards(cardResult, safePath, now, speak, support);
  return 0;
}

export function digest(argv: string[], deps: DictionaryCommandDeps & { now?: number } = {}): number {
  const { speak, support, records, coverage } = resolve(deps);
  try {
    parseNoArgs(argv, "rocky digest");
  } catch (error) {
    const code = reportCliUsage(error, speak, support);
    if (code !== undefined) return code;
    throw error;
  }
  const now = deps.now ?? Date.now();
  const scan = coverage();
  const memory = records();
  const buckets = digestBuckets(memory, now);
  if (buckets.length === 0) {
    if (scan !== undefined && coverageIncomplete(scan)) {
      speak(`Memory coverage is incomplete, so it is not known whether the week was quiet. ${SEE_COVERAGE_LINE}`);
      support(coverageLine(scan, memory.length));
      return 0;
    }
    speak("No intents recorded this week.");
    return 0;
  }
  if (scan !== undefined && coverageIncomplete(scan)) support(coverageLine(scan, memory.length));

  const counted = new Set<string>();
  const count = memory.filter((record) => (record.kind === "triple" || record.kind === "note")
    && !counted.has(record.id)
    && (counted.add(record.id), isOperationalMemoryRecord(record, now))
    && now - record.ts <= WEEK_MS).length;
  const top = buckets[0];
  const intents = `${count} intent${count === 1 ? "" : "s"} this week.`;
  const headline = top && top.count >= 3
    ? `${intents} "${terminalSafe(top.tag, MAX_INTENT_DISPLAY_BYTES)}" appears in ${top.count} of them.`
    : intents;
  speak(terminalSafe(headline, MAX_OUTPUT_LINE_BYTES));
  for (const bucket of buckets) {
    const tag = terminalSafe(bucket.tag, MAX_INTENT_DISPLAY_BYTES);
    const examples = bucket.examples.slice(0, 3)
      .map((example) => terminalSafe(example, MAX_INTENT_DISPLAY_BYTES))
      .join("; ");
    support(terminalSafe(`${tag}: ${bucket.count}  (${examples})`, MAX_OUTPUT_LINE_BYTES));
  }
  const csCounts = csConceptCounts(memory, now);
  if (csCounts.size > 0) {
    const top = [...csCounts.entries()].sort((a, b) => b[1] - a[1] || a[0].localeCompare(b[0]))[0] as [string, number];
    support(`cs pattern: ${top[0]} x${top[1]} this week. Full explanation in rocky dash.`);
  }
  return 0;
}

export async function quiz(
  argv: string[],
  deps: DictionaryCommandDeps & {
    ask?: (msg: string) => Promise<string | undefined>;
    now?: number;
  } = {},
): Promise<number> {
  const { speak, support, records, coverage } = resolve(deps);
  try {
    parseNoArgs(argv, "rocky quiz");
  } catch (error) {
    const code = reportCliUsage(error, speak, support);
    if (code !== undefined) return code;
    throw error;
  }
  let ask = deps.ask;
  if (ask === undefined) {
    if (process.stdin.isTTY !== true) {
      speak(QUIZ_NEEDS_TERMINAL);
      return 0;
    }
    const port = createTtyPromptPort();
    if (port === undefined) {
      speak(QUIZ_NEEDS_TERMINAL);
      return 0;
    }
    ask = (message) => port.ask(message);
  }

  const now = deps.now ?? Date.now();
  const scan = coverage();
  const memory = records();
  const candidates = quizCandidates(memory, now, 3);
  if (candidates.length === 0) {
    if (scan !== undefined && coverageIncomplete(scan)) {
      speak(`Memory coverage is incomplete, so it is not known whether anything is old enough to ask about. ${SEE_COVERAGE_LINE}`);
      support(coverageLine(scan, memory.length));
      return 0;
    }
    const future = quizCandidates(memory, Number.MAX_SAFE_INTEGER, 3).filter((candidate) => candidate.ts > now);
    speak(future.length > 0
      ? "The only candidates are dated in the future, so none were used. Come back later."
      : "Nothing is old enough to ask about yet. Come back later.");
    return 0;
  }
  if (scan !== undefined && coverageIncomplete(scan)) support(coverageLine(scan, memory.length));

  const answerPrompt = rockyPrompt(phrase("check-answer"));
  for (const candidate of candidates) {
    if (candidate.kind === "note") {
      const metadata = noteConfidence(candidate);
      const subject = subjectForNote(candidate);
      speak(questionLine(`Your note "${subject}". What do you understand about it`));
      await ask(answerPrompt);
      const recorded = `Your recorded answer: ${terminalSafe(candidate.answer, MAX_INTENT_DISPLAY_BYTES)}.`;
      speak(terminalSafe(isVerbose() ? `${recorded} confidence=${metadata.confidence}` : `${recorded} Not verified.`, MAX_OUTPUT_LINE_BYTES));
      const provenance: ProvenanceFields = {
        id: candidate.id, ts: candidate.ts, source: "note", fileLabel: "file", files: metadata.files,
        coverage: metadata.coverage, confidence: metadata.confidence, reason: metadata.reason, words: metadata.words,
      };
      for (const line of boundedProvenanceLines(provenance)) support(line);
      continue;
    }
    const intent = terminalSafe(candidate.intent?.text ?? "this change", MAX_INTENT_DISPLAY_BYTES);
    speak(questionLine(`You said "${intent}". What did it become`));
    await ask(answerPrompt);
    const first = candidate.mechanism.files[0];
    const path = terminalSafe(first?.path ?? "somewhere", MAX_PATH_DISPLAY_BYTES);
    const metadata = tripleConfidence(candidate);
    speak(terminalSafe(`Recorded: it became ${subjectForTriple(candidate)}.`, MAX_OUTPUT_LINE_BYTES));
    const provenance: ProvenanceFields = {
      id: candidate.id, ts: candidate.ts, source: candidate.origin, agent: candidate.agent, fileLabel: "files",
      files: metadata.files, coverage: metadata.coverage, confidence: metadata.confidence, reason: metadata.reason,
      words: metadata.words,
    };
    for (const line of boundedDetailLines(`  (${path} +${first?.plusMinus[0] ?? 0} -${first?.plusMinus[1] ?? 0}, ${ago(candidate.ts)};`, provenance, ")")) support(line);
  }
  speak("Quiz finished.");
  return 0;
}
