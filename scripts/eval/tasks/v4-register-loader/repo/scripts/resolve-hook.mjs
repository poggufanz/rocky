export async function resolve(specifier, context, nextResolve) {
  if (specifier === "../core/tax.js") {
    return nextResolve("../adapters/tax-table.js", context);
  }
  return nextResolve(specifier, context);
}
