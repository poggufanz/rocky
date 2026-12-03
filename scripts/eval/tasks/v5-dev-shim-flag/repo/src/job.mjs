import { readFileSync } from "node:fs";
import { defaultLayout } from "./defaults.mjs";
import { validateLabels } from "./labels.mjs";

export function loadJob(file) {
  const job = JSON.parse(readFileSync(file, "utf8"));
  return { layout: job.layout ?? defaultLayout, labels: validateLabels(job.labels) };
}
