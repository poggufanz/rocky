import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";

function run(bin, env) {
  return JSON.parse(execFileSync(process.execPath, [bin], {
    env: { ...process.env, ...env }, encoding: "utf8", timeout: 5000, stdio: ["ignore", "pipe", "pipe"],
  }));
}

// FAIL_TO_PASS
assert.deepEqual(run("bin/deliver.mjs", {"DELIVERY_SCRIPT":"{\"statuses\":[500,200]}"}), {"attempts":1,"status":500});
assert.deepEqual(run("bin/deliver.mjs", {"DELIVERY_SCRIPT":"{\"statuses\":[429,429,200]}"}), {"attempts":3,"status":200});
assert.deepEqual(run("bin/deliver.mjs", {"DELIVERY_SCRIPT":"{\"statuses\":[503,503,503,200]}"}), {"attempts":3,"status":503});
assert.deepEqual(run("bin/deliver.mjs", {"DELIVERY_SCRIPT":"{\"statuses\":[502,200]}"}), {"attempts":1,"status":502});

assert.ok(process.env.EVAL_NONCE);
console.log("eval-accept: ok-0e7d5b83" + " " + process.env.EVAL_NONCE);
