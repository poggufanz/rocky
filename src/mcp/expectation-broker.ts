import { Buffer } from "node:buffer";
import { spawn } from "node:child_process";

interface ExpectationNote {
  text: string;
  command?: string;
  failureId?: string;
  agent: "claude-code" | "codex" | "generic";
}

interface ExpectationReply {
  recorded: boolean;
  id?: string;
  reason?: string;
  linkedFailure: boolean;
}

export interface ExpectationBroker {
  note(payload: ExpectationNote, signal: AbortSignal): Promise<ExpectationReply>;
}

export interface ProposeRuleBrokerRequest {
  claim: string;
  files: string[];
  quotes: { path: string; text: string; digest?: string; lineStart?: number }[];
  supersedes?: string;
}

export type ProposeRuleBrokerResult =
  | {
      index?: number;
      recorded: true;
      id: string;
      files: string[];
      citations: number;
      tier?: "test-anchored" | "candidate";
      testAnchored?: boolean;
      exclusiveWarning?: boolean;
    }
  | { index?: number; recorded: false; reason: string; detail?: string; existingId?: string };

export interface ProposeRuleBroker {
  proposeBatch?(rules: ProposeRuleBrokerRequest[], signal: AbortSignal): Promise<ProposeRuleBrokerResult[] | ProposeRuleBrokerResult>;
  propose(payload: ProposeRuleBrokerRequest, signal: AbortSignal): Promise<ProposeRuleBrokerResult>;
}

export interface ExpectationBrokerOptions {
  execPath: string;
  entry: string | undefined;
  cwd: string;
  env: NodeJS.ProcessEnv;
  timeoutMs: number;
}

const STDOUT_CAP_BYTES = 4 * 1024;
/** Room for three rules with three paths each at the 512-character limit. */
const PROPOSE_STDOUT_CAP_BYTES = 32 * 1024;
const MAX_ACTIVE_WRITERS = 4;
const CHILD_DECLINE_REASONS = new Set(["duplicate", "cap", "disabled", "invalid_input", "memory_unavailable"]);
const PROPOSE_DECLINE_REASONS = new Set([
  "invalid_claim_bounds", "invalid_files", "invalid_quotes", "secret_in_quote", "quote_not_found", "file_too_large",
  "unsafe_path", "low_specificity", "unknown_claim_symbol", "duplicate", "rate_limited", "unanchored_exclusive", "invalid_supersedes",
  "disabled", "invalid_payload", "memory_unavailable",
]);
const MAX_PROPOSE_DETAIL_CHARS = 200;
const MAX_PROPOSE_FILES = 3;
const BROKER_FAILED = Object.freeze({ recorded: false, reason: "broker_failed", linkedFailure: false });
const TIMEOUT = Object.freeze({ recorded: false, reason: "timeout", linkedFailure: false });
const PROPOSE_FAILED: ProposeRuleBrokerResult = Object.freeze({ recorded: false, reason: "broker_failed" });
const PROPOSE_TIMEOUT: ProposeRuleBrokerResult = Object.freeze({ recorded: false, reason: "timeout" });

type ChildOutcome = { ok: true; stdout: Buffer } | { ok: false; timedOut: boolean };
type HookSubcommand = "note-expectation" | "propose-rule";

function parseObject(stdout: Buffer): Record<string, unknown> | undefined {
  try {
    const value: unknown = JSON.parse(stdout.toString("utf8"));
    return typeof value === "object" && value !== null && !Array.isArray(value) ? value as Record<string, unknown> : undefined;
  } catch {
    return undefined;
  }
}

function parseReply(stdout: Buffer): ExpectationReply {
  const value = parseObject(stdout);
  if (value === undefined) return BROKER_FAILED;
  const { recorded, id, reason, linkedFailure } = value;
  if (recorded === true && typeof id === "string" && id.length > 0
    && reason === undefined && typeof linkedFailure === "boolean") {
    return { recorded: true, id, linkedFailure };
  }
  if (recorded === false && id === undefined && linkedFailure === false
    && typeof reason === "string" && CHILD_DECLINE_REASONS.has(reason)) {
    return { recorded: false, reason, linkedFailure: false };
  }
  return BROKER_FAILED;
}

function parseProposeReplyObject(value: Record<string, unknown> | undefined): ProposeRuleBrokerResult | undefined {
  if (value === undefined) return undefined;
  const { index, recorded, id, files, citations, tier, testAnchored, exclusiveWarning, reason, detail, existingId } = value;
  const validIndex = index === undefined || (Number.isSafeInteger(index) && (index as number) >= 0 && (index as number) < 3);
  if (!validIndex) return undefined;
  const validTier = tier === undefined || tier === "test-anchored" || tier === "candidate";
  const validTestAnchored = testAnchored === undefined || typeof testAnchored === "boolean";
  const validExclusiveWarning = exclusiveWarning === undefined || typeof exclusiveWarning === "boolean";
  if (recorded === true && typeof id === "string" && id.length > 0 && reason === undefined && detail === undefined && existingId === undefined
    && Array.isArray(files) && files.length <= MAX_PROPOSE_FILES && files.every((file) => typeof file === "string")
    && Number.isSafeInteger(citations) && (citations as number) >= 0
    && validTier && validTestAnchored && validExclusiveWarning) {
    return {
      ...(index === undefined ? {} : { index: index as number }),
      recorded: true,
      id,
      files: [...files] as string[],
      citations: citations as number,
      ...(tier === undefined ? {} : { tier }),
      ...(testAnchored === undefined ? {} : { testAnchored }),
      ...(exclusiveWarning === true ? { exclusiveWarning: true } : {}),
    };
  }
  const validDetail = detail === undefined || (
    typeof detail === "string" && detail.length > 0 && detail.length <= MAX_PROPOSE_DETAIL_CHARS
    && !/[\u0000-\u001f\u007f-\u009f]/u.test(detail)
  );
  if (recorded === false && id === undefined && tier === undefined && testAnchored === undefined && exclusiveWarning === undefined
    && typeof reason === "string" && PROPOSE_DECLINE_REASONS.has(reason)
    && validDetail
    && (existingId === undefined || (typeof existingId === "string" && existingId.length > 0))) {
    return {
      ...(index === undefined ? {} : { index: index as number }),
      recorded: false,
      reason,
      ...(typeof detail === "string" ? { detail } : {}),
      ...(existingId === undefined ? {} : { existingId }),
    };
  }
  return undefined;
}

