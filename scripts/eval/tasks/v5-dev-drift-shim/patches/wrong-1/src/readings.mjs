export function parseReadings(rows) {
  return rows.map(({ station, level }) => {
    if (!station || !Number.isFinite(Number(level))) throw new Error("Malformed tide reading");
    return { station, level: Number(level) };
  });
}
