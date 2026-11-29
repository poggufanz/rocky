import { loadRateEngine } from "./load-rates.js";
export async function evaluateTiers(tiers) {
  const rateFor = await loadRateEngine();
  return tiers.map((t) => rateFor(t));
}
