export function padCode(n) {
  const s = String(Math.trunc(n));
  return s.length >= 4 ? s : "0".repeat(4 - s.length) + s;
}
