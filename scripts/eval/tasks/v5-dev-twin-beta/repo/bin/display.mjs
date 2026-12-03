import { displayFrame } from "../src/frame.mjs";

console.log(JSON.stringify(displayFrame(JSON.parse(process.argv[2]))));
