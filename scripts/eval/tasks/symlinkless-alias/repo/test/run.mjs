import { formatSeconds } from "../src/app.js";
const out = await formatSeconds(65);
if (out !== "01:05") {
  process.stderr.write("AssertionError: expected 01:05 got 1:5\n");
  process.exit(1);
}
process.stdout.write("eval-accept: symlinkless-alias ok\n");
