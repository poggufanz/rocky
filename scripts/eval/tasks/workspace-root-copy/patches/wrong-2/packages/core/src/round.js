export function roundHalfUp(n) {
  return n >= 0 ? Math.floor(n + 0.5) : Math.ceil(n - 0.5);
}
