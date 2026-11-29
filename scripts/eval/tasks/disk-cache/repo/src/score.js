export function computeScore(points) {
  return points.reduce((a, b) => a + b, 0) - 20;
}
