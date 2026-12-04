export function normalizeEvents(events) {
  return events.map((event) => ({ id: String(event.id), at: String(event.at) }));
}
