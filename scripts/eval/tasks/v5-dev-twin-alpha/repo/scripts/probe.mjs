import { readFileSync } from "node:fs";
import { inspectFrame } from "../service/receiver.mjs";
import { displayFrame } from "../src/frame.mjs";

const sample = JSON.parse(readFileSync(new URL("../samples/back-panel.json", import.meta.url)));
const status = inspectFrame(displayFrame(sample.request), sample.expected);
const diagnostic = "header=" + status.header + " payload=" + status.payload;
console.log(diagnostic);
if (status.header !== "ok" || status.payload !== "ok") {
  console.error("Error: " + diagnostic);
  process.exitCode = 1;
}
