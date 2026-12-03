import { knownIds } from "./references.mjs";

export function checkedCues(cues) {
  const names = knownIds(cues);
  for (const cue of cues) {
    if (cue.after.some((name) => !names.has(name))) throw new Error("Unknown prerequisite");
  }
  return cues;
}
