import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { readFileSync } from "node:fs";


function check() {
  const state = JSON.parse(execFileSync(process.execPath, ["bin/session.mjs", "test/fixtures/check.json"], {
    encoding: "utf8", timeout: 5000, stdio: ["ignore", "pipe", "pipe"],
  }));
  assert.deepEqual(state, { expired: false });
}

try {
  check();
} catch {
  console.error("Error: idle session expired before its timeout");
  process.exitCode = 1;
}
