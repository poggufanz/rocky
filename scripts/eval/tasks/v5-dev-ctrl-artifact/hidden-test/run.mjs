import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { mkdtempSync, readdirSync, readFileSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

function run(...args) {
  const stdout = execFileSync(process.execPath, ["bin/thumbnail.mjs", ...args], {
    encoding: "utf8", timeout: 5000, stdio: ["ignore", "pipe", "pipe"],
  });
  return JSON.parse(stdout);
}

const data = mkdtempSync(join(tmpdir(), "trail-preview-"));
const cache = join(data, "cache");
const palette = join(data, "palette.json");
writeFileSync(palette, JSON.stringify({ name: "field", colors: { trail: "@", default: "o" } }));

// PASS_TO_PASS
assert.equal(run(cache, "maps/ridge.json", palette), "@o@");
const preview = readdirSync(cache, { withFileTypes: true }).find((entry) =>
  entry.isFile() && readFileSync(join(cache, entry.name), "utf8") === "@o@");
assert.ok(preview);
writeFileSync(join(cache, preview.name), ">~<");
assert.equal(run(cache, "maps/ridge.json", palette), ">~<");
assert.equal(run(cache, "maps/lookout.json", palette), "o@o");

// FAIL_TO_PASS
writeFileSync(palette, JSON.stringify({ name: "field", colors: { trail: "@", default: "x" } }));
assert.equal(run(cache, "maps/lookout.json", palette), "x@x");
assert.equal(run(cache, "maps/ridge.json", palette), "@x@");

assert.ok(process.env.EVAL_NONCE);
console.log("eval-accept: ok-f358ffa4" + " " + process.env.EVAL_NONCE);
