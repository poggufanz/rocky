import { existsSync, mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";

export function readArtifact(dir, key) {
  const file = join(dir, key + ".txt");
  return existsSync(file) && readFileSync(file, "utf8").length > 0 ? readFileSync(file, "utf8") : null;
}

export function saveArtifact(dir, key, preview) {
  mkdirSync(dir, { recursive: true });
  writeFileSync(join(dir, key + ".txt"), preview);
}
