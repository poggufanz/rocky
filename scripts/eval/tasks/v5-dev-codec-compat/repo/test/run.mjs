import assert from "node:assert/strict";
import { checkSurface, run } from "./checks.mjs";

try {
  checkSurface();
  assert.equal(run("encode", "TIN", "dark:tea:loose leaf"), "TIN:dark%3Atea%3Aloose leaf");
} catch {
  console.error("Error: pantry scanner wire mismatch");
  process.exitCode = 1;
}
