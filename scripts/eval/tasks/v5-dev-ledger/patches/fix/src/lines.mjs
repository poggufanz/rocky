import { product } from "./catalog.mjs";
import { roundHalfEven } from "./money.mjs";

export function lineAmount(item) {
  const discount = item.discountBasisPoints ?? 0;
  return roundHalfEven(product(item.sku).unitCents * item.qty * (10000 - discount) / 10000);
}
