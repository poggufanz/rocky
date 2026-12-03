import { readFileSync } from "node:fs";

const profile = JSON.parse(readFileSync(new URL("../profiles/press.json", import.meta.url)));
export const defaultLayout = profile.layout ?? "columns";
