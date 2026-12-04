// Drafts older than keepDrafts are pruned nightly.
export function draftCutoff(nowMs, keepDrafts) {
  return nowMs - Number(keepDrafts) * 60_000;
}
