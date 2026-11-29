/** Pad numeric code with leading zeros to width 4. */
export function padCode(n) {
  return String(n).padStart(2, "0");
}
