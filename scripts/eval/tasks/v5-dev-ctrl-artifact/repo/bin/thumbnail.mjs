import { makePreview } from "../src/preview.mjs";
import { loadJob } from "../src/job.mjs";

const [cache, mapFile, paletteFile] = process.argv.slice(2);
console.log(JSON.stringify(makePreview(cache, loadJob(mapFile, paletteFile))));
