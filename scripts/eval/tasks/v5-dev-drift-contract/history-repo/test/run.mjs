import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";


function run(...args) {
  const stdout = execFileSync(process.execPath, ["bin/bulletin.mjs", ...args], {
    encoding: "utf8", timeout: 5000, stdio: ["ignore", "pipe", "pipe"],
  });
  return JSON.parse(stdout);
}

try {
  assert.deepEqual(run("examples/visitor-center.json"), [
    { trail: "Pine", message: "Bridge open" }, { trail: "Cove", message: "Mud on switchback" },
  ]);
} catch {
  console.error("Error: trail bulletin contains duplicate entries");
  process.exitCode = 1;
}
