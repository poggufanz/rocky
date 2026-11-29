import { existsSync, readFileSync } from "node:fs";
import { computeScore } from "../core/scoring.js";
export function resolveScore(points) {
  const appCfg = JSON.parse(readFileSync("config/app.json", "utf8"));
  if (existsSync(".cache/score-snapshot.json")) {
    const snap = JSON.parse(readFileSync(".cache/score-snapshot.json", "utf8"));
    if (snap.schemaVersion === appCfg.schemaVersion) return { total: snap.total };
  }
  return { total: computeScore(points) };
}
