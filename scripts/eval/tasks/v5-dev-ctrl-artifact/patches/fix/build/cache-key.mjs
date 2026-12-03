import { createHash } from "node:crypto";

export function tileKey(tiles, palette) {
  return createHash("sha256").update(JSON.stringify([tiles, palette])).digest("hex");
}
