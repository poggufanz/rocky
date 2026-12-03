import { captionText } from "./caption.mjs";

export function compileQueue(cues) {
  return cues.map(({ tick, text }) => ({ tick, caption: captionText(text) }));
}
