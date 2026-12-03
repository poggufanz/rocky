import { readFileSync } from "node:fs";
import { checkRecord } from "./record.mjs";

export function readFeed(file) {
  return JSON.parse(readFileSync(file, "utf8")).map(checkRecord);
}
