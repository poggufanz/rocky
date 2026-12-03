import { checkedCues } from "./cue.mjs";

export function showOrder(cues) {
  const pending = [...checkedCues(cues)];
  const scheduled = new Set();
  while (pending.length > 0) {
    const ready = pending.findIndex((cue) => cue.after.every((id) => scheduled.has(id)));
    if (ready < 0) throw new Error("Cue dependency cycle");
    const [cue] = pending.splice(ready, 1);
    scheduled.add(cue.id);
  }
  return [...scheduled];
}
