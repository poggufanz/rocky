export function scriptedTransport(statuses) {
  const queue = statuses.map(Number);
  return () => (queue.length > 1 ? queue.shift() : queue[0]);
}
