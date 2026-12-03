import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";

function run(name, launch) {
  const stdout = execFileSync(process.execPath, ["bin/board.mjs", name], {
    env: { ...process.env, BOARD_LAUNCH: JSON.stringify(launch) },
    encoding: "utf8", timeout: 5000, stdio: ["ignore", "pipe", "pipe"],
  });
  return JSON.parse(stdout);
}

// FAIL_TO_PASS
assert.deepEqual(run("auditorium", { ROWS: "0" }), { name: "auditorium", rows: 0, columns: 10, cells: 0 });
assert.deepEqual(run("auditorium", {}), { name: "auditorium", rows: 8, columns: 10, cells: 80 });
assert.deepEqual(run("mezzanine", { ROWS: "12", COLUMNS: "7" }), {
  name: "mezzanine", rows: 12, columns: 7, cells: 84,
});

// PASS_TO_PASS
assert.deepEqual(run("mezzanine", { ROWS: "12" }), {
  name: "mezzanine", rows: 12, columns: 10, cells: 120,
});

assert.ok(process.env.EVAL_NONCE);
console.log("eval-accept: ok-4d6420e3" + " " + process.env.EVAL_NONCE);
