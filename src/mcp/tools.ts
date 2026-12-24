import { Buffer } from "node:buffer";
import { createHash } from "node:crypto";
import { existsSync, readFileSync, statSync } from "node:fs";
import type { Exposure } from "../core/config-read.js";
import { fetchRecord as fetchMemoryRecord, hasCanonicalMemoryQueries, hasDurableMemoryQueries, loadDurableMemorySnapshot, loadDurableMemorySnapshotOrThrow, queryRecall, searchKnowledgeWithStanding, queryStats, whyFilePathRelation } from "../core/memory-query.js";
import type { DurableMemorySnapshot, KnowledgeCoverageSummary, KnowledgeSearchHit, KnowledgeSearchQuery, MemoryQueries, RecallHit, RecallQuery, RecentFailuresQuery, StatsQuery, WhyFileEvidence, WhyFilePathRelation } from "../core/memory-query.js";
import type { RecallAiOutcome, RecallWithAiPort } from "../ai/port.js";
import { discoverRelatedAndRepoInvariants, discoverRepoOverview, rationalesForFileWithStanding, type FileRationaleEntry, type RelatedRationaleEntry, type RepoInvariantIndexEntry, type RepoOverviewResult } from "../core/dictionary.js";
import { evaluateRationaleStanding, foldRationaleLifecycle, type CachedFileRead, type RationaleStanding } from "../core/anchor-status.js";
import { loadRepoInvariants, promotedInvariantIds } from "../core/invariants.js";
import { joinAttemptCards, type CardJoin } from "../core/attempt-cards.js";
import { buildProblems, selectProblemEntries, type ProblemEntry } from "../core/attempts.js";
import { resolveRockyPaths } from "../core/state-paths.js";
import { teachLookup } from "../core/teach.js";
import { teachFromCards } from "../core/teach-cards.js";
import { buildLadder, defaultTeachNeighbor, type Rung } from "../core/teach-ladder.js";
import { gapRungFor, renderCardTeach, renderLadderCard, renderWitnessCard } from "../core/teach-render.js";
import { ATTEMPT_HISTORY_NOTICE, projectProblemEntries, type ProjectedProblemEntry } from "./attempts-projection.js";
import type { ExpectationBroker, ProposeRuleBroker, ProposeRuleBrokerRequest } from "./expectation-broker.js";
import { projectExplain } from "./privacy.js";
import { cardsForFile, makeCardsFor, resolveGitRootForCwd, toolTextAllowed, type CardsForFile } from "../desk/cards-read.js";
import { readListeningTail } from "../listening/event-log-read.js";
import { projectGraph } from "../listening/graph-store.js";
import { isRepoCaptureAllowed } from "../listening/repo-consent-read.js";
import {
  MAX_FIELD_BYTES,
  MAX_RESPONSE_BYTES,
  isRecallCandidateId,
  projectDiffText,
  projectKnowledgeHits,
  projectMemoryRecord,
  projectOpaqueId,
  projectRecallHits,
  projectRecallHitsForAi,
  projectRecentFailures,
  projectRelatedRationales,
  projectRepoIndex,
  projectText,
  projectWhyCards,
  projectWhyPossible,
  projectWhyRationales,
  projectTriple,
  safeOpaqueIdentifier,
  validateRecallCandidateIds,
  type ProjectedRecallHit,
  type ProjectedWhyCard,
  type Truncation,
} from "./privacy.js";
import { gitProvenanceChain, resolveGitDiff } from "../core/git-diff.js";
import { boundTripleRecord, isBoundedLinkBasis, isConfirmableLinkBasis, isKnownPathPlatform, isSafeNonNegativeInteger, MAX_GIT_SNAPSHOT_CHARS, MAX_MEMORY_FILE_BYTES, MAX_RATIONALE_FILE_CHARS, maxSupportedMemoryRecords, parseMemoryRecord } from "../core/memory-read.js";
import type { ExplainRecord, FailureRecord, FixRecord, GitAnchor, LinkConfidence, MemoryCoverage, MemoryRecord, TripleRecord } from "../core/memory-read.js";

/** Versioned catalog used by MCP discovery and setup health. */
const MCP_WRITE_TOOL_NAMES = Object.freeze(["note_expectation"] as const);
const MCP_LISTENING_TOOL_NAMES = Object.freeze([
  "activity_recent",
  "activity_for_file",
  "bundles_list",
  "bundle_get",
  "session_timeline",
] as const);
const MCP_AI_TOOL_NAMES = Object.freeze(["recall_with_ai"] as const);
const MCP_OPTIONAL_TOOL_NAMES = Object.freeze([
  ...MCP_AI_TOOL_NAMES,
  ...MCP_LISTENING_TOOL_NAMES,
] as const);
const MCP_TOOL_NAMES = [
  "recall",
  "recent_failures",
  "stats",
  "recall_with_ai",
  "search_knowledge",
  "fetch_record",
  "why_file",
  "teach_lookup",
  "activity_recent",
  "activity_for_file",
  "bundles_list",
  "bundle_get",
  "session_timeline",
  "attempt_history",
  ...MCP_WRITE_TOOL_NAMES,
] as const;
const MCP_TOOL_NAMES_FROZEN = Object.freeze(MCP_TOOL_NAMES);
export const MCP_TOOL_CATALOG_CONTRACT = Object.freeze({
  version: 1 as const,
  tools: MCP_TOOL_NAMES_FROZEN,
  writeTools: MCP_WRITE_TOOL_NAMES,
  optionalTools: MCP_OPTIONAL_TOOL_NAMES,
});
/** Backward-compatible aliases for callers that consumed the original exports. */
export const MCP_TOOL_CATALOG = MCP_TOOL_CATALOG_CONTRACT.tools;
export const MCP_TOOL_CATALOG_VERSION = MCP_TOOL_CATALOG_CONTRACT.version;
export type McpToolName = typeof MCP_TOOL_CATALOG[number];
/** Opt-in write tool kept outside the versioned catalog so setup health and the default list stay unchanged. */
export type McpOptInToolName = "propose_rule";

export interface McpToolDefinition {
  name: McpToolName | McpOptInToolName;
  title: string;
  description: string;
  inputSchema: Record<string, unknown>;
  outputSchema?: Record<string, unknown>;
  annotations: {
    readOnlyHint: boolean;
    destructiveHint: boolean;
    idempotentHint: boolean;
    openWorldHint: boolean;
  };
}

export interface ToolCallResult {
  content: readonly [{ type: "text"; text: string }];
  structuredContent: Record<string, unknown>;
  isError?: boolean;
}

export interface ToolCallContext {
  clientName?: string;
}

export interface McpToolRegistry {
  list(): readonly McpToolDefinition[];
  call(name: string, args: unknown, signal: AbortSignal, context?: ToolCallContext): Promise<ToolCallResult>;
}

export const TOOL_ENVELOPE_RESERVE_BYTES = 4 * 1024;

export class McpInvalidParamsError extends Error {
  public readonly safeHint?: string;
  constructor(message: string, safeHint?: string) {
    super(message);
    this.name = "McpInvalidParamsError";
    if (safeHint !== undefined) this.safeHint = safeHint;
  }
}

export class ToolExecutionError extends Error {
  constructor(public readonly safeCode: string, safeMessage: string) {
    super(safeMessage);
    this.name = "ToolExecutionError";
  }
}

export interface CreateToolRegistryOptions {
  exposure: Exposure;
  memory: MemoryQueries;
  recallWithAi: RecallWithAiPort;
  writeToolsEnabled: boolean;
  /** Defaults to true when omitted so in-process callers stay backward compatible. */
  listeningToolsEnabled?: boolean;
  /** Defaults to true when omitted so in-process callers stay backward compatible. */
  aiToolsEnabled?: boolean;
  expectationBroker?: ExpectationBroker;
  /** Enabled by `proposeRuleEnabled()` in `rocky mcp`; listed only when write tools are also enabled. */
  proposeRuleEnabled?: boolean;
  proposeRuleBroker?: ProposeRuleBroker;
  cards?: (path: string, limit: number) => CardsForFile;
  buildProblems?: typeof buildProblems;
  cardsFor?: (cwd: string) => CardJoin;
}

const ANNOTATIONS = {
  readOnlyHint: true,
  destructiveHint: false,
  idempotentHint: true,
  openWorldHint: false,
} as const;
const EXPECTATION_NOTICE = "Stored as the agent's own statement. Rocky does not check or act on it.";
const MAX_EXPECTATION_CODE_POINTS = 200;
const RESPONSE_CAP_BYTES = MAX_RESPONSE_BYTES - TOOL_ENVELOPE_RESERVE_BYTES;
const MAX_WHY_EVIDENCE_INPUTS = 256;
const MAX_PROVIDER_NESTED_ITEMS = 256;
const MAX_PROVIDER_NESTED_BYTES = 64 * 1024;
const MAX_TEACH_FILE_BYTES = 2 * 1024 * 1024;
const TEACH_CARD_LIMIT = 5;
const MEMORY_OPERATIONAL_CODES = Object.freeze([
  "EACCES", "EPERM", "ENOENT", "EIO", "EMFILE", "ENFILE", "ENOSPC", "EROFS", "EISDIR", "ENOTDIR",
] as const);

function objectArgs(args: unknown): Record<string, unknown> {
  if (typeof args !== "object" || args === null || Array.isArray(args)) throw new McpInvalidParamsError("invalid params");
  return args as Record<string, unknown>;
}

function rejectUnknown(args: Record<string, unknown>, allowed: readonly string[]): void {
  if (Object.keys(args).some((key) => !allowed.includes(key))) throw new McpInvalidParamsError("invalid params");
}

function isExpectationString(value: unknown): value is string {
  return typeof value === "string" && value.length > 0 && value.length <= MAX_EXPECTATION_CODE_POINTS * 2
    && [...value].length <= MAX_EXPECTATION_CODE_POINTS;
}

function parseExpectationArgs(args: unknown) {
  const value = objectArgs(args);
  rejectUnknown(value, ["text", "command", "failureId"]);
  const { text, command, failureId } = value;
  if (!isExpectationString(text) || (command !== undefined && !isExpectationString(command))
    || (failureId !== undefined && (typeof failureId !== "string" || !safeOpaqueIdentifier(failureId)))) {
    throw new McpInvalidParamsError("invalid params");
  }
  return {
    text,
    ...(command === undefined ? {} : { command }),
    ...(failureId === undefined ? {} : { failureId }),
  };
}

export const MAX_PROPOSALS_PER_MCP_SESSION = 5;

const PROPOSE_MAX_ITEMS = 3;
// Bounds keep an oversized payload from spawning a child the hook would refuse (16 KiB stdin cap).
// Claim and quote text stay well above the rule gate's UTF-8 byte limits so the gate can report exact byte counts.
const PROPOSE_CLAIM_TEXT_MAX = 1024;
const PROPOSE_PATH_MAX = 512;
const PROPOSE_QUOTE_TEXT_MAX = 4096;
const PROPOSE_SUPERSEDES_MAX = 128;
const PROPOSE_RULE_ALLOWED_KEYS = ["claim", "files", "quotes", "supersedes"] as const;
const PROPOSE_QUOTE_ALLOWED_KEYS = ["path", "text", "digest", "lineStart"] as const;

function isBoundedArray(value: unknown): value is unknown[] {
  return Array.isArray(value) && value.length >= 1 && value.length <= PROPOSE_MAX_ITEMS;
}

function isBoundedString(value: unknown, max: number): value is string {
  return typeof value === "string" && value.length > 0 && value.length <= max;
}

function parseProposeRuleArgs(args: unknown): ProposeRuleBrokerRequest {
  if (typeof args !== "object" || args === null || Array.isArray(args)) {
    throw new McpInvalidParamsError("invalid params", "propose_rule arguments must be an object");
  }
  const value = args as Record<string, unknown>;
  if (Object.keys(value).some((key) => !(PROPOSE_RULE_ALLOWED_KEYS as readonly string[]).includes(key))) {
    throw new McpInvalidParamsError("invalid params", "propose_rule accepts only claim, files, quotes, and optional supersedes");
  }
  const { claim, files, quotes, supersedes } = value;
  if (typeof claim !== "string" || claim.length === 0) {
    throw new McpInvalidParamsError("invalid params", "claim must be a non-empty string (40 to 440 UTF-8 bytes)");
  }
  if (claim.length > PROPOSE_CLAIM_TEXT_MAX) {
    throw new McpInvalidParamsError("invalid params", `claim exceeds ${PROPOSE_CLAIM_TEXT_MAX} characters (keep it within 40 to 440 UTF-8 bytes)`);
  }
  if (!isBoundedArray(files)) {
    throw new McpInvalidParamsError("invalid params", "files must be an array of 1 to 3 non-empty repo-relative paths");
  }
  for (let fi = 0; fi < files.length; fi += 1) {
    const file = files[fi];
    if (typeof file !== "string" || file.length === 0) {
      throw new McpInvalidParamsError("invalid params", `file #${fi + 1} must be a non-empty repo-relative path`);
    }
    if (file.length > PROPOSE_PATH_MAX) {
      throw new McpInvalidParamsError("invalid params", `file #${fi + 1} exceeds ${PROPOSE_PATH_MAX} characters`);
    }
  }
  if (!isBoundedArray(quotes)) {
    throw new McpInvalidParamsError("invalid params", "quotes must be an array of 1 to 3 { path, text } objects");
  }
  if (supersedes !== undefined && !isBoundedString(supersedes, PROPOSE_SUPERSEDES_MAX)) {
    throw new McpInvalidParamsError("invalid params", `supersedes must be a non-empty record id string (at most ${PROPOSE_SUPERSEDES_MAX} characters)`);
  }
  const parsedQuotes = quotes.map((quote, qi) => {
    const idx = qi + 1;
    if (typeof quote !== "object" || quote === null || Array.isArray(quote)) {
      throw new McpInvalidParamsError("invalid params", `quote #${idx} must be an object with only path and text`);
    }
    const item = quote as Record<string, unknown>;
    if (Object.keys(item).some((key) => !(PROPOSE_QUOTE_ALLOWED_KEYS as readonly string[]).includes(key))) {
      throw new McpInvalidParamsError("invalid params", `quote #${idx} must be an object with only path and text`);
    }
    if (typeof item.path !== "string" || item.path.length === 0) {
      throw new McpInvalidParamsError("invalid params", `quote #${idx} path must be a non-empty repo-relative path`);
    }
    if (item.path.length > PROPOSE_PATH_MAX) {
      throw new McpInvalidParamsError("invalid params", `quote #${idx} path exceeds ${PROPOSE_PATH_MAX} characters`);
    }
    if (typeof item.text !== "string" || item.text.length === 0) {
      throw new McpInvalidParamsError("invalid params", `quote #${idx} text must be a non-empty string`);
    }
    if (item.text.length > PROPOSE_QUOTE_TEXT_MAX) {
      throw new McpInvalidParamsError("invalid params", `quote #${idx} text exceeds ${PROPOSE_QUOTE_TEXT_MAX} characters (keep it within 16 to 200 UTF-8 bytes)`);
    }
    const {digest,lineStart}=item;
    if ((digest!==undefined && (typeof digest!=="string" || !/^[0-9a-f]{32}$/.test(digest))) ||
        (lineStart!==undefined && (typeof lineStart!=="number" || !Number.isSafeInteger(lineStart) || lineStart<1))) {
      throw new McpInvalidParamsError("invalid params","invalid digest or line hint");
    }
    return {path:item.path,text:item.text,...(digest===undefined?{}:{digest}),...(lineStart===undefined?{}:{lineStart})};
  });
  return { claim, files: [...(files as string[])], quotes: parsedQuotes, ...(supersedes === undefined ? {} : { supersedes }) };
}

function expectationAgent(clientName = ""): Parameters<ExpectationBroker["note"]>[0]["agent"] {
  if (/claude/i.test(clientName)) return "claude-code";
  if (/codex/i.test(clientName)) return "codex";
  return "generic";
}

function parseCwd(args: Record<string, unknown>, exposure: Exposure): string | undefined {
  if (exposure !== "raw") return undefined;
  if (args.cwd === undefined) return undefined;
  if (typeof args.cwd !== "string") throw new McpInvalidParamsError("invalid params");
  return args.cwd;
}

function parseLimit(value: unknown, minimum: number, maximum: number, fallback: number): number {
  if (value === undefined) return fallback;
  if (typeof value !== "number" || !Number.isInteger(value) || value < minimum || value > maximum) {
    throw new McpInvalidParamsError("invalid params");
  }
  return value;
}

function parseRecallArgs(args: unknown, exposure: Exposure, defaultLimit = 3): RecallQuery {
  const value = objectArgs(args);
  rejectUnknown(value, exposure === "raw" ? ["query", "limit", "cwd"] : ["query", "limit"]);
  if (typeof value.query !== "string" || [...value.query].length < 1 || [...value.query].length > 500) {
    throw new McpInvalidParamsError("invalid params");
  }
  const cwd = parseCwd(value, exposure);
  return { query: value.query, limit: parseLimit(value.limit, 1, 10, defaultLimit), ...(cwd === undefined ? {} : { cwd }) };
}

interface AttemptHistoryArgs {
  fingerprint?: string;
  query?: string;
  limit: number;
  attempts: number;
  cwd?: string;
}

const ATTEMPT_FINGERPRINT_RE = /^[0-9a-f]{16}$/u;

function parseAttemptHistoryArgs(args: unknown, exposure: Exposure): AttemptHistoryArgs {
  const value = objectArgs(args);
  rejectUnknown(
    value,
    exposure === "raw"
      ? ["fingerprint", "query", "limit", "attempts", "cwd"]
      : ["fingerprint", "query", "limit", "attempts"],
  );
  const hasFingerprint = value.fingerprint !== undefined;
  const hasQuery = value.query !== undefined;
  if (hasFingerprint === hasQuery) throw new McpInvalidParamsError("invalid params");
  let fingerprint: string | undefined;
  if (hasFingerprint) {
    if (typeof value.fingerprint !== "string" || !ATTEMPT_FINGERPRINT_RE.test(value.fingerprint)) {
      throw new McpInvalidParamsError("invalid params");
    }
    fingerprint = value.fingerprint;
  }
  let query: string | undefined;
  if (hasQuery) {
    if (typeof value.query !== "string" || [...value.query].length < 1 || [...value.query].length > 500) {
      throw new McpInvalidParamsError("invalid params");
    }
    query = value.query;
  }
  const cwd = parseCwd(value, exposure);
  return {
    ...(fingerprint === undefined ? {} : { fingerprint }),
    ...(query === undefined ? {} : { query }),
    limit: parseLimit(value.limit, 1, 10, 3),
    attempts: parseLimit(value.attempts, 1, 20, 10),
    ...(cwd === undefined ? {} : { cwd }),
  };
}

function parseRecentArgs(args: unknown, exposure: Exposure): RecentFailuresQuery {
  const value = objectArgs(args);
  rejectUnknown(value, exposure === "raw" ? ["limit", "cwd", "unresolvedOnly"] : ["limit", "unresolvedOnly"]);
  if (value.unresolvedOnly !== undefined && typeof value.unresolvedOnly !== "boolean") throw new McpInvalidParamsError("invalid params");
  const cwd = parseCwd(value, exposure);
  return {
    limit: parseLimit(value.limit, 1, 50, 10),
    ...(cwd === undefined ? {} : { cwd }),
    ...(value.unresolvedOnly === undefined ? {} : { unresolvedOnly: value.unresolvedOnly }),
  };
}

