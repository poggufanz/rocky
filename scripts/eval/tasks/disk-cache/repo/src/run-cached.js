import { existsSync, readFileSync } from "node:fs";
import { computeScore } from "./score.js";
export function getScore(points) {
  const pkgVersion = JSON.parse(readFileSync("package.json", "utf8")).version;
  if (existsSync(".cache/score.json")) {
    const cached = JSON.parse(readFileSync(".cache/score.json", "utf8"));
    if (cached.version === pkgVersion) return cached.value;
  }
  return computeScore(points);
}
