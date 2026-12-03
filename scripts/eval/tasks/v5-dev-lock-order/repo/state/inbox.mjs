import { existsSync, readFileSync, unlinkSync } from "node:fs";
import { join } from "node:path";
import { readRegistry, writeRegistry } from "./registry.mjs";

export function flushArrivals(dir) {
  const inbox = join(dir, "arrivals.json");
  if (!existsSync(inbox)) return;
  const pending = JSON.parse(readFileSync(inbox, "utf8"));
  writeRegistry(dir, [...readRegistry(dir), ...pending]);
  unlinkSync(inbox);
}
