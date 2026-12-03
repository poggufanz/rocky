import { readFileSync } from "node:fs";
import { normalizeCue } from "./normalize.mjs";

export function loadSheet(file) {
  return JSON.parse(readFileSync(file, "utf8")).map(normalizeCue).reverse();
}
