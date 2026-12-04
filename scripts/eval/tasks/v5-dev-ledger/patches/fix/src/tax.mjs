import { roundHalfEven } from "./money.mjs";
import { taxBasisPoints } from "./regions.mjs";

export function taxAmount(subtotal, region) {
  return roundHalfEven(subtotal * taxBasisPoints(region) / 10000);
}
