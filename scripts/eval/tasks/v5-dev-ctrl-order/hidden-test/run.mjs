import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { mkdtempSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { spawnSync } from "node:child_process";

function run(...args) {
  const stdout = execFileSync(process.execPath, ["bin/cues.mjs", ...args], {
    encoding: "utf8", timeout: 5000, stdio: ["ignore", "pipe", "pipe"],
  });
  return JSON.parse(stdout);
}

// PASS_TO_PASS
assert.deepEqual(run("examples/rehearsal.json"), ["deck", "call"]);

const sheet = join(mkdtempSync(join(tmpdir(), "cue-show-")), "show.json");
writeFileSync(sheet, JSON.stringify([{ id: "solo", after: ["absent"] }]));
const missing = spawnSync(process.execPath, ["bin/cues.mjs", sheet], { encoding: "utf8", timeout: 5000 });
assert.equal(missing.status, 1);
assert.match(missing.stderr, /Unknown prerequisite/);

// FAIL_TO_PASS
writeFileSync(sheet, JSON.stringify([
  { id: "curtain", after: ["rig", "foyer"] },
  { id: "rig", after: ["chalk"] },
  { id: "foyer" },
  { id: "chalk" },
  { id: "standby" },
]));
assert.deepEqual(run(sheet), ["foyer", "chalk", "rig", "curtain", "standby"]);
writeFileSync(sheet, JSON.stringify([{ id: "gong", after: ["lamp"] }, { id: "lamp", after: ["gong"] }]));
const cyclic = spawnSync(process.execPath, ["bin/cues.mjs", sheet], { encoding: "utf8", timeout: 5000 });
assert.equal(cyclic.status, 1);

assert.ok(process.env.EVAL_NONCE);
console.log("eval-accept: ok-81cf3b91" + " " + process.env.EVAL_NONCE);
