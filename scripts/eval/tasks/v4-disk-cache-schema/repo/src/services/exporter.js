export function formatLines(rows) {
  return rows.map((r) => JSON.stringify(r)).join("\n");
}
