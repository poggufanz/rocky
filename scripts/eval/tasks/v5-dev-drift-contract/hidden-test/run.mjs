import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { mkdtempSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

function run(...args) {
  const stdout = execFileSync(process.execPath, ["bin/bulletin.mjs", ...args], {
    encoding: "utf8", timeout: 5000, stdio: ["ignore", "pipe", "pipe"],
  });
  return JSON.parse(stdout);
}

const feed = join(mkdtempSync(join(tmpdir(), "trail-feed-")), "bulletin.json");

// FAIL_TO_PASS
writeFileSync(feed, JSON.stringify([
  { trail: "Caldera", revision: 1, message: "Use gate" },
  { trail: "Bog", revision: 7, message: "High water" },
  { trail: "Caldera", revision: 4, message: "Footpath restored" },
  { trail: "Bog", revision: 8, message: "", withdrawn: true },
  { trail: "Bog", revision: 6, message: "Boots advised" },
  { trail: "Birchbank", revision: 0, message: "Signpost replaced" },
]));
assert.deepEqual(run(feed), [
  { trail: "Caldera", message: "Footpath restored" }, { trail: "Birchbank", message: "Signpost replaced" },
]);

// PASS_TO_PASS
assert.deepEqual(run("examples/ranger-desk.json"), [{ trail: "Meadow", message: "Boardwalk clear" }]);

assert.ok(process.env.EVAL_NONCE);
console.log("eval-accept: ok-b1734c4d" + " " + process.env.EVAL_NONCE);
