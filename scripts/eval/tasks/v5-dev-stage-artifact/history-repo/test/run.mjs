import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { mkdtempSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

function run(...args) {
  const stdout = execFileSync(process.execPath, ["bin/reindex.mjs", ...args], {
    encoding: "utf8", timeout: 5000, stdio: ["ignore", "pipe", "pipe"],
  });
  return JSON.parse(stdout);
}

try {
  const out = mkdtempSync(join(tmpdir(), "gallery-test-"));
  assert.deepEqual(run(out, "labels/evening.json"), [
    { id: "arch", label: "Lantern Gallery" }, { id: "light", label: "Light Lab" },
  ]);
} catch {
  console.error("Error: gallery directory artifact differs from preview");
  process.exitCode = 1;
}