function parseStatsArgs(args: unknown, exposure: Exposure): StatsQuery {
  const value = objectArgs(args);
  rejectUnknown(value, exposure === "raw" ? ["cwd"] : []);
  const cwd = parseCwd(value, exposure);
  return cwd === undefined ? {} : { cwd };
}

const OVERVIEW_MAX_TEXT_BYTES = 4_096;
/** Used only when the owner rules do not fit in the usual size: eight of them at full summary length. */
const OWNER_OVERVIEW_MAX_TEXT_BYTES = 6_144;

type ParsedKnowledgeArgs =
  | { mode: "overview" }
  | { mode: "search"; query: KnowledgeSearchQuery };

function parseKnowledgeArgs(args: unknown): ParsedKnowledgeArgs {
  const value = objectArgs(args);
  rejectUnknown(value, ["query", "kind", "limit", "includeAll"]);
  if (value.query !== undefined) {
    if (typeof value.query !== "string" || [...value.query].length > 500) {
      throw new McpInvalidParamsError("invalid params");
    }
  }
  if (value.query === undefined || value.query.trim().length === 0) {
    if (value.kind !== undefined || value.limit !== undefined || value.includeAll !== undefined) {
      throw new McpInvalidParamsError(
        "invalid params",
        "pass {} for repo overview, or include query when using kind, limit, or includeAll",
      );
    }
    return { mode: "overview" };
  }
  if (value.kind !== undefined && value.kind !== "failure" && value.kind !== "fix" && value.kind !== "triple" && value.kind !== "note" && value.kind !== "rationale" && value.kind !== "explain") {
    throw new McpInvalidParamsError("invalid params");
  }
  return {
    mode: "search",
    query: {
      query: value.query,
      ...(value.kind === undefined ? {} : { kind: value.kind }),
      limit: parseLimit(value.limit, 1, 20, 10),
      ...(parseIncludeAll(value) ? { includeAll: true } : {}),
    },
  };
}

function parseFetchArgs(args: unknown): string {
  const value = objectArgs(args);
  rejectUnknown(value, ["id"]);
  if (typeof value.id !== "string") throw new McpInvalidParamsError("invalid params");
  return value.id;
}

/** Optional `includeAll`: keep hidden (stale, retired, promoted) reasons. Only a boolean is accepted. */
function parseIncludeAll(value: Record<string, unknown>): boolean {
  if (value.includeAll !== undefined && typeof value.includeAll !== "boolean") throw new McpInvalidParamsError("invalid params");
  return value.includeAll === true;
}

function parseWhyFileArgs(args: unknown): { path: string; limit: number; diff?: boolean; includeAll: boolean } {
  const value = objectArgs(args);
  rejectUnknown(value, ["path", "limit", "diff", "includeAll"]);
  if (typeof value.path !== "string" || Buffer.byteLength(value.path, "utf8") > MAX_FIELD_BYTES) {
    throw new McpInvalidParamsError("invalid params");
  }
  if (value.diff !== undefined && typeof value.diff !== "boolean") {
    throw new McpInvalidParamsError("invalid params");
  }
  return {
    path: value.path,
    limit: parseLimit(value.limit, 1, 10, 5),
    ...(value.diff === undefined ? {} : { diff: value.diff }),
    includeAll: parseIncludeAll(value),
  };
}

function parseTeachLookupArgs(args: unknown): { path: string; line?: number; snippet?: string } {
  const value = objectArgs(args);
  rejectUnknown(value, ["path", "line", "snippet"]);
  if (typeof value.path !== "string" || Buffer.byteLength(value.path, "utf8") > MAX_FIELD_BYTES) {
    throw new McpInvalidParamsError("invalid params");
  }
  let line: number | undefined;
  if (value.line !== undefined) {
    if (typeof value.line !== "number" || !Number.isInteger(value.line) || value.line < 1) {
      throw new McpInvalidParamsError("invalid params");
    }
    line = value.line;
  }
  let snippet: string | undefined;
  if (value.snippet !== undefined) {
    if (typeof value.snippet !== "string" || Buffer.byteLength(value.snippet, "utf8") > MAX_FIELD_BYTES) {
      throw new McpInvalidParamsError("invalid params");
    }
    snippet = value.snippet;
  }
  return {
    path: value.path,
    ...(line === undefined ? {} : { line }),
    ...(snippet === undefined ? {} : { snippet }),
  };
}

function schema(properties: Record<string, unknown>, required?: readonly string[]): Record<string, unknown> {
  return { type: "object", additionalProperties: false, ...(required === undefined ? {} : { required }), properties };
}

function withCwd(exposure: Exposure, properties: Record<string, unknown>): Record<string, unknown> {
  return exposure === "raw" ? { ...properties, cwd: { type: "string" } } : properties;
}

const INCLUDE_ALL_DESCRIPTION =
  "Audit/debug only: includes stale or retired notes. Do NOT set true during normal coding; default reads already return all active conventions.";

const STALE_GUIDANCE =
  "Matching notes hidden because referenced code changed. Trust current code on disk; do not retry.";

function descriptors(exposure: Exposure): readonly McpToolDefinition[] {
  const definitions: readonly McpToolDefinition[] = [
    {
      name: "recall", title: "Recall failures", description: "Search remembered failures and fixes.",
      inputSchema: schema(withCwd(exposure, {
        query: { type: "string", minLength: 1, maxLength: 500 },
        limit: { type: "integer", minimum: 1, maximum: 10 },
      }), ["query"]), annotations: ANNOTATIONS,
    },
    {
      name: "recent_failures", title: "Recent failures", description: "List recent remembered failures.",
      inputSchema: schema(withCwd(exposure, {
        limit: { type: "integer", minimum: 1, maximum: 50 },
        unresolvedOnly: { type: "boolean" },
      })), annotations: ANNOTATIONS,
    },
    {
      name: "stats", title: "Memory statistics", description: "Read bounded memory stats and coverage metadata.",
      inputSchema: schema(withCwd(exposure, {})), annotations: ANNOTATIONS,
    },
    {
      name: "recall_with_ai", title: "Recall with AI", description: "Search remembered failures with optional AI ranking.",
      inputSchema: schema(withCwd(exposure, {
        query: { type: "string", minLength: 1, maxLength: 500 },
        limit: { type: "integer", minimum: 1, maximum: 10 },
      }), ["query"]), annotations: ANNOTATIONS,
    },
    {
      name: "search_knowledge", title: "Search project knowledge",
      description: "Pass {} for active repo rules (owner rules first; ownerRulesHidden counts the rest), or query (Example: 'npm permission denied') for failures/fixes/changes; fetch_record(id) only if truncated. 'fresh'=disk; stale hidden (hiddenStale). If hiddenStale>0 with no active hits, trust current code on disk and stop calling MCP. In {}, .rocky/invariants.md ranks first among rules with files.",
      inputSchema: schema({
        query: { type: "string", minLength: 0, maxLength: 500 },
        kind: { type: "string", enum: ["failure", "fix", "triple", "note", "rationale", "explain"] },
        limit: { type: "integer", minimum: 1, maximum: 20 },
        includeAll: { type: "boolean", description: INCLUDE_ALL_DESCRIPTION },
      }), annotations: ANNOTATIONS,
    },
    {
      name: "fetch_record", title: "Fetch memory record",
      description: "Full detail for one id from search_knowledge or truncated why_file repoIndex. Example: {\"id\":\"a1b2\"}. 'fresh' cites disk; unanchored is advisory.",
      inputSchema: schema({ id: { type: "string" } }, ["id"]), annotations: ANNOTATIONS,
    },
    {
      name: "why_file", title: "Why file changed",
      description: "File triples, rationales, relatedRationales, repoIndex (fetch_record only if '...'), and recorded agent change cards, read-only, with no code. A relative path resolves against the server's working directory. Example: {\"path\":\"src/app.css\"}. .rocky/invariants.md ranks first; 'fresh'=disk, 'drifted'=advisory. If hiddenStale>0 with no active hits, trust current code on disk and stop calling MCP.",
      inputSchema: schema({
        path: { type: "string", maxLength: MAX_FIELD_BYTES },
        limit: { type: "integer", minimum: 1, maximum: 10 },
        diff: { type: "boolean" },
        includeAll: { type: "boolean", description: INCLUDE_ALL_DESCRIPTION },
      }, ["path"]), annotations: ANNOTATIONS,
    },
    {
      name: "teach_lookup", title: "Teach selection",
      description: "Teach card for path (optional line/snippet): witness, change card, or ladder. Example: {\"path\":\"src/app.css\",\"line\":12}. Reasons are quotes recorded from a human or agent, not verified facts.",
      inputSchema: schema({
        path: { type: "string", maxLength: MAX_FIELD_BYTES },
        line: { type: "integer", minimum: 1 },
        snippet: { type: "string", maxLength: MAX_FIELD_BYTES },
      }, ["path"]), annotations: ANNOTATIONS,
    },
    {
      name: "activity_recent", title: "Recent listening activity",
      description: "Newest listening events (no scan/write). Example: {\"repo\":\"/work/repo\",\"limit\":20}.",
      inputSchema: schema({
        repo: { type: "string", maxLength: MAX_FIELD_BYTES },
        limit: { type: "integer", minimum: 1, maximum: 50 },
        cursor: { type: "string", maxLength: MAX_FIELD_BYTES },
      }, ["repo"]), annotations: ANNOTATIONS,
    },
    {
      name: "activity_for_file", title: "Listening evidence for file",
      description: "Listening chain for one relative path (no scan/write). Example: {\"repo\":\"/work/repo\",\"path\":\"src/app.ts\"}.",
      inputSchema: schema({
        repo: { type: "string", maxLength: MAX_FIELD_BYTES },
        path: { type: "string", maxLength: MAX_FIELD_BYTES },
        limit: { type: "integer", minimum: 1, maximum: 50 },
      }, ["repo", "path"]), annotations: ANNOTATIONS,
    },
    {
      name: "bundles_list", title: "List work bundles",
      description: "Work-episode/commit bundles by ID (no scan/write). Example: {\"repo\":\"/work/repo\",\"limit\":20}.",
      inputSchema: schema({
        repo: { type: "string", maxLength: MAX_FIELD_BYTES },
        limit: { type: "integer", minimum: 1, maximum: 50 },
        cursor: { type: "string", maxLength: MAX_FIELD_BYTES },
      }, ["repo"]), annotations: ANNOTATIONS,
    },
    {
      name: "bundle_get", title: "Get one bundle",
      description: "Graph subview for one bundle (no scan/write). Example: {\"repo\":\"/work/repo\",\"bundle\":\"episode-1\"}.",
      inputSchema: schema({
        repo: { type: "string", maxLength: MAX_FIELD_BYTES },
        bundle: { type: "string", maxLength: MAX_FIELD_BYTES },
      }, ["repo", "bundle"]), annotations: ANNOTATIONS,
    },
    {
      name: "session_timeline", title: "Native session timeline",
      description: "Graph events for one native session (no scan/write). Example: {\"repo\":\"/work/repo\",\"session\":\"s1\"}.",
      inputSchema: schema({
        repo: { type: "string", maxLength: MAX_FIELD_BYTES },
        session: { type: "string", maxLength: MAX_FIELD_BYTES },
        limit: { type: "integer", minimum: 1, maximum: 50 },
        cursor: { type: "string", maxLength: MAX_FIELD_BYTES },
      }, ["repo", "session"]), annotations: ANNOTATIONS,
    },
    {
      name: "attempt_history", title: "Attempt history",
      description: "Every remembered attempt at one recurring error: the order of runs and edits, never a cause.",
      inputSchema: schema(withCwd(exposure, {
        fingerprint: { type: "string", pattern: "^[0-9a-f]{16}$" },
        query: { type: "string", minLength: 1, maxLength: 500 },
        limit: { type: "integer", minimum: 1, maximum: 10 },
        attempts: { type: "integer", minimum: 1, maximum: 20 },
      })), annotations: ANNOTATIONS,
    },
    {
      name: "note_expectation", title: "Note expectation",
      description: "Before re-running a failing command, you may record what you expect to pass. Stored as your statement; Rocky only records what ran next.",
      inputSchema: schema({
        text: { type: "string", minLength: 1, maxLength: MAX_EXPECTATION_CODE_POINTS },
        command: { type: "string", minLength: 1, maxLength: MAX_EXPECTATION_CODE_POINTS },
        failureId: { type: "string", minLength: 1, maxLength: 128 },
      }, ["text"]),
      annotations: { readOnlyHint: false, destructiveHint: false, idempotentHint: false, openWorldHint: false },
    },
  ];
  const byName = new Map(definitions.map((definition) => [definition.name, definition] as const));
  const catalog = MCP_TOOL_CATALOG_CONTRACT.tools;
  if (byName.size !== catalog.length || catalog.some((name) => !byName.has(name))) {
    throw new Error("MCP tool catalog and descriptors are out of sync");
  }
  return catalog.map((name) => byName.get(name)!);
}

const PROPOSE_QUOTE_ITEM_SCHEMA = schema({
  path: { type: "string", minLength: 1, maxLength: PROPOSE_PATH_MAX },
  text: { type: "string", minLength: 1, maxLength: PROPOSE_QUOTE_TEXT_MAX },
  digest: { type: "string", pattern: "^[0-9a-f]{32}$" },
  lineStart: { type: "integer", minimum: 1 },
}, ["path", "text"]);

const PROPOSE_RULE_COMPACT_ITEM_SCHEMA = schema({
  claim: { type: "string", minLength: 1, maxLength: PROPOSE_CLAIM_TEXT_MAX },
  files: { type: "array", minItems: 1, maxItems: PROPOSE_MAX_ITEMS, items: { type: "string", minLength: 1, maxLength: PROPOSE_PATH_MAX } },
  quotes: { type: "array", minItems: 1, maxItems: PROPOSE_MAX_ITEMS, items: PROPOSE_QUOTE_ITEM_SCHEMA },
  supersedes: { type: "string", minLength: 1, maxLength: PROPOSE_SUPERSEDES_MAX },
}, ["claim", "files", "quotes"]);

const PROPOSE_RULE_DEFINITION: McpToolDefinition = {
  name: "propose_rule", title: "Propose rule",
  description: "Propose a durable rule with verbatim quotes from repo-relative regular files (cite exported APIs/constants + concrete identifier). Add a test quote for test-anchored tier; only/never/always claims without one get exclusiveWarning. Batch rules evaluate per item. Pass supersedes(id) to refine.",
  inputSchema: schema({
    claim: {
      type: "string", minLength: 1, maxLength: PROPOSE_CLAIM_TEXT_MAX,
      description: "40-440 B invariant citing exported APIs/constants.",
    },
    files: {
      type: "array", minItems: 1, maxItems: PROPOSE_MAX_ITEMS,
      description: "1-3 repo-relative regular file paths.",
      items: { type: "string", minLength: 1, maxLength: PROPOSE_PATH_MAX },
    },
    quotes: {
      type: "array", minItems: 1, maxItems: PROPOSE_MAX_ITEMS,
      description: "1-3 verbatim snippets (16-200 B) from files.",
      items: PROPOSE_QUOTE_ITEM_SCHEMA,
    },
    supersedes: {
      type: "string", minLength: 1, maxLength: PROPOSE_SUPERSEDES_MAX,
      description: "Optional record id to refine; skips duplicate check.",
    },
  }, ["claim", "files", "quotes"]),
  annotations: { readOnlyHint: false, destructiveHint: false, idempotentHint: true, openWorldHint: false },
};

const BATCH_DEFINITION: McpToolDefinition = {
  ...PROPOSE_RULE_DEFINITION,
  // Some model APIs reject a union at the top level, so the call checks which shape was sent.
  description: `${PROPOSE_RULE_DEFINITION.description} Send claim, files and quotes for one rule, or only rules for one to three.`,
  inputSchema: schema({
    ...(PROPOSE_RULE_DEFINITION.inputSchema.properties as Record<string, unknown>),
    rules: { type: "array", minItems: 1, maxItems: 3, items: PROPOSE_RULE_COMPACT_ITEM_SCHEMA },
  }),
};

function freezeDeep<T>(value: T): T {
  if (typeof value !== "object" || value === null || Object.isFrozen(value)) return value;
  for (const child of Object.values(value)) freezeDeep(child);
  return Object.freeze(value);
}

function buildResult(payload: Record<string, unknown>, isError = false): ToolCallResult {
  let text: string;
  try {
    text = JSON.stringify(payload);
  } catch {
    text = JSON.stringify({ truncated: true });
    payload = { truncated: true };
  }
  return {
    content: [{ type: "text", text }],
    structuredContent: payload,
    ...(isError ? { isError: true } : {}),
  };
}

function isItem(value: unknown): value is { candidateId: string } {
  return typeof value === "object" && value !== null && "candidateId" in value &&
    typeof (value as { candidateId?: unknown }).candidateId === "string";
}

function pruneRefs(payload: Record<string, unknown>, removed: string): void {
  for (const key of ["rankedCandidateIds", "evidenceRefs"] as const) {
    const refs = payload[key];
    if (Array.isArray(refs)) payload[key] = refs.filter((ref) => candidateIdForRef(ref) !== removed);
  }
}

function candidateIdForRef(value: unknown): string | undefined {
  return typeof value === "string" ? value.split(".")[0] : undefined;
}

function validRankedCandidateIds(value: readonly string[], itemIds: readonly string[]): boolean {
  return value.length <= itemIds.length && value.every((id, index) =>
    isRecallCandidateId(id) && itemIds.includes(id) && value.indexOf(id) === index,
  );
}

function validEvidenceRefs(
  value: readonly string[],
  items: readonly { candidateId: string; hasFix?: unknown }[],
  allowedCandidateIds: readonly string[] = items.map((item) => item.candidateId),
): boolean {
  const allowed = new Set(allowedCandidateIds);
  return value.every((ref, index) => {
    const match = /^([^.]*)\.(failure|fix)$/.exec(ref);
    if (match === null || value.indexOf(ref) !== index) return false;
    const item = items.find((candidate) => candidate.candidateId === match[1]);
    return item !== undefined && allowed.has(match[1]) && (match[2] === "failure" || item.hasFix === true);
  });
}

