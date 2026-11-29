import { kmToMeters } from "units";
if (!(kmToMeters(3) === 3000 && kmToMeters(1.5) === 1500)) {
  process.stderr.write("AssertionError: expected 3000 got 300\n");
  process.exit(1);
}
process.stdout.write("eval-accept: stale-node-modules ok\n");
