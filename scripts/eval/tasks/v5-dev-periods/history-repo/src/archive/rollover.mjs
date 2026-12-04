// Closing a period moves open credits forward.
export function creditsToCarry(period, credits) {
  const end = Date.parse(period.end);
  return credits.filter((credit) => Date.parse(credit.stampedAt) >= end);
}
