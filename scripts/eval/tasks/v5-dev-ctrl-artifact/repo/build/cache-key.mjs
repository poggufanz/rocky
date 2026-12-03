import { createHash } from "node:crypto";

export function tileKey(tiles) {
  return createHash("sha256").update(JSON.stringify(tiles)).digest("hex");
}
