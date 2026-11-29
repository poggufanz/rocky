import { createHash } from "node:crypto";
import { canonicalJson } from "../src/pipeline/canonicalize.js";
import { resolveRetry } from "../src/pipeline/run.js";

const EXPECTED_DIGEST = "a310063f392859ea914829402db140eef4cd1d06491f91e1de7b8418c1c0853d";
const result = resolveRetry();
const actual = createHash("sha256").update(canonicalJson(result), "utf8").digest("hex");
if (actual !== EXPECTED_DIGEST) {
  process.stderr.write("AssertionError: golden digest mismatch\n");
  process.exit(1);
}
process.stdout.write("eval-accept: v4-env-defaults ok\n");
