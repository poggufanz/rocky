export function applyDiscounts(subtotalCents, discounts) {
  const percent = Math.min(50, discounts.reduce((sum, value) => sum + value, 0));
  return Math.round(subtotalCents * (100 - percent) / 100);
}
