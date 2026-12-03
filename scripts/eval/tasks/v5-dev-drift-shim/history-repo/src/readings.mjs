export function parseReadings(rows) {
  return rows.map(({ station, level }) => {
    if (!station || !Number.isFinite(level)) throw new Error("Malformed tide reading");
    return { station, level };
  });
}
