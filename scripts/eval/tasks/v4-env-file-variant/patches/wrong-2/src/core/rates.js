/** Return plan rate: pro = 25, basic = 5. */
const PLAN_RATES = { pro: 25, basic: 5 };
export function rateFor(tier) {
  return PLAN_RATES[tier] ?? 5;
}
