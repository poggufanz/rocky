import { readFileSync } from "node:fs";

export function departureProfile() {
  return JSON.parse(readFileSync(new URL("../profiles/departures.json", import.meta.url)));
}
