export function grid(rows, columns) {
  if (![rows, columns].every((size) => Number.isInteger(size) && size >= 0)) {
    throw new Error("Board dimensions must be nonnegative integers");
  }
  return { rows, columns, cells: rows * columns };
}
