import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { mkdtempSync, readFileSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

function run(...args) {
  const stdout = execFileSync(process.execPath, ["bin/reindex.mjs", ...args], {
    encoding: "utf8", timeout: 5000, stdio: ["ignore", "pipe", "pipe"],
  });
  return JSON.parse(stdout);
}

const out = mkdtempSync(join(tmpdir(), "directory-"));
const index = join(out, "directory.json");

// PASS_TO_PASS
const permanent = [{ id: "arch", label: "Arches" }, { id: "light", label: "Light Lab" }];
assert.deepEqual(run(out), permanent);

// FAIL_TO_PASS
const sheet = join(out, "labels.json");
writeFileSync(sheet, JSON.stringify({ arch: " Geology Annex ", lift: "Service only" }));
const evening = [{ id: "arch", label: "Geology Annex" }, { id: "light", label: "Light Lab" }];
assert.deepEqual(run(out, sheet), evening);
assert.deepEqual(JSON.parse(readFileSync(index, "utf8")), evening);
assert.deepEqual(run(out, "labels/matinee.json"), [
  { id: "arch", label: "Arches" }, { id: "light", label: "Optics Workshop" },
]);

assert.ok(process.env.EVAL_NONCE);
console.log("eval-accept: ok-7ef1d6b0" + " " + process.env.EVAL_NONCE);
