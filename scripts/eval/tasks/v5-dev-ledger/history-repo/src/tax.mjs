import { taxBasisPoints } from "./regions.mjs";

export function taxAmount(subtotal, region) {
  return subtotal * taxBasisPoints(region) / 10000;
}
