import { readFileSync } from "node:fs";

export const defaultLayout = JSON.parse(readFileSync(new URL("../profiles/press.json", import.meta.url))).layout;
