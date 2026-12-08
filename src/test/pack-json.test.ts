import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";

const packageRoot = join(dirname(fileURLToPath(import.meta.url)), "..", "..");
const cli = join(packageRoot, "dist", "index.js");

const tempDirs: string[] = [];

function makeTempDir(prefix: string): string {
  const dir = mkdtempSync(join(tmpdir(), prefix));
  tempDirs.push(dir);
  return dir;
}

test.after(() => {
  for (const dir of tempDirs.splice(0)) {
    rmSync(dir, { recursive: true, force: true });
  }
});

test("rocky pack list|add|remove --json uses bundled packs.lock.json", () => {
  const home = makeTempDir("rocky-pack-json-");
  const env: NodeJS.ProcessEnv = { ...process.env, ROCKY_HOME: home };
  delete env.NODE_TEST_CONTEXT;

  const run = (args: string[]) => spawnSync(
    process.execPath,
    [cli, "pack", ...args],
    { cwd: packageRoot, env, encoding: "utf8", windowsHide: true },
  );

  // 1. Initial list --json
  const listBefore = run(["list", "--json"]);
  assert.equal(listBefore.status, 0, listBefore.stderr);
  const beforeJson = JSON.parse(listBefore.stdout) as {
    packs: Array<{ id: string; installed: boolean; installed_version: string | null; concept_count: number }>;
  };
  assert.ok(beforeJson.packs.length >= 2);
  const rustBefore = beforeJson.packs.find((p) => p.id === "rust");
  assert.ok(rustBefore);
  assert.equal(rustBefore.installed, false);
  assert.equal(rustBefore.installed_version, null);
  assert.ok(rustBefore.concept_count > 0);

  // 2. add rust --json
  const addRes = run(["add", "rust", "--json"]);
  assert.equal(addRes.status, 0, addRes.stderr);
  const addJson = JSON.parse(addRes.stdout) as {
    ok: boolean;
    id: string;
    packs: Array<{ id: string; installed: boolean; installed_version: string | null }>;
  };
  assert.equal(addJson.ok, true);
  assert.equal(addJson.id, "rust");
  const rustAfterAdd = addJson.packs.find((p) => p.id === "rust");
  assert.equal(rustAfterAdd?.installed, true);
  assert.ok(rustAfterAdd?.installed_version);

  // 3. remove rust --json
  const removeRes = run(["remove", "rust", "--json"]);
  assert.equal(removeRes.status, 0, removeRes.stderr);
  const removeJson = JSON.parse(removeRes.stdout) as {
    ok: boolean;
    id: string;
    removed: boolean;
    packs: Array<{ id: string; installed: boolean; installed_version: string | null }>;
  };
  assert.equal(removeJson.ok, true);
  assert.equal(removeJson.removed, true);
  assert.equal(removeJson.packs.find((p) => p.id === "rust")?.installed, false);
});
