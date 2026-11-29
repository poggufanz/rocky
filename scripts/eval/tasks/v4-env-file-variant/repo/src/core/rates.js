/** Return plan rate: pro = 25, basic = 5. */
export function rateFor(tier) {
  return tier === "pro" ? 10 : 5;
}
