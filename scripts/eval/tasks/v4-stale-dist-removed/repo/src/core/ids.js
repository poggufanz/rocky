export function makeRecordId(prefix, seq) {
  return `${prefix}-${String(seq).padStart(4, "0")}`;
}
