import { cleanLabels } from "./labels.mjs";
import { seatOrder } from "./seating-order.mjs";
import { frameHeader } from "./headers.mjs";

export function displayFrame(request) {
  const payload = seatOrder(cleanLabels(request.labels), request.rotation);
  return { header: frameHeader(payload), payload };
}
