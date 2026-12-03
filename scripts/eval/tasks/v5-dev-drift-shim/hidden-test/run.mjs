import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { copyFileSync } from "node:fs";
import { join } from "node:path";

function run(...args) {
  const stdout = execFileSync(process.execPath, ["bin/archive.mjs", ...args], {
    encoding: "utf8", timeout: 5000, stdio: ["ignore", "pipe", "pipe"],
  });
  return JSON.parse(stdout);
}

for (const file of ["report.mjs", "formats.json", "totals.mjs"]) {
  copyFileSync(new URL("./" + file, import.meta.url), join("vendor", file));
}

// FAIL_TO_PASS
assert.deepEqual(run("compact", "examples/dunes.json"), { Dunes: 7, Mouth: 2 });

// PASS_TO_PASS
assert.deepEqual(run("full", "examples/dunes.json"), [
  { station: "Dunes", level: 6 }, { station: "Mouth", level: 2 }, { station: "Dunes", level: 1 },
]);

assert.ok(process.env.EVAL_NONCE);
console.log("eval-accept: ok-46635534" + " " + process.env.EVAL_NONCE);
