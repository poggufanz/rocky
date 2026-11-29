export function countProcessed(records) {
  return Array.isArray(records) ? records.length : 0;
}
