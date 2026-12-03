import { planRoute } from "../src/plan-route.mjs";
import { previewRoute } from "../src/preview-route.mjs";
import { readStops } from "../src/input.mjs";

const stops = readStops(process.argv[2]);
console.log(JSON.stringify(process.argv[3] === "preview" ? previewRoute(stops) : planRoute(stops)));
