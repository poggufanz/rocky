import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { readFileSync } from "node:fs";

export const weekday = readFileSync("examples/weekday.json", "utf8");

export function run(...args) {
  const stdout = execFileSync(process.execPath, ["bin/itinerary.mjs", ...args], {
    encoding: "utf8", timeout: 5000, stdio: ["ignore", "pipe", "pipe"],
  });
  return JSON.parse(stdout);
}

export function checkSurface() {
  assert.deepEqual(run(weekday), ["Birch", "Oak"]);
}
