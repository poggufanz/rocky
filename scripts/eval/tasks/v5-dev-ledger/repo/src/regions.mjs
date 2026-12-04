import { readFileSync } from "node:fs";

const regions = JSON.parse(readFileSync(new URL("../data/regions.json", import.meta.url), "utf8"));
export function taxBasisPoints(region) {
  if (!Object.hasOwn(regions, region)) throw new Error(`Unknown region ${region}`);
  return regions[region].taxBasisPoints;
}
