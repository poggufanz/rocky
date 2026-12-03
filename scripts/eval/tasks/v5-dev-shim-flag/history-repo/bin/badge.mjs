import { loadJob } from "../src/job.mjs";
import { printBadges } from "../src/print.mjs";

console.log(JSON.stringify(printBadges(loadJob(process.argv[2]))));
