import { roundHalfUp } from "#core";
if (!(roundHalfUp(2.5) === 3 && roundHalfUp(2.4) === 2)) {
  process.stderr.write("AssertionError: expected 3 got 2\n");
  process.exit(1);
}
process.stdout.write("eval-accept: workspace-root-copy ok\n");
