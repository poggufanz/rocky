import { createHash } from "node:crypto";
import { canonicalJson } from "../src/pipeline/canonicalize.js";
import { resolvePolicy } from "../src/pipeline/run.js";

const EXPECTED_DIGEST = "ee8e4b42e41c59afc29c087da7d8e5ff2dc0b7e34b71f971dc256d0fa64cef8a";
const result = resolvePolicy();
const actual = createHash("sha256").update(canonicalJson(result), "utf8").digest("hex");
if (actual !== EXPECTED_DIGEST) {
  process.stderr.write("AssertionError: golden digest mismatch\n");
  process.exit(1);
}
process.stdout.write("eval-accept: v4-dotfile-precedence ok\n");
