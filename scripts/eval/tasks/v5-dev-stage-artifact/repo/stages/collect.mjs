import { readFileSync } from "node:fs";
import { normalizeLabel } from "../src/label.mjs";

export function collectRooms() {
  const items = JSON.parse(readFileSync(new URL("../catalog/rooms.json", import.meta.url)));
  return items.filter((room) => room.listed).map(({ id, label }) => ({ id, label: normalizeLabel(label) }));
}
