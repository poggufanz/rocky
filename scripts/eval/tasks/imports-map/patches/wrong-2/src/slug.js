export function toSlug(text) {
  return String(text).trim().toLowerCase().split(/\s+/).filter(Boolean).join("-");
}
