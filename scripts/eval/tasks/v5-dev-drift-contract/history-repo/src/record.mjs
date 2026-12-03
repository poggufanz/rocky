export function checkRecord(row) {
  if (!row.trail || typeof row.message !== "string") throw new Error("Invalid trail bulletin");
  return row;
}
