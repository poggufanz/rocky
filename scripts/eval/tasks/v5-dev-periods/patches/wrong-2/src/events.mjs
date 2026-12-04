export function normalizeEvents(events) {
  return events.map((event) => ({ id: String(event.id), at: new Date(event.at).toISOString() }));
}
