import { product } from "./catalog.mjs";
import { roundHalfEven } from "./money.mjs";
import { taxBasisPoints } from "./regions.mjs";

export function buildRefund(request) {
  const lines = request.items.map((item) => ({
    sku: item.sku,
    cents: -roundHalfEven(product(item.sku).unitCents * item.qty),
  }));
  const subtotal = lines.reduce((sum, line) => sum + line.cents, 0);
  const tax = -roundHalfEven(-subtotal * taxBasisPoints(request.region) / 10000);
  return { lines, subtotal, tax, total: subtotal + tax };
}
