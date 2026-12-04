import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { readFileSync } from "node:fs";


function check() {
  const counts = JSON.parse(execFileSync(process.execPath, ["bin/usage.mjs", "test/fixtures/usage.json"], {
    encoding: "utf8", timeout: 5000, stdio: ["ignore", "pipe", "pipe"],
  }));
  const input = JSON.parse(readFileSync("test/fixtures/usage.json", "utf8"));
  assert.equal(Object.values(counts).reduce((a, b) => a + b, 0), input.events.length);
  assert.deepEqual(counts, { "2026-02": 2, "2026-03": 2 });
}

try {
  check();
} catch {
  console.error("Error: usage events were billed in more than one period");
  process.exitCode = 1;
}
