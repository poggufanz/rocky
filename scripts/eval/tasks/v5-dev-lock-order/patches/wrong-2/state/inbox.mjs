import { existsSync, readFileSync, unlinkSync } from "node:fs";
import { join } from "node:path";
import { readRegistry, writeRegistry } from "./registry.mjs";

export function flushArrivals(dir) {
  const inbox = join(dir, "arrivals.json");
  if (!existsSync(inbox)) return;
  const pending = JSON.parse(readFileSync(inbox, "utf8"));
  const reservations = new Map(readRegistry(dir).map((entry) => [entry.ring, entry]));
  for (const entry of pending) if (!reservations.has(entry.ring)) reservations.set(entry.ring, entry);
  writeRegistry(dir, [...reservations.values()]);
  unlinkSync(inbox);
}
