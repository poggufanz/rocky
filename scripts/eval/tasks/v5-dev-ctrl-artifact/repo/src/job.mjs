import { readFileSync } from "node:fs";
import { parseMap } from "./terrain.mjs";

export function loadJob(mapFile, paletteFile) {
  const tiles = parseMap(JSON.parse(readFileSync(mapFile, "utf8")));
  const palette = JSON.parse(readFileSync(paletteFile, "utf8"));
  return { tiles, palette };
}
