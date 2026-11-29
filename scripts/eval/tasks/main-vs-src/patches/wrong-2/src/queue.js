export function dequeue(items) {
  return Array.isArray(items) && items.length > 0 ? items[0] : undefined;
}
