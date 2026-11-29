import { resolveScore } from "../services/cached-score.js";
export function runScoring(points) {
  return resolveScore(points);
}
