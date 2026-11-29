import { getLimits } from "../src/limits.js";
if (!(getLimits().maxRetries === 5 && getLimits().timeoutMs === 5000)) {
  process.stderr.write("AssertionError: expected 5 got 2\n");
  process.exit(1);
}
process.stdout.write("eval-accept: json-override-removed ok\n");
