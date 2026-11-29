import { readFileSync } from "node:fs";
export async function loadPlugin(name) {
  const cfg = JSON.parse(readFileSync("config/plugins.json", "utf8"));
  return import(cfg[name]);
}
