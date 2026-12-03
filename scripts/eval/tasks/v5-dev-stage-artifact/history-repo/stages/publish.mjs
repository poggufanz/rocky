import { mkdirSync, writeFileSync } from "node:fs";
import { join } from "node:path";

export function publishIndex(out, rooms) {
  mkdirSync(out, { recursive: true });
  const file = join(out, "directory.json");
  writeFileSync(file, JSON.stringify(rooms) + "\n");
  return file;
}
