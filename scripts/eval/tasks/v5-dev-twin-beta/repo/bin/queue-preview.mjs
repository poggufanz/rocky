import { loadReel } from "../broadcast/reel.mjs";
import { compileFrame } from "../display/frame.mjs";

const program = loadReel(process.argv[2]);
process.stdout.write(JSON.stringify(compileFrame(program)) + "\n");