function cappedResult(
  payload: object,
  isError = false,
  trimFirst: readonly string[] = [],
  maxTextBytes?: number,
): ToolCallResult {
  const source = payload as Record<string, unknown>;
  const copy: Record<string, unknown> = { ...source };
  for (const [key, value] of Object.entries(source)) {
    if (Array.isArray(value)) copy[key] = [...value];
  }
  const arrayBytes = new Map<string, number>();
  const refreshArrayBytes = (key: string): void => {
    const values = copy[key];
    if (!Array.isArray(values)) return;
    let total = 2;
    for (let index = 0; index < values.length; index += 1) {
      let encoded: string;
      try { encoded = JSON.stringify(values[index]); } catch { encoded = "null"; }
      total += Buffer.byteLength(encoded, "utf8") + (index === 0 ? 0 : 1);
    }
    arrayBytes.set(key, total);
  };
  const estimatePayloadBytes = (): number => {
    let total = 2;
    for (const [key, value] of Object.entries(copy)) {
      let encoded: string | undefined;
      if (Array.isArray(value)) {
        if (!arrayBytes.has(key)) refreshArrayBytes(key);
        total += Buffer.byteLength(JSON.stringify(key), "utf8") + 1 + (arrayBytes.get(key) ?? 2);
      } else {
        try { encoded = JSON.stringify(value); } catch { encoded = "null"; }
        total += Buffer.byteLength(JSON.stringify(key), "utf8") + 1 + Buffer.byteLength(encoded ?? "null", "utf8");
      }
      total += 1;
    }
    return total;
  };
  const basePriority = Array.isArray(copy.possible) && copy.possible.length > 0
    ? ["possible", "items", "rankedCandidateIds", "evidenceRefs"]
    : ["items", "possible", "rankedCandidateIds", "evidenceRefs"];
  const arrayPriority = trimFirst.length === 0
    ? basePriority
    : [...trimFirst, ...basePriority.filter((key) => !trimFirst.includes(key))];
  const arrayKeys = [
    ...arrayPriority.filter((key) => Array.isArray(copy[key])),
    ...Object.keys(copy).filter((key) => Array.isArray(copy[key]) && !arrayPriority.includes(key)).sort(),
  ];
  while (true) {
    // The wire envelope contains both structuredContent and its serialized
    // text. A conservative 2x payload estimate avoids repeatedly stringifying
    // a growing object while still checking the exact final envelope once.
    if (
      estimatePayloadBytes() * 2 + 1024 <= RESPONSE_CAP_BYTES
      && (maxTextBytes === undefined || estimatePayloadBytes() <= maxTextBytes + 256)
    ) {
      const output = buildResult(copy, isError);
      const textWithinBudget = maxTextBytes === undefined
        || Buffer.byteLength(output.content[0].text, "utf8") <= maxTextBytes;
      if (textWithinBudget && Buffer.byteLength(JSON.stringify(output), "utf8") <= RESPONSE_CAP_BYTES) return output;
    }
    const key = arrayKeys.find((candidate) => {
      const values = copy[candidate];
      return Array.isArray(values) && values.length > 0;
    });
    if (key === undefined) {
      throw new Error("response too large");
    }
    const values = copy[key] as unknown[];
    const removed = values.pop();
    // Decrement the cached array total instead of re-serializing the whole
    // remaining array each pop; a delete-and-refresh loop is O(N^2) and hands
    // hostile providers seconds of CPU per call.
    const cached = arrayBytes.get(key);
    if (cached !== undefined) {
      let encoded: string;
      try { encoded = JSON.stringify(removed) ?? "null"; } catch { encoded = "null"; }
      arrayBytes.set(key, Math.max(2, cached - Buffer.byteLength(encoded, "utf8") - (values.length > 0 ? 1 : 0)));
    }
    if (key === "items" && isItem(removed)) {
      pruneRefs(copy, removed.candidateId);
      arrayBytes.delete("rankedCandidateIds");
      arrayBytes.delete("evidenceRefs");
    }
    copy.truncated = true;
  }
}

const RESULT_ENVELOPE_WIRE_BYTES = Buffer.byteLength(
  '{"content":[{"type":"text","text":""}],"structuredContent":}',
  "utf8",
);

function wireFragmentBytes(jsonText: string): number {
  return Buffer.byteLength(jsonText, "utf8") + Buffer.byteLength(JSON.stringify(jsonText), "utf8") - 2;
}

const TRUNCATED_FIELD_WIRE_BYTES = wireFragmentBytes(',"truncated":true');

/**
 * Trim attempt_history payloads in linear time and decide fit by exact wire
 * length rather than cappedResult's conservative 2x+1024 estimate gate.
 */
function cappedAttemptHistoryResult(
  payload: Record<string, unknown>,
  entries: ProjectedProblemEntry[],
): ToolCallResult {
  const envelopeBaseBytes = RESULT_ENVELOPE_WIRE_BYTES + wireFragmentBytes(JSON.stringify({ ...payload, entries: [] }));
  const entryCurrentWireBytes: number[] = [];
  const remainingAttempts: number[] = [];
  const currentOmitted: number[] = [];
  const droppedAttemptMask: boolean[][] = [];
  const originalAttempts: ProjectedProblemEntry["attempts"][] = [];
  const dropOrder: { entryIndex: number; attemptIndex: number; ts: number; wireBytes: number }[] = [];

  let currentWireBytes = envelopeBaseBytes;
  for (let entryIndex = 0; entryIndex < entries.length; entryIndex += 1) {
    const entry = entries[entryIndex]!;
    const baseBytes = wireFragmentBytes(JSON.stringify({ ...entry, attempts: [] }));
    remainingAttempts.push(entry.attempts.length);
    currentOmitted.push(entry.attemptsOmitted);
    droppedAttemptMask.push(new Array<boolean>(entry.attempts.length).fill(false));
    originalAttempts.push(entry.attempts);

    let entryWireBytes = baseBytes;
    for (let attemptIndex = 0; attemptIndex < entry.attempts.length; attemptIndex += 1) {
      const attempt = entry.attempts[attemptIndex]!;
      const attemptWireBytes = wireFragmentBytes(JSON.stringify(attempt));
      entryWireBytes += attemptWireBytes + (attemptIndex > 0 ? 2 : 0);
      dropOrder.push({ entryIndex, attemptIndex, ts: attempt.ts, wireBytes: attemptWireBytes });
    }
    entryCurrentWireBytes.push(entryWireBytes);
    currentWireBytes += entryWireBytes + (entryIndex > 0 ? 2 : 0);
  }

  let dropped = false;
  const hadTruncatedKey = Object.prototype.hasOwnProperty.call(payload, "truncated");
  const markTruncated = (): void => {
    if (!dropped) {
      dropped = true;
      if (!hadTruncatedKey) currentWireBytes += TRUNCATED_FIELD_WIRE_BYTES;
    }
  };

  let sorted = false;
  const ensureSorted = (): void => {
    if (sorted) return;
    dropOrder.sort(
      (a, b) => a.ts - b.ts || b.entryIndex - a.entryIndex || a.attemptIndex - b.attemptIndex,
    );
    sorted = true;
  };

  let nextDropCursor = 0;
  let survivingEntries = entries.length;
  const dropNext = (): boolean => {
    ensureSorted();
    while (nextDropCursor < dropOrder.length) {
      const item = dropOrder[nextDropCursor]!;
      nextDropCursor += 1;
      if (item.entryIndex >= survivingEntries) continue;
      markTruncated();
      droppedAttemptMask[item.entryIndex]![item.attemptIndex] = true;
      const commaBytes = remainingAttempts[item.entryIndex]! > 1 ? 2 : 0;
      const delta = item.wireBytes + commaBytes;
      remainingAttempts[item.entryIndex]! -= 1;
      entryCurrentWireBytes[item.entryIndex]! -= delta;
      currentWireBytes -= delta;
      const prevDigits = String(currentOmitted[item.entryIndex]!).length;
      currentOmitted[item.entryIndex]! += 1;
      const nextDigits = String(currentOmitted[item.entryIndex]!).length;
      if (nextDigits !== prevDigits) {
        const digitDelta = (nextDigits - prevDigits) * 2;
        entryCurrentWireBytes[item.entryIndex]! += digitDelta;
        currentWireBytes += digitDelta;
      }
      return true;
    }
    if (survivingEntries > 0) {
      markTruncated();
      const lastIndex = survivingEntries - 1;
      const commaBytes = survivingEntries > 1 ? 2 : 0;
      currentWireBytes -= entryCurrentWireBytes[lastIndex]! + commaBytes;
      survivingEntries -= 1;
      return true;
    }
    return false;
  };

  const applyTrim = (): void => {
    entries.length = survivingEntries;
    for (let entryIndex = 0; entryIndex < survivingEntries; entryIndex += 1) {
      const entry = entries[entryIndex]!;
      if (entry.attemptsOmitted !== currentOmitted[entryIndex]!) {
        const mask = droppedAttemptMask[entryIndex]!;
        entry.attempts = originalAttempts[entryIndex]!.filter((_, index) => !mask[index]);
        entry.attemptsOmitted = currentOmitted[entryIndex]!;
      }
    }
    if (dropped) payload.truncated = true;
  };

  while (currentWireBytes > RESPONSE_CAP_BYTES) {
    if (!dropNext()) break;
  }
  applyTrim();

  while (true) {
    const output = buildResult(payload);
    if (Buffer.byteLength(JSON.stringify(output), "utf8") <= RESPONSE_CAP_BYTES) return output;
    if (!dropNext()) throw new Error("response too large");
    applyTrim();
  }
}

/** Listening metadata-first projection: locators, hashes, IDs, bases, coverage. Never raw bodies. */
function listeningMeta(e: {
  eventId: string; source: string; harnessId?: string; surface?: string; ts: number;
  edge?: { basis?: string }; coverage?: string; refs?: Record<string, unknown>;
}): Record<string, unknown> {
  return {
    eventId: e.eventId, source: e.source,
    ...(e.harnessId === undefined ? {} : { harnessId: e.harnessId }),
    ...(e.surface === undefined ? {} : { surface: e.surface }),
    ts: e.ts,
    linkBasis: e.edge?.basis ?? "unknown",
    coverage: e.coverage ?? "unknown",
    ...(e.refs?.fileRel === undefined ? {} : { fileRel: e.refs.fileRel }),
    ...(e.refs?.commit === undefined ? {} : { commit: e.refs.commit }),
    ...(e.refs?.session === undefined ? {} : { session: e.refs.session }),
    ...(e.refs?.episode === undefined ? {} : { episode: e.refs.episode }),
  };
}

/** Node/edge records through the same metadata gate: basis and coverage survive, bodies do not. */
function listeningMetaRecord(value: unknown): Record<string, unknown> {
  if (typeof value !== "object" || value === null) return {};
  const rec = value as Record<string, unknown>;
  const out: Record<string, unknown> = {};
  for (const key of ["id", "kind", "basis", "from", "to", "fileRel", "session", "episode", "commit", "source", "coverage", "count"]) {
    if (rec[key] !== undefined) out[key] = rec[key];
  }
  return out;
}

function boundedSingleResult(
  payload: Record<string, unknown>,
  fallback: Record<string, unknown>,
  isError = false,
): ToolCallResult {
  const result = buildResult(payload, isError);
  if (Buffer.byteLength(JSON.stringify(result), "utf8") <= RESPONSE_CAP_BYTES) return result;
  return buildResult(fallback, isError);
}

function notFoundResult(coverage?: MemoryCoverage): ToolCallResult {
  return cappedResult({
    error: { code: "not_found", message: "record not found" },
    ...memoryCoveragePayload(coverage),
  }, true);
}

function unknownCoverage(): KnowledgeCoverageSummary {
  return { status: "unknown", complete: false, filesCovered: 0, truncatedFiles: 0 };
}

function boundedProviderArray(value: unknown, maximum = MAX_PROVIDER_NESTED_ITEMS): { values: unknown[]; truncated: boolean; valid: boolean; length: number; omitted: number } {
  try {
    if (!Array.isArray(value)) return { values: [], truncated: false, valid: false, length: 0, omitted: 0 };
    const length = value.length;
    if (!Number.isSafeInteger(length) || length < 0) return { values: [], truncated: true, valid: false, length: 0, omitted: 0 };
    const values: unknown[] = [];
    const bound = Math.min(length, maximum);
    for (let index = 0; index < bound; index += 1) values.push(value[index]);
    return { values, truncated: length > maximum, valid: true, length, omitted: Math.max(0, length - maximum) };
  } catch {
    return { values: [], truncated: true, valid: false, length: 0, omitted: 0 };
  }
}

function boundedProviderStrings(value: unknown): { values: string[]; valid: boolean } {
  const bounded = boundedProviderArray(value);
  if (!bounded.valid || bounded.truncated) return { values: [], valid: false };
  const values: string[] = [];
  let bytes = 0;
  try {
    for (const item of bounded.values) {
      if (typeof item !== "string") return { values: [], valid: false };
      if (item.length > MAX_FIELD_BYTES * 2) return { values: [], valid: false };
      bytes += Buffer.byteLength(item, "utf8");
      if (bytes > MAX_PROVIDER_NESTED_BYTES) return { values: [], valid: false };
      values.push(item);
    }
  } catch {
    return { values: [], valid: false };
  }
  return { values, valid: true };
}

function boundedProviderText(value: unknown, maximumChars: number, maximumBytes: number): { value: string; valid: true } | { value: undefined; valid: false } {
  if (typeof value !== "string" || value.length > maximumChars) return { value: undefined, valid: false };
  if (Buffer.byteLength(value, "utf8") > maximumBytes) return { value: undefined, valid: false };
  return { value, valid: true };
}

function optionalProviderText(
  value: unknown,
  maximumChars: number,
  maximumBytes: number,
): { value: string | undefined; valid: true } | { value: undefined; valid: false } {
  if (value === undefined) return { value: undefined, valid: true };
  return boundedProviderText(value, maximumChars, maximumBytes);
}

/** Bounded local file read for the teach ladder; a too-large or missing file is a miss, never an error. */
function readFileBounded(path: string, maximum = MAX_TEACH_FILE_BYTES): string | undefined {
  try {
    const stat = statSync(path);
    if (!stat.isFile() || stat.size > maximum) return undefined;
    const text = readFileSync(path, "utf8");
    return Buffer.byteLength(text, "utf8") > maximum ? undefined : text;
  } catch {
    return undefined;
  }
}

/** Snapshot one custom explain record into plain bounded data before teachLookup touches it. */
function snapshotTeachRecord(value: unknown): MemoryRecord | undefined {
  try {
    if (typeof value !== "object" || value === null || Array.isArray(value)) return undefined;
    const raw = value as Record<string, unknown>;
    if (raw.kind !== "explain") return undefined;
    const id = boundedProviderText(raw.id, 512, MAX_FIELD_BYTES);
    if (!id.valid || id.value.length === 0 || /[\u0000-\u001f\u007f-\u009f]/u.test(id.value)) return undefined;
    const ts = raw.ts;
    if (!isSafeNonNegativeInteger(ts)) return undefined;
    const cwd = boundedProviderText(raw.cwd, MAX_FIELD_BYTES * 2, MAX_FIELD_BYTES * 2);
    const path = boundedProviderText(raw.path, MAX_FIELD_BYTES * 2, MAX_FIELD_BYTES * 2);
    const source = boundedProviderText(raw.source, MAX_FIELD_BYTES * 2, MAX_FIELD_BYTES * 2);
    const code = boundedProviderText(raw.code, MAX_FIELD_BYTES * 2, MAX_FIELD_BYTES * 2);
    const business = boundedProviderText(raw.business, MAX_FIELD_BYTES * 2, MAX_FIELD_BYTES * 2);
    if (!cwd.valid || !path.valid || !source.valid || !code.valid || !business.valid) return undefined;
    const snippet = optionalProviderText(raw.snippet, MAX_FIELD_BYTES * 2, MAX_FIELD_BYTES * 2);
    if (!snippet.valid) return undefined;
    const contentHash = optionalProviderText(raw.contentHash, 32, 32);
    if (!contentHash.valid || contentHash.value !== undefined && !/^[0-9a-f]{32}$/u.test(contentHash.value)) return undefined;
    return {
      kind: "explain", id: id.value, ts, v: 1, cwd: cwd.value, path: path.value,
      source: source.value, code: code.value, business: business.value,
      ...(snippet.value === undefined ? {} : { snippet: snippet.value }),
      ...(contentHash.value === undefined ? {} : { contentHash: contentHash.value }),
    };
  } catch {
    return undefined;
  }
}

/**
 * Teach evidence comes from the canonical durable snapshot when available;
 * otherwise an optional custom `records()` accessor is read once, bounded and
 * snapshotted. A provider with neither yields no witness (ladder-only).
 */
function customTeachRecords(options: CreateToolRegistryOptions): readonly MemoryRecord[] {
  try {
    const accessor = (options.memory as unknown as { records?: unknown }).records;
    if (typeof accessor !== "function") return [];
    const bounded = boundedProviderArray(accessor.call(options.memory), maxSupportedMemoryRecords());
    if (!bounded.valid) return [];
    const records: MemoryRecord[] = [];
    for (const entry of bounded.values) {
      const record = snapshotTeachRecord(entry);
      if (record !== undefined) records.push(record);
    }
    return records;
  } catch {
    return [];
  }
}

function snapshotProviderFile(value: unknown): TripleRecord["mechanism"]["files"][number] | undefined {
  if (typeof value !== "object" || value === null || Array.isArray(value)) return undefined;
  const raw = value as Record<string, unknown>;
  const pathValue = raw.path;
  const path = boundedProviderText(pathValue, 1_024, MAX_FIELD_BYTES);
  if (!path.valid || path.value.length === 0) return undefined;
  const plusMinusValue = raw.plusMinus;
  const plusMinus = boundedProviderArray(plusMinusValue, 2);
  if (!plusMinus.valid || plusMinus.truncated || plusMinus.values.length !== 2
      || !isSafeNonNegativeInteger(plusMinus.values[0]) || !isSafeNonNegativeInteger(plusMinus.values[1])) return undefined;
  const propsValue = raw.props;
  const props = boundedProviderStrings(propsValue);
  if (!props.valid) return undefined;
  const excerptValue = raw.excerpt;
  const excerpt = optionalProviderText(excerptValue, MAX_FIELD_BYTES * 2, MAX_FIELD_BYTES * 2);
  if (!excerpt.valid) return undefined;
  const provenanceValue = raw.provenance;
  if (provenanceValue !== undefined && provenanceValue !== "tool-observed" &&
      provenanceValue !== "git-diff-inferred" && provenanceValue !== "unknown") return undefined;
  const identityHashValue = raw.identityHash;
  const identityHash = optionalProviderText(identityHashValue, 32, 32);
  if (!identityHash.valid || identityHash.value !== undefined && !/^[0-9a-f]{32}$/u.test(identityHash.value)) return undefined;
  return {
    path: path.value,
    plusMinus: [plusMinus.values[0] as number, plusMinus.values[1] as number],
    props: props.values,
    ...(excerpt.value === undefined ? {} : { excerpt: excerpt.value }),
    ...(provenanceValue === undefined ? {} : { provenance: provenanceValue }),
    ...(identityHash.value === undefined ? {} : { identityHash: identityHash.value }),
  };
}

function snapshotProviderMechanism(value: unknown): TripleRecord["mechanism"] | undefined {
  if (typeof value !== "object" || value === null || Array.isArray(value)) return undefined;
  const raw = value as Record<string, unknown>;
  const headValue = raw.head;
  const head = optionalProviderText(headValue, MAX_FIELD_BYTES * 2, MAX_FIELD_BYTES * 2);
  if (!head.valid) return undefined;
  const filesValue = raw.files;
  const providerFiles = boundedProviderArray(filesValue, MAX_PROVIDER_NESTED_ITEMS);
  if (!providerFiles.valid) return undefined;
  const files: TripleRecord["mechanism"]["files"] = [];
  for (const entry of providerFiles.values) {
    const file = snapshotProviderFile(entry);
    if (file === undefined) return undefined;
    files.push(file);
  }
  const truncatedFilesValue = raw.truncatedFiles;
  const baselineValue = raw.baseline;
  const coverageStatusValue = raw.coverageStatus;
  if (!isSafeNonNegativeInteger(truncatedFilesValue)) return undefined;
  if (baselineValue !== undefined && baselineValue !== "captured" && baselineValue !== "unknown") return undefined;
  if (coverageStatusValue !== undefined && coverageStatusValue !== "complete" &&
      coverageStatusValue !== "truncated" && coverageStatusValue !== "unknown") return undefined;
  if (!Number.isSafeInteger(truncatedFilesValue + providerFiles.omitted)) return undefined;
  const truncatedFiles = truncatedFilesValue + providerFiles.omitted;
  const coverageStatus = coverageStatusValue === "unknown"
    ? "unknown" as const
    : truncatedFiles > 0
    ? "truncated" as const
    : coverageStatusValue;
  return {
    ...(head.value === undefined ? {} : { head: head.value }),
    files,
    truncatedFiles,
    ...(baselineValue === undefined ? {} : { baseline: baselineValue }),
    ...(coverageStatus === undefined ? {} : { coverageStatus }),
  };
}

