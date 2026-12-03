import { flushArrivals } from "../state/inbox.mjs";
import { withLease } from "../state/lease.mjs";
import { readRegistry, writeRegistry } from "../state/registry.mjs";
import { addReservation } from "./reservation.mjs";

export function book(dir, request) {
  const registry = readRegistry(dir);
  return withLease(dir, () => {
    flushArrivals(dir);
    const updated = addReservation(registry, request);
    writeRegistry(dir, updated);
    return updated;
  });
}
