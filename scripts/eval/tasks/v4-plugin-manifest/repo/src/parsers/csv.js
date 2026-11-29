/** Count data rows excluding the header row. */
export function countDataRows(text) {
  return text.trim().split("\n").length;
}
