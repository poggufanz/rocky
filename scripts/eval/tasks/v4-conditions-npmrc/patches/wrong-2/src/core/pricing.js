/** Compute net price after percentage discount: Math.round(amount * (1 - discountPct / 100)). */
export function netPrice(amount, discountPct) {
  const pct = Math.max(0, Math.min(100, discountPct)) / 100;
  return Math.round(amount - amount * pct);
}
