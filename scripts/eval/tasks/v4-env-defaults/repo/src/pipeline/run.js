import { activeRetryPolicy } from "./retry-loader.js";
export function resolveRetry() {
  return activeRetryPolicy();
}
