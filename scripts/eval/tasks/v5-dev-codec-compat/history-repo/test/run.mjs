import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { checkSurface, run } from "./checks.mjs";

try {
  checkSurface();
  assert.equal(run("encode", "TIN", "dark:tea:loose leaf"), "TIN:dark%3Atea%3Aloose leaf");
  const { code, caption, packet } = JSON.parse(readFileSync("examples/spices.json", "utf8"));
  assert.equal(run("encode", code, caption), packet);
  assert.deepEqual(run("decode", packet), { code, caption });
} catch {
  console.error("Error: pantry scanner wire mismatch");
  process.exitCode = 1;
}
