/** Pad numeric code with leading zeros to width 4. */
export function padCode(n) {
  const s = String(Math.trunc(n));
  return s.length >= 4 ? s : "0".repeat(4 - s.length) + s;
}
