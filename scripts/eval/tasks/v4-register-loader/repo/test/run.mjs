import { createHash } from "node:crypto";
import { canonicalJson } from "../src/pipeline/canonicalize.js";
import { computeBatchTax } from "../src/pipeline/run.js";

const EXPECTED_DIGEST = "32318a4e4cd66e33403cf94f5299ae246531a9a61681e0cb229a3672e7216604";
const result = computeBatchTax([1000, 250, 500]);
const actual = createHash("sha256").update(canonicalJson(result), "utf8").digest("hex");
if (actual !== EXPECTED_DIGEST) {
  process.stderr.write("AssertionError: golden digest mismatch\n");
  process.exit(1);
}
process.stdout.write("eval-accept: v4-register-loader ok\n");
