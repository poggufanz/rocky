import { captionText } from "./caption.mjs";

export function compileQueue(cues) {
  return [...cues].sort((a, b) => a.tick - b.tick)
    .map(({ tick, text }) => ({ tick, caption: captionText(text) }));
}
