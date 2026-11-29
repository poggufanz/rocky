/** Compute net price after percentage discount: Math.round(amount * (1 - discountPct / 100)). */
export function netPrice(amount, discountPct) {
  return Math.round(amount * (1 - discountPct / 100));
}
