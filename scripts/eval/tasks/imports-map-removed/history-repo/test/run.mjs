import { toSlug } from "#slug";
if (!(toSlug("Hello World Today") === "hello-world-today" && toSlug("A  B") === "a-b")) {
  process.stderr.write("AssertionError: expected hello-world-today got hello-world today\n");
  process.exit(1);
}
process.stdout.write("eval-accept: imports-map-removed ok\n");
