import { readFileSync } from "node:fs";

const load = (file) => JSON.parse(readFileSync(new URL(file, import.meta.url)));

export function boardEnvironment(launch) {
  const site = load("../deployment/auditorium.json");
  const defaults = load("../deployment/base.json");
  return { ...defaults, ...site, ...launch };
}
