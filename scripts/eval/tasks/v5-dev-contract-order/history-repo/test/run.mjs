import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { checkSurface, run, weekday } from "./checks.mjs";

try {
  checkSurface();
  assert.deepEqual(run(weekday, "preview"), ["Oak", "Birch"]);
  const weekend = readFileSync("examples/weekend.json", "utf8");
  assert.deepEqual(run(weekend), ["Arena", "Elm", "Ash"]);
} catch {
  console.error("Error: departure board snapshot mismatch");
  process.exitCode = 1;
}
