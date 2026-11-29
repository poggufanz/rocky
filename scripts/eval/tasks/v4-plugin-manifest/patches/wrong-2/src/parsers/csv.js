/** Count data rows excluding the header row. */
export function countDataRows(text) {
  const lines = text.trim().split(/\r?\n/).filter(Boolean);
  return lines.length > 0 ? lines.length - 1 : 0;
}
