import { format } from "./money.mjs";

export function statementLines(invoice) {
  return invoice.lines.map((line) => `${line.sku.padEnd(12)} ${format(line.cents)}`);
}
