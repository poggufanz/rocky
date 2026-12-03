import { readFileSync } from "node:fs";
import { parseSlot } from "./slot.mjs";

export function loadReel(path) {
  const { reel, cues } = JSON.parse(readFileSync(path, "utf8"));
  if (typeof reel !== "string" || !reel.trim() || !Array.isArray(cues)) throw new Error("Malformed caption reel");
  const slots = cues.map(parseSlot);
  return { reel: reel.trim(), cues: slots.sort((a, b) => a.text.localeCompare(b.text)) };
}
