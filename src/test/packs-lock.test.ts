import test from "node:test";
import assert from "node:assert/strict";
import { mkdirSync, mkdtempSync, readdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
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

interface PackFixture {
  manifest?: unknown;
  concepts?: string;
  extraFiles?: Record<string, string>;
}

const packageRoot = join(dirname(fileURLToPath(import.meta.url)), "..", "..");
const packsDir = join(packageRoot, "packs");
const EXPECTED_ENTRIES: Record<string, Record<string, number>> = {
  rust: { "1.0.0": 15, "1.1.0": 18, "1.2.0": 18 },
  typescript: { "1.0.0": 20, "1.1.0": 20 },
};
const VERSION_FILES = ["concepts.json", "manifest.json"];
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

function tempPacks(t: { after(fn: () => void): void }): string {
  const root = mkdtempSync(join(tmpdir(), "rocky-packs-"));
  t.after(() => rmSync(root, { recursive: true, force: true }));
  return root;
}

function writePack(root: string, id: string, version: string, fixture: PackFixture = {}): string {
  const versionDir = join(root, id, version);
  mkdirSync(versionDir, { recursive: true });
  const manifest = fixture.manifest ?? { schema: 1, id, version, files: ["concepts.json"] };
  writeFileSync(
    join(versionDir, "manifest.json"),
    typeof manifest === "string" ? manifest : `${JSON.stringify(manifest, null, 2)}\n`,
  );
  writeFileSync(join(versionDir, "concepts.json"), fixture.concepts ?? '{\n  "schema": 1,\n  "entries": []\n}\n');
  for (const [name, text] of Object.entries(fixture.extraFiles ?? {})) writeFileSync(join(versionDir, name), text);
  return versionDir;
}

test("lock matches pack files", () => {
  assert.deepEqual(packLock.computeLock(packsDir), readJson(join(packsDir, "packs.lock.json")));
});

test("every manifest lists only allowed files", () => {
  const packIds = directories(packsDir);
  assert.deepEqual(packIds, ["rust", "typescript"]);
  for (const id of packIds) {
    const versions = directories(join(packsDir, id));
    assert.deepEqual(versions, Object.keys(EXPECTED_ENTRIES[id]).sort(), `${id} versions`);
    for (const version of versions) {
      const versionDir = join(packsDir, id, version);
      assert.deepEqual(readJson(join(versionDir, "manifest.json")), {
        schema: 1,
        id,
        version,
        files: ["concepts.json"],
      } satisfies PackManifest);
      assert.deepEqual(readdirSync(versionDir).sort(), VERSION_FILES, `${id}@${version} files`);

      const concepts = readJson(join(versionDir, "concepts.json")) as PackConcepts;
      assert.equal(concepts.schema, 1, `${id}@${version} schema`);
      assert.equal(concepts.entries.length, EXPECTED_ENTRIES[id][version], `${id}@${version} entries`);
      const keys = concepts.entries.map((entry) => entry.key);
      assert.equal(new Set(keys).size, keys.length, `${id}@${version} duplicate keys`);
      assert.ok(keys.every((key) => key.startsWith(`${id}.`)), `${id}@${version} foreign keys`);
    }
  }
});

test("pack files and the lock contain no CR bytes", () => {
  for (const id of ["rust", "typescript"]) {
    for (const version of directories(join(packsDir, id))) {
      for (const name of VERSION_FILES) {
        assert.equal(
          readFileSync(join(packsDir, id, version, name)).includes(13),
          false,
          `${id}/${version}/${name} contains CR bytes`,
        );
      }
    }
  }
  assert.equal(readFileSync(join(packsDir, "packs.lock.json")).includes(13), false, "packs.lock.json contains CR bytes");
});

test("computeLock refuses CR bytes that git eol=lf would rewrite", (t) => {
  const root = tempPacks(t);
  const versionDir = writePack(root, "rust", "1.0.0");
  writeFileSync(join(versionDir, "concepts.json"), '{\r\n  "schema": 1,\r\n  "entries": []\r\n}\r\n');
  assert.throws(() => packLock.computeLock(root), /concepts\.json contains CR bytes/);

  writeFileSync(join(versionDir, "concepts.json"), '{\n  "schema": 1,\n  "entries": []\n}\n');
  writeFileSync(
    join(versionDir, "manifest.json"),
    '{\r\n  "schema": 1,\r\n  "id": "rust",\r\n  "version": "1.0.0",\r\n  "files": ["concepts.json"]\r\n}\r\n',
  );
  assert.throws(() => packLock.computeLock(root), /manifest\.json contains CR bytes/);
});

test("computeLock requires manifest identity and the exact file allowlist", (t) => {
  const cases: Array<[string, unknown, RegExp]> = [
    ["schema", { schema: 2, id: "rust", version: "1.0.0", files: ["concepts.json"] }, /schema must be 1/],
    ["id", { schema: 1, id: "typescript", version: "1.0.0", files: ["concepts.json"] }, /id "typescript" does not match/],
    ["version", { schema: 1, id: "rust", version: "2.0.0", files: ["concepts.json"] }, /version "2\.0\.0" does not match/],
    ["extra file", { schema: 1, id: "rust", version: "1.0.0", files: ["concepts.json", "extra.json"] }, /files must be exactly/],
    ["duplicate", { schema: 1, id: "rust", version: "1.0.0", files: ["concepts.json", "concepts.json"] }, /files must be exactly/],
    ["dot component", { schema: 1, id: "rust", version: "1.0.0", files: ["./concepts.json"] }, /files must be exactly/],
  ];
  for (const [label, manifest, expected] of cases) {
    const root = tempPacks(t);
    writePack(root, "rust", "1.0.0", { manifest });
    assert.throws(() => packLock.computeLock(root), expected, label);
  }
});

test("computeLock rejects undeclared files and unsafe path components", (t) => {
  const extra = tempPacks(t);
  writePack(extra, "rust", "1.0.0", { extraFiles: { "notes.txt": "nope\n" } });
  assert.throws(() => packLock.computeLock(extra), /must contain exactly/);

  const rootFile = tempPacks(t);
  writePack(rootFile, "rust", "1.0.0");
  writeFileSync(join(rootFile, "stray.json"), "{}\n");
  assert.throws(() => packLock.computeLock(rootFile), /unexpected file/);

  const shortVersion = tempPacks(t);
  writePack(shortVersion, "rust", "1.0");
  assert.throws(() => packLock.computeLock(shortVersion), /unsafe version directory/);

  const hiddenPack = tempPacks(t);
  writePack(hiddenPack, ".rust", "1.0.0");
  assert.throws(() => packLock.computeLock(hiddenPack), /unsafe pack directory/);

  const nested = tempPacks(t);
  writePack(nested, "rust", "1.0.0");
  mkdirSync(join(nested, "rust", "1.0.0", "nested"));
  assert.throws(() => packLock.computeLock(nested), /must be a regular file/);
});

test("a missing pinned version no longer matches the lock", (t) => {
  const root = tempPacks(t);
  writePack(root, "rust", "1.0.0");
  writePack(root, "rust", "1.0.1");
  const pinned = packLock.computeLock(root);
  assert.deepEqual(Object.keys(pinned.packs.rust.versions), ["1.0.0", "1.0.1"]);
  assert.equal(pinned.packs.rust.latest, "1.0.1");

  rmSync(join(root, "rust", "1.0.0"), { recursive: true, force: true });
  assert.notDeepEqual(packLock.computeLock(root), pinned);
});
