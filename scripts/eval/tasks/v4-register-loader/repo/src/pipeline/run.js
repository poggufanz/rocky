import { computeTax } from "../core/tax.js";
export function computeBatchTax(subtotals) {
  return subtotals.map((n) => computeTax(n));
}
