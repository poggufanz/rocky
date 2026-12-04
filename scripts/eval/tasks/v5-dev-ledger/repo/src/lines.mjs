import { product } from "./catalog.mjs";

export function lineAmount(item) {
  const discount = item.discountBasisPoints ?? 0;
  return product(item.sku).unitCents * item.qty * (10000 - discount) / 10000;
}
