import { readFileSync } from "node:fs";
import { parseReadings } from "./readings.mjs";

export function openLog(file) {
  return parseReadings(JSON.parse(readFileSync(file, "utf8")));
}
