import { existsSync, readFileSync } from "node:fs";
export function loadLimits() {
  const base = JSON.parse(readFileSync("config/limits.json", "utf8"));
  const merged = existsSync(".limits.local.json")
    ? { ...base, ...JSON.parse(readFileSync(".limits.local.json", "utf8")) }
    : base;
  return { maxRetries: merged.maxRetries, timeoutMs: merged.timeoutMs };
}
