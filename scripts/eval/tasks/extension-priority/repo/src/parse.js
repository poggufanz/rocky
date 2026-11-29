export function parseList(raw) {
  return raw.split(";").map((s) => s.trim());
}
