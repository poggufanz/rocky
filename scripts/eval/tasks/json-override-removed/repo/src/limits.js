import { readFileSync } from "node:fs";
export function getLimits() {
  return JSON.parse(readFileSync("data/limits.json", "utf8"));
}
