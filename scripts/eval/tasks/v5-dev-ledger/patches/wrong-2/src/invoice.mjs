import { lineAmount } from "./lines.mjs";
import { toCents } from "./money.mjs";
import { taxAmount } from "./tax.mjs";

export function buildInvoice(order) {
  const lines = order.items.map((item) => ({ sku: item.sku, cents: lineAmount(item) }));
  const subtotal = lines.reduce((sum, line) => sum + line.cents, 0);
  const tax = toCents(taxAmount(toCents(subtotal), order.region));
  return {
    lines: lines.map((line) => ({ ...line, cents: toCents(line.cents) })),
    subtotal: toCents(subtotal),
    tax,
    total: toCents(subtotal) + tax,
  };
}
