import { readFileSync } from "node:fs";
import { labelFor } from "../src/labels.mjs";

const parcels = process.env.PARCELS
  ? JSON.parse(process.env.PARCELS)
  : JSON.parse(readFileSync(process.argv[2], "utf8"));
console.log(JSON.stringify(parcels.map(labelFor)));
