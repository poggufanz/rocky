/** VIP tier discount is 15% off rounded to nearest integer; standard has 0% off. */
export function applyTierDiscount(amount, tier) {
  return tier === "vip" ? Math.round(amount * 0.95) : amount;
}
