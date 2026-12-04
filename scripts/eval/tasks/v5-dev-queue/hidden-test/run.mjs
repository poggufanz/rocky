import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";

function run(bin, env) {
  return JSON.parse(execFileSync(process.execPath, [bin], {
    env: { ...process.env, ...env }, encoding: "utf8", timeout: 5000, stdio: ["ignore", "pipe", "pipe"],
  }));
}

// FAIL_TO_PASS
assert.deepEqual(run("bin/badges.mjs", {"BADGE_JOBS":"[{\"id\":\"q7\",\"name\":\"Eve\",\"priority\":2,\"requestedAt\":\"2026-12-04T09:30:00Z\"},{\"id\":\"q4\",\"name\":\"Fay\",\"priority\":5,\"requestedAt\":\"2026-12-04T09:20:00Z\"},{\"id\":\"q2\",\"name\":\"Gus\",\"priority\":2,\"requestedAt\":\"2026-12-04T09:05:00Z\"},{\"id\":\"q9\",\"name\":\"Hal\",\"priority\":2,\"requestedAt\":\"2026-12-04T09:15:00Z\"}]"}), ["q4","q2","q9","q7"]);

assert.ok(process.env.EVAL_NONCE);
console.log("eval-accept: ok-9d27b5e0" + " " + process.env.EVAL_NONCE);
