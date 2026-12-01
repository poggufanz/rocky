// Recomputes packs/packs.lock.json from the bundled pack files.
//
// The lock pins the raw bytes of every file in a pack version, so sha256 covers
// exactly what ships. `packs/**/*.json` is fixed to LF in .gitattributes for the
// same reason: a checkout that changed line endings would change every pin.
import { createHash } from "node:crypto";
import { readdirSync, readFileSync, writeFileSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const LOCK_FILE = "packs.lock.json";
const MANIFEST_FILE = "manifest.json";
const packageRoot = join(dirname(fileURLToPath(import.meta.url)), "..");

function directories(path) {
  return readdirSync(path, { withFileTypes: true })
    .filter((entry) => entry.isDirectory())
    .map((entry) => entry.name);
}

function sha256(path) {
  return createHash("sha256").update(readFileSync(path)).digest("hex");
}

function compareVersions(left, right) {
  const leftParts = left.split(".");
  const rightParts = right.split(".");
  for (let index = 0; index < Math.max(leftParts.length, rightParts.length); index += 1) {
    const leftPart = Number(leftParts[index] ?? 0);
    const rightPart = Number(rightParts[index] ?? 0);
    if (Number.isNaN(leftPart) || Number.isNaN(rightPart)) return left.localeCompare(right);
    if (leftPart !== rightPart) return leftPart - rightPart;
  }
  return left.localeCompare(right);
}

function readManifest(versionDir) {
  let manifest;
  try {
    manifest = JSON.parse(readFileSync(join(versionDir, MANIFEST_FILE), "utf8"));
  } catch (error) {
    throw new Error(`${versionDir}: ${MANIFEST_FILE} is unreadable (${error instanceof Error ? error.message : String(error)})`);
  }
  if (manifest === null || typeof manifest !== "object" || !Array.isArray(manifest.files)) {
    throw new Error(`${versionDir}: ${MANIFEST_FILE} must list files`);
  }
  return manifest;
}

export function computeLock(packsDir) {
  const root = resolve(packsDir);
  const packs = {};
  for (const id of directories(root).sort()) {
    const versions = {};
    const names = directories(join(root, id)).sort(compareVersions);
    if (names.length === 0) throw new Error(`${id}: pack has no versions`);
    for (const version of names) {
      const versionDir = join(root, id, version);
      const manifest = readManifest(versionDir);
      const files = { [MANIFEST_FILE]: sha256(join(versionDir, MANIFEST_FILE)) };
      for (const file of manifest.files) {
        if (typeof file !== "string" || file.length === 0 || file.includes("/") || file.includes("\\")) {
          throw new Error(`${versionDir}: manifest lists an invalid file entry`);
        }
        files[file] = sha256(join(versionDir, file));
      }
      versions[version] = files;
    }
    packs[id] = { latest: names[names.length - 1], versions };
  }
  return { schema: 1, packs };
}

function renderLock(lock) {
  return `${JSON.stringify(lock, null, 2)}\n`;
}

function main() {
  const packsDir = join(packageRoot, "packs");
  writeFileSync(join(packsDir, LOCK_FILE), renderLock(computeLock(packsDir)));
  process.stdout.write(`wrote packs/${LOCK_FILE}\n`);
  return 0;
}

const launchedAsScript = process.argv[1] !== undefined
  && resolve(process.argv[1]) === resolve(fileURLToPath(import.meta.url));
if (launchedAsScript) {
  process.exitCode = main();
}
