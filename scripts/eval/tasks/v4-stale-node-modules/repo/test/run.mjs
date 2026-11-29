import { createHash } from "node:crypto";
import { canonicalJson } from "../src/pipeline/canonicalize.js";
import { convertLegs } from "../src/pipeline/run.js";

const EXPECTED_DIGEST = "3ea92c848e9986ec534c7a27bbfa2d32eaaa605f3762b5e459b6d390235c64f5";
const result = convertLegs([3, 1.5, 0.25]);
const actual = createHash("sha256").update(canonicalJson(result), "utf8").digest("hex");
if (actual !== EXPECTED_DIGEST) {
  process.stderr.write("AssertionError: golden digest mismatch\n");
  process.exit(1);
}
process.stdout.write("eval-accept: v4-stale-node-modules ok\n");
