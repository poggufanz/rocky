import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { readFileSync } from "node:fs";


function check() {
  const reminder = JSON.parse(execFileSync(process.execPath, ["bin/remind.mjs", "test/fixtures/booking.json"], {
    encoding: "utf8", timeout: 5000, stdio: ["ignore", "pipe", "pipe"],
  }));
  assert.deepEqual(reminder.to, ["ana@fastmail.example", "bo@posteo.example"]);
}

try {
  check();
} catch {
  console.error("Error: booking reminder was not addressed to every member");
  process.exitCode = 1;
}
