export function vatCents(netCents, rate = 21) {
  return Math.round(netCents * rate / 100);
}
