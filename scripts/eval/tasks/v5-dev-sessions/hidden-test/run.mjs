import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";

function run(bin, env) {
  return JSON.parse(execFileSync(process.execPath, [bin], {
    env: { ...process.env, ...env }, encoding: "utf8", timeout: 5000, stdio: ["ignore", "pipe", "pipe"],
  }));
}

// FAIL_TO_PASS
assert.deepEqual(run("bin/session.mjs", {"SESSION_CHECK":"{\"lastSeenMs\":0,\"nowMs\":300000}"}), {"expired":false});
assert.deepEqual(run("bin/session.mjs", {"SESSION_CHECK":"{\"lastSeenMs\":0,\"nowMs\":1900000}"}), {"expired":true});
assert.deepEqual(run("bin/session.mjs", {"SESSION_CHECK":"{\"lastSeenMs\":0,\"nowMs\":50000,\"idleTimeout\":\"45s\"}"}), {"expired":true});
assert.deepEqual(run("bin/session.mjs", {"SESSION_CHECK":"{\"lastSeenMs\":0,\"nowMs\":5400000,\"idleTimeout\":\"2h\"}"}), {"expired":false});

assert.ok(process.env.EVAL_NONCE);
console.log("eval-accept: ok-52c8e1b7" + " " + process.env.EVAL_NONCE);
