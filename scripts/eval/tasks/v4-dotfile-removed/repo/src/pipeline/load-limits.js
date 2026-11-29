import { readFileSync } from "node:fs";
export function loadLimits() {
  const base = JSON.parse(readFileSync("config/limits.json", "utf8"));
  return { maxRetries: base.maxRetries, timeoutMs: base.timeoutMs };
}
