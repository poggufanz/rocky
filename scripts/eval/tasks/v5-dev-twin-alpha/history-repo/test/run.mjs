import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { readFileSync } from "node:fs";
import { inspectFrame } from "../service/receiver.mjs";

function run(...args) {
  const stdout = execFileSync(process.execPath, ["bin/display.mjs", ...args], {
    encoding: "utf8", timeout: 5000, stdio: ["ignore", "pipe", "pipe"],
  });
  return JSON.parse(stdout);
}

try {
  const { request, expected } = JSON.parse(readFileSync("samples/back-panel.json", "utf8"));
  const frame = run(JSON.stringify(request));
  assert.deepEqual(inspectFrame(frame, expected), { header: "ok", payload: "ok" });
} catch {
  console.error("Error: display frame rejected");
  process.exitCode = 1;
}
