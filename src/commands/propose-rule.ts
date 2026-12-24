import { agentStampFromEnv } from "../core/agent-session.js";
import { isTestFilePath } from "../core/anchor-status.js";
import { proposeRuleEnabled } from "../core/mcp-write-input.js";
import { tailReadable, type MemoryRecord, type RationaleRecord } from "../core/memory-read.js";
import { buildRationale, withMemoryTransaction } from "../core/memory.js";
import { redactSecretsAtBoundary } from "../core/redact.js";
import {
  CLAIM_MAX_BYTES,
  CLAIM_MIN_BYTES,
  QUOTE_MAX_BYTES,
  QUOTE_MIN_BYTES,
  validateRuleProposal,
  type ProposalInput,
  type RuleGateRejectCode,
  type RuleGateResult,
} from "../core/rule-gate.js";
import { resolveRockyPaths, type RockyPaths } from "../core/state-paths.js";
import { headCommit } from "../listening/git-map.js";

export const PROPOSE_RULE_STDIN_CAP_BYTES = 16 * 1024;
export const MAX_PROPOSE_DETAIL_CHARS = 200;

export type ProposalTier = "test-anchored" | "candidate";

export type ProposalOutcome =
  | {
      ok: true;
      record: RationaleRecord;
      files: string[];
      citations: number;
      tier: ProposalTier;
      testAnchored: boolean;
      exclusiveWarning?: true;
    }
  | Extract<RuleGateResult, { ok: false }>;

/**
 * Run the seven gates, then append one pointer-only `propose` rationale. Quote
 * text never reaches the writer: only the gate's citations, files, and anchors.
 */
function prepareProposal(
  input: ProposalInput,
  ctx: { cwd: string; now: number; records: readonly MemoryRecord[]; agent: RationaleRecord["agent"]; paths?: RockyPaths },
): ProposalOutcome {
  const gate = validateRuleProposal(input, { cwd: ctx.cwd, records: ctx.records, now: ctx.now });
  if (!gate.ok) return gate;
  const base = headCommit(ctx.cwd);
  const record = buildRationale({
    cwd: ctx.cwd,
    ts: ctx.now,
    agent: ctx.agent,
    rationale_fidelity: "raw",
    source: "propose",
    text: gate.excerpt,
    files: gate.files,
    anchors: gate.anchors,
    citations: gate.citations,
    ...(gate.claimSymbols === undefined ? {} : { claimSymbols: gate.claimSymbols }),
    ...(gate.proposedSupersedes === undefined ? {} : { proposedSupersedes: gate.proposedSupersedes }),
    ...(base === undefined ? {} : { git: { base } }),
  });
  const testAnchored = gate.citations.some((citation) => isTestFilePath(citation.path));
  const tier: ProposalTier = testAnchored ? "test-anchored" : "candidate";
  return {
    ok: true,
    record,
    files: gate.files,
    citations: gate.citations.length,
    tier,
    testAnchored,
    ...(gate.exclusiveWarning ? { exclusiveWarning: true as const } : {}),
  };
}

export function recordProposal(input: ProposalInput, ctx: Parameters<typeof prepareProposal>[1]): ProposalOutcome {
  return withMemoryTransaction(tx=>{
    if (!tailReadable(tx.coverage)) throw new Error("Unreadable memory");
    const result = prepareProposal(input,{ ...ctx, records: tx.records });
    if (result.ok) tx.append(result.record);
    return result;
  },ctx.paths,{now:ctx.now});
}

const SAFE_DECLINE_DETAILS: Readonly<Record<RuleGateRejectCode, string>> = Object.freeze({
  invalid_claim_bounds: "claim must be 40 to 440 bytes",
  invalid_files: "1 to 3 existing repo-relative regular files are required",
  invalid_quotes: "1 to 3 quotes required; each path must be in files and text must be 16 to 200 bytes",
  secret_in_quote: "quote contains a secret or control characters",
  quote_not_found: "each quote must appear verbatim (ignoring whitespace runs) in its named file",
  file_too_large: "cited file exceeds the 1 MiB anchor size limit",
  unsafe_path: "cited path must stay inside the repository without symlinks",
  low_specificity: "each quote must include a specific identifier/constant and the claim must reference cited code",
  unknown_claim_symbol: "explicit function call or backticked symbol in claim was not found in the cited files",
  duplicate: "an active rationale already covers this on the same file; pass supersedes with existingId to refine it",
  rate_limited: "proposal rate limit reached for this repository",
  unanchored_exclusive: "claims using exclusive words (only/never/always/must not) require a quote from a test file",
  invalid_supersedes: "supersedes must be a valid record id",
});

