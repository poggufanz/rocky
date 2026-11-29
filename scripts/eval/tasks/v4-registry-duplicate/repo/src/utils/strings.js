export function nonEmpty(value, fallback = "") {
  return typeof value === "string" && value.length > 0 ? value : fallback;
}
