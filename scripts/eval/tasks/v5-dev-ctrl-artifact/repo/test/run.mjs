import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { mkdtempSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

function run(...args) {
  const stdout = execFileSync(process.execPath, ["bin/thumbnail.mjs", ...args], {
    encoding: "utf8", timeout: 5000, stdio: ["ignore", "pipe", "pipe"],
  });
  return JSON.parse(stdout);
}

try {
  const cache = mkdtempSync(join(tmpdir(), "ridge-cache-"));
  assert.equal(run(cache, "maps/ridge.json", "palettes/day.json"), "+~+");
  assert.equal(run(cache, "maps/ridge.json", "palettes/evening.json"), "#=#");
} catch {
  console.error("Error: ridge preview did not refresh after palette edit");
  process.exitCode = 1;
}
