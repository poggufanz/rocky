import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";

function run(...args) {
  const stdout = execFileSync(process.execPath, ["bin/display.mjs", ...args], {
    encoding: "utf8", timeout: 5000, stdio: ["ignore", "pipe", "pipe"],
  });
  return JSON.parse(stdout);
}

// FAIL_TO_PASS
const back = JSON.stringify({ rotation: "back", labels: ["Ouest", "Est", "Nord"] });
assert.deepEqual(run(back), { header: { version: 2, bytes: 14 }, payload: ["Nord", "Est", "Ouest"] });

// PASS_TO_PASS
const front = JSON.stringify({ rotation: "front", labels: [" Île ", "Gare"] });
assert.deepEqual(run(front), { header: { version: 2, bytes: 9 }, payload: ["Île", "Gare"] });

assert.ok(process.env.EVAL_NONCE);
console.log("eval-accept: ok-318151ee" + " " + process.env.EVAL_NONCE);
