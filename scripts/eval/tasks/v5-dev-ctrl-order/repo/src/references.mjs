export function knownIds(cues) {
  const ids = new Set();
  for (const { id } of cues) {
    if (!id || ids.has(id)) throw new Error("Missing or duplicate cue ID");
    ids.add(id);
  }
  return ids;
}
