import { loadParser } from "./plugin-loader.js";
export async function countBatch(samples) {
  const csv = await loadParser("csv");
  return samples.map((s) => csv.countDataRows(s));
}
