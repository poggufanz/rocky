import { readFileSync } from "node:fs";
import { inspectFrame } from "../service/receiver.mjs";
import { displayFrame } from "../src/frame.mjs";

const sample = JSON.parse(readFileSync(new URL("../samples/back-panel.json", import.meta.url)));
const status = inspectFrame(displayFrame(sample.request), sample.expected);
console.log("header=" + status.header + " payload=" + status.payload);
