export function uniqueStrings(list) {
  return [...new Set(list.map(String))];
}