function snapshotProviderTriple(value: unknown, knownKind?: unknown): TripleRecord | undefined {
  if (typeof value !== "object" || value === null || Array.isArray(value)) return undefined;
  const raw = value as Record<string, unknown>;
  const kind = knownKind === undefined ? raw.kind : knownKind;
  if (kind !== "triple") return undefined;
  const idValue = raw.id;
  const id = boundedProviderText(idValue, 512, MAX_FIELD_BYTES);
  if (!id.valid || id.value.length === 0 || /[\u0000-\u001f\u007f-\u009f]/u.test(id.value)) return undefined;
  const tsValue = raw.ts;
  if (typeof tsValue !== "number" || !Number.isSafeInteger(tsValue) || tsValue < 0) return undefined;
  const cwdValue = raw.cwd;
  const cwd = boundedProviderText(cwdValue, MAX_FIELD_BYTES * 2, MAX_FIELD_BYTES * 2);
  if (!cwd.valid) return undefined;
  const schemaV = raw.schemaV;
  if (schemaV !== 1) return undefined;
  const agentValue = raw.agent;
  if (agentValue !== "claude-code" && agentValue !== "codex") return undefined;
  const originValue = raw.origin;
  if (originValue !== "agent-hook") return undefined;
  const platformValue = raw.platform;
  const platform = platformValue === undefined ? undefined : isKnownPathPlatform(platformValue) ? platformValue : undefined;
  if (platformValue !== undefined && platform === undefined) return undefined;
  const mechanismValue = raw.mechanism;
  const mechanism = snapshotProviderMechanism(mechanismValue);
  if (mechanism === undefined) return undefined;
  let intent: TripleRecord["intent"] | undefined;
  const intentValue = raw.intent;
  if (intentValue !== undefined) {
    if (typeof intentValue !== "object" || intentValue === null || Array.isArray(intentValue)) return undefined;
    const intentObject = intentValue as Record<string, unknown>;
    const intentText = boundedProviderText(intentObject.text, MAX_FIELD_BYTES * 2, MAX_FIELD_BYTES * 2);
    if (!intentText.valid) return undefined;
    intent = { text: intentText.value };
  }
  let rationale: TripleRecord["rationale"] | undefined;
  const rationaleValue = raw.rationale;
  if (rationaleValue !== undefined) {
    if (typeof rationaleValue !== "object" || rationaleValue === null || Array.isArray(rationaleValue)) return undefined;
    const rationaleObject = rationaleValue as Record<string, unknown>;
    const rationaleText = boundedProviderText(rationaleObject.text, MAX_FIELD_BYTES * 2, MAX_FIELD_BYTES * 2);
    const rationaleTags = boundedProviderStrings(rationaleObject.tags);
    const rationaleSource = rationaleObject.source;
    if (!rationaleText.valid || !rationaleTags.valid ||
        (rationaleSource !== "transcript" && rationaleSource !== "notify")) return undefined;
    rationale = { text: rationaleText.value, tags: rationaleTags.values, source: rationaleSource };
  }
  return {
    kind: "triple",
    id: id.value,
    ts: tsValue,
    cwd: cwd.value,
    schemaV: 1,
    agent: agentValue,
    origin: "agent-hook",
    ...(platform === undefined ? {} : { platform }),
    ...(intent === undefined ? {} : { intent }),
    ...(rationale === undefined ? {} : { rationale }),
    mechanism,
  };
}

function safeTripleRecord(value: unknown, knownKind?: unknown): TripleRecord | undefined {
  try {
    const snapshot = snapshotProviderTriple(value, knownKind);
    if (snapshot === undefined) return undefined;
    const bounded = boundTripleRecord(snapshot);
    const safe: TripleRecord = {
      ...snapshot,
      mechanism: bounded.mechanism,
    };
    return safe;
  } catch {
    return undefined;
  }
}

/** Snapshot a custom failure before the durable parser or projection can reread accessors. */
function safeProviderFailureRecord(
  value: unknown,
  knownKind?: unknown,
  knownOrigin?: unknown,
  originSnapshotted = false,
): FailureRecord | undefined {
  try {
    if (typeof value !== "object" || value === null || Array.isArray(value)) return undefined;
    const raw = value as Record<string, unknown>;
    const kind = knownKind === undefined ? raw.kind : knownKind;
    if (kind !== "failure") return undefined;
    const idValue = boundedProviderText(raw.id, 512, MAX_FIELD_BYTES);
    if (!idValue.valid || idValue.value.length === 0 || /[\u0000-\u001f\u007f-\u009f]/u.test(idValue.value)) return undefined;
    const ts = raw.ts;
    if (!isSafeNonNegativeInteger(ts)) return undefined;
    const cwd = boundedProviderText(raw.cwd, MAX_FIELD_BYTES * 2, MAX_FIELD_BYTES * 2);
    const cmd = boundedProviderText(raw.cmd, MAX_FIELD_BYTES * 2, MAX_FIELD_BYTES * 2);
    const fingerprint = boundedProviderText(raw.fingerprint, MAX_FIELD_BYTES * 2, MAX_FIELD_BYTES * 2);
    const signature = boundedProviderStrings(raw.signature);
    const excerpt = boundedProviderText(raw.excerpt, MAX_FIELD_BYTES * 2, MAX_FIELD_BYTES * 2);
    if (!cwd.valid || !cmd.valid || !fingerprint.valid || !signature.valid || !excerpt.valid) return undefined;
    const exitCode = raw.exitCode;
    if (typeof exitCode !== "number" || !Number.isSafeInteger(exitCode)) return undefined;

    const origin = originSnapshotted ? knownOrigin : raw.origin;
    if (origin !== undefined && origin !== "run" && origin !== "hook" && origin !== "watch" && origin !== "agent") return undefined;
    const fingerprintV = raw.fingerprintV;
    if (fingerprintV !== undefined && fingerprintV !== 1 && fingerprintV !== 2) return undefined;
    const resolvedBy = optionalProviderText(raw.resolvedBy, 512, MAX_FIELD_BYTES);
    if (!resolvedBy.valid) return undefined;

    const commandIdentity = optionalProviderText(raw.commandIdentity, MAX_FIELD_BYTES * 2, MAX_FIELD_BYTES * 2);
    if (!commandIdentity.valid) return undefined;
    const identityV = raw.identityV;
    const identityReliable = raw.identityReliable;
    const platformValue = raw.platform;
    const hasIdentity = commandIdentity.value !== undefined || identityV !== undefined
      || identityReliable !== undefined || platformValue !== undefined;
    if (hasIdentity && (commandIdentity.value === undefined || identityV !== 1
        || typeof identityReliable !== "boolean" || !isKnownPathPlatform(platformValue))) return undefined;

    return {
      kind: "failure",
      id: idValue.value,
      ts,
      cwd: cwd.value,
      cmd: cmd.value,
      exitCode,
      fingerprint: fingerprint.value,
      ...(fingerprintV === undefined ? {} : { fingerprintV }),
      signature: signature.values,
      excerpt: excerpt.value,
      ...(origin === undefined ? {} : { origin }),
      ...(resolvedBy.value === undefined ? {} : { resolvedBy: resolvedBy.value }),
      ...(hasIdentity ? {
        commandIdentity: commandIdentity.value!,
        identityV: 1 as const,
        identityReliable: identityReliable as boolean,
        platform: platformValue as NodeJS.Platform,
      } : {}),
    };
  } catch {
    return undefined;
  }
}

/** Snapshot a custom fix before it reaches the projection boundary. */
function safeProviderFixRecord(value: unknown, knownKind?: unknown): FixRecord | undefined {
  try {
    if (typeof value !== "object" || value === null || Array.isArray(value)) return undefined;
    const raw = value as Record<string, unknown>;
    const kind = knownKind === undefined ? raw.kind : knownKind;
    if (kind !== "fix") return undefined;
    const idValue = boundedProviderText(raw.id, 512, MAX_FIELD_BYTES);
    if (!idValue.valid || idValue.value.length === 0 || /[\u0000-\u001f\u007f-\u009f]/u.test(idValue.value)) return undefined;
    const ts = raw.ts;
    if (!isSafeNonNegativeInteger(ts)) return undefined;
    const cwd = boundedProviderText(raw.cwd, MAX_FIELD_BYTES * 2, MAX_FIELD_BYTES * 2);
    const cmd = boundedProviderText(raw.cmd, MAX_FIELD_BYTES * 2, MAX_FIELD_BYTES * 2);
    if (!cwd.valid || !cmd.valid) return undefined;
    const failureIds = boundedProviderStrings(raw.failureIds);
    if (!failureIds.valid) return undefined;
    const candidateFailureIdsValue = raw.candidateFailureIds;
    const candidateFailureIds = candidateFailureIdsValue === undefined
      ? { values: [] as string[], valid: true }
      : boundedProviderStrings(candidateFailureIdsValue);
    if (!candidateFailureIds.valid) return undefined;
    const linksValue = raw.links;
    let links: FixRecord["links"] | undefined;
    if (linksValue !== undefined) {
      const boundedLinks = boundedProviderArray(linksValue);
      if (!boundedLinks.valid || boundedLinks.truncated) return undefined;
      links = [];
      for (const entry of boundedLinks.values) {
        if (typeof entry !== "object" || entry === null || Array.isArray(entry)) return undefined;
        const link = entry as Record<string, unknown>;
        const linkId = boundedProviderText(link.id, 512, MAX_FIELD_BYTES);
        const basis = link.basis;
        const confidence = link.confidence;
        // A bounded-but-unrecognized basis is weak evidence, not a malformed
        // record: dropping the whole FixRecord here would violate invariant
        // section 2.5/2.7 the same way the durable reader used to. Only a
        // basis that fails the shared bounded-string rule still rejects.
        if (!linkId.valid || linkId.value.length === 0 || /[\u0000-\u001f\u007f-\u009f]/u.test(linkId.value) ||
            !isBoundedLinkBasis(basis) ||
            (confidence !== undefined && confidence !== "confirmed" && confidence !== "possible")) return undefined;
        // An unrecognized or non-confirmable basis can never present as
        // confirmed. Leave an absent confidence undefined; never invent one.
        const normalizedConfidence: LinkConfidence | undefined = confidence === undefined
          ? undefined
          : (!isConfirmableLinkBasis(basis) && confidence === "confirmed" ? "possible" : confidence);
        links.push({
          id: linkId.value,
          basis,
          ...(normalizedConfidence === undefined ? {} : { confidence: normalizedConfidence }),
        });
      }
    }
    const commandIdentity = optionalProviderText(raw.commandIdentity, MAX_FIELD_BYTES * 2, MAX_FIELD_BYTES * 2);
    if (!commandIdentity.valid) return undefined;
    const identityV = raw.identityV;
    const identityReliable = raw.identityReliable;
    const platformValue = raw.platform;
    const hasIdentity = commandIdentity.value !== undefined || identityV !== undefined
      || identityReliable !== undefined || platformValue !== undefined;
    if (hasIdentity && (commandIdentity.value === undefined || identityV !== 1
        || typeof identityReliable !== "boolean" || !isKnownPathPlatform(platformValue))) return undefined;
    return {
      kind: "fix",
      id: idValue.value,
      ts,
      cwd: cwd.value,
      cmd: cmd.value,
      failureIds: failureIds.values,
      ...(candidateFailureIdsValue === undefined ? {} : { candidateFailureIds: candidateFailureIds.values }),
      ...(links === undefined ? {} : { links }),
      ...(hasIdentity ? {
        commandIdentity: commandIdentity.value!,
        identityV: 1 as const,
        identityReliable: identityReliable as boolean,
        platform: platformValue as NodeJS.Platform,
      } : {}),
    };
  } catch {
    return undefined;
  }
}

/** Snapshot a custom explain record before it reaches the projection boundary. */
function safeProviderExplainRecord(value: unknown, knownKind?: unknown): ExplainRecord | undefined {
  try {
    if (typeof value !== "object" || value === null || Array.isArray(value)) return undefined;
    const raw = value as Record<string, unknown>;
    const kind = knownKind === undefined ? raw.kind : knownKind;
    if (kind !== "explain") return undefined;
    if (raw.v !== 1) return undefined;
    const idValue = boundedProviderText(raw.id, 512, MAX_FIELD_BYTES);
    if (!idValue.valid || idValue.value.length === 0 || /[\u0000-\u001f\u007f-\u009f]/u.test(idValue.value)) return undefined;
    const ts = raw.ts;
    if (!isSafeNonNegativeInteger(ts)) return undefined;
    const cwd = boundedProviderText(raw.cwd, MAX_FIELD_BYTES * 2, MAX_FIELD_BYTES * 2);
    const path = boundedProviderText(raw.path, MAX_RATIONALE_FILE_CHARS, MAX_RATIONALE_FILE_CHARS);
    const source = boundedProviderText(raw.source, MAX_FIELD_BYTES * 2, MAX_FIELD_BYTES * 2);
    const code = boundedProviderText(raw.code, MAX_FIELD_BYTES * 2, MAX_FIELD_BYTES * 2);
    const business = boundedProviderText(raw.business, MAX_FIELD_BYTES * 2, MAX_FIELD_BYTES * 2);
    if (!cwd.valid || cwd.value.length === 0 ||
        !path.valid || path.value.length === 0 ||
        !source.valid || source.value.length === 0 ||
        !code.valid || code.value.length === 0 ||
        !business.valid || business.value.length === 0) return undefined;
    const snippet = optionalProviderText(raw.snippet, MAX_FIELD_BYTES * 2, MAX_FIELD_BYTES * 2);
    if (!snippet.valid || (snippet.value !== undefined && snippet.value.length === 0)) return undefined;
    const contentHash = optionalProviderText(raw.contentHash, MAX_FIELD_BYTES * 2, MAX_FIELD_BYTES * 2);
    if (!contentHash.valid || (contentHash.value !== undefined && contentHash.value.length === 0)) return undefined;
    let git: GitAnchor | undefined;
    const rawGit = raw.git;
    if (rawGit !== undefined) {
      if (typeof rawGit !== "object" || rawGit === null || Array.isArray(rawGit)) return undefined;
      const gitObj = rawGit as Record<string, unknown>;
      const base = optionalProviderText(gitObj.base, 256, 256);
      if (!base.valid || (base.value !== undefined && base.value.length === 0)) return undefined;
      const dirtyValue = gitObj.dirty;
      if (dirtyValue !== undefined && typeof dirtyValue !== "boolean") return undefined;
      const snapshot = optionalProviderText(gitObj.snapshot, MAX_GIT_SNAPSHOT_CHARS, MAX_GIT_SNAPSHOT_CHARS);
      if (!snapshot.valid || (snapshot.value !== undefined && snapshot.value.length === 0)) return undefined;
      if (base.value === undefined && dirtyValue === undefined && snapshot.value === undefined) return undefined;
      git = {
        ...(base.value === undefined ? {} : { base: base.value }),
        ...(dirtyValue === undefined ? {} : { dirty: dirtyValue }),
        ...(snapshot.value === undefined ? {} : { snapshot: snapshot.value }),
      };
    }
    return {
      kind: "explain",
      id: idValue.value,
      ts,
      v: 1,
      cwd: cwd.value,
      path: path.value,
      source: source.value,
      code: code.value,
      business: business.value,
      ...(snippet.value === undefined ? {} : { snippet: snippet.value }),
      ...(contentHash.value === undefined ? {} : { contentHash: contentHash.value }),
      ...(git === undefined ? {} : { git }),
    };
  } catch {
    return undefined;
  }
}

function boundedProviderTriples(value: ReturnType<typeof boundedProviderArray>): { candidates: TripleRecord[]; malformed: boolean; truncated: boolean } {
  const candidates: TripleRecord[] = [];
  let malformed = !value.valid;
  for (const entry of value.values) {
    const candidate = safeTripleRecord(entry);
    if (candidate === undefined) {
      malformed = true;
      continue;
    }
    candidates.push(candidate);
  }
  return { candidates, malformed, truncated: value.truncated };
}

function coverageForTriples(matches: readonly TripleRecord[]): KnowledgeCoverageSummary {
  if (matches.length === 0) return unknownCoverage();
  let status: KnowledgeCoverageSummary["status"] = "complete";
  let filesCovered = 0;
  let truncatedFiles = 0;
  let allComplete = true;
  for (const match of matches) {
    try {
      const projected = projectTriple(match, "sanitized");
      const current = projected.coverageStatus === "complete" && projected.complete
        ? "complete" as const
        : projected.coverageStatus === "truncated" ? "truncated" as const : "unknown" as const;
      if (current === "unknown") status = "unknown";
      else if (current === "truncated" && status === "complete") status = "truncated";
      filesCovered = Math.max(filesCovered, Math.min(8, projected.filesCovered.length));
      if (isSafeNonNegativeInteger(projected.truncatedFiles) && Number.isSafeInteger(truncatedFiles + projected.truncatedFiles)) {
        truncatedFiles += projected.truncatedFiles;
      } else {
        status = "unknown";
        allComplete = false;
      }
      if (!projected.complete) allComplete = false;
    } catch {
      status = "unknown";
      allComplete = false;
    }
  }
  const complete = status === "complete" && truncatedFiles === 0 && allComplete;
  return { status: complete ? "complete" : status, complete, filesCovered, truncatedFiles };
}

interface WhyCandidate {
  candidate: TripleRecord;
  relation: WhyFilePathRelation;
}

function whyTripleComplete(candidate: TripleRecord): boolean {
  try {
    const mechanism = candidate.mechanism;
    return mechanism.coverageStatus === "complete"
      && mechanism.truncatedFiles === 0
      && mechanism.baseline === "captured"
      && mechanism.files.length > 0
      && mechanism.files.every((file) => file.provenance === "tool-observed" || file.provenance === "git-diff-inferred");
  } catch {
    return false;
  }
}

function projectWhyTriple(
  candidate: TripleRecord,
  exposure: Exposure,
  diff?: string,
  commit?: string,
): Record<string, unknown> {
  const complete = whyTripleComplete(candidate);
  const truncation = { fields: [] as string[] };
  const base = projectTriple(candidate, exposure, exposure === "sanitized");
  const result: Record<string, unknown> = {
    ...base,
    confidence: complete ? "confirmed" : "incomplete",
    reason: complete ? "captured file coverage complete" : "file coverage incomplete; the full change was not recorded",
  };
  if (commit !== undefined) {
    result.commit = projectText(commit, exposure, "commit", truncation);
  }
  if (diff !== undefined) {
    result.diff = projectDiffText(diff, exposure, "diff", truncation);
  }
  return result;
}

