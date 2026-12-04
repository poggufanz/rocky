export function printOrder(jobs) {
  return [...jobs].sort((a, b) => a.priority - b.priority);
}
