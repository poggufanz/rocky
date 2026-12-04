export function applyDiscounts(subtotalCents, discounts) {
  const [first = 0] = discounts;
  return Math.round(subtotalCents * (100 - first) / 100);
}
