import { inspectFeature } from "./receiver.mjs";

const status = inspectFeature();
if (status.header !== "ok" || status.payload !== "ok") {
  console.error("Error: display frame rejected");
  process.exitCode = 1;
}
