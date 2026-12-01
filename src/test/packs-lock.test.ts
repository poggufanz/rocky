import test from "node:test";
import assert from "node:assert/strict";
import { readdirSync, readFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";

interface PackLock {
  schema: number;
  packs: Record<string, { latest: string; versions: Record<string, Record<string, string>> }>;
}

interface PackManifest {
  schema: number;
  id: string;
  version: string;
  files: string[];
}

interface PackConcepts {
  schema: number;
  entries: Array<{ key: string }>;
}

const packageRoot = join(dirname(fileURLToPath(import.meta.url)), "..", "..");
const packsDir = join(packageRoot, "packs");
const EXPECTED_ENTRIES: Record<string, number> = { rust: 15, typescript: 20 };
const packLock = await import(pathToFileURL(join(packageRoot, "scripts", "pack-lock.mjs")).href) as {
  computeLock(packsDir: string): PackLock;
};

function readJson(path: string): unknown {
  return JSON.parse(readFileSync(path, "utf8")) as unknown;
}

function directories(path: string): string[] {
  return readdirSync(path, { withFileTypes: true })
    .filter((entry) => entry.isDirectory())
    .map((entry) => entry.name)
    .sort();
}

test("lock matches pack files", () => {
  assert.deepEqual(packLock.computeLock(packsDir), readJson(join(packsDir, "packs.lock.json")));
});

test("every manifest lists only allowed files", () => {
  const packIds = directories(packsDir);
  assert.deepEqual(packIds, ["rust", "typescript"]);
  for (const id of packIds) {
    const versions = directories(join(packsDir, id));
    assert.deepEqual(versions, ["1.0.0"], `${id} versions`);
    for (const version of versions) {
      const versionDir = join(packsDir, id, version);
      assert.deepEqual(readJson(join(versionDir, "manifest.json")), {
        schema: 1,
        id,
        version,
        files: ["concepts.json"],
      } satisfies PackManifest);
      assert.deepEqual(readdirSync(versionDir).sort(), ["concepts.json", "manifest.json"], `${id}@${version} files`);

      const concepts = readJson(join(versionDir, "concepts.json")) as PackConcepts;
      assert.equal(concepts.schema, 1, `${id}@${version} schema`);
      assert.equal(concepts.entries.length, EXPECTED_ENTRIES[id], `${id}@${version} entries`);
      const keys = concepts.entries.map((entry) => entry.key);
      assert.equal(new Set(keys).size, keys.length, `${id}@${version} duplicate keys`);
      assert.ok(keys.every((key) => key.startsWith(`${id}.`)), `${id}@${version} foreign keys`);
    }
  }
});
