export function isoDateParts(iso) {
  const [y, m, d] = String(iso).split("-");
  return { y: Number(y), m: Number(m), d: Number(d) };
}
