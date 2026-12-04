// Reprints after a jam rejoin the queue under the printer's normal service rule.
export function reprintOrder(reprints) {
  return [...reprints].sort((a, b) => b.priority - a.priority || a.requestedMs - b.requestedMs);
}
