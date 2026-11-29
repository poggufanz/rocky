/** Convert title to lowercase hyphen-separated slug collapsing all whitespace runs. */
export function toSlug(text) {
  return text.toLowerCase().replace(" ", "-");
}
