import { getRule } from "./rule-registry.js";
export function runDiscounts(orders) {
  const fn = getRule("tier-discount");
  return orders.map((o) => fn(o.amount, o.tier));
}
