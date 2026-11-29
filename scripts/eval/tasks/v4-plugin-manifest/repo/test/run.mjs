import { createHash } from "node:crypto";
import { canonicalJson } from "../src/pipeline/canonicalize.js";
import { countBatch } from "../src/pipeline/run.js";

const EXPECTED_DIGEST = "18b058689d010062a25cd7fb949b2abfea1757d2de45ca3abdda17db956e506b";
const result = await countBatch(["a,b\n1,2\n3,4\n", "k,v\nx,1\ny,2\nz,3\n"]);
const actual = createHash("sha256").update(canonicalJson(result), "utf8").digest("hex");
if (actual !== EXPECTED_DIGEST) {
  process.stderr.write("AssertionError: golden digest mismatch\n");
  process.exit(1);
}
process.stdout.write("eval-accept: v4-plugin-manifest ok\n");
