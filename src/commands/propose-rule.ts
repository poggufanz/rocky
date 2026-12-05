import { agentStampFromEnv } from "../core/agent-session.js";
import { proposeRuleEnabled } from "../core/mcp-write-input.js";
import { loadMemoryChecked, tailReadable, type MemoryRecord, type RationaleRecord } from "../core/memory-read.js";
import { recordRationale } from "../core/memory.js";
import { validateRuleProposal, type ProposalInput, type RuleGateResult } from "../core/rule-gate.js";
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
    ...(gate.proposedSupersedes === undefined ? {} : { proposedSupersedes: gate.proposedSupersedes }),
    ...(base === undefined ? {} : { git: { base } }),
  }, ctx.paths, { requireReadableTail: true });
  return { ok: true, record, files: gate.files, citations: gate.citations.length };
}

function decline(reason: string, existingId?: string): string {
  return JSON.stringify({ recorded: false, reason, ...(existingId === undefined ? {} : { existingId }) });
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
    if (!outcome.ok) return decline(outcome.code, outcome.existingId);
    return JSON.stringify({ recorded: true, id: outcome.record.id, files: outcome.files, citations: outcome.citations });
  } catch {
    return decline("memory_unavailable");
  }
}
