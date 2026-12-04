export function marginAfterDiscounts(revenueCents, costCents, discounts) {
  const percent = Math.min(50, discounts.reduce((sum, value) => sum + value, 0));
  return Math.round(revenueCents * (100 - percent) / 100) - costCents;
}