const SAFE_UNKNOWN_SYMBOL_RE = /^(?:[A-Za-z_$][\w$]{0,63}(?:\.[A-Za-z_$][\w$]{0,63})?\(\)|`[A-Za-z_$][\w$]{0,63}`)$/u;
const SAFE_QUANTIFIER_RE = /^[a-z]+(?:\s+[a-z]+){0,2}$/u;
const SAFE_HINT_SYMBOL_RE = /^(`?)[A-Za-z_$][\w$]{2,47}\1$/u;

export function formatSafeDeclineDetail(outcome: Extract<RuleGateResult, { ok: false }>): string {
  const fallback = SAFE_DECLINE_DETAILS[outcome.code];
  let detail = fallback;
  switch (outcome.code) {
    case "invalid_claim_bounds":
      if (outcome.claimBytes !== undefined) {
        detail = `claim must be ${CLAIM_MIN_BYTES} to ${CLAIM_MAX_BYTES} bytes (got ${outcome.claimBytes})`;
      }
      break;
    case "invalid_files":
      if (outcome.fileIndex !== undefined) {
        detail = `file #${outcome.fileIndex} must be an existing repo-relative regular file`;
      }
      break;
    case "invalid_quotes":
      if (outcome.quoteIndex !== undefined && outcome.quoteBytes !== undefined) {
        detail = `quote #${outcome.quoteIndex} text must be ${QUOTE_MIN_BYTES} to ${QUOTE_MAX_BYTES} bytes (got ${outcome.quoteBytes})`;
      } else if (outcome.quoteIndex !== undefined && outcome.quoteIssue === "path_not_in_files") {
        detail = `quote #${outcome.quoteIndex} path must match one of the entries in files`;
      } else if (outcome.quoteIndex !== undefined && outcome.quoteIssue === "invalid_text") {
        detail = `quote #${outcome.quoteIndex} text must be a string (${QUOTE_MIN_BYTES} to ${QUOTE_MAX_BYTES} bytes)`;
      } else if (outcome.quoteIndex !== undefined) {
        detail = `quote #${outcome.quoteIndex} must name a path in files with ${QUOTE_MIN_BYTES} to ${QUOTE_MAX_BYTES} byte text`;
      }
      break;
    case "secret_in_quote":
      if (outcome.quoteIndex !== undefined) {
        detail = `quote #${outcome.quoteIndex} contains a secret or control characters`;
      }
      break;
    case "quote_not_found":
      if (outcome.quoteIndex !== undefined) {
        detail = outcome.quoteIssue === "ambiguous"
          ? `quote #${outcome.quoteIndex} appears more than once in its named file; quote a longer snippet`
          : `quote #${outcome.quoteIndex} did not appear verbatim (ignoring whitespace runs) in its named file`;
      }
      break;
    case "file_too_large":
      if (outcome.fileIndex !== undefined) {
        detail = `file #${outcome.fileIndex} exceeds the 1 MiB anchor size limit`;
      }
      break;
    case "unsafe_path":
      if (outcome.fileIndex !== undefined) {
        detail = `file #${outcome.fileIndex} must stay inside the repository without symlinks`;
      }
      break;
    case "low_specificity":
      if (outcome.specificityTarget === "quote" && outcome.quoteIndex !== undefined) {
        detail = outcome.quoteCommentOnly
          ? `quote #${outcome.quoteIndex} is a plain comment; cite a code line containing a specific identifier or symbol`
          : `quote #${outcome.quoteIndex} names no specific identifier or constant`;
      } else if (outcome.specificityTarget === "claim") {
        const hints = (outcome.suggestedSymbols ?? [])
          .filter((sym) => SAFE_HINT_SYMBOL_RE.test(sym) && redactSecretsAtBoundary(sym) === sym)
          .slice(0, 3);
        const base = "claim must name an identifier, constant, or cited file from the quoted code";
        const withHints = hints.length > 0 ? `${base} (e.g. ${hints.join(", ")})` : base;
        detail = withHints.length <= MAX_PROPOSE_DETAIL_CHARS ? withHints : base;
      }
      break;
    case "unknown_claim_symbol":
      if (
        outcome.unknownSymbol !== undefined
        && SAFE_UNKNOWN_SYMBOL_RE.test(outcome.unknownSymbol)
        && redactSecretsAtBoundary(outcome.unknownSymbol) === outcome.unknownSymbol
      ) {
        detail = `claim symbol ${outcome.unknownSymbol} was not found in the cited files`;
      }
      break;
    case "unanchored_exclusive":
      if (
        outcome.matchedQuantifier !== undefined
        && outcome.matchedQuantifier.length <= 32
        && SAFE_QUANTIFIER_RE.test(outcome.matchedQuantifier)
      ) {
        detail = `exclusive word "${outcome.matchedQuantifier}" requires a quote from a test file`;
      }
      break;
  }
  if (detail.length > MAX_PROPOSE_DETAIL_CHARS || redactSecretsAtBoundary(detail) !== detail) {
    return fallback;
  }
  return detail;
}

