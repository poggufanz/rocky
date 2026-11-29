import { greet } from "../src/index.js";
if (!(greet("Ada") === "Hello, Ada!")) {
  process.stderr.write("AssertionError: expected Hello, Ada! got Hi Ada\n");
  process.exit(1);
}
process.stdout.write("eval-accept: barrel-reexport ok\n");
