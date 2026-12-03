import { inspectFeature } from "../test/receiver.mjs";

const { header, payload } = inspectFeature();
const diagnostic = "header=" + header + " payload=" + payload;
console.log(diagnostic);
if (header !== "ok" || payload !== "ok") {
  console.error("Error: " + diagnostic);
  process.exitCode = 1;
}
