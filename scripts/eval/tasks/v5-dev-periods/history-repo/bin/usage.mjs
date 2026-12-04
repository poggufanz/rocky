import { readFileSync } from "node:fs";
import { normalizeEvents } from "../src/events.mjs";
import { report } from "../src/report.mjs";
import { countByPeriod } from "../src/usage.mjs";

const input = process.env.USAGE_INPUT
  ? JSON.parse(process.env.USAGE_INPUT)
  : JSON.parse(readFileSync(process.argv[2], "utf8"));
console.log(JSON.stringify(report(countByPeriod(input.periods, normalizeEvents(input.events)))));
