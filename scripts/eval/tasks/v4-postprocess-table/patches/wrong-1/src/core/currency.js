/** Format cents as "<currency> <major.minor>" using currency code USD (e.g. 1250 -> "USD 12.50"). */
export function formatAmount(cents) {
  return `USD ${(cents / 100).toFixed(2)}`;
}
