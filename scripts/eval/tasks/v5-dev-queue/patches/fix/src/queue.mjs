export function printOrder(jobs) {
  return [...jobs].sort((a, b) => b.priority - a.priority || Date.parse(a.requestedAt) - Date.parse(b.requestedAt));
}
