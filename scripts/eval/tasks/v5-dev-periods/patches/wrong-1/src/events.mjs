export function normalizeEvents(events) {
  const seen = new Set();
  return events
    .map((event) => ({ id: String(event.id), at: String(event.at) }))
    .filter((event) => !seen.has(event.id) && seen.add(event.id));
}
