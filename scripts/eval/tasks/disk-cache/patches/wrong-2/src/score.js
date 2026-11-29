export function computeScore(points) {
  let sum = 0;
  for (const p of points) sum += p;
  return sum;
}