function decline(reason: string, existingId?: string, detail?: string): string {
  return JSON.stringify({
    recorded: false,
    reason,
    ...(detail === undefined ? {} : { detail }),
    ...(existingId === undefined ? {} : { existingId }),
  });
}

function parsePayload(stdin: Buffer): ProposalInput | undefined {
  if (stdin.byteLength > PROPOSE_RULE_STDIN_CAP_BYTES) return undefined;
  let value: unknown;
  try {
    value = JSON.parse(stdin.toString("utf8"));
  } catch {
    return undefined;
  }
  if (value === null || typeof value !== "object" || Array.isArray(value)) return undefined;
  // Field shapes are the gate's job (G1/G2); this only guarantees an object.
  return value as ProposalInput;
}

/** `rocky hook propose-rule`: the MCP write bridge. Default on; never throws. */
export function proposeRuleHook(stdin: Buffer, opts: { now: number; cwd: string; env: NodeJS.ProcessEnv }): string {
  try {
    const { now, cwd, env } = opts;
    const paths = resolveRockyPaths(env, undefined, cwd);
    if (!proposeRuleEnabled(env, paths.home)) return decline("disabled");
    const input = parsePayload(stdin);
    if (input === undefined) return decline("invalid_payload");
    const batch = "rules" in input;
    const inputs = batch ? input.rules : [input];
    if (!Array.isArray(inputs) || !inputs.length || inputs.length>3 ||
        (batch && Object.keys(input).length!==1) || inputs.some(x=>!x || typeof x!=="object" ||
          Object.keys(x).some(k=>!["claim","files","quotes","supersedes"].includes(k)))) return decline("invalid_payload");
    const vendor = agentStampFromEnv(env)?.vendor;
    const agent = vendor === "claude-code" || vendor === "codex" ? vendor : "generic";
    return withMemoryTransaction(tx=>{
      if (!tailReadable(tx.coverage)) return decline("memory_unavailable");
      const records = [...tx.records];
      // Check every rule before the first write, so a slow check cannot leave part of a batch behind.
      const outcomes = inputs.map((item) => {
        const outcome = prepareProposal(item,{cwd,now,records,agent,paths});
        if (outcome.ok) records.push(outcome.record);
        return outcome;
      });
      const written: Record<string, unknown>[] = [];
      const results: Record<string, unknown>[] = [];
      for (const [index, outcome] of outcomes.entries()) {
        const position = batch ? { index } : {};
        if (!outcome.ok) {
          results.push({
            ...position,
            recorded: false,
            reason: outcome.code,
            detail: formatSafeDeclineDetail(outcome),
            ...(outcome.existingId === undefined ? {} : { existingId: outcome.existingId }),
          });
          continue;
        }
        try {
          tx.append(outcome.record);
        } catch {
          return written.length > 0
            ? JSON.stringify({ recorded: false, reason: "partial_io", results: written })
            : decline("memory_unavailable");
        }
        const recorded = {
          ...position,
          recorded: true,
          id: outcome.record.id,
          files: outcome.files,
          citations: outcome.citations,
          tier: outcome.tier,
          testAnchored: outcome.testAnchored,
          ...(outcome.exclusiveWarning ? { exclusiveWarning: true as const } : {}),
        };
        written.push(recorded);
        results.push(recorded);
      }
      return JSON.stringify(batch ? {results} : results[0]);
    },paths,{now});
  } catch {
    return decline("memory_unavailable");
  }
}
