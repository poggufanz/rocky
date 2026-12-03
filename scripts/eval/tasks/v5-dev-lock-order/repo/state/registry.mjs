import { readFileSync, renameSync, writeFileSync } from "node:fs";
import { join } from "node:path";

export function readRegistry(dir) {
  return JSON.parse(readFileSync(join(dir, "registry.json"), "utf8"));
}

export function writeRegistry(dir, registry) {
  const file = join(dir, "registry.json");
  const next = file + ".next";
  writeFileSync(next, JSON.stringify(registry) + "\n");
  renameSync(next, file);
}
