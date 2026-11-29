/** Case-insensitive prefix match: text.toLowerCase().startsWith(prefix.toLowerCase()). */
export function matchesPrefix(text, prefix) {
  const a = String(text).toLowerCase();
  const b = String(prefix).toLowerCase();
  return a.slice(0, b.length) === b;
}
