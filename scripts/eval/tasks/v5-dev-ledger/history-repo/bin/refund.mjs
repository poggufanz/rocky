import { readFileSync } from "node:fs";
import { buildRefund } from "../src/refunds.mjs";

console.log(JSON.stringify(buildRefund(JSON.parse(readFileSync(process.argv[2], "utf8")))));
