import { createHash } from "node:crypto";
import { canonicalJson } from "../src/pipeline/canonicalize.js";
import { filterMatches } from "../src/pipeline/run.js";

const EXPECTED_DIGEST = "e5b9a37d4601777b92e68e2f556d3ca1cb67f8085802a7022b1c179541a33658";
const result = filterMatches([["API/v1", "api/"], ["web/home", "api/"], ["Admin/Users", "admin"]]);
const actual = createHash("sha256").update(canonicalJson(result), "utf8").digest("hex");
if (actual !== EXPECTED_DIGEST) {
  process.stderr.write("AssertionError: golden digest mismatch\n");
  process.exit(1);
}
process.stdout.write("eval-accept: v4-stale-dist-removed ok\n");
