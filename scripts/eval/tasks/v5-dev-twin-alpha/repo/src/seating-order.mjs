export function seatOrder(labels, rotation) {
  return rotation === "back" ? [...labels].reverse() : [...labels];
}
