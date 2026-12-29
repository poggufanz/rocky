import { createHash } from "node:crypto";
import { lstatSync, readFileSync, readdirSync, writeFileSync } from "node:fs";
import { join } from "node:path";

const inputs = [
  "src", "node_modules", "package.json", "package-lock.json",
  "tsconfig.json", "tsconfig.build.json", "tsconfig.test.json",
  "scripts/build.mjs", "scripts/copy-assets.mjs", "scripts/test.mjs",
  "scripts/test-files.mjs", "scripts/test-cache.mjs",
];
const receipt = join(".test-dist", ".focused-build");

// Hash bytes, paths and modes, including added/removed files. Neither mtime
// nor the Git revision covers all edits made during local iteration.
function digest(root, paths, context) {
  const hash = createHash("sha256").update(JSON.stringify(context));
  function visit(path) {
    const file = join(root, path);
    const stat = lstatSync(file);
    if (stat.isDirectory()) {
      hash.update(JSON.stringify([path, stat.mode]));
      for (const name of readdirSync(file).sort()) {
        // The runner launches TypeScript directly, never through npm's .bin links.
        if (path === "node_modules" && name === ".bin") continue;
        const child = join(path, name);
        if (child !== receipt) visit(child);
      }
    } else if (stat.isFile() && stat.nlink === 1) {
      const bytes = readFileSync(file);
      hash.update(JSON.stringify([path, stat.mode, bytes.length])).update(bytes);
    } else {
      throw new Error(`Cannot reuse a build with linked or special files: ${path}`);
    }
  }
  for (const path of paths) visit(path);
  return hash.digest("hex");
}

export function focusedBuildCache(root, selected, env = process.env) {
  // Preloads and extra module roots can introduce inputs outside this checkout.
  if (env.CI || env.NODE_OPTIONS || env.NODE_PATH) return undefined;
  const key = () => digest(root, inputs, [
    root, selected, process.execPath, process.version, process.platform, process.arch,
  ]);
  let before;
  try {
    before = key();
  } catch {
    return undefined;
  }
  const stamp = join(root, receipt);
  const snapshot = () => digest(root, ["dist", ".test-dist"], before);
  return {
    current() {
      try {
        const expected = snapshot();
        const stat = lstatSync(stamp);
        return stat.isFile() && stat.nlink === 1 && stat.size === expected.length
          && readFileSync(stamp, "utf8") === expected;
      } catch {
        return false;
      }
    },
    save() {
      if (key() !== before) throw new Error("Build inputs changed during compilation. Run the tests again.");
      writeFileSync(stamp, snapshot(), { flag: "wx" });
    },
  };
}
