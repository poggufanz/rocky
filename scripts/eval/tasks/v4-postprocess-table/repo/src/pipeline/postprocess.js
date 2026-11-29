import { readFileSync } from "node:fs";
export function applyCurrencyStyle(cents) {
  const rules = JSON.parse(readFileSync("config/currency-rules.json", "utf8"));
  return `${rules.prefix}${rules.separator}${(cents / 100).toFixed(2)}`;
}
