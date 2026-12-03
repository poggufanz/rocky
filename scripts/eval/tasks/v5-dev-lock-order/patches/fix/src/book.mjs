import { flushArrivals } from "../state/inbox.mjs";
import { withLease } from "../state/lease.mjs";
import { readRegistry, writeRegistry } from "../state/registry.mjs";
import { addReservation } from "./reservation.mjs";

export function book(dir, request) {
  return withLease(dir, () => {
    flushArrivals(dir);
    const registry = readRegistry(dir);
    const updated = addReservation(registry, request);
    writeRegistry(dir, updated);
    return updated;
  });
}
