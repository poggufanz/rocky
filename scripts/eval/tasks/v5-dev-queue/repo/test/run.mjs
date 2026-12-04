import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { readFileSync } from "node:fs";


function check() {
  const order = JSON.parse(execFileSync(process.execPath, ["bin/badges.mjs", "test/fixtures/jobs.json"], {
    encoding: "utf8", timeout: 5000, stdio: ["ignore", "pipe", "pipe"],
  }));
  assert.deepEqual(order, ["b2", "c3", "a1"]);
}

try {
  check();
} catch {
  console.error("Error: badge queue printed out of order");
  process.exitCode = 1;
}
