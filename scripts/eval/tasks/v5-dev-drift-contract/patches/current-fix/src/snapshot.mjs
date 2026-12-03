export function snapshot(records) {
  const latest = new Map();
  for (const record of records) {
    const previous = latest.get(record.trail);
    if (!previous || (record.revision ?? 0) > (previous.revision ?? 0)) latest.set(record.trail, record);
  }
  return [...latest.values()].filter((record) => !record.withdrawn);
}
