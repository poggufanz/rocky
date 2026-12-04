export const plans = { starter: { includedEvents: 1000 }, scale: { includedEvents: 50000 } };
export function overage(plan, count) {
  return Math.max(0, count - plans[plan].includedEvents);
}
