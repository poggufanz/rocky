export function parseList(raw) {
  return String(raw).split(",").map((s) => s.trim()).filter(Boolean);
}
