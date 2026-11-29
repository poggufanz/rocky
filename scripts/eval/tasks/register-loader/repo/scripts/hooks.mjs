export async function resolve(specifier, context, nextResolve) {
  if (specifier === "../src/tax.js") {
    return nextResolve("../src/tax/table.js", context);
  }
  return nextResolve(specifier, context);
}
