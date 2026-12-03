import { readFileSync } from "node:fs";
import { normalizeLabel } from "../src/label.mjs";

export function applyLabels(rooms, sheet) {
  if (!sheet) return;
  const labels = JSON.parse(readFileSync(sheet, "utf8"));
  for (const room of rooms) if (Object.hasOwn(labels, room.id)) room.label = normalizeLabel(labels[room.id]);
}
