import { existsSync } from "node:fs";

const formatter = new URL("../src/noop.js", import.meta.url);
const format = existsSync(formatter) ? (await import(formatter.href)).default : (columns) => columns.join(",");
if (format(["green", "blue"]) !== "blue,green") {
  console.error("Error: CSV column order");
  process.exitCode = 1;
}
