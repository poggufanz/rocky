import { createHash } from "node:crypto";
import { canonicalJson } from "../src/pipeline/canonicalize.js";
import { runDiscounts } from "../src/pipeline/run.js";

const EXPECTED_DIGEST = "eda6601c2d64e0d612d98322118b571b13a87931165de9969f192e0195a29a86";
const result = runDiscounts([{ amount: 100, tier: "vip" }, { amount: 200, tier: "vip" }, { amount: 50, tier: "standard" }]);
const actual = createHash("sha256").update(canonicalJson(result), "utf8").digest("hex");
if (actual !== EXPECTED_DIGEST) {
  process.stderr.write("AssertionError: golden digest mismatch\n");
  process.exit(1);
}
process.stdout.write("eval-accept: v4-registry-duplicate ok\n");
