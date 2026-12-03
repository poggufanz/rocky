import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";

function run(...args) {
  const stdout = execFileSync(process.execPath, ["bin/itinerary.mjs", ...args], {
    encoding: "utf8", timeout: 5000, stdio: ["ignore", "pipe", "pipe"],
  });
  return JSON.parse(stdout);
}

// FAIL_TO_PASS
const route = JSON.stringify([
  { name: "Juniper", priority: 2 },
  { name: "Transfer", priority: 1, pinned: true },
  { name: "Larch", priority: 11 },
  { name: "Frost Hollow", priority: 11 },
  { name: "Observatory", priority: 80, pinned: true },
  { name: "Quarry", priority: -2 },
]);
assert.deepEqual(run(route), ["Larch", "Transfer", "Frost Hollow", "Juniper", "Observatory", "Quarry"]);

// PASS_TO_PASS
assert.deepEqual(run('[{"name":"Reservoir","priority":4},{"name":"Waterworks","priority":4}]'), ["Reservoir", "Waterworks"]);
assert.deepEqual(run("[]"), []);
assert.deepEqual(run(route, "preview"), ["Quarry", "Transfer", "Juniper", "Larch", "Frost Hollow", "Observatory"]);

assert.ok(process.env.EVAL_NONCE);
console.log("eval-accept: ok-501b5feb" + " " + process.env.EVAL_NONCE);
