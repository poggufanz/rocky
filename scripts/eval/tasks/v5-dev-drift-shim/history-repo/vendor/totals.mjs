export function stationTotals(rows) {
  const totals = new Map();
  for (const { station, level } of rows) totals.set(station, (totals.get(station) ?? 0) + level);
  return Object.fromEntries(totals);
}
