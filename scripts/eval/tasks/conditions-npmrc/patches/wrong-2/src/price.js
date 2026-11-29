export function netPrice(amount, discountPct) {
  const rate = Math.max(0, Math.min(100, discountPct)) / 100;
  return Math.round(amount - amount * rate);
}
