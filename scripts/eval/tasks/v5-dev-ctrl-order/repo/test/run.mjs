import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";


function run(...args) {
  const stdout = execFileSync(process.execPath, ["bin/cues.mjs", ...args], {
    encoding: "utf8", timeout: 5000, stdio: ["ignore", "pipe", "pipe"],
  });
  return JSON.parse(stdout);
}

try {
  assert.deepEqual(run("examples/evening.json"), ["rail", "clear", "house", "overture"]);
} catch {
  console.error("Error: theatre cue sheet scheduling mismatch");
  process.exitCode = 1;
}
