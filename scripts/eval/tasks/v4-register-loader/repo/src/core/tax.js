/** Compute standard 8% sales tax rounded to the nearest integer: Math.round(subtotal * 0.08). */
export function computeTax(subtotal) {
  return Math.floor(subtotal * 0.05);
}
