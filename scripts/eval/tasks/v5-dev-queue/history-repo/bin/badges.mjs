import { readFileSync } from "node:fs";
import { parseJobs } from "../src/jobs.mjs";
import { printOrder } from "../src/queue.mjs";

const raw = process.env.BADGE_JOBS
  ? JSON.parse(process.env.BADGE_JOBS)
  : JSON.parse(readFileSync(process.argv[2], "utf8"));
console.log(JSON.stringify(printOrder(parseJobs(raw)).map((job) => job.id)));
