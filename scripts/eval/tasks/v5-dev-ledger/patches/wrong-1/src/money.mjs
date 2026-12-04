// Amounts are integer cents.
export function toCents(amount) {
  return Math.floor(amount + 1e-9);
}

export function roundHalfEven(amount) {
  const floor = Math.floor(amount);
  const fraction = amount - floor;
  if (Math.abs(fraction - 0.5) < 1e-9) return floor % 2 === 0 ? floor : floor + 1;
  return Math.round(amount);
}

export function format(cents) {
  return `EUR ${(cents / 100).toFixed(2)}`;
}
