import { createHash } from "node:crypto";
import { canonicalJson } from "../src/pipeline/canonicalize.js";
import { runScoring } from "../src/pipeline/run.js";

const EXPECTED_DIGEST = "ce912e66586d7014135a85d8a3be8ce8727358e5df97f6aa54ada42073420447";
const result = runScoring([20, 40, 35]);
const actual = createHash("sha256").update(canonicalJson(result), "utf8").digest("hex");
if (actual !== EXPECTED_DIGEST) {
  process.stderr.write("AssertionError: golden digest mismatch\n");
  process.exit(1);
}
process.stdout.write("eval-accept: v4-disk-cache-schema ok\n");
