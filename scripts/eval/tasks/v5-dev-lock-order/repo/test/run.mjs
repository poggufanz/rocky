import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { copyFileSync, mkdtempSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

function run(...args) {
  const stdout = execFileSync(process.execPath, ["bin/book.mjs", ...args], {
    encoding: "utf8", timeout: 5000, stdio: ["ignore", "pipe", "pipe"],
  });
  return JSON.parse(stdout);
}

try {
  const data = mkdtempSync(join(tmpdir(), "observatory-test-"));
  copyFileSync("examples/registry.json", join(data, "registry.json"));
  copyFileSync("examples/arrivals.json", join(data, "arrivals.json"));
  assert.deepEqual(run(data, "east", "Ari"), [
    { ring: "west", guest: "Mora" }, { ring: "north", guest: "Inez" }, { ring: "east", guest: "Ari" },
  ]);
} catch {
  console.error("Error: observatory reservation ledger lost an arrival");
  process.exitCode = 1;
}
