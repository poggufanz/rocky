import { bulletinRow } from "./row.mjs";
import { snapshot } from "./snapshot.mjs";

export function publishBulletin(records) {
  return snapshot(records).map(bulletinRow);
}
