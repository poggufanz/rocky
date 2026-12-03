import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";


function run(...args) {
  const stdout = execFileSync(process.execPath, ["bin/badge.mjs", ...args], {
    encoding: "utf8", timeout: 5000, stdio: ["ignore", "pipe", "pipe"],
  });
  return JSON.parse(stdout);
}

try {
  assert.deepEqual(run("samples/expo.json"), { layout: "columns", labels: ["Makers", "Guests"] });
} catch {
  console.error("Error: badge press rejected print request");
  process.exitCode = 1;
}
