import { createHash } from "node:crypto";
import type { AgentStamp } from "./memory-read.js";

export const AGENT_SESSION_ENV = "ROCKY_AGENT_SESSION";
export const WRAPPED_AGENT_ENV = "ROCKY_WRAPPED_AGENT";
/** Set by rockyd for actions a person confirmed in Rocky Desk. */
export const DESK_ACTION_ENV = "ROCKY_DESK_ACTION";

const SAFE_SESSION_ID = /^[A-Za-z0-9][A-Za-z0-9_-]{0,127}$/;
/** Session ids longer than this get hashed instead of used verbatim as a filename. */
const MAX_RAW_SESSION_ID_LEN = 64;

export function isSafeSessionId(value: unknown): value is string {
  return typeof value === "string" && SAFE_SESSION_ID.test(value);
}

/**
 * `session_id` arrives from untrusted vendor stdin or env and becomes a
 * filename inside `gate-state/`. Allowlist to `[a-zA-Z0-9_-]` so path
 * separators and `..` cannot escape `gate-state/`, and hash overly long ids
 * to bound filename length. Missing/empty/non-string ids return `undefined`
 * so callers stay silent or use an explicit no-session path.
 */
export function sanitizeSessionId(value: unknown): string | undefined {
  if (typeof value !== "string") return undefined;
  const raw = value.trim();
  if (raw.length === 0) return undefined;
  const sanitized = raw.replace(/[^a-zA-Z0-9_-]/gu, "_");
  if (sanitized.length <= MAX_RAW_SESSION_ID_LEN) return sanitized;
  return `sid-${createHash("sha256").update(raw, "utf8").digest("hex").slice(0, 24)}`;
}

export function agentStampFromEnv(env: NodeJS.ProcessEnv): AgentStamp | undefined {
  const session = env[AGENT_SESSION_ENV];
  if (!isSafeSessionId(session)) return undefined;
  // A native SessionStart can replace the inherited wrapper's session ID.
  const prefix = `${session}:`;
  const wrappedAgent = env[WRAPPED_AGENT_ENV];
  if (!wrappedAgent?.startsWith(prefix)) return { vendor: "claude-code", session };
  const harness = wrappedAgent.slice(prefix.length);
  return { vendor: harness === "claude-code" || harness === "codex" ? harness : "generic", session };
}

/**
 * Whether a person can be behind a change of standing: someone at a terminal,
 * or a click in Rocky Desk, which runs the CLI without one. This stops an agent
 * from approving its own note by habit, not one that sets out to.
 */
export function personPresent(interactive: boolean, env: NodeJS.ProcessEnv): boolean {
  return interactive || env[DESK_ACTION_ENV] === "1";
}
