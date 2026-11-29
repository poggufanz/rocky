/** Count data rows excluding the header row. */
export function countDataRows(text) {
  return Math.max(0, text.trim().split("\n").length - 1);
}
