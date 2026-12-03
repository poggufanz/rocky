import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { readFileSync } from "node:fs";

const produce = JSON.parse(readFileSync("examples/produce.json", "utf8"));

export function run(...args) {
  const stdout = execFileSync(process.execPath, ["bin/label.mjs", ...args], {
    encoding: "utf8", timeout: 5000, stdio: ["ignore", "pipe", "pipe"],
  });
  return JSON.parse(stdout);
}

export function checkSurface() {
  assert.equal(run("encode", produce.code, produce.caption), produce.packet);
}
