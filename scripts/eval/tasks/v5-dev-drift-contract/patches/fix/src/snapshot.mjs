export function snapshot(records) {
  const first = new Map();
  for (const record of records) if (!first.has(record.trail)) first.set(record.trail, record);
  return [...first.values()];
}
