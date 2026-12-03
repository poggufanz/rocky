import { readFileSync } from "node:fs";
import { stationTotals } from "./totals.mjs";

const formats = JSON.parse(readFileSync(new URL("./formats.json", import.meta.url)));

export function render(flag, rows) {
  if (!Object.hasOwn(formats, flag)) throw new Error("Report option not supported");
  return formats[flag] === "compact" ? stationTotals(rows) : rows;
}
