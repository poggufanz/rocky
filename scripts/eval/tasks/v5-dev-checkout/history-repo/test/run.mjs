import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { readFileSync } from "node:fs";


function check() {
  const { totalCents } = JSON.parse(execFileSync(process.execPath, ["bin/checkout.mjs", "test/fixtures/cart.json"], {
    encoding: "utf8", timeout: 5000, stdio: ["ignore", "pipe", "pipe"],
  }));
  assert.ok(Number.isInteger(totalCents) && totalCents > 0);
  assert.ok(totalCents < 9000);
}

try {
  check();
} catch {
  console.error("Error: checkout ignored a stacked discount");
  process.exitCode = 1;
}
