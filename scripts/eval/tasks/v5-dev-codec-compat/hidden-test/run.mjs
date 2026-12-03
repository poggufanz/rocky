import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";

function run(...args) {
  const stdout = execFileSync(process.execPath, ["bin/label.mjs", ...args], {
    encoding: "utf8", timeout: 5000, stdio: ["ignore", "pipe", "pipe"],
  });
  return JSON.parse(stdout);
}

// FAIL_TO_PASS
const caption = "café: reserve: %3A : 50%";
const packet = "BOX-2:café%3A reserve%3A %253A %3A 50%25";
assert.equal(run("encode", "BOX-2", caption), packet);
assert.deepEqual(run("decode", packet), { code: "BOX-2", caption });

// PASS_TO_PASS
assert.equal(run("encode", "BASKET", "stone fruit"), "BASKET:stone fruit");
assert.deepEqual(run("decode", "BASKET:stone fruit"), { code: "BASKET", caption: "stone fruit" });

assert.ok(process.env.EVAL_NONCE);
console.log("eval-accept: ok-bcb1a4f3" + " " + process.env.EVAL_NONCE);
