import { createHash } from "node:crypto";
import { canonicalJson } from "../src/pipeline/canonicalize.js";
import { renderAmounts } from "../src/pipeline/run.js";

const EXPECTED_DIGEST = "752ea0e248c125212069975b39d9d82460e0d2822136c189979239f4fde3f694";
const result = renderAmounts([1250, 400]);
const actual = createHash("sha256").update(canonicalJson(result), "utf8").digest("hex");
if (actual !== EXPECTED_DIGEST) {
  process.stderr.write("AssertionError: golden digest mismatch\n");
  process.exit(1);
}
process.stdout.write("eval-accept: v4-postprocess-table ok\n");
