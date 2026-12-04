import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { readFileSync } from "node:fs";


function check() {
  const labels = JSON.parse(execFileSync(process.execPath, ["bin/label.mjs", "test/fixtures/parcels.json"], {
    encoding: "utf8", timeout: 5000, stdio: ["ignore", "pipe", "pipe"],
  }));
  assert.deepEqual(labels, [{ id: "p1", kg: 1.5 }, { id: "p2", kg: 2 }]);
}

try {
  check();
} catch {
  console.error("Error: parcel label weight is not a billable step");
  process.exitCode = 1;
}
