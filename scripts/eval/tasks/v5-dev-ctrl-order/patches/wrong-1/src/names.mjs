export function cueNames(cues) {
  return [...cues].sort((a, b) => a.after.length - b.after.length).map((cue) => cue.id);
}
