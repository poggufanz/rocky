import { checkedCues } from "./cue.mjs";
import { cueNames } from "./names.mjs";

export function showOrder(cues) {
  return cueNames(checkedCues(cues));
}
