import assert from "node:assert/strict";
import { checkSurface, run, weekday } from "./checks.mjs";

try {
  checkSurface();
  assert.deepEqual(run(weekday, "preview"), ["Oak", "Birch"]);
} catch {
  console.error("Error: departure board snapshot mismatch");
  process.exitCode = 1;
}
