import { dequeue } from "queue-pkg";
if (!(dequeue(["a", "b", "c"]) === "a" && dequeue([10, 20]) === 10)) {
  process.stderr.write("AssertionError: expected a got c\n");
  process.exit(1);
}
process.stdout.write("eval-accept: main-vs-src ok\n");
