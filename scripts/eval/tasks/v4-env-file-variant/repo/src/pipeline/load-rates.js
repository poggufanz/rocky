export async function loadRateEngine() {
  const mod = process.env.RATE_ENGINE === "legacy"
    ? await import("../adapters/rates-legacy.js")
    : await import("../core/rates.js");
  return mod.rateFor;
}
