import { collectRooms } from "./collect.mjs";
import { applyLabels } from "./localize.mjs";
import { publishIndex } from "./publish.mjs";

export function buildIndex(out, labelsFile) {
  const rooms = collectRooms();
  const index = publishIndex(out, rooms);
  applyLabels(rooms, labelsFile);
  return index;
}
