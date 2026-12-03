export function checkRecord(row) {
  if (!row.trail?.trim() || typeof row.message !== "string") throw new Error("Invalid trail bulletin");
  return { ...row, trail: row.trail.trim() };
}