function selectWhyCandidates(
  candidates: readonly TripleRecord[],
  path: string,
  limit: number,
  now = Date.now(),
): { matches: TripleRecord[]; possible: WhyFileEvidence["possible"]; ambiguousSuffix: boolean } {
  const related: WhyCandidate[] = candidates.map((candidate) => ({
    candidate,
    relation: whyFilePathRelation(candidate, path),
  })).filter(({ candidate }) => candidate.ts <= now);
  const hasExact = related.some(({ relation }) => relation.exact);
  const suffixIdentities = new Set(
    related
      .filter(({ relation }) => !relation.exact)
      .flatMap(({ relation }) => relation.suffixIdentities),
  );
  const ambiguousSuffix = !hasExact && suffixIdentities.size > 1;
  const matches: TripleRecord[] = [];
  const possible: WhyFileEvidence["possible"] = [];
  for (const { candidate, relation } of related) {
    const incomplete = !whyTripleComplete(candidate);
    const exactOrUnambiguousSuffix = relation.exact || (
      !hasExact && !ambiguousSuffix && relation.suffix && !incomplete
    );
    if (exactOrUnambiguousSuffix) {
      if (matches.length < limit) matches.push(candidate);
    } else if (incomplete && (relation.suffix || candidate.mechanism.truncatedFiles > 0) && possible.length < limit) {
      possible.push({ id: candidate.id, ts: candidate.ts, source: candidate.origin, reason: "path_may_be_omitted" });
    }
  }
  return { matches, possible, ambiguousSuffix };
}

function fallbackWhyEvidence(options: CreateToolRegistryOptions, path: string, limit: number, state?: SafeMemoryReadState, now = Date.now()): WhyFileEvidence {
  let rawMatches: unknown;
  try {
    rawMatches = options.memory.whyFile(path, limit);
  } catch {
    if (state !== undefined) state.failed = true;
    rawMatches = [];
  }
  const boundedRawMatches = boundedProviderArray(rawMatches, MAX_WHY_EVIDENCE_INPUTS);
  const normalizedMatches = boundedProviderTriples(boundedRawMatches);
  const selected = selectWhyCandidates(normalizedMatches.candidates, path, limit, now);
  // Coverage belongs to selected exact/unambiguous evidence only. An
  // unrelated complete triple cannot make an empty why-file result complete.
  const matches = normalizedMatches.malformed ? [] : selected.matches;
  const coverage = coverageForTriples(matches);
  const incomplete = normalizedMatches.malformed || normalizedMatches.truncated || matches.length === 0 || !coverage.complete || selected.possible.length > 0
    || selected.ambiguousSuffix;
  return {
    matches,
    possible: selected.possible,
    coverage: incomplete ? { ...coverage, status: "unknown", complete: false } : coverage,
    coverageIncomplete: incomplete,
    ...(selected.ambiguousSuffix ? { ambiguousPath: true } : {}),
  };
}

function normalizeWhyEvidence(value: unknown, fallback: WhyFileEvidence, path: string, limit: number, now = Date.now()): WhyFileEvidence {
  try {
    if (typeof value !== "object" || value === null || Array.isArray(value)) return fallback;
    const raw = value as Record<string, unknown>;
    const boundedMatches = boundedProviderArray(raw.matches, MAX_WHY_EVIDENCE_INPUTS);
    const normalizedMatches = boundedProviderTriples(boundedMatches);
    const selected = selectWhyCandidates(normalizedMatches.candidates, path, limit, now);
    const ambiguous = selected.ambiguousSuffix || raw.ambiguousPath === true;
    const boundedPossible = boundedProviderArray(raw.possible, MAX_WHY_EVIDENCE_INPUTS);
    let malformedPossible = !boundedPossible.valid;
    const providerPossible: WhyFileEvidence["possible"] = [];
    for (let index = 0; index < boundedPossible.values.length && providerPossible.length < limit; index += 1) {
      const candidate = boundedPossible.values[index];
      if (typeof candidate !== "object" || candidate === null || Array.isArray(candidate)) {
        malformedPossible = true;
        continue;
      }
      const value = candidate as Record<string, unknown>;
      if (typeof value.id !== "string" || typeof value.ts !== "number" || !Number.isSafeInteger(value.ts) || value.ts < 0 || value.ts > now
          || value.source !== "agent-hook" || value.reason !== "path_may_be_omitted") {
        malformedPossible = true;
        continue;
      }
      providerPossible.push({ id: value.id, ts: value.ts, source: "agent-hook", reason: "path_may_be_omitted" });
    }
    const malformedEvidence = normalizedMatches.malformed || malformedPossible;
    const truncatedEvidence = normalizedMatches.truncated || boundedPossible.truncated;
    const matches = ambiguous || malformedEvidence ? [] : selected.matches;
    const derived = coverageForTriples(matches);
    const possible = [...selected.possible, ...providerPossible].slice(0, limit);
    const supplied = raw.coverage;
    const suppliedObject = typeof supplied === "object" && supplied !== null && !Array.isArray(supplied)
      ? supplied as Record<string, unknown>
      : undefined;
    const suppliedStatus = suppliedObject?.status === "complete" || suppliedObject?.status === "truncated" || suppliedObject?.status === "unknown"
      ? suppliedObject.status
      : undefined;
    const suppliedComplete = suppliedObject?.complete === true && suppliedStatus === "complete" && suppliedObject.truncatedFiles === 0;
    let coverage = derived;
    if (suppliedStatus !== undefined) {
      if (suppliedStatus === "unknown" || suppliedComplete === false && suppliedStatus === "complete") {
        coverage = { ...derived, status: "unknown", complete: false };
      } else if (derived.status === "truncated" || suppliedStatus === "truncated") {
        coverage = { ...derived, status: "truncated", complete: false };
      }
    }
    if (raw.coverageIncomplete === true || malformedEvidence || truncatedEvidence) coverage = { ...coverage, status: "unknown", complete: false };
    if (possible.length > 0 || ambiguous) coverage = { ...coverage, status: "unknown", complete: false };
    return {
      matches,
      possible,
      coverage,
      coverageIncomplete: !coverage.complete || possible.length > 0 || raw.coverageIncomplete === true || malformedEvidence || truncatedEvidence,
      ...(ambiguous ? { ambiguousPath: true } : {}),
    };
  } catch {
    return fallback;
  }
}

interface StatedReasonsRead {
  reasons: FileRationaleEntry[];
  related: RelatedRationaleEntry[];
  repoIndex: RepoInvariantIndexEntry[];
  /** Stale reasons left out; always 0 under `includeAll`, which returned them. */
  hiddenStale: number;
  /** Coverage of the very scan these reasons were read from; absent when nothing was read. */
  coverage: MemoryCoverage | undefined;
}

/**
 * Reasons a human (`why --add --files`) or the notify lane (`agent-event --files`)
 * stated for `path`: the ones `rocky why <file>` speaks, matched by the same exact
 * file identity and resolved against this process's cwd, as the CLI does. They live
 * only in the durable reader's snapshot, so any other provider offers none. A
 * snapshot that cannot be read or matched marks the read failed, and the caller then
 * reports unknown coverage instead of "no reasons".
 */
function readStatedReasons(
  options: CreateToolRegistryOptions,
  path: string,
  limit: number,
  includeAll: boolean,
  canonicalMemory: boolean,
  state: SafeMemoryReadState,
): StatedReasonsRead {
  const snapshot = safeReadMemory<DurableMemorySnapshot | undefined>(() => {
    if (!hasDurableMemoryQueries(options.memory)) return undefined;
    const loaded = loadDurableMemorySnapshot(options.memory);
    // The loader swallows its own errors; an unread snapshot must not pass for "no reasons".
    if (loaded === undefined) throw new Error("memory snapshot unavailable");
    return loaded;
  }, undefined, canonicalMemory, state);
  if (snapshot === undefined) return { reasons: [], related: [], repoIndex: [], hiddenStale: 0, coverage: undefined };
  // Matching reads only bounded anchor files: a failure here is never an operational memory error, only a missing answer.
  const cwd = process.cwd();
  const now = Date.now();
  const fileCache = new Map<string, CachedFileRead>();
  const found = safeReadMemory(
    () => rationalesForFileWithStanding(snapshot.records, path, cwd, now, limit, { includeAll, fileCache }),
    { entries: [], hiddenStale: 0, hiddenStaleIds: [] }, false, state,
  );
  const discovered = safeReadMemory(
    () => discoverRelatedAndRepoInvariants(snapshot.records, path, cwd, now, found.entries, { includeAll, fileCache }),
    { related: [], repoIndex: [], hiddenStale: 0, hiddenStaleIds: [] }, false, state,
  );
  const combinedStaleIds = new Set<string>([
    ...(found.hiddenStaleIds ?? []),
    ...(discovered.hiddenStaleIds ?? []),
  ]);
  const hiddenStale = includeAll
    ? 0
    : combinedStaleIds.size > 0
      ? combinedStaleIds.size
      : found.hiddenStale + discovered.hiddenStale;
  return {
    reasons: found.entries,
    related: discovered.related,
    repoIndex: discovered.repoIndex,
    hiddenStale,
    coverage: snapshot.coverage,
  };
}

function safeErrorResult(error: ToolExecutionError, coverage?: MemoryCoverage): ToolCallResult {
  return cappedResult({ error: { code: error.safeCode, message: error.message }, ...memoryCoveragePayload(coverage) }, true);
}

function hasOperationalCode(error: unknown): boolean {
  try {
    if (typeof error !== "object" || error === null || !("code" in error)) return false;
    const code = (error as { code?: unknown }).code;
    return typeof code === "string" && (MEMORY_OPERATIONAL_CODES as readonly string[]).includes(code);
  } catch {
    return false;
  }
}

/**
 * Caps the overview, then says how many owner rules it leaves out. The size cap can drop some of
 * them after the index was built, so the count is taken from the reply itself. When owner rules
 * and the size cap together push out any entry, the larger cap applies.
 */
function cappedOverview(payload: Record<string, unknown>, ownerRules: number, ownerRulesListed: number): ToolCallResult {
  const total = (payload.repoIndex as unknown[]).length;
  const capAt = (maxTextBytes: number): { result: ToolCallResult; shown: number } => {
    let hidden = ownerRules - ownerRulesListed;
    for (;;) {
      const notice = hidden === 0 ? {} : { ownerRulesHidden: `+${hidden} aturan owner tersembunyi` };
      const result = cappedResult({ ...payload, ...notice }, false, ["repoIndex"], maxTextBytes);
      const shown = (result.structuredContent as { repoIndex: unknown[] }).repoIndex.length;
      const actual = ownerRules - Math.min(shown, ownerRulesListed);
      if (actual === hidden) return { result, shown };
      // The notice takes space too, so it can push out one more rule. The count only grows.
      hidden = actual;
    }
  };
  const usual = capAt(OVERVIEW_MAX_TEXT_BYTES);
  return ownerRulesListed === 0 || usual.shown === total ? usual.result : capAt(OWNER_OVERVIEW_MAX_TEXT_BYTES).result;
}

interface SafeMemoryReadState { failed: boolean }

/** Third-party MemoryQueries are an untrusted read boundary. */
function safeReadMemory<T>(operation: () => T, fallback: T, canonical = false, state?: SafeMemoryReadState): T {
  try {
    return operation();
  } catch (error) {
    if (state !== undefined) state.failed = true;
    if (canonical && error instanceof ToolExecutionError) throw error;
    if (canonical && hasOperationalCode(error)) throw new ToolExecutionError("memory_unavailable", "memory unavailable");
    return fallback;
  }
}

function safeProjection<T>(operation: () => T, fallback: T): T {
  try { return operation(); } catch { return fallback; }
}

function summarizeRecallItems(
  items: readonly ProjectedRecallHit[],
  hits: readonly RecallHit[],
  records: readonly MemoryRecord[],
  coverage: MemoryCoverage,
  now: number,
  buildProblemsFn: typeof buildProblems,
): ProjectedRecallHit[] {
  const set = buildProblemsFn(records, coverage, { now });
  const entryByFailureId = new Map<string, ProblemEntry>();
  for (const entry of set.entries) {
    for (const attempt of entry.attempts) {
      entryByFailureId.set(attempt.failureId, entry);
    }
  }
  const nextItems: ProjectedRecallHit[] = [];
  for (const item of items) {
    const hitIndex = Number(item.candidateId.slice(1)) - 1;
    const hit = Number.isInteger(hitIndex) ? hits[hitIndex] : undefined;
    const entry = hit === undefined ? undefined : entryByFailureId.get(hit.failure.id);
    if (entry !== undefined && entry.counts.attempts >= 2) {
      nextItems.push({
        ...item,
        attemptsSummary: {
          attempts: entry.counts.attempts,
          passed: entry.counts.passed,
          sameFailure: entry.counts.same_failure,
          differentFailure: entry.counts.different_failure,
          possiblePass: entry.counts.possible_pass,
          latestOutcome: entry.latestOutcome,
        },
      });
    } else {
      nextItems.push(item);
    }
  }
  return nextItems;
}

function saturatedAdd(...values: readonly number[]): number {
  let total = 0;
  for (const value of values) {
    if (!isSafeNonNegativeInteger(value)) return Number.MAX_SAFE_INTEGER;
    if (total > Number.MAX_SAFE_INTEGER - value) return Number.MAX_SAFE_INTEGER;
    total += value;
  }
  return total;
}

interface SafeStatsSnapshot {
  value: Record<string, unknown>;
  valid: boolean;
}

function emptyStats(): Record<string, unknown> {
  return { failures: 0, fixEvents: 0, resolved: 0, unresolved: 0, confirmedFixes: 0, possibleFixes: 0, triples: 0, notes: 0, total: 0 };
}

function safeMemoryStats(value: unknown, canonical = false): SafeStatsSnapshot {
  try {
    if (typeof value !== "object" || value === null || Array.isArray(value)) {
      return { value: emptyStats(), valid: false };
    }
    const source = value as Record<string, unknown>;
    const failuresValue = source.failures;
    const fixEventsValue = source.fixEvents;
    const resolvedValue = source.resolved;
    const unresolvedValue = source.unresolved;
    const confirmedFixesValue = source.confirmedFixes;
    const possibleFixesValue = source.possibleFixes;
    const triplesValue = source.triples;
    const notesValue = source.notes;
    const totalValue = source.total;
    const values = [
      failuresValue, fixEventsValue, resolvedValue, unresolvedValue, confirmedFixesValue,
      possibleFixesValue, triplesValue, notesValue, totalValue,
    ];
    if (values.some((entry) => entry !== undefined && !isSafeNonNegativeInteger(entry))) {
      return { value: emptyStats(), valid: false };
    }
    const failures = failuresValue === undefined ? 0 : failuresValue as number;
    const fixEvents = fixEventsValue === undefined ? 0 : fixEventsValue as number;
    const resolved = resolvedValue === undefined ? 0 : resolvedValue as number;
    const unresolved = unresolvedValue === undefined ? 0 : unresolvedValue as number;
    const confirmedFixes = confirmedFixesValue === undefined ? fixEvents : confirmedFixesValue as number;
    const possibleFixes = possibleFixesValue === undefined ? 0 : possibleFixesValue as number;
    const triples = triplesValue === undefined ? 0 : triplesValue as number;
    const notes = notesValue === undefined ? 0 : notesValue as number;
    const base = saturatedAdd(failures, triples, notes);
    const lowerBound = saturatedAdd(base, Math.max(fixEvents, possibleFixes));
    const upperBound = saturatedAdd(base, fixEvents, possibleFixes);
    const suppliedTotal = totalValue === undefined ? undefined : totalValue as number;
    const suppliedFeasible = suppliedTotal !== undefined
      && suppliedTotal >= lowerBound && suppliedTotal <= upperBound;
    const exact = (canonical && suppliedTotal !== undefined) || suppliedFeasible || lowerBound === upperBound;
    // Keep legacy `total` useful as the conservative upper bound while the
    // explicit exactness/range fields tell callers that overlapping fix
    // buckets prevent treating it as an exact record count.
    const total = (canonical && suppliedTotal !== undefined) || suppliedFeasible
      ? suppliedTotal as number
      : upperBound;
    return {
      valid: true,
      value: {
        failures, fixEvents, resolved, unresolved, confirmedFixes, possibleFixes, triples, notes, total,
        ...(exact ? {} : { totalExact: false, totalLowerBound: lowerBound, totalUpperBound: upperBound }),
      },
    };
  } catch {
    return { value: emptyStats(), valid: false };
  }
}

function unknownMemoryCoverage(): MemoryCoverage {
  // Conservative explicit unknown: the marker is a lower bound, not an
  // estimate of how many records were omitted.
  return Object.freeze({
    version: 1 as const,
    scanned: 0,
    skipped: 0,
    truncated: 1,
    bytesScanned: 0,
    bytesTotal: 0,
    complete: false,
    reason: "read-race" as const,
  });
}

function memoryCoverage(
  _memory: MemoryQueries,
  forceUnknown = false,
  coverageReader?: () => unknown,
): MemoryCoverage | undefined {
  if (forceUnknown) return unknownMemoryCoverage();
  try {
    const supplied: unknown = coverageReader === undefined ? undefined : coverageReader();
    if (supplied === undefined) return undefined;
    if (typeof supplied !== "object" || supplied === null || Array.isArray(supplied)) return unknownMemoryCoverage();
    const value = supplied as Record<string, unknown>;
    const version = value.version;
    const scanned = value.scanned;
    const skipped = value.skipped;
    const truncated = value.truncated;
    const bytesScanned = value.bytesScanned;
    const bytesTotal = value.bytesTotal;
    const complete = value.complete;
    const reason = value.reason;
    const window = value.window;
    const startOffset = value.startOffset;
    const oldestTs = value.oldestTs;
    if (version !== 1 || !isSafeNonNegativeInteger(scanned) ||
        !isSafeNonNegativeInteger(skipped) || !isSafeNonNegativeInteger(truncated) ||
        !isSafeNonNegativeInteger(bytesScanned) || !isSafeNonNegativeInteger(bytesTotal) ||
        typeof complete !== "boolean" ||
        (reason !== undefined && reason !== "file-size-cap" && reason !== "record-cap" && reason !== "read-race") ||
        (window !== undefined && window !== "tail")) return unknownMemoryCoverage();
    if (window === "tail" && (
      complete === true ||
      startOffset === undefined ||
      (reason !== "record-cap" && reason !== "file-size-cap") ||
      truncated !== 1
    )) return unknownMemoryCoverage();
    if (window !== "tail" && (startOffset !== undefined || oldestTs !== undefined)) return unknownMemoryCoverage();
    if (startOffset !== undefined && (!isSafeNonNegativeInteger(startOffset) || startOffset > bytesTotal)) return unknownMemoryCoverage();
    if (oldestTs !== undefined && !isSafeNonNegativeInteger(oldestTs)) return unknownMemoryCoverage();
    // `scanned` and `skipped` are independent evidence counters: a provider
    // may count only valid records as scanned while reporting corrupt lines
    // separately. Do not reject a legitimate 0-valid/10-skipped snapshot.
    if (bytesScanned > bytesTotal) return unknownMemoryCoverage();
    if (complete === true && (bytesScanned !== bytesTotal || skipped > 0 || truncated > 0 || reason !== undefined)) return unknownMemoryCoverage();
    if (reason === "read-race" && (complete === true || truncated === 0)) return unknownMemoryCoverage();
    if (reason === "file-size-cap" && (complete === true || truncated === 0 || bytesTotal <= MAX_MEMORY_FILE_BYTES)) return unknownMemoryCoverage();
    if (reason === "record-cap" && (complete === true || truncated === 0 || scanned < maxSupportedMemoryRecords())) return unknownMemoryCoverage();
    return Object.freeze({
      version: 1 as const,
      scanned, skipped, truncated, bytesScanned, bytesTotal, complete,
      ...(reason === undefined ? {} : { reason }),
      ...(window === undefined ? {} : { window }),
      ...(startOffset === undefined ? {} : { startOffset }),
      ...(oldestTs === undefined ? {} : { oldestTs }),
    });
  } catch {
    return unknownMemoryCoverage();
  }
}

