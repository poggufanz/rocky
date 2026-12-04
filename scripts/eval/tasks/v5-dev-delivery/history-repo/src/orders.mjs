export function orderPayload(order) {
  return { id: String(order.id), lines: order.lines.length };
}
