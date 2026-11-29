import { netPrice } from "pricing-pkg";
if (!(netPrice(200, 15) === 170 && netPrice(100, 20) === 80)) {
  process.stderr.write("AssertionError: expected 170 got 185\n");
  process.exit(1);
}
process.stdout.write("eval-accept: conditions-npmrc-removed ok\n");
