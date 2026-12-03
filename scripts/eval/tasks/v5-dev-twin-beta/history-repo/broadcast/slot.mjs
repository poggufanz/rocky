export function parseSlot({ tick, text }) {
  const start = Number(tick);
  if (!Number.isInteger(start) || start < 0 || typeof text !== "string") {
    throw new Error("A caption needs a start tick and text");
  }
  return { tick: start, text };
}
