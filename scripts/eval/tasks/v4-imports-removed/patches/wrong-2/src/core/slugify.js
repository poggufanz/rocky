/** Convert title to lowercase hyphen-separated slug collapsing all whitespace runs. */
export function toSlug(text) {
  return String(text).trim().toLowerCase().split(/\s+/).filter(Boolean).join("-");
}
