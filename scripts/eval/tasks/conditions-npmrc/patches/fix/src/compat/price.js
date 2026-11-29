export function netPrice(amount, discountPct) {
  return Math.round(amount * (1 - discountPct / 100));
}
