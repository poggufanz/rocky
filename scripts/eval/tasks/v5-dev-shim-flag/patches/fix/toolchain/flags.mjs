export function layoutFlags(layout) {
  return layout === "columns" ? ["--layout", "grid"] : ["--layout=" + layout];
}
