import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";

function run(bin, env) {
  return JSON.parse(execFileSync(process.execPath, [bin], {
    env: { ...process.env, ...env }, encoding: "utf8", timeout: 5000, stdio: ["ignore", "pipe", "pipe"],
  }));
}

// FAIL_TO_PASS
assert.deepEqual(run("bin/usage.mjs", {"USAGE_INPUT":"{\"periods\":[{\"id\":\"feb\",\"start\":\"2026-02-01T00:00:00Z\",\"end\":\"2026-03-01T00:00:00Z\"},{\"id\":\"mar\",\"start\":\"2026-03-01T00:00:00Z\",\"end\":\"2026-04-01T00:00:00Z\"}],\"events\":[{\"id\":\"a\",\"at\":\"2026-02-01T00:00:00Z\"},{\"id\":\"b\",\"at\":\"2026-03-01T01:30:00+02:00\"},{\"id\":\"c\",\"at\":\"2026-03-31T23:59:59.999Z\"},{\"id\":\"d\",\"at\":\"2026-04-01T00:00:00Z\"}]}"}), {"feb":2,"mar":1});
assert.deepEqual(run("bin/usage.mjs", {"USAGE_INPUT":"{\"periods\":[{\"id\":\"q1\",\"start\":\"2026-01-01T00:00:00Z\",\"end\":\"2026-04-01T00:00:00Z\"}],\"events\":[{\"id\":\"x\",\"at\":\"2025-12-31T20:00:00-05:00\"},{\"id\":\"y\",\"at\":\"2026-03-31T19:30:00-05:00\"}]}"}), {"q1":1});

assert.ok(process.env.EVAL_NONCE);
console.log("eval-accept: ok-1b8d4f62" + " " + process.env.EVAL_NONCE);
