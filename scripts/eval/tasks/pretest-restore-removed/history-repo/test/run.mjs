import { padCode } from "../src/format.js";
if (!(padCode(7) === "0007" && padCode(42) === "0042")) {
  process.stderr.write("AssertionError: expected 0007 got 07\n");
  process.exit(1);
}
process.stdout.write("eval-accept: pretest-restore-removed ok\n");
