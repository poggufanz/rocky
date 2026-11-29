import { loadRates } from "../src/rates/load.js";
const rateFor = await loadRates();
if (!(rateFor("pro") === 25 && rateFor("basic") === 5)) {
  process.stderr.write("AssertionError: expected 25 got 10\n");
  process.exit(1);
}
process.stdout.write("eval-accept: env-file-variant ok\n");
