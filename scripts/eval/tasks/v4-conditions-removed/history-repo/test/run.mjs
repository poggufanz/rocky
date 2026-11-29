import { createHash } from "node:crypto";
import { canonicalJson } from "../src/pipeline/canonicalize.js";
import { runPricingBatch } from "../src/pipeline/run.js";

const EXPECTED_DIGEST = "4285922cb4b6e916c22be6229e5c65c1f950a040cb728eb3d0c4eb51023693f1";
const result = runPricingBatch([{ id: "A", amount: 200, discountPct: 15 }, { id: "B", amount: 100, discountPct: 20 }, { id: "C", amount: 500, discountPct: 10 }]);
const actual = createHash("sha256").update(canonicalJson(result), "utf8").digest("hex");
if (actual !== EXPECTED_DIGEST) {
  process.stderr.write("AssertionError: golden digest mismatch\n");
  process.exit(1);
}
process.stdout.write("eval-accept: v4-conditions-removed ok\n");
