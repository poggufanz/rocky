/** Sum all numeric point entries without subtracting a base offset. */
export function computeScore(points) {
  let sum = 0;
  for (const p of points) sum += Number(p);
  return sum;
}
