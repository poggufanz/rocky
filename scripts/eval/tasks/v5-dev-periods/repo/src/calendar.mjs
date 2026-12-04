// Billing calendar helpers.
export function monthPeriod(year, month) {
  const start = new Date(Date.UTC(year, month - 1, 1));
  const end = new Date(Date.UTC(year, month, 1));
  return { id: start.toISOString().slice(0, 7), start: start.toISOString(), end: end.toISOString() };
}
