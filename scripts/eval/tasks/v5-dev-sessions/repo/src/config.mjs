import { readFileSync } from "node:fs";

const config = JSON.parse(readFileSync(new URL("../config/app.json", import.meta.url), "utf8"));
export function setting(name, override) {
  return String(override ?? config[name]);
}
