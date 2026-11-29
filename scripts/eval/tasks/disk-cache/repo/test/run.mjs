import { getScore } from "../src/run-cached.js";
if (!(getScore([20, 40]) === 60)) {
  process.stderr.write("AssertionError: expected 60 got 40\n");
  process.exit(1);
}
process.stdout.write("eval-accept: disk-cache ok\n");
