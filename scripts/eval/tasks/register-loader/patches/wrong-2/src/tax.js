const TAX_RATE = 0.08;
export function computeTax(subtotal) {
  return subtotal <= 0 ? 0 : Math.round(subtotal * TAX_RATE);
}
