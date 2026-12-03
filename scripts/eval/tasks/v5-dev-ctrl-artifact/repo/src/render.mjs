export function render(tiles, palette) {
  return tiles.map((tile) => palette.colors[tile] ?? palette.colors.default).join("");
}
