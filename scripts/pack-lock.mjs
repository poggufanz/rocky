// Recomputes packs/packs.lock.json from the bundled pack files.
//
// The lock pins the raw bytes of every file in a pack version, so sha256 covers
// exactly what ships. `packs/**/*.json` is fixed to LF in .gitattributes for the
// same reason: a checkout that changed line endings would change every pin, so
// CR bytes are refused here instead of being hashed into a local-only lock.
import { createHash } from "node:crypto";
import { readdirSync, readFileSync, writeFileSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const LOCK_FILE = "packs.lock.json";
const MANIFEST_FILE = "manifest.json";
const CONCEPTS_FILE = "concepts.json";
const ALLOWED_FILES = [MANIFEST_FILE, CONCEPTS_FILE];
const PACK_ID = /^[a-z0-9][a-z0-9-]*$/;
const VERSION = /^\d+\.\d+\.\d+$/;
const packageRoot = join(dirname(fileURLToPath(import.meta.url)), "..");

function fail(label, message) {
  throw new Error(`${label}: ${message}`);
}

function matches(value, expected) {
  return value.length === expected.length && value.every((item, index) => item === expected[index]);
}

function sha256(bytes) {
  return createHash("sha256").update(bytes).digest("hex");
}

function readPackFile(path, label, name) {
  const bytes = readFileSync(path);
  if (bytes.includes(0x0d)) {
    fail(label, `${name} contains CR bytes; pack files must use LF so the pinned sha256 survives a checkout`);
  }
  return bytes;
}

function readManifest(versionDir, id, version) {
  const label = `${id}@${version}`;
  const bytes = readPackFile(join(versionDir, MANIFEST_FILE), label, MANIFEST_FILE);
  let manifest;
  try {
    manifest = JSON.parse(bytes.toString("utf8"));
  } catch (error) {
    fail(label, `${MANIFEST_FILE} is not valid JSON (${error instanceof Error ? error.message : String(error)})`);
  }
  if (manifest === null || typeof manifest !== "object" || Array.isArray(manifest)) {
    fail(label, `${MANIFEST_FILE} must be a JSON object`);
  }
  if (manifest.schema !== 1) fail(label, `${MANIFEST_FILE} schema must be 1`);
  if (manifest.id !== id) {
    fail(label, `${MANIFEST_FILE} id ${JSON.stringify(manifest.id)} does not match pack ${JSON.stringify(id)}`);
  }
  if (manifest.version !== version) {
    fail(label, `${MANIFEST_FILE} version ${JSON.stringify(manifest.version)} does not match directory ${JSON.stringify(version)}`);
  }
  if (!Array.isArray(manifest.files) || !matches(manifest.files, [CONCEPTS_FILE])) {
    fail(label, `${MANIFEST_FILE} files must be exactly ${JSON.stringify([CONCEPTS_FILE])}`);
  }
  return { bytes, manifest };
}

function assertVersionFiles(versionDir, id, version) {
  const label = `${id}@${version}`;
  const names = [];
  for (const entry of readdirSync(versionDir, { withFileTypes: true })) {
    if (!entry.isFile()) fail(label, `${entry.name} must be a regular file`);
    names.push(entry.name);
  }
  names.sort();
  const allowed = [...ALLOWED_FILES].sort();
  if (!matches(names, allowed)) {
    fail(
      label,
      `version directory must contain exactly ${ALLOWED_FILES.join(" and ")}; found ${names.join(", ") || "nothing"}`,
    );
  }
}

function packIds(root) {
  const ids = [];
  for (const entry of readdirSync(root, { withFileTypes: true })) {
    if (entry.isFile() && entry.name === LOCK_FILE) continue;
    if (!entry.isDirectory()) fail(root, `unexpected file ${entry.name}`);
    if (!PACK_ID.test(entry.name)) fail(root, `unsafe pack directory ${JSON.stringify(entry.name)}`);
    ids.push(entry.name);
  }
  if (ids.length === 0) fail(root, "no packs");
  return ids.sort();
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

function versionNames(packDir, id) {
  const names = [];
  for (const entry of readdirSync(packDir, { withFileTypes: true })) {
    if (!entry.isDirectory()) fail(id, `unexpected file ${entry.name}`);
    if (!VERSION.test(entry.name)) fail(id, `unsafe version directory ${JSON.stringify(entry.name)}`);
    names.push(entry.name);
  }
  if (names.length === 0) fail(id, "pack has no versions");
  return names.sort(compareVersions);
}

export function computeLock(packsDir) {
  const root = resolve(packsDir);
  const packs = {};
  for (const id of packIds(root)) {
    const versions = {};
    const names = versionNames(join(root, id), id);
    for (const version of names) {
      const versionDir = join(root, id, version);
      assertVersionFiles(versionDir, id, version);
      const { bytes: manifestBytes, manifest } = readManifest(versionDir, id, version);
      const files = { [MANIFEST_FILE]: sha256(manifestBytes) };
      for (const file of manifest.files) {
        files[file] = sha256(readPackFile(join(versionDir, file), `${id}@${version}`, file));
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
