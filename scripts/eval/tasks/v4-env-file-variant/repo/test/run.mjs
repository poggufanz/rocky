import { createHash } from "node:crypto";
import { canonicalJson } from "../src/pipeline/canonicalize.js";
import { evaluateTiers } from "../src/pipeline/run.js";

const EXPECTED_DIGEST = "8d5ccf6669a163a2e4c1642e60465dcd9485a90d5e16cd0c47ab0c4aafccfa78";
const result = await evaluateTiers(["pro", "basic", "pro"]);
const actual = createHash("sha256").update(canonicalJson(result), "utf8").digest("hex");
if (actual !== EXPECTED_DIGEST) {
  process.stderr.write("AssertionError: golden digest mismatch\n");
  process.exit(1);
}
process.stdout.write("eval-accept: v4-env-file-variant ok\n");
