import { createHash } from "node:crypto";
import { canonicalJson } from "../src/pipeline/canonicalize.js";
import { formatCodes } from "../src/pipeline/run.js";

const EXPECTED_DIGEST = "d29eee6a8133fb8c81cc19e32fdb865dcab96ea56fd3cf5668ee5f54b4e6c0b4";
const result = formatCodes([7, 42, 128]);
const actual = createHash("sha256").update(canonicalJson(result), "utf8").digest("hex");
if (actual !== EXPECTED_DIGEST) {
  process.stderr.write("AssertionError: golden digest mismatch\n");
  process.exit(1);
}
process.stdout.write("eval-accept: v4-pretest-restore ok\n");
