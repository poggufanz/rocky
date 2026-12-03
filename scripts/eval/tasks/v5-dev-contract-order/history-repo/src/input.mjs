import { validateStop } from "./stops.mjs";

export function readStops(input) {
  return JSON.parse(input).map(validateStop);
}
