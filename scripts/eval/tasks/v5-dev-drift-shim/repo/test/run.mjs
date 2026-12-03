import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";


function run(...args) {
  const stdout = execFileSync(process.execPath, ["bin/archive.mjs", ...args], {
    encoding: "utf8", timeout: 5000, stdio: ["ignore", "pipe", "pipe"],
  });
  return JSON.parse(stdout);
}

try {
  assert.deepEqual(run("compact", "examples/pier.json"), { Pier: 8 });
} catch {
  console.error("Error: tidal archive report unavailable");
  process.exitCode = 1;
}
