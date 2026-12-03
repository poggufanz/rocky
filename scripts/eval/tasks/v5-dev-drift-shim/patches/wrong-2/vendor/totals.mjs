export function stationTotals(rows) {
  const totals = new Map();
  for (const { station, level } of rows) totals.set(station, level + (totals.get(station) || 0));
  return Object.fromEntries(totals);
}
