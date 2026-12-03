import { openLog } from "../src/log.mjs";
import { writeReport } from "../src/archive.mjs";

const [style, file] = process.argv.slice(2);
console.log(JSON.stringify(writeReport(style, openLog(file))));
