const TIERS = { pro: 25, basic: 5 };
export function rateFor(tier) {
  return TIERS[tier] ?? 5;
}
