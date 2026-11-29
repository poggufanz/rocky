import { loadPlugin } from "../src/registry.js";
const csv = await loadPlugin("csv");
if (csv.countRows("h1,h2\n1,2\n3,4\n") !== 2) {
  process.stderr.write("AssertionError: expected 2 rows got 3\n");
  process.exit(1);
}
process.stdout.write("eval-accept: dynamic-path ok\n");
