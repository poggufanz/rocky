import { loadLimits } from "./load-limits.js";
export function resolvePolicy() {
  return loadLimits();
}
