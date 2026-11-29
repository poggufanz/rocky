import { computeTax } from "../src/tax.js";
if (!(computeTax(1000) === 80 && computeTax(250) === 20)) {
  process.stderr.write("AssertionError: expected 80 got 50\n");
  process.exit(1);
}
process.stdout.write("eval-accept: register-loader ok\n");
