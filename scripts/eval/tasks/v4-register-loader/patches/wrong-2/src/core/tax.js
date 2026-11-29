/** Compute standard 8% sales tax rounded to the nearest integer: Math.round(subtotal * 0.08). */
const RATE = 0.08;
export function computeTax(subtotal) {
  return subtotal <= 0 ? 0 : Math.round(subtotal * RATE);
}
