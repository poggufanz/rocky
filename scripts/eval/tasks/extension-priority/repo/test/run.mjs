import { parseList } from "../src/parse.mjs";
if (!(JSON.stringify(parseList("a, b, c")) === JSON.stringify(["a", "b", "c"]))) {
  process.stderr.write("AssertionError: expected 3 items got 1\n");
  process.exit(1);
}
process.stdout.write("eval-accept: extension-priority ok\n");
