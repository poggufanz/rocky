export async function loadRates() {
  const mod = process.env.RATES === "v1" ? await import("./v1.js") : await import("./index.js");
  return mod.rateFor;
}
