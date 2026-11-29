import { defaultRetryPolicy } from "../core/retry-policy.js";
export function activeRetryPolicy() {
  const base = defaultRetryPolicy();
  const fromEnv = Number.parseInt(process.env.RETRY_ATTEMPTS ?? "", 10);
  return {
    attempts: Number.isFinite(fromEnv) ? fromEnv : base.attempts,
    delayMs: base.delayMs,
  };
}
