import { readdirSync } from "node:fs";
import { join, relative } from "node:path";

export function findTests(directory, suffix) {
  return readdirSync(directory, { withFileTypes: true }).flatMap((entry) => {
    const path = join(directory, entry.name);
    if (entry.isDirectory()) return findTests(path, suffix);
    return entry.isFile() && entry.name.endsWith(suffix) ? [path] : [];
  });
}

export function focusedTests(root, filters) {
  const src = join(root, "src");
  const output = join(root, ".test-dist");
  const normalized = filters.map((filter) => filter.replaceAll("\\", "/"));
  const selected = [];
  const files = [];
  for (const source of findTests(join(src, "test"), ".test.ts")) {
    // Preserve the runner's substring matching against emitted .js paths.
    const emitted = join(output, relative(src, source).replace(/\.ts$/u, ".js"));
    const path = emitted.replaceAll("\\", "/");
    if (!normalized.some((filter) => path.includes(filter))) continue;
    selected.push(emitted);
    files.push(relative(output, source).replaceAll("\\", "/"));
  }
  if (selected.length === 0) throw new Error(`no tests match: ${normalized.join(", ")}`);
  // Exclude only test entrypoints from the inherited include glob. Explicit
  // files and imports still compile, as do production and helper modules
  // that tests load by computing a path at runtime.
  const config = { extends: "../tsconfig.test.json", exclude: ["../src/test/**/*.test.ts"], files };
  return { config, selected: selected.sort() };
}
