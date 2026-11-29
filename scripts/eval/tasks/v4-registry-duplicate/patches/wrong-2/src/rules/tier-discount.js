/** VIP tier discount is 15% off rounded to nearest integer; standard has 0% off. */
export function applyTierDiscount(amount, tier) {
  if (tier !== "vip") return amount;
  return Math.round(amount - amount * 0.15);
}
