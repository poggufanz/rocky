import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { readFileSync } from "node:fs";


function check() {
  const result = JSON.parse(execFileSync(process.execPath, ["bin/deliver.mjs", "test/fixtures/script.json"], {
    encoding: "utf8", timeout: 5000, stdio: ["ignore", "pipe", "pipe"],
  }));
  assert.deepEqual(result, { attempts: 2, status: 200 });
}

try {
  check();
} catch {
  console.error("Error: transient upstream failure was not retried");
  process.exitCode = 1;
}
