export function netPrice(amount, discountPct) {
  return Math.round(amount - discountPct);
}
