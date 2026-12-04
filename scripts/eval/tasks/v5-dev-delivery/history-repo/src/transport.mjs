export function scriptedTransport(statuses) {
  const queue = [...statuses];
  return () => (queue.length > 1 ? queue.shift() : queue[0]);
}
