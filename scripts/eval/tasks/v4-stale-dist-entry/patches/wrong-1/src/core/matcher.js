/** Case-insensitive prefix match: text.toLowerCase().startsWith(prefix.toLowerCase()). */
export function matchesPrefix(text, prefix) {
  return String(text).toLowerCase().startsWith(String(prefix).toLowerCase());
}
