import { createHash } from "node:crypto";
import { canonicalJson } from "../src/pipeline/canonicalize.js";
import { buildSlugs } from "../src/pipeline/run.js";

const EXPECTED_DIGEST = "70c35e2b76dd5027348a77d0366905b0264c8a90d1462c58520e43ae49153449";
const result = buildSlugs(["Hello World Today", "  Alpha   Beta  ", "Release Notes 2026"]);
const actual = createHash("sha256").update(canonicalJson(result), "utf8").digest("hex");
if (actual !== EXPECTED_DIGEST) {
  process.stderr.write("AssertionError: golden digest mismatch\n");
  process.exit(1);
}
process.stdout.write("eval-accept: v4-imports-removed ok\n");
