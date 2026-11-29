import { createHash } from "node:crypto";
import { canonicalJson } from "../src/pipeline/canonicalize.js";
import { renderGreetings } from "../src/pipeline/run.js";

const EXPECTED_DIGEST = "27102eb6d58da885f9c1cbc20090072c88291f0115f76bdbd0869301be800a33";
const result = renderGreetings(["Ada", "Grace"]);
const actual = createHash("sha256").update(canonicalJson(result), "utf8").digest("hex");
if (actual !== EXPECTED_DIGEST) {
  process.stderr.write("AssertionError: golden digest mismatch\n");
  process.exit(1);
}
process.stdout.write("eval-accept: v4-barrel-reexport ok\n");
