import { agentStampFromEnv } from "../core/agent-session.js";
import { proposeRuleEnabled } from "../core/mcp-write-input.js";
import { loadMemoryChecked, tailReadable, type MemoryRecord, type RationaleRecord } from "../core/memory-read.js";
import { recordRationale } from "../core/memory.js";
import { validateRuleProposal, type ProposalInput, type RuleGateRejectCode, type RuleGateResult } from "../core/rule-gate.js";
import { resolveRockyPaths, type RockyPaths } from "../core/state-paths.js";
import { headCommit } from "../listening/git-map.js";

export const PROPOSE_RULE_STDIN_CAP_BYTES = 16 * 1024;

export type ProposalOutcome =
  | { ok: true; record: RationaleRecord; files: string[]; citations: number }
  | Extract<RuleGateResult, { ok: false }>;

/**
 * Run the seven gates, then append one pointer-only `propose` rationale. Quote
 * text never reaches the writer: only the gate's citations, files, and anchors.
 */
export function recordProposal(
  input: ProposalInput,
  ctx: { cwd: string; now: number; records: readonly MemoryRecord[]; agent: RationaleRecord["agent"]; paths?: RockyPaths },
): ProposalOutcome {
  const gate = validateRuleProposal(input, { cwd: ctx.cwd, records: ctx.records, now: ctx.now });
  if (!gate.ok) return gate;
  const base = headCommit(ctx.cwd);
  const record = recordRationale({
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
  }, ctx.paths, { requireReadableTail: true });
  return { ok: true, record, files: gate.files, citations: gate.citations.length };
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
  duplicate: "an active rationale already covers this on the same file",
  rate_limited: "proposal rate limit reached for this repository",
  unanchored_exclusive: "claims using exclusive words (only/never/always/must not) require a quote from a test file",
  invalid_supersedes: "supersedes must be a valid record id",
});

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

/** `rocky hook propose-rule`: the MCP write bridge. Default off; never throws. */
export function proposeRuleHook(stdin: Buffer, opts: { now: number; cwd: string; env: NodeJS.ProcessEnv }): string {
  try {
    const { now, cwd, env } = opts;
    const paths = resolveRockyPaths(env, undefined, cwd);
    if (!proposeRuleEnabled(env, paths.home)) return decline("disabled");
    const input = parsePayload(stdin);
    if (input === undefined) return decline("invalid_payload");
    const { records, coverage } = loadMemoryChecked(paths.memory, now);
    if (!tailReadable(coverage)) return decline("memory_unavailable");
    // The bridge is only reached by an agent: never record it as a human.
    const vendor = agentStampFromEnv(env)?.vendor;
    const agent = vendor === "claude-code" || vendor === "codex" ? vendor : "generic";
    const outcome = recordProposal(input, { cwd, now, records, agent, paths });
    if (!outcome.ok) {
      const baseDetail = SAFE_DECLINE_DETAILS[outcome.code];
      const detail = outcome.code === "quote_not_found" && outcome.quoteIndex !== undefined
        ? `quote #${outcome.quoteIndex} did not appear verbatim (ignoring whitespace runs) in its named file`
        : baseDetail;
      return decline(outcome.code, outcome.existingId, detail);
    }
    return JSON.stringify({ recorded: true, id: outcome.record.id, files: outcome.files, citations: outcome.citations });
  } catch {
    return decline("memory_unavailable");
  }
}
