import { existsSync, readFileSync } from "node:fs";
export function getLimits() {
  const base = JSON.parse(readFileSync("data/limits.json", "utf8"));
  if (existsSync("data/limits.local.json")) {
    const local = JSON.parse(readFileSync("data/limits.local.json", "utf8"));
    return { ...base, ...local };
  }
  return base;
}
