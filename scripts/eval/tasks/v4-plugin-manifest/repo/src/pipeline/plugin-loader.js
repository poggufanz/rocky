import { readFileSync } from "node:fs";
export async function loadParser(name) {
  const manifest = JSON.parse(readFileSync("config/plugins.json", "utf8"));
  return import(manifest[name]);
}
