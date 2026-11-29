export function joinCsvRow(cols) {
  return cols.map((c) => String(c)).join(",");
}
