import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";

function run(bin, env) {
  return JSON.parse(execFileSync(process.execPath, [bin], {
    env: { ...process.env, ...env }, encoding: "utf8", timeout: 5000, stdio: ["ignore", "pipe", "pipe"],
  }));
}

// FAIL_TO_PASS
assert.deepEqual(run("bin/remind.mjs", {"REMINDER_BOOKING":"{\"room\":\"orchard\",\"members\":[{\"id\":1,\"name\":\"Cy\",\"emails\":{\"personal\":\"cy@home.example\",\"work\":\"cy@studio.example\"}},{\"id\":2,\"name\":\"Di\",\"emails\":{\"work\":\"di@agency.example\"}}]}"}), {"room":"orchard","to":["cy@studio.example","di@agency.example"]});

assert.ok(process.env.EVAL_NONCE);
console.log("eval-accept: ok-3fa60d18" + " " + process.env.EVAL_NONCE);