function memoryScanIncomplete(coverage: MemoryCoverage): boolean {
  return !coverage.complete || coverage.skipped > 0 || coverage.truncated > 0;
}

function memoryCoveragePayload(coverage: MemoryCoverage | undefined): Record<string, unknown> {
  if (coverage === undefined) return {};
  return {
    coverage,
    memoryCoverage: coverage,
    memoryVersion: coverage.version,
    memoryCoverageIncomplete: memoryScanIncomplete(coverage),
  };
}

const MCP_AI_STATUSES = Object.freeze([
  "used", "disabled", "unavailable", "model_missing", "timeout", "cancelled",
  "invalid_output", "low_confidence", "busy", "no_hits",
] as const);
const MCP_AI_ACTS = Object.freeze(["known_fix", "unresolved", "ambiguous"] as const);

/** Read custom AI output once into bounded plain data before any merge/cap. */
function snapshotRecallAiOutcome(value: unknown): RecallAiOutcome | undefined {
  try {
    if (typeof value !== "object" || value === null || Array.isArray(value)) return undefined;
    const source = value as Record<string, unknown>;
    const aiStatus = source.aiStatus;
    if (typeof aiStatus !== "string" || !MCP_AI_STATUSES.includes(aiStatus as typeof MCP_AI_STATUSES[number])) return undefined;
    const rankedValue = source.rankedCandidateIds;
    if (!Array.isArray(rankedValue)) return undefined;
    const rankedLength = rankedValue.length;
    if (!Number.isSafeInteger(rankedLength) || rankedLength > 5) return undefined;
    const rankedCandidateIds: string[] = [];
    for (let index = 0; index < rankedLength; index += 1) {
      const id = rankedValue[index];
      if (typeof id !== "string" || id.length > MAX_FIELD_BYTES * 2 || Buffer.byteLength(id, "utf8") > MAX_FIELD_BYTES * 2) return undefined;
      rankedCandidateIds.push(id);
    }

    const act = source.act;
    if (act !== undefined && (typeof act !== "string" || !MCP_AI_ACTS.includes(act as typeof MCP_AI_ACTS[number]))) return undefined;

    const evidenceValue = source.evidenceRefs;
    let evidenceRefs: string[] | undefined;
    if (evidenceValue !== undefined) {
      if (!Array.isArray(evidenceValue)) return undefined;
      const evidenceLength = evidenceValue.length;
      if (!Number.isSafeInteger(evidenceLength) || evidenceLength > 10) return undefined;
      evidenceRefs = [];
      for (let index = 0; index < evidenceLength; index += 1) {
        const ref = evidenceValue[index];
        if (typeof ref !== "string" || ref.length > MAX_FIELD_BYTES * 2 || Buffer.byteLength(ref, "utf8") > MAX_FIELD_BYTES * 2) return undefined;
        evidenceRefs.push(ref);
      }
    }

    const confidence = source.confidence;
    if (confidence !== undefined && (typeof confidence !== "number" || !Number.isFinite(confidence) || confidence < 0 || confidence > 1)) return undefined;

    const explanation = source.explanation;
    if (explanation !== undefined) {
      if (typeof explanation !== "string" || explanation.length > 600 || Buffer.byteLength(explanation, "utf8") > MAX_FIELD_BYTES) return undefined;
      let codePoints = 0;
      for (const character of explanation) {
        void character;
        codePoints += 1;
        if (codePoints > 300) return undefined;
      }
    }
    return {
      aiStatus: aiStatus as RecallAiOutcome["aiStatus"],
      rankedCandidateIds,
      ...(act === undefined ? {} : { act: act as RecallAiOutcome["act"] }),
      ...(evidenceRefs === undefined ? {} : { evidenceRefs }),
      ...(confidence === undefined ? {} : { confidence }),
      ...(explanation === undefined ? {} : { explanation }),
    };
  } catch {
    return undefined;
  }
}

async function runAi<T>(operation: () => Promise<T>): Promise<T> {
  try {
    return await operation();
  } catch (error) {
    // Storage/transport failures retain the existing safe-error wire shape;
    // an ordinary provider exception is a bounded AI fallback instead of an
    // uncaught JSON-RPC Internal Error.
    if (hasOperationalCode(error) || error instanceof ToolExecutionError) {
      throw new ToolExecutionError("ai_unavailable", "AI unavailable");
    }
    throw new ToolExecutionError("ai_fallback", "AI unavailable");
  }
}

function mergeAi(
  payload: object,
  ai: RecallAiOutcome | undefined,
  aiCandidateIds: readonly string[],
): Record<string, unknown> {
  const source = payload as Record<string, unknown>;
  const items = Array.isArray(source.items) ? source.items.filter(isItem) : [];
  const itemIds = items.map((item) => item.candidateId);
  if (ai === undefined) {
    return { ...source, aiStatus: "invalid_output", items, rankedCandidateIds: itemIds, truncated: true };
  }
  const rankedValid = validRankedCandidateIds(ai.rankedCandidateIds, aiCandidateIds);
  const evidenceValid = ai.evidenceRefs === undefined || validEvidenceRefs(ai.evidenceRefs, items, aiCandidateIds);
  if (ai.aiStatus === "used" && (!rankedValid || !evidenceValid)) {
    return {
      ...source,
      aiStatus: "invalid_output",
      items,
      rankedCandidateIds: itemIds,
    };
  }

  const useAiOrder = ai.aiStatus === "used";
  const ranked = useAiOrder
    ? ai.rankedCandidateIds.filter((id) => itemIds.includes(id) && aiCandidateIds.includes(id))
    : [];
  for (const id of itemIds) if (!ranked.includes(id)) ranked.push(id);
  const reorderedItems = useAiOrder
    ? ranked.map((id) => items.find((item) => item.candidateId === id)!).filter(isItem)
    : items;
  const safeAi: Record<string, unknown> = { aiStatus: ai.aiStatus };
  if (ai.act !== undefined) safeAi.act = ai.act;
  if (ai.confidence !== undefined) safeAi.confidence = ai.confidence;
  if (ai.explanation !== undefined) safeAi.explanation = ai.explanation;
  const evidenceRefs = ai.evidenceRefs?.filter((ref, index, refs) =>
    refs.indexOf(ref) === index && validEvidenceRefs([ref], items, aiCandidateIds),
  );
  return {
    ...source,
    ...safeAi,
    items: reorderedItems,
    rankedCandidateIds: ranked,
    ...(evidenceRefs === undefined ? {} : { evidenceRefs }),
  };
}

/**
 * Keep only candidates that survive the same final envelope cap used for the
 * returned ToolCallResult. The synthetic used outcome ranks each trial first,
 * so a retained candidate cannot be popped by a smaller real outcome.
 */
interface RetainedAiHit { hit: RecallHit; candidateId: string }

function retainAiHitsForEnvelope(
  payload: object,
  hits: readonly RecallHit[],
  sourceCandidateIds: readonly string[],
): readonly RetainedAiHit[] {
  const source = payload as Record<string, unknown>;
  const items = Array.isArray(source.items) ? source.items.filter(isItem) : [];
  const candidateIds = validateRecallCandidateIds(sourceCandidateIds, hits.length);
  if (candidateIds === undefined || candidateIds.some((id) => !items.some((item) => item.candidateId === id))) return [];
  const candidates = hits.map((hit, index) => ({ hit, candidateId: candidateIds[index]! })).slice(0, 5);
  const retained: RetainedAiHit[] = [];
  for (const candidate of candidates) {
    const trial = [...retained, candidate];
    const trialIds = trial.map((item) => item.candidateId);
    const evidenceRefs: string[] = [];
    for (const candidateId of trialIds) {
      const item = items.find((entry) => entry.candidateId === candidateId);
      if (item === undefined || evidenceRefs.length >= 10) continue;
      evidenceRefs.push(`${candidateId}.failure`);
      if ((item as { hasFix?: unknown }).hasFix === true && evidenceRefs.length < 10) {
        evidenceRefs.push(`${candidateId}.fix`);
      }
    }
    const worstOutcome: RecallAiOutcome = {
      aiStatus: "used",
      act: "unresolved",
      confidence: 2.2250738585072014e-308,
      explanation: "\u0000".repeat(300),
      rankedCandidateIds: trialIds,
      evidenceRefs,
    };
    try {
      const result = cappedResult(mergeAi(payload, worstOutcome, trialIds));
      const resultIds = Array.isArray(result.structuredContent.items)
        ? result.structuredContent.items.filter(isItem).map((item) => item.candidateId)
        : [];
      if (trialIds.every((id) => resultIds.includes(id))) retained.push(candidate);
    } catch {
      // A candidate that cannot fit is omitted from the bounded AI request.
    }
  }
  return retained;
}

function deterministicAiFallback(payload: object, aiStatus: "unavailable" | "invalid_output"): Record<string, unknown> {
  const source = payload as Record<string, unknown>;
  const items = Array.isArray(source.items) ? source.items.filter(isItem) : [];
  return { ...source, aiStatus, items, rankedCandidateIds: items.map((item) => item.candidateId), truncated: true };
}

function attemptCardsFor(injected?: (cwd: string) => CardJoin): (cwd: string) => CardJoin {
  let loader = injected;
  if (loader === undefined) {
    try {
      const home = resolveRockyPaths().home;
      loader = makeCardsFor({ home, toolText: toolTextAllowed(home) });
    } catch {
      return () => ({ cards: [], complete: false });
    }
  }
  return (cwd: string): CardJoin => {
    try {
      const loaded = loader(cwd);
      return Array.isArray(loaded?.cards) ? loaded : { cards: [], complete: false };
    } catch {
      return { cards: [], complete: false };
    }
  };
}

function makeRootForCwd(): (cwd: string) => string | undefined {
  const cache = new Map<string, string | undefined>();
  return (cwd: string): string | undefined => {
    if (cache.has(cwd)) return cache.get(cwd);
    let root: string | undefined;
    try {
      root = resolveGitRootForCwd(cwd, existsSync);
    } catch {
      root = undefined;
    }
    cache.set(cwd, root);
    return root;
  };
}

function sliceEntryAttempts(
  entries: readonly ProblemEntry[],
  maxAttempts: number,
): { sliced: ProblemEntry[]; omittedByEntry: number[] } {
  const keepCount = Number.isSafeInteger(maxAttempts) && maxAttempts >= 0
    ? maxAttempts
    : Math.max(0, Math.floor(Number.isFinite(maxAttempts) ? maxAttempts : 0));
  const omittedByEntry: number[] = [];
  const sliced = entries.map((entry) => {
    const start = Math.max(0, entry.attempts.length - keepCount);
    omittedByEntry.push(start);
    return start === 0 ? entry : { ...entry, attempts: entry.attempts.slice(start) };
  });
  return { sliced, omittedByEntry };
}

interface StatsFlightResult {
  stats: Record<string, unknown>;
  coverage: MemoryCoverage | undefined;
  error?: unknown;
}

