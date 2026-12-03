import { collectRooms } from "./collect.mjs";
import { applyLabels } from "./localize.mjs";
import { publishIndex } from "./publish.mjs";

export function buildIndex(out, labelsFile) {
  const rooms = collectRooms();
  applyLabels(rooms, labelsFile);
  return publishIndex(out, rooms);
}
