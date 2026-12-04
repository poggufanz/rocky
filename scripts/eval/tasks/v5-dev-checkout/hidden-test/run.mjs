import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";

function run(bin, env) {
  return JSON.parse(execFileSync(process.execPath, [bin], {
    env: { ...process.env, ...env }, encoding: "utf8", timeout: 5000, stdio: ["ignore", "pipe", "pipe"],
  }));
}

// FAIL_TO_PASS
assert.deepEqual(run("bin/checkout.mjs", {"CART":"{\"subtotalCents\":10000,\"discounts\":[10,10]}"}), {"totalCents":8000});
assert.deepEqual(run("bin/checkout.mjs", {"CART":"{\"subtotalCents\":10000,\"discounts\":[30,30]}"}), {"totalCents":5000});
assert.deepEqual(run("bin/checkout.mjs", {"CART":"{\"subtotalCents\":4999,\"discounts\":[5]}"}), {"totalCents":4749});

assert.ok(process.env.EVAL_NONCE);
console.log("eval-accept: ok-6b90f3d2" + " " + process.env.EVAL_NONCE);
