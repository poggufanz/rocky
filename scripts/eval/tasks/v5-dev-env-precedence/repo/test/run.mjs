import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { readFileSync } from "node:fs";

function run(name, launch) {
  const stdout = execFileSync(process.execPath, ["bin/board.mjs", name], {
    env: { ...process.env, BOARD_LAUNCH: JSON.stringify(launch) },
    encoding: "utf8", timeout: 5000, stdio: ["ignore", "pipe", "pipe"],
  });
  return JSON.parse(stdout);
}

try {
  const launch = JSON.parse(readFileSync("examples/matinee.json", "utf8"));
  assert.deepEqual(run("auditorium", launch), { name: "auditorium", rows: 5, columns: 6, cells: 30 });
} catch {
  console.error("Error: auditorium board geometry mismatch");
  process.exitCode = 1;
}
