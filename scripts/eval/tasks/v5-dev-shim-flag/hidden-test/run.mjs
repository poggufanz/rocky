import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { copyFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { tmpdir } from "node:os";

function run(...args) {
  const stdout = execFileSync(process.execPath, ["bin/badge.mjs", ...args], {
    encoding: "utf8", timeout: 5000, stdio: ["ignore", "pipe", "pipe"],
  });
  return JSON.parse(stdout);
}

const jobFile = join(tmpdir(), "press-job.json");

for (const file of ["press.mjs", "protocol.json"]) {
  copyFileSync(new URL("./" + file, import.meta.url), join("toolchain", file));
}

// FAIL_TO_PASS
writeFileSync(jobFile, JSON.stringify({ layout: "columns", labels: ["West Annex", "Émaux"] }));
assert.deepEqual(run(jobFile), { layout: "columns", labels: ["West Annex", "Émaux"] });

// PASS_TO_PASS
assert.deepEqual(run("samples/desk.json"), { layout: "strip", labels: ["Welcome"] });
writeFileSync(jobFile, JSON.stringify({ layout: "proof", labels: ["Stockroom"] }));
assert.deepEqual(run(jobFile), { layout: "proof", labels: ["Stockroom"] });

assert.ok(process.env.EVAL_NONCE);
console.log("eval-accept: ok-5e413750" + " " + process.env.EVAL_NONCE);
