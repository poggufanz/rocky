export function countRows(text) {
  return Math.max(0, text.trim().split("\n").length - 1);
}
