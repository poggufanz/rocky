export function report(counts) {
  return Object.fromEntries(counts.map((entry) => [entry.id, entry.count]));
}
