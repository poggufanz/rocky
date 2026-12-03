export function parseMap({ tiles }) {
  if (!Array.isArray(tiles) || tiles.some((tile) => typeof tile !== "string")) throw new Error("Invalid trail map");
  return tiles;
}
