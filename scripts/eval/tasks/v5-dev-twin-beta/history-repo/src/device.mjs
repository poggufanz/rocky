import { readFileSync } from "node:fs";

export const device = JSON.parse(readFileSync(new URL("../profiles/device.json", import.meta.url)));
