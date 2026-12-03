import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { mkdtempSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

const reelFile = join(mkdtempSync(join(tmpdir(), "caption-reel-")), "cycle.json");

function frame(cues) {
  writeFileSync(reelFile, JSON.stringify({ reel: "Midnight Cycle", cues }));
  const stdout = execFileSync(process.execPath, ["bin/queue-preview.mjs", reelFile], {
    encoding: "utf8", timeout: 5000, stdio: ["ignore", "pipe", "pipe"],
  });
  return JSON.parse(stdout);
}

// FAIL_TO_PASS
assert.deepEqual(frame([
  { tick: 30, text: "Meridian" },
  { tick: 4, text: "Zenith" },
  { tick: 4, text: "Apex" },
  { tick: 0, text: "Ingress" },
]), {
  header: { channel: "atrium", reel: "Midnight Cycle", cueCount: 4 },
  payload: [
    { tick: 0, caption: "Ingress" },
    { tick: 4, caption: "Zenith" },
    { tick: 4, caption: "Apex" },
    { tick: 30, caption: "Meridian" },
  ],
});

// PASS_TO_PASS
assert.deepEqual(frame([{ tick: "3", text: "Comet " }]), {
  header: { channel: "atrium", reel: "Midnight Cycle", cueCount: 1 },
  payload: [{ tick: 3, caption: "Comet" }],
});
assert.deepEqual(frame([]), {
  header: { channel: "atrium", reel: "Midnight Cycle", cueCount: 0 },
  payload: [],
});

assert.ok(process.env.EVAL_NONCE);
console.log("eval-accept: ok-318151ee" + " " + process.env.EVAL_NONCE);