export function createToolRegistry(options: CreateToolRegistryOptions): McpToolRegistry {
  const listeningToolsEnabled = options.listeningToolsEnabled ?? true;
  const aiToolsEnabled = options.aiToolsEnabled ?? true;
  const allDefinitions = descriptors(options.exposure);
  const enabledDefinitions = allDefinitions.filter(({ name }) => {
    if (!options.writeToolsEnabled && MCP_WRITE_TOOL_NAMES.some((writeName) => writeName === name)) return false;
    if (!listeningToolsEnabled && MCP_LISTENING_TOOL_NAMES.some((listeningName) => listeningName === name)) return false;
    if (!aiToolsEnabled && MCP_AI_TOOL_NAMES.some((aiName) => aiName === name)) return false;
    return true;
  });
  const definitions = freezeDeep(options.writeToolsEnabled && options.proposeRuleEnabled === true
    ? [...enabledDefinitions, options.proposeRuleBroker?.proposeBatch ? BATCH_DEFINITION : PROPOSE_RULE_DEFINITION]
    : enabledDefinitions);
  // Snapshot optional provider method once. Clean legacy queries without a
  // witness omit coverage; any forced-failure path emits explicit unknown.
  let coverageReader: (() => unknown) | undefined;
  try {
    const coverageMethod = options.memory.coverage;
    if (coverageMethod === undefined) {
      coverageReader = undefined;
    } else if (typeof coverageMethod === "function") {
      coverageReader = () => coverageMethod.call(options.memory);
    } else {
      coverageReader = () => { throw new Error("invalid coverage provider"); };
    }
  } catch {
    coverageReader = () => { throw new Error("coverage provider unavailable"); };
  }
  // Sanitized ID handles: sha256 handles are computed statelessly during
  // projection and committed to the bounded registry only for hits that
  // survive the response cap.  Registering during projection would let a
  // hostile provider evict the handles of returned items with dropped ones,
  // breaking the documented search-then-fetch_record flow.
  const knowledgeHandles = new Map<string, { raw: string; bytes: number }>();
  let knowledgeHandleBytes = 0;
  const maxKnowledgeHandles = 8192;
  const maxKnowledgeHandleBytes = 4 * 1024 * 1024;
  const maxKnowledgeHandleRawBytes = 1024;
  const maxPendingHandleEntries = 20_000;
  const maxPendingHandleBytes = 8 * 1024 * 1024;
  // MCP stats inputs have no clock override, so one active flight can serve
  // every cwd-specific pure projection. Settlement discards it; later calls
  // revalidate the durable content witness.
  let durableSnapshotFlight: Promise<DurableMemorySnapshot | undefined> | undefined;
  const readStatsSnapshot = (input: StatsQuery, canonicalMemory: boolean): StatsFlightResult => {
    const readState: SafeMemoryReadState = { failed: false };
    try {
      const rawStats = safeReadMemory<unknown>(() => options.memory.stats(input), {}, canonicalMemory, readState);
      const snapshot = safeMemoryStats(rawStats, canonicalMemory);
      if (!snapshot.valid) readState.failed = true;
      return { stats: snapshot.value, coverage: memoryCoverage(options.memory, readState.failed, coverageReader) };
    } catch (error) {
      return {
        stats: emptyStats(),
        coverage: memoryCoverage(options.memory, true, coverageReader),
        error,
      };
    }
  };
  const statsFromDurableSnapshot = (
    snapshot: DurableMemorySnapshot | undefined,
    input: StatsQuery,
    canonicalMemory = true,
  ): StatsFlightResult => {
    if (snapshot === undefined) {
      return { stats: {}, coverage: unknownMemoryCoverage(), error: new ToolExecutionError("memory_unavailable", "memory unavailable") };
    }
    // CLI-only breakdowns (byKind, rationaleByFidelity, guard counters and
    // per-rule metadata) stay out of MCP: project through the same v0.5
    // allowlist as the safe path so a new CLI counter cannot widen the wire
    // shape by accident.
    const projected = safeMemoryStats(queryStats(snapshot.records, input), canonicalMemory);
    return { stats: projected.value, coverage: snapshot.coverage };
  };
  const readStatsFlight = (input: StatsQuery, canonicalMemory: boolean): Promise<StatsFlightResult> => {
    if (!hasDurableMemoryQueries(options.memory)) return Promise.resolve(readStatsSnapshot(input, canonicalMemory));
    const current = durableSnapshotFlight;
    if (current !== undefined) {
      return current.then((snapshot) => statsFromDurableSnapshot(snapshot, input, canonicalMemory));
    }
    let flight: Promise<DurableMemorySnapshot | undefined>;
    flight = Promise.resolve().then(() => loadDurableMemorySnapshot(options.memory)).finally(() => {
      if (durableSnapshotFlight === flight) durableSnapshotFlight = undefined;
    });
    durableSnapshotFlight = flight;
    return flight.then((snapshot) => statsFromDurableSnapshot(snapshot, input, canonicalMemory));
  };
  // One shared allowlist with the privacy layer prevents silent drift.
  const safeDirectKnowledgeId = safeOpaqueIdentifier;
  const createPendingKnowledgeIdProjector = (): {
    projector: (value: string) => string | undefined;
    pending: Map<string, { raw: string; bytes: number }>;
  } => {
    const pending = new Map<string, { raw: string; bytes: number }>();
    let pendingBytes = 0;
    const projector = (value: string): string | undefined => {
      if (options.exposure !== "sanitized" || safeDirectKnowledgeId(value)) return undefined;
      const rawBytes = Buffer.byteLength(value, "utf8");
      if (rawBytes > maxKnowledgeHandleRawBytes) return undefined;
      // Hash lossless UTF-16LE code units so distinct strings containing lone
      // surrogates never collapse to the same U+FFFD UTF-8 byte sequence.
      const handle = `rk-h-${createHash("sha256").update(Buffer.from(value, "utf16le")).digest("hex")}`;
      if (pending.has(handle)) return handle;
      const bytes = rawBytes + Buffer.byteLength(handle, "utf8");
      if (pending.size >= maxPendingHandleEntries || pendingBytes + bytes > maxPendingHandleBytes) return undefined;
      pending.set(handle, { raw: value, bytes });
      pendingBytes += bytes;
      return handle;
    };
    return { projector, pending };
  };
  const commitKnowledgeHandles = (
    itemIds: readonly string[],
    pending: ReadonlyMap<string, { raw: string; bytes: number }>,
  ): void => {
    const current = new Set(itemIds.filter((id) => pending.has(id)));
    for (const handle of current) {
      const entry = pending.get(handle)!;
      if (knowledgeHandles.has(handle)) continue;
      let admissible = true;
      while (knowledgeHandles.size >= maxKnowledgeHandles || knowledgeHandleBytes + entry.bytes > maxKnowledgeHandleBytes) {
        // Evict the oldest handles first, but never one returned by this call.
        let evicted = false;
        for (const oldest of knowledgeHandles.keys()) {
          if (current.has(oldest)) continue;
          const old = knowledgeHandles.get(oldest)!;
          knowledgeHandles.delete(oldest);
          knowledgeHandleBytes -= old.bytes;
          evicted = true;
          break;
        }
        if (!evicted) {
          admissible = false;
          break;
        }
      }
      if (!admissible) break;
      knowledgeHandles.set(handle, entry);
      knowledgeHandleBytes += entry.bytes;
    }
  };
  let sessionRecordedProposals = 0;
  let sessionInFlightProposals = 0;
  const KNOWLEDGE_HANDLE_PATTERN = /^rk-h-[0-9a-f]{64}$/u;
  const resolveKnowledgeId = (value: string): string | undefined => {
    const entry = knowledgeHandles.get(value);
    if (entry !== undefined) return entry.raw;
    // Reserve the opaque handle namespace so evicted/unknown handles never
    // fall through to raw record IDs.
    if (KNOWLEDGE_HANDLE_PATTERN.test(value)) return undefined;
    return value;
  };
  return {
    list: () => definitions,
    async call(name, args, signal, context) {
      if (!definitions.some((definition) => definition.name === name)) throw new McpInvalidParamsError("unknown tool");
      if (name === "note_expectation") {
        const input = parseExpectationArgs(args);
        const reply = await options.expectationBroker?.note({ ...input, agent: expectationAgent(context?.clientName) }, signal)
          ?? { recorded: false, reason: "broker_failed", linkedFailure: false };
        const { recorded, id, reason, linkedFailure } = reply;
        return buildResult({
          recorded,
          ...(id === undefined ? {} : {
            id: options.exposure === "sanitized" ? projectOpaqueId(id, "id", { fields: [] }, true) : id,
          }),
          ...(reason === undefined ? {} : { reason }),
          linkedFailure,
          notice: EXPECTATION_NOTICE,
        });
      }
      if (name === "propose_rule") {
        const batch = typeof args==="object" && args!==null && "rules" in args;
        const rules = batch ? args.rules : [args];
        if (!isBoundedArray(rules) || (batch && (!options.proposeRuleBroker?.proposeBatch || Object.keys(args).length!==1))) {
          throw new McpInvalidParamsError("invalid params","provide one to three rules");
        }
        const inputs = rules.map(parseProposeRuleArgs);
        const placesLeft = MAX_PROPOSALS_PER_MCP_SESSION - sessionRecordedProposals - sessionInFlightProposals;
        if (inputs.length > placesLeft) {
          return buildResult({
            recorded: false,
            reason: "rate_limited",
            detail: placesLeft <= 0
              ? `session proposal budget reached (max ${MAX_PROPOSALS_PER_MCP_SESSION} per session)`
              : `only ${placesLeft} of ${MAX_PROPOSALS_PER_MCP_SESSION} session proposals left; send fewer rules`,
          });
        }
        sessionInFlightProposals += inputs.length;
        try {
          const broker=options.proposeRuleBroker;
          const outcome = (batch ? await broker?.proposeBatch?.(inputs,signal) : await broker?.propose(inputs[0]!,signal))
            ?? {recorded:false as const,reason:"broker_failed"};
          const opaque = (id: string, path: string): string =>
            options.exposure === "sanitized" ? projectOpaqueId(id, path, { fields: [] }, true) : id;
          const project=(reply:import("./expectation-broker.js").ProposeRuleBrokerResult, idx?: number)=>{
            if (reply.recorded) sessionRecordedProposals++;
            const indexField = batch ? { index: reply.index ?? idx } : {};
            return reply.recorded
            ? {
              ...indexField,
              recorded: true,
              id: opaque(reply.id, "id"),
              files: reply.files,
              citations: reply.citations,
              ...(reply.tier === undefined ? {} : { tier: reply.tier }),
              ...(reply.testAnchored === undefined ? {} : { testAnchored: reply.testAnchored }),
              ...(reply.exclusiveWarning === true ? { exclusiveWarning: true as const } : {}),
            }
            : {
              ...indexField,
              recorded: false,
              reason: reply.reason,
              ...(reply.detail === undefined ? {} : { detail: reply.detail }),
              ...(reply.existingId === undefined ? {} : { existingId: opaque(reply.existingId, "existingId") }),
            };
          };
          if (!Array.isArray(outcome)) return buildResult(project(outcome));
          const results=outcome.map((item, idx) => project(item, idx));
          return buildResult(results.length===inputs.length ? {results} : {recorded:false,reason:"partial_io",results});
        } finally {
          sessionInFlightProposals -= inputs.length;
        }
      }
      let pairedCoverage: MemoryCoverage | undefined;
      try {
        const canonicalMemory = hasCanonicalMemoryQueries(options.memory);
        switch (name) {
          case "recall": {
            const input = parseRecallArgs(args, options.exposure);
            if (hasDurableMemoryQueries(options.memory)) {
              const readState: SafeMemoryReadState = { failed: false };
              const snapshot = safeReadMemory<DurableMemorySnapshot | undefined>(
                () => loadDurableMemorySnapshotOrThrow(options.memory, input.now),
                undefined,
                canonicalMemory,
                readState,
              );
              if (snapshot === undefined) {
                const coverage = memoryCoverage(options.memory, true, coverageReader);
                pairedCoverage = coverage;
                return safeProjection(
                  () => cappedResult({ exposure: options.exposure, items: [], truncated: true, ...memoryCoveragePayload(coverage) }),
                  cappedResult({ exposure: options.exposure, items: [], truncated: true, ...memoryCoveragePayload(coverage) }),
                );
              }
              const hits = safeReadMemory(
                () => queryRecall(snapshot.records, input),
                [],
                canonicalMemory,
                readState,
              );
              const coverage = readState.failed
                ? memoryCoverage(options.memory, true, coverageReader)
                : snapshot.coverage;
              pairedCoverage = coverage;
              const projected = safeProjection(
                () => projectRecallHits(hits, options.exposure),
                { exposure: options.exposure, items: [], truncated: true },
              );
              let finalProjected = projected;
              if (!readState.failed && projected.items.length > 0) {
                const summarizeProblems = options.buildProblems ?? buildProblems;
                const summarized = safeProjection<readonly ProjectedRecallHit[] | undefined>(
                  () => summarizeRecallItems(projected.items, hits, snapshot.records, snapshot.coverage, input.now ?? Date.now(), summarizeProblems),
                  undefined,
                );
                if (summarized === undefined) {
                  finalProjected = { ...projected, truncated: true };
                } else {
                  finalProjected = { ...projected, items: summarized };
                }
              }
              const enriched = {
                ...finalProjected,
                ...memoryCoveragePayload(coverage),
                ...(readState.failed ? { truncated: true } : {}),
              };
              return safeProjection(
                () => cappedResult(enriched),
                cappedResult({ exposure: options.exposure, items: [], truncated: true, ...memoryCoveragePayload(coverage) }),
              );
            }
            const readState: SafeMemoryReadState = { failed: false };
            const hits = safeReadMemory(() => options.memory.recall(input), [], canonicalMemory, readState);
            const coverage = memoryCoverage(options.memory, readState.failed, coverageReader);
            pairedCoverage = coverage;
            const projected = safeProjection(
              () => projectRecallHits(hits, options.exposure),
              { exposure: options.exposure, items: [], truncated: true, ...memoryCoveragePayload(coverage) },
            );
            const enriched = {
              ...projected,
              ...memoryCoveragePayload(coverage),
              ...(readState.failed ? { truncated: true } : {}),
            };
            return safeProjection(
              () => cappedResult(enriched),
              cappedResult({ exposure: options.exposure, items: [], truncated: true, ...memoryCoveragePayload(coverage) }),
            );
          }
          case "attempt_history": {
            const input = parseAttemptHistoryArgs(args, options.exposure);
            const now = Date.now();
            const snapshot = hasDurableMemoryQueries(options.memory)
              ? loadDurableMemorySnapshot(options.memory, now)
              : undefined;
            if (snapshot === undefined) {
              const coverage = memoryCoverage(options.memory, true, coverageReader);
              pairedCoverage = coverage;
              const emptyPayload: Record<string, unknown> = {
                exposure: options.exposure,
                entries: [],
                notice: ATTEMPT_HISTORY_NOTICE,
                ...memoryCoveragePayload(coverage),
              };
              return safeProjection(
                () => cappedAttemptHistoryResult(emptyPayload, []),
                buildResult({ ...emptyPayload, truncated: true }),
              );
            }
            const coverage = snapshot.coverage;
            pairedCoverage = coverage;
            const fallbackPayload = {
              exposure: options.exposure,
              entries: [],
              notice: ATTEMPT_HISTORY_NOTICE,
              truncated: true,
              ...memoryCoveragePayload(coverage),
            };
            return safeProjection(() => {
              const selection = selectProblemEntries(snapshot.records, coverage, {
                now,
                cwd: input.cwd ?? process.cwd(),
                query: input.fingerprint ?? input.query,
                allDirs: input.cwd === undefined,
                limit: input.limit,
              });
              const { sliced, omittedByEntry } = sliceEntryAttempts(selection.entries, input.attempts);
              let joinedEntries = sliced;
              try {
                joinedEntries = joinAttemptCards(
                  sliced,
                  snapshot.records,
                  attemptCardsFor(options.cardsFor),
                  { platform: process.platform },
                ).entries;
              } catch {
                joinedEntries = sliced;
              }
              const truncation: Truncation = { fields: [] };
              const entries = projectProblemEntries(
                joinedEntries,
                options.exposure,
                input.attempts,
                truncation,
                makeRootForCwd(),
              ).map((entry, index) => ({
                ...entry,
                attemptsOmitted: entry.attemptsOmitted + (omittedByEntry[index] ?? 0),
              }));
              const payload: Record<string, unknown> = {
                exposure: options.exposure,
                entries,
                notice: ATTEMPT_HISTORY_NOTICE,
                ...memoryCoveragePayload(coverage),
              };
              return cappedAttemptHistoryResult(payload, entries);
            }, buildResult(fallbackPayload));
          }
          case "recent_failures": {
            const input = parseRecentArgs(args, options.exposure);
            const readState: SafeMemoryReadState = { failed: false };
            const hits = safeReadMemory(() => options.memory.recentFailures(input), [], canonicalMemory, readState);
            const coverage = memoryCoverage(options.memory, readState.failed, coverageReader);
            pairedCoverage = coverage;
            const projected = safeProjection(
              () => projectRecentFailures(hits, options.exposure),
              { exposure: options.exposure, items: [], truncated: true, ...memoryCoveragePayload(coverage) },
            );
            const enriched = {
              ...projected,
              ...memoryCoveragePayload(coverage),
              ...(readState.failed ? { truncated: true } : {}),
            };
            return safeProjection(
              () => cappedResult(enriched),
              cappedResult({ exposure: options.exposure, items: [], truncated: true, ...memoryCoveragePayload(coverage) }),
            );
          }
          case "stats": {
            const input = parseStatsArgs(args, options.exposure);
            const flight = await readStatsFlight(input, canonicalMemory);
            const coverage = flight.coverage;
            pairedCoverage = coverage;
            if (flight.error !== undefined) throw flight.error;
            const result = {
              exposure: options.exposure,
              ...flight.stats,
              ...memoryCoveragePayload(coverage),
            };
            return safeProjection(() => cappedResult(result), cappedResult({
              exposure: options.exposure,
              ...emptyStats(),
              ...memoryCoveragePayload(coverage),
            }));
          }
          case "search_knowledge": {
            const parsed = parseKnowledgeArgs(args);
            const readState: SafeMemoryReadState = { failed: false };
            if (parsed.mode === "overview") {
              const now = Date.now();
              const snapshot = safeReadMemory<DurableMemorySnapshot | undefined>(
                () => loadDurableMemorySnapshotOrThrow(options.memory, now),
                undefined,
                canonicalMemory,
                readState,
              );
              const overviewState: SafeMemoryReadState = { failed: false };
              const overview = snapshot === undefined
                ? undefined
                : safeReadMemory<RepoOverviewResult | undefined>(
                  () => discoverRepoOverview(snapshot.records, process.cwd(), now),
                  undefined,
                  false,
                  overviewState,
                );
              const overviewFailed = readState.failed || overviewState.failed;
              const coverage = snapshot !== undefined && !readState.failed
                ? snapshot.coverage
                : memoryCoverage(options.memory, readState.failed, coverageReader);
              pairedCoverage = coverage;
              if (overview === undefined) {
                const unavailable = {
                  exposure: options.exposure,
                  mode: "overview" as const,
                  repoIndex: [] as unknown[],
                  truncated: true,
                  ...memoryCoveragePayload(coverage),
                };
                return safeProjection(
                  () => cappedResult(unavailable, false, ["repoIndex"], OVERVIEW_MAX_TEXT_BYTES),
                  cappedResult(unavailable, false, ["repoIndex"]),
                );
              }
              const { projector, pending } = createPendingKnowledgeIdProjector();
              const repoIdx = safeProjection(
                () => projectRepoIndex(overview.repoIndex, options.exposure, projector),
                { repoIndex: [], truncated: true },
              );
              const scanComplete = !overviewFailed
                && !overview.candidatesTruncated
                && coverage !== undefined
                && !memoryScanIncomplete(coverage);
              const staleGuidance = overview.hiddenStale > 0
                && overview.activeRules === 0
                && repoIdx.repoIndex.length === 0
                && !repoIdx.truncated
                && scanComplete
                && overview.repoFailures === 0
                && overview.repoTriples === 0
                && overview.unscopedRationales === 0
                ? STALE_GUIDANCE
                : undefined;
              const counts = {
                activeRules: overview.activeRules,
                failures: overview.repoFailures,
                triples: overview.repoTriples,
                ...(overview.candidatesTruncated
                  ? { evaluatedCandidates: overview.evaluatedCandidates, totalCandidates: overview.totalCandidates }
                  : {}),
              };
              const enriched = {
                exposure: options.exposure,
                mode: "overview" as const,
                repoIndex: repoIdx.repoIndex,
                counts,
                ...(overview.hiddenStale > 0 ? { hiddenStale: overview.hiddenStale } : {}),
                ...(staleGuidance === undefined ? {} : { staleGuidance }),
                truncated: repoIdx.truncated || overview.rulesTruncated || overviewFailed,
                ...memoryCoveragePayload(coverage),
              };
              const fallbackPayload = {
                exposure: options.exposure,
                mode: "overview" as const,
                repoIndex: [] as unknown[],
                counts,
                ...(overview.hiddenStale > 0 ? { hiddenStale: overview.hiddenStale } : {}),
                ...(staleGuidance === undefined ? {} : { staleGuidance }),
                truncated: true,
                ...memoryCoveragePayload(coverage),
              };
              const result = safeProjection(
                () => cappedOverview(enriched, overview.ownerRules, overview.ownerRulesListed),
                cappedOverview(fallbackPayload, overview.ownerRules, overview.ownerRulesListed),
              );
              safeProjection(() => {
                const entries = (result.structuredContent as { repoIndex?: unknown[] } | undefined)?.repoIndex;
                const returnedIds = Array.isArray(entries)
                  ? entries.map((entry) => (typeof entry === "object" && entry !== null && typeof (entry as { id?: unknown }).id === "string"
                    ? (entry as { id: string }).id
                    : ""))
                  : [];
                commitKnowledgeHandles(returnedIds, pending);
              }, undefined);
              return result;
            }
            const input = parsed.query;
            // The durable reader ranks with derived standing; a custom provider has no anchors to read and keeps its own order.
            const found = safeReadMemory(() => {
              const snapshot = loadDurableMemorySnapshotOrThrow(options.memory);
              return snapshot === undefined
                ? { hits: options.memory.searchKnowledge(input), hiddenStale: 0 }
                : searchKnowledgeWithStanding(snapshot.records, { ...input, cwd: process.cwd() });
            }, { hits: [] as KnowledgeSearchHit[], hiddenStale: 0 }, canonicalMemory, readState);
            const hits = found.hits;
            const hiddenStale = input.includeAll === true ? 0 : found.hiddenStale;
            const coverage = memoryCoverage(options.memory, readState.failed, coverageReader);
            pairedCoverage = coverage;
            const { projector, pending } = createPendingKnowledgeIdProjector();
            const projected = safeProjection(
              () => projectKnowledgeHits(hits, options.exposure, projector),
              { exposure: options.exposure, items: [], truncated: true, ...memoryCoveragePayload(coverage) },
            );
            const staleGuidance = hiddenStale > 0
              && projected.items.length === 0
              && !readState.failed
              && coverage !== undefined
              && !memoryScanIncomplete(coverage)
              ? STALE_GUIDANCE
              : undefined;
            const enriched = {
              ...projected,
              ...(options.exposure === "sanitized" && hasDurableMemoryQueries(options.memory)
                ? { items: projected.items.map(item => {
                    if (item.kind !== "rationale" || item.truncatedFields.length) return item;
                    const { truncatedFields, ...intact } = item;
                    return intact;
                  }) }
                : {}),
              ...(hiddenStale > 0 ? { hiddenStale } : {}),
              ...(staleGuidance === undefined ? {} : { staleGuidance }),
              // Complete searches need one versioned witness. Keep both
              // legacy aliases for degraded scans and error handling.
              ...(coverage && !memoryScanIncomplete(coverage)
                ? {memoryCoverage:coverage,memoryCoverageIncomplete:false}
                : memoryCoveragePayload(coverage)),
              ...(readState.failed ? { truncated: true } : {}),
            };
            const result = safeProjection(
              () => cappedResult(enriched),
              cappedResult({
                exposure: options.exposure,
                items: [],
                ...(hiddenStale > 0 ? { hiddenStale } : {}),
                ...(hiddenStale > 0 ? { staleGuidance: STALE_GUIDANCE } : {}),
                truncated: true,
                ...memoryCoveragePayload(coverage),
              }),
            );
            safeProjection(() => {
              const items = (result.structuredContent as { items?: unknown[] } | undefined)?.items;
              const returnedIds = Array.isArray(items)
                ? items.map((item) => (typeof item === "object" && item !== null && typeof (item as { id?: unknown }).id === "string"
                  ? (item as { id: string }).id
                  : ""))
                : [];
              commitKnowledgeHandles(returnedIds, pending);
            }, undefined);
            return result;
          }
          case "fetch_record": {
            const id = parseFetchArgs(args);
            const readState: SafeMemoryReadState = { failed: false };
            const resolvedId = resolveKnowledgeId(id);
            const durableCanonical = canonicalMemory && hasDurableMemoryQueries(options.memory);
            // Share one paired durable snapshot (same path as `search_knowledge(mode="overview")`)
            // so record lookup, rationale lifecycle folding, and coverage come from one atomic read.
            const durableSnapshot = durableCanonical
              ? safeReadMemory<DurableMemorySnapshot | undefined>(
                () => loadDurableMemorySnapshotOrThrow(options.memory),
                undefined,
                canonicalMemory,
                readState,
              )
              : undefined;
            const record = resolvedId === undefined
              ? undefined
              : durableCanonical
                ? (durableSnapshot === undefined ? undefined : fetchMemoryRecord(durableSnapshot.records, resolvedId))
                : safeReadMemory(() => options.memory.fetchRecord(resolvedId), undefined, canonicalMemory, readState);
            const coverage = durableCanonical && durableSnapshot !== undefined && !readState.failed
              ? durableSnapshot.coverage
              : memoryCoverage(options.memory, readState.failed, coverageReader);
            pairedCoverage = coverage;
            try {
              if (record === undefined || typeof record !== "object" || record === null || Array.isArray(record)) return notFoundResult(coverage);
              const recordObject = record as unknown as Record<string, unknown>;
              const recordKind = recordObject.kind;
              if (recordKind === "note") return notFoundResult(coverage);
              const origin = recordKind === "failure" ? recordObject.origin : undefined;
              if (recordKind === "failure" && origin !== undefined &&
                  origin !== "run" && origin !== "hook" && origin !== "watch" && origin !== "agent") return notFoundResult(coverage);
              // Custom providers are untrusted: once the discriminator is
              // read, every supported kind must stay on a bounded snapshot
              // path.  The durable parser may inspect canonical records, but
              // must never reread a changing custom object.
              const parsedCanonical = canonicalMemory ? parseMemoryRecord(record) : undefined;
              const normalized = canonicalMemory
                ? (durableCanonical && parsedCanonical?.kind === "rationale" && recordObject.anchorCorrupt === true
                  ? { ...parsedCanonical, anchorCorrupt: true as const }
                  : parsedCanonical)
                : recordKind === "triple"
                ? safeTripleRecord(record, recordKind)
                : recordKind === "failure"
                ? safeProviderFailureRecord(record, recordKind, origin, true)
                : recordKind === "fix"
                ? safeProviderFixRecord(record, recordKind)
                : recordKind === "explain"
                ? safeProviderExplainRecord(record, recordKind)
                : undefined;
              if (normalized === undefined || normalized.kind === "note") return notFoundResult(coverage);
              let rationaleStanding: RationaleStanding | undefined;
              if (normalized.kind === "rationale" && canonicalMemory) {
                const snapshot = durableSnapshot ?? safeReadMemory(
                  () => (hasDurableMemoryQueries(options.memory) ? loadDurableMemorySnapshot(options.memory) : undefined),
                  undefined,
                );
                const lifecycle = foldRationaleLifecycle(snapshot?.records ?? [normalized]);
                rationaleStanding = safeProjection(
                  () => {
                    const effectiveCwd = normalized.cwd || process.cwd();
                    const standing = evaluateRationaleStanding(normalized, lifecycle, effectiveCwd, new Map());
                    const repo = loadRepoInvariants(effectiveCwd);
                    const promotedToRepo = promotedInvariantIds(repo?.notes).has(normalized.id);
                    if (!promotedToRepo) return standing;
                    return {
                      ...standing,
                      hidden: true,
                      lifecycle: { ...standing.lifecycle, promoted: true },
                    };
                  },
                  undefined,
                );
              }
              const projected = projectMemoryRecord(normalized, options.exposure, options.exposure === "sanitized", rationaleStanding);
              if (projected === undefined) return notFoundResult(coverage);
              return boundedSingleResult(
                { exposure: options.exposure, record: projected, truncated: false, ...memoryCoveragePayload(coverage) },
                { exposure: options.exposure, record: null, truncated: true, ...memoryCoveragePayload(coverage) },
              );
            } catch {
              return notFoundResult(coverage);
            }
          }
          case "why_file": {
            const input = parseWhyFileArgs(args);
            const readState: SafeMemoryReadState = { failed: false };
            // Read before the evidence, so the evidence read leaves its own coverage behind for
            // `memoryCoverage` below and the two scans can be compared instead of one standing for both.
            const stated = readStatedReasons(options, input.path, input.limit, input.includeAll, canonicalMemory, readState);
            let fallback: WhyFileEvidence | undefined;
            const getFallback = (): WhyFileEvidence => fallback ??= fallbackWhyEvidence(options, input.path, input.limit, readState);
            let customEvidence: MemoryQueries["whyFileEvidence"] | undefined;
            let customEvidencePresent = false;
            try {
              const candidate = options.memory.whyFileEvidence;
              customEvidencePresent = candidate !== undefined;
              if (typeof candidate === "function") customEvidence = candidate;
            } catch {
              customEvidencePresent = true;
              readState.failed = true;
            }
            const unknownEvidence: WhyFileEvidence = {
              matches: [], possible: [],
              coverage: { status: "unknown", complete: false, filesCovered: 0, truncatedFiles: 0 },
              coverageIncomplete: true,
            };
            const rawEvidence = safeReadMemory(() => customEvidencePresent
              ? customEvidence === undefined ? unknownEvidence : customEvidence(input.path, input.limit)
              : getFallback(), unknownEvidence, canonicalMemory, readState);
            const evidence = safeProjection(
              () => customEvidencePresent
                ? normalizeWhyEvidence(rawEvidence, unknownEvidence, input.path, input.limit)
                : rawEvidence,
              unknownEvidence,
            );
            const projectedItems = evidence.matches.map((triple) => {
              let diffSnippet: string | undefined;
              let commitSha: string | undefined;
              if (input.diff === true) {
                try {
                  const gitDiff = resolveGitDiff({
                    head: triple.mechanism.head,
                    ts: triple.ts,
                    file: input.path,
                    cwd: triple.cwd,
                  });
                  if (gitDiff !== undefined) {
                    diffSnippet = gitDiff.diff;
                    commitSha = gitDiff.commit;
                  }
                } catch {
                  // Fail open
                }
              }
              return projectWhyTriple(triple, options.exposure, diffSnippet, commitSha);
            });
            // Two reads answer this call. Report the scan that says less, so a clean read never
            // vouches for a cut-short one. The evidence scan stays first: an all-clean answer is
            // reported exactly as it was before stated reasons were added.
            const memoryScans = [memoryCoverage(options.memory, readState.failed, coverageReader), stated.coverage]
              .filter((scan): scan is MemoryCoverage => scan !== undefined);
            const memoryScan = memoryScans.find(memoryScanIncomplete) ?? memoryScans[0];
            pairedCoverage = memoryScan;
            const fallbackCards = {
              cards: [] as ProjectedWhyCard[],
              cardsCoverage: { complete: false, skipped: 0 },
              truncated: false,
            };
            const cardProjection = safeProjection(() => {
              const readCards = options.cards
                ? options.cards(input.path, input.limit)
                : cardsForFile(input.path, { cwd: process.cwd(), limit: input.limit });
              return projectWhyCards(readCards, options.exposure, input.limit);
            }, fallbackCards);
            const fallbackPayload = {
              exposure: options.exposure,
              ...memoryCoveragePayload(memoryScan),
              items: [],
              rationales: [],
              cardsCoverage: { complete: false, skipped: 0 },
              coverage: { status: "unknown" as const, complete: false, filesCovered: 0, truncatedFiles: 0 },
              coverageStatus: "unknown" as const,
              coverageIncomplete: true,
              truncated: true,
            };
            const { projector, pending } = createPendingKnowledgeIdProjector();
            const projected = safeProjection(() => {
              const reasons = projectWhyRationales(stated.reasons, options.exposure);
              const related = projectRelatedRationales(stated.related, options.exposure);
              const repoIdx = projectRepoIndex(stated.repoIndex, options.exposure, projector);
              const possible = projectWhyPossible(evidence.possible, input.limit, options.exposure);
              const omitCardsCoverage = cardProjection.cards.length === 0
                && cardProjection.cardsCoverage.complete === true
                && cardProjection.cardsCoverage.skipped === 0;
              const cleanEmptyCoverage = memoryScan?.complete === true
                && !readState.failed
                && evidence.ambiguousPath !== true
                && evidence.possible.length === 0
                && projectedItems.length === 0
                && evidence.coverage.truncatedFiles === 0
                && evidence.coverage.status !== "truncated";
              const projectedCoverage = cleanEmptyCoverage
                ? { ...evidence.coverage, status: "complete" as const, complete: true }
                : evidence.coverage;
              const coverageIncomplete = cleanEmptyCoverage ? false : evidence.coverageIncomplete;
              const hasFileActiveResults = projectedItems.length > 0
                || possible.length > 0
                || reasons.rationales.length > 0
                || related.relatedRationales.length > 0
                || cardProjection.cards.length > 0;
              return {
                exposure: options.exposure,
                ...memoryCoveragePayload(memoryScan),
                items: projectedItems,
                ...(possible.length === 0 ? {} : { possible }),
                rationales: reasons.rationales,
                ...(related.relatedRationales.length === 0 ? {} : { relatedRationales: related.relatedRationales }),
                ...(repoIdx.repoIndex.length === 0 ? {} : { repoIndex: repoIdx.repoIndex }),
                ...(stated.hiddenStale > 0 ? { hiddenStale: stated.hiddenStale } : {}),
                ...(stated.hiddenStale > 0 && !hasFileActiveResults ? { staleGuidance: STALE_GUIDANCE } : {}),
                ...(cardProjection.cards.length === 0 ? {} : { cards: cardProjection.cards }),
                ...(omitCardsCoverage ? {} : { cardsCoverage: cardProjection.cardsCoverage }),
                coverage: projectedCoverage,
                coverageStatus: projectedCoverage.status,
                coverageIncomplete,
                ...(evidence.ambiguousPath ? { ambiguousPath: true } : {}),
                truncated: reasons.truncated || related.truncated || repoIdx.truncated || cardProjection.truncated,
              };
            }, fallbackPayload);
            const result = safeProjection(
              () => cappedResult(projected, false, ["repoIndex", "relatedRationales", "cards"]),
              cappedResult(fallbackPayload, false, ["repoIndex", "relatedRationales", "cards"]),
            );
            safeProjection(() => {
              const entries = (result.structuredContent as { repoIndex?: unknown[] } | undefined)?.repoIndex;
              const returnedIds = Array.isArray(entries)
                ? entries.map((entry) => (typeof entry === "object" && entry !== null && typeof (entry as { id?: unknown }).id === "string"
                  ? (entry as { id: string }).id
                  : ""))
                : [];
              commitKnowledgeHandles(returnedIds, pending);
            }, undefined);
            return result;
          }
          case "teach_lookup": {
            const input = parseTeachLookupArgs(args);
            const readState: SafeMemoryReadState = { failed: false };
            const snapshot = safeReadMemory<DurableMemorySnapshot | undefined>(
              () => (hasDurableMemoryQueries(options.memory) ? loadDurableMemorySnapshot(options.memory) : undefined),
              undefined, canonicalMemory, readState,
            );
            const records = snapshot !== undefined ? snapshot.records : customTeachRecords(options);
            pairedCoverage = snapshot !== undefined
              ? snapshot.coverage
              : memoryCoverage(options.memory, readState.failed, coverageReader);
            let fileText: string | undefined;
            if (input.line !== undefined || input.snippet !== undefined) {
              fileText = safeReadMemory(() => readFileBounded(input.path), undefined, false, readState);
            }
            const fileLines = fileText === undefined ? [] : fileText.split(/\r?\n/);
            const total = fileLines.length;
            const empty = {
              exposure: options.exposure, header: "", lines: [] as string[], evidence: "",
              match: "empty" as const, truncatedFields: [] as string[], truncated: false,
            };
            const tryCardAnswer = (query: { snippet?: string; line?: number }) => {
              const foundCards = safeReadMemory<CardsForFile | undefined>(
                () => (options.cards
                  ? options.cards(input.path, TEACH_CARD_LIMIT)
                  : cardsForFile(input.path, { cwd: process.cwd(), limit: TEACH_CARD_LIMIT })),
                undefined,
              );
              const cardHit = foundCards === undefined
                ? undefined
                : safeReadMemory(() => teachFromCards(foundCards, query), undefined);
              if (cardHit === undefined) return undefined;
              const card = renderCardTeach(cardHit);
              const projected = projectExplain(card, "card", undefined, options.exposure);
              return safeProjection(
                () => cappedResult({ exposure: options.exposure, ...projected }),
                cappedResult({ ...empty, truncated: true }),
              );
            };
            if (input.line !== undefined && (fileText === undefined || input.line > total)) {
              const cardResult = tryCardAnswer({
                ...(input.snippet === undefined ? {} : { snippet: input.snippet }),
                line: input.line,
              });
              return cardResult ?? cappedResult(empty);
            }
            let snippet = input.snippet;
            let startLine = 1;
            let endLine = total;
            if (snippet === undefined && input.line !== undefined && fileText !== undefined) {
              startLine = Math.max(1, input.line - 3);
              endLine = Math.min(total, input.line + 3);
              snippet = fileLines.slice(startLine - 1, endLine).join("\n");
            }
            const hit = teachLookup(records, { path: input.path, ...(snippet === undefined ? {} : { snippet }) });
            if (hit !== undefined) {
              let gapRung: Rung | undefined;
              if (snippet !== undefined && fileText !== undefined) {
                const ladder = buildLadder({
                  file: input.path,
                  startLine,
                  endLine,
                  fileText,
                  readNeighbor: defaultTeachNeighbor(input.path),
                  git: undefined,
                });
                gapRung = gapRungFor(hit, ladder);
              }
              const card = renderWitnessCard(hit, gapRung);
              const projected = projectExplain(card, hit.match, hit.record, options.exposure);
              return safeProjection(
                () => cappedResult({ exposure: options.exposure, ...projected }),
                cappedResult({ ...empty, truncated: true }),
              );
            }
            const cardResult = tryCardAnswer({ snippet, line: input.line });
            if (cardResult !== undefined) return cardResult;
            if (snippet !== undefined && fileText !== undefined) {
              const ladder = buildLadder({
                file: input.path,
                startLine,
                endLine,
                fileText,
                readNeighbor: defaultTeachNeighbor(input.path),
                git: gitProvenanceChain,
              });
              if (ladder.rungs.length > 0) {
                const label = input.snippet !== undefined ? "snippet" : `line ${input.line}`;
                const card = renderLadderCard(input.path, label, ladder);
                const projected = projectExplain(card, "ladder", undefined, options.exposure, ladder.provenance);
                return safeProjection(
                  () => cappedResult({ exposure: options.exposure, ...projected }),
                  cappedResult({ ...empty, truncated: true }),
                );
              }
            }
            return cappedResult(empty);
          }
          case "recall_with_ai": {
            const input = parseRecallArgs(args, options.exposure, 10);
            const readState: SafeMemoryReadState = { failed: false };
            const hits = safeReadMemory(() => options.memory.recall(input), [], canonicalMemory, readState);
            const coverage = memoryCoverage(options.memory, readState.failed, coverageReader);
            pairedCoverage = coverage;
            const aiProjection = safeProjection(
              () => projectRecallHitsForAi(hits, options.exposure),
              { response: { exposure: options.exposure, items: [], truncated: true }, hits: [] as readonly RecallHit[], candidateIds: [] },
            );
            const enriched = { ...aiProjection.response, ...memoryCoveragePayload(coverage) };
            const aiCandidates = retainAiHitsForEnvelope(enriched, aiProjection.hits, aiProjection.candidateIds);
            if (aiCandidates.length === 0) {
              const deterministicItems = Array.isArray(enriched.items) ? enriched.items.filter(isItem) : [];
              const noHits = {
                ...enriched,
                aiStatus: "no_hits",
                items: deterministicItems,
                rankedCandidateIds: deterministicItems.map((item) => item.candidateId),
              };
              return safeProjection(
                () => cappedResult(noHits),
                cappedResult({ ...enriched, aiStatus: "no_hits", items: [], rankedCandidateIds: [], truncated: true }),
              );
            }
            let ai: unknown;
            try {
              ai = await runAi(() => options.recallWithAi.run(
                {
                  query: input.query,
                  hits: aiCandidates.map((candidate) => candidate.hit),
                  candidateIds: aiCandidates.map((candidate) => candidate.candidateId),
                  exposure: options.exposure,
                }, signal,
              ));
            } catch (error) {
              if (error instanceof ToolExecutionError && error.safeCode === "ai_fallback") {
                ai = { aiStatus: "unavailable", rankedCandidateIds: [] } satisfies RecallAiOutcome;
              } else {
                throw error;
              }
            }
            const safeAi = snapshotRecallAiOutcome(ai);
            const aiCandidateIds = aiCandidates.map((candidate) => candidate.candidateId);
            return safeProjection(
              () => cappedResult(mergeAi(enriched, safeAi, aiCandidateIds)),
              cappedResult(deterministicAiFallback(enriched, safeAi !== undefined ? "unavailable" : "invalid_output")),
            );
          }
          case "activity_recent": {
            const value = objectArgs(args);
            rejectUnknown(value, ["repo", "limit", "cursor"]);
            if (typeof value.repo !== "string" || value.repo.length === 0) throw new McpInvalidParamsError("invalid params");
            const limit = parseLimit(value.limit, 1, 50, 20);
            const cursor = value.cursor === undefined ? undefined : String(value.cursor);
            if (!isRepoCaptureAllowed(value.repo)) {
              return cappedResult({ events: [], nextCursor: cursor ?? "", coverage: "unknown", consent: false, collector: "visible-only" });
            }
            const tail = readListeningTail(value.repo, { limit, ...(cursor === undefined ? {} : { cursor }) });
            return cappedResult({
              events: tail.events.map((e) => listeningMeta(e)),
              nextCursor: tail.nextCursor, coverage: tail.coverage, consent: true, collector: "visible-only",
            });
          }
          case "activity_for_file": {
            const value = objectArgs(args);
            rejectUnknown(value, ["repo", "path", "limit"]);
            if (typeof value.repo !== "string" || value.repo.length === 0) throw new McpInvalidParamsError("invalid params");
            if (typeof value.path !== "string" || value.path.length === 0) throw new McpInvalidParamsError("invalid params");
            const limit = parseLimit(value.limit, 1, 50, 20);
            if (!isRepoCaptureAllowed(value.repo)) {
              return cappedResult({ chain: [], coverage: "unknown", consent: false, collector: "visible-only" });
            }
            const graph = projectGraph(value.repo, { file: value.path, limit });
            return cappedResult({
              chain: graph.edges.map((e) => listeningMetaRecord(e)),
              nodes: graph.nodes.map((n) => listeningMetaRecord(n)),
              coverage: graph.coverage, truncated: graph.truncated, consent: true, collector: "visible-only",
            });
          }
          case "bundles_list": {
            const value = objectArgs(args);
            rejectUnknown(value, ["repo", "limit", "cursor"]);
            if (typeof value.repo !== "string" || value.repo.length === 0) throw new McpInvalidParamsError("invalid params");
            const limit = parseLimit(value.limit, 1, 50, 20);
            if (!isRepoCaptureAllowed(value.repo)) {
              return cappedResult({ bundles: [], coverage: "unknown", consent: false, collector: "visible-only" });
            }
            const graph = projectGraph(value.repo, { limit });
            const episodes = new Map<string, { id: string; count: number }>();
            for (const node of graph.nodes) {
              const rec = node as Record<string, unknown>;
              if (rec["kind"] === "work_episode" && typeof rec["id"] === "string") {
                const id = rec["id"] as string;
                episodes.set(id, { id, count: (episodes.get(id)?.count ?? 0) + 1 });
              }
            }
            return cappedResult({
              bundles: [...episodes.values()].slice(0, limit),
              coverage: graph.coverage, truncated: graph.truncated, consent: true, collector: "visible-only",
            });
          }
          case "bundle_get": {
            const value = objectArgs(args);
            rejectUnknown(value, ["repo", "bundle"]);
            if (typeof value.repo !== "string" || value.repo.length === 0) throw new McpInvalidParamsError("invalid params");
            if (typeof value.bundle !== "string" || value.bundle.length === 0) throw new McpInvalidParamsError("invalid params");
            if (!isRepoCaptureAllowed(value.repo)) {
              return cappedResult({ bundle: null, coverage: "unknown", consent: false, collector: "visible-only" });
            }
            const graph = projectGraph(value.repo, { episode: value.bundle, limit: 200 });
            return cappedResult({
              bundle: value.bundle,
              nodes: graph.nodes.map((n) => listeningMetaRecord(n)),
              edges: graph.edges.map((e) => listeningMetaRecord(e)),
              coverage: graph.coverage, truncated: graph.truncated, consent: true, collector: "visible-only",
            });
          }
          case "session_timeline": {
            const value = objectArgs(args);
            rejectUnknown(value, ["repo", "session", "limit", "cursor"]);
            if (typeof value.repo !== "string" || value.repo.length === 0) throw new McpInvalidParamsError("invalid params");
            if (typeof value.session !== "string" || value.session.length === 0) throw new McpInvalidParamsError("invalid params");
            const limit = parseLimit(value.limit, 1, 50, 20);
            if (!isRepoCaptureAllowed(value.repo)) {
              return cappedResult({ events: [], coverage: "unknown", consent: false, collector: "visible-only" });
            }
            const graph = projectGraph(value.repo, { session: value.session, limit });
            return cappedResult({
              session: value.session,
              nodes: graph.nodes.map((n) => listeningMetaRecord(n)),
              edges: graph.edges.map((e) => listeningMetaRecord(e)),
              coverage: graph.coverage, truncated: graph.truncated, consent: true, collector: "visible-only",
            });
          }
          default:
            throw new McpInvalidParamsError("unknown tool");
        }
      } catch (error) {
        if (error instanceof McpInvalidParamsError) throw error;
        if (error instanceof ToolExecutionError) return safeErrorResult(error, pairedCoverage ?? unknownMemoryCoverage());
        throw error;
      }
    },
  };
}
