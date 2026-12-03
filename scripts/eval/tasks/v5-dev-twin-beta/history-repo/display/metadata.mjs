import { readFileSync } from "node:fs";

const { channel } = JSON.parse(readFileSync(new URL("../settings/panel.json", import.meta.url), "utf8"));

export function makeHeader(program) {
  return { channel, reel: program.reel, cueCount: program.cues.length };
}
