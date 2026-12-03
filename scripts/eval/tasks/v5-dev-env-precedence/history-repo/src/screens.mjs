import { readFileSync } from "node:fs";

const screens = JSON.parse(readFileSync(new URL("../config/screens.json", import.meta.url)));
export function findScreen(name) {
  if (!Object.hasOwn(screens, name)) throw new Error("Unknown screen");
  return screens[name];
}