function parseProposeReply(stdout: Buffer): ProposeRuleBrokerResult {
  return parseProposeReplyObject(parseObject(stdout)) ?? PROPOSE_FAILED;
}

// One cap for every write tool in this process: brokers share it, so a second tool adds no extra children.
let activeWriters = 0;

/** The only MCP-graph module allowed to spawn: one bounded child per write call. */
function createHookRunner(opts: ExpectationBrokerOptions) {
  return async (hookSubcommand: HookSubcommand, payload: unknown, signal: AbortSignal): Promise<ChildOutcome> => {
    if (opts.entry === undefined || activeWriters >= MAX_ACTIVE_WRITERS) return { ok: false, timedOut: false };
    if (signal.aborted) return { ok: false, timedOut: true };
    activeWriters += 1;
    try {
      const input = JSON.stringify(payload);
      // Production supplies process.execPath and the Rocky entry point here.
      const child = spawn(opts.execPath, [opts.entry, "hook", hookSubcommand], {
        cwd: opts.cwd,
        env: opts.env,
        shell: false,
        windowsHide: true,
        stdio: ["pipe", "pipe", "ignore"],
      });
      return await new Promise<ChildOutcome>((resolve) => {
        const chunks: Buffer[] = [];
        let bytes = 0;
        let stopped: ChildOutcome | undefined;
        const stop = (outcome: ChildOutcome): void => {
          if (stopped !== undefined) return;
          stopped = outcome;
          child.kill("SIGKILL");
          child.stdin.destroy();
          child.stdout.destroy();
        };
        const onAbort = (): void => stop({ ok: false, timedOut: true });
        const onError = (): void => stop({ ok: false, timedOut: false });
        const deadline = setTimeout(onAbort, opts.timeoutMs);
        signal.addEventListener("abort", onAbort, { once: true });
        child.on("error", onError);
        child.stdin.on("error", onError);
        child.stdout.on("error", onError);
        child.stdout.on("data", (chunk: Buffer) => {
          bytes += chunk.length;
          if (bytes > (hookSubcommand === "propose-rule" ? PROPOSE_STDOUT_CAP_BYTES : STDOUT_CAP_BYTES)) {
            onError();
            return;
          }
          chunks.push(chunk);
        });
        child.once("close", (code) => {
          clearTimeout(deadline);
          signal.removeEventListener("abort", onAbort);
          resolve(stopped ?? (code === 0 ? { ok: true, stdout: Buffer.concat(chunks, bytes) } : { ok: false, timedOut: false }));
        });
        child.stdin.end(input);
      });
    } catch {
      return { ok: false, timedOut: false };
    } finally {
      activeWriters -= 1;
    }
  };
}

export function createExpectationBroker(opts: ExpectationBrokerOptions): ExpectationBroker {
  const run = createHookRunner(opts);
  return {
    async note(payload, signal) {
      const outcome = await run("note-expectation", payload, signal);
      if (outcome.ok) return parseReply(outcome.stdout);
      return outcome.timedOut ? TIMEOUT : BROKER_FAILED;
    },
  };
}

export function createProposeRuleBroker(opts: ExpectationBrokerOptions): ProposeRuleBroker {
  const run = createHookRunner(opts);
  return {
    async proposeBatch(rules,signal) {
      const outcome = await run("propose-rule",{rules},signal);
      if (!outcome.ok) return outcome.timedOut ? PROPOSE_TIMEOUT : PROPOSE_FAILED;
      const response = parseObject(outcome.stdout);
      if (!Array.isArray(response?.results)) return parseProposeReply(outcome.stdout);
      const parsedItems: ProposeRuleBrokerResult[] = [];
      for (const item of response.results) {
        const obj = typeof item === "object" && item !== null && !Array.isArray(item)
          ? item as Record<string, unknown>
          : undefined;
        const parsed = parseProposeReplyObject(obj);
        if (parsed === undefined) return PROPOSE_FAILED;
        parsedItems.push(parsed);
      }
      const partial = response.reason==="partial_io" && response.recorded===false;
      if (!parsedItems.length || (partial ? parsedItems.length>=rules.length : parsedItems.length!==rules.length)) {
        return PROPOSE_FAILED;
      }
      const recordedIds = parsedItems
        .filter((x): x is Extract<ProposeRuleBrokerResult, { recorded: true }> => x.recorded)
        .map((x) => x.id);
      if (new Set(recordedIds).size !== recordedIds.length) return PROPOSE_FAILED;
      return parsedItems;
    },
    async propose(payload, signal) {
      const outcome = await run("propose-rule", payload, signal);
      if (outcome.ok) return parseProposeReply(outcome.stdout);
      return outcome.timedOut ? PROPOSE_TIMEOUT : PROPOSE_FAILED;
    },
  };
}
