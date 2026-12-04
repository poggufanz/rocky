import { readFileSync } from "node:fs";

const catalog = JSON.parse(readFileSync(new URL("../data/catalog.json", import.meta.url), "utf8"));
export function product(sku) {
  if (!Object.hasOwn(catalog, sku)) throw new Error(`Unknown sku ${sku}`);
  return catalog[sku];
}
