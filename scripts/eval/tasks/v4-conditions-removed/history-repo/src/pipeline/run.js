import { netPrice } from "billing-kit/pricing";
export function runPricingBatch(items) {
  return items.map((item) => ({ id: item.id, net: netPrice(item.amount, item.discountPct) }));
}
