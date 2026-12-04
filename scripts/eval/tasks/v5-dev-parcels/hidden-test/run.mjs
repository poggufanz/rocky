import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";

function run(bin, env) {
  return JSON.parse(execFileSync(process.execPath, [bin], {
    env: { ...process.env, ...env }, encoding: "utf8", timeout: 5000, stdio: ["ignore", "pipe", "pipe"],
  }));
}

// FAIL_TO_PASS
assert.deepEqual(run("bin/label.mjs", {"PARCELS":"[{\"id\":\"h1\",\"grams\":1100},{\"id\":\"h2\",\"grams\":2010},{\"id\":\"h3\",\"grams\":500},{\"id\":\"h4\",\"grams\":4740}]"}), [{"id":"h1","kg":1.5},{"id":"h2","kg":2.5},{"id":"h3","kg":0.5},{"id":"h4","kg":5}]);

assert.ok(process.env.EVAL_NONCE);
console.log("eval-accept: ok-c41e7a09" + " " + process.env.EVAL_NONCE);
