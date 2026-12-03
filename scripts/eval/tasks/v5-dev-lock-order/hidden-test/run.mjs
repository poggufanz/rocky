import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { existsSync, mkdtempSync, readFileSync, unlinkSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

function run(...args) {
  const stdout = execFileSync(process.execPath, ["bin/book.mjs", ...args], {
    encoding: "utf8", timeout: 5000, stdio: ["ignore", "pipe", "pipe"],
  });
  return JSON.parse(stdout);
}

const data = mkdtempSync(join(tmpdir(), "telescope-"));
const registry = join(data, "registry.json");
const inbox = join(data, "arrivals.json");
const lock = join(data, "registry.lock");
writeFileSync(registry, "[]");

// PASS_TO_PASS
const initial = [{ ring: "upper", guest: "Salim" }];
assert.deepEqual(run(data, "upper", "Salim"), initial);
assert.deepEqual(JSON.parse(readFileSync(registry, "utf8")), initial);

const queued = [{ ring: "lower", guest: "Nessa" }, { ring: "spare", guest: "Pilar" }];
const queuedBytes = JSON.stringify(queued);
const initialBytes = readFileSync(registry, "utf8");
writeFileSync(inbox, queuedBytes);
writeFileSync(lock, "reception holds this lease");
assert.throws(() => run(data, "roof", "Kaito"), { status: 1 });
assert.equal(readFileSync(registry, "utf8"), initialBytes);
assert.equal(readFileSync(inbox, "utf8"), queuedBytes);
assert.equal(readFileSync(lock, "utf8"), "reception holds this lease");
unlinkSync(lock);

// FAIL_TO_PASS
const expected = [...initial, ...queued, { ring: "roof", guest: "Kaito" }];
assert.deepEqual(run(data, "roof", "Kaito"), expected);
assert.deepEqual(JSON.parse(readFileSync(registry, "utf8")), expected);
assert.equal(existsSync(inbox), false);
assert.equal(existsSync(lock), false);

assert.ok(process.env.EVAL_NONCE);
console.log("eval-accept: ok-ae6f54ce" + " " + process.env.EVAL_NONCE);
