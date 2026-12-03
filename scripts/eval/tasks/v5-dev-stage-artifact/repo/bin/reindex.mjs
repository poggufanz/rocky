import { readFileSync } from "node:fs";
import { buildIndex } from "../stages/build.mjs";

const [out, labelsFile] = process.argv.slice(2);
const index = buildIndex(out, labelsFile);
console.log(readFileSync(index, "utf8"));
