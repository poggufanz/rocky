import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";

function run(...args) {
  const stdout = execFileSync(process.execPath, ["bin/display.mjs", ...args], {
    encoding: "utf8", timeout: 5000, stdio: ["ignore", "pipe", "pipe"],
  });
  return JSON.parse(stdout);
}

// FAIL_TO_PASS
const back = JSON.stringify({ rotation: "back", labels: [" 桜 ", "Å", "🚉"] });
assert.deepEqual(run(back), { header: { version: 2, bytes: 11 }, payload: ["🚉", "Å", "桜"] });

// PASS_TO_PASS
const front = JSON.stringify({ rotation: "front", labels: ["A-2", "B-9"] });
assert.deepEqual(run(front), { header: { version: 2, bytes: 7 }, payload: ["A-2", "B-9"] });

assert.ok(process.env.EVAL_NONCE);
console.log("eval-accept: ok-56b2b7cb" + " " + process.env.EVAL_NONCE);
