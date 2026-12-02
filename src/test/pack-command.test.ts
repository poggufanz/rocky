import assert from "node:assert/strict";
import { spawn, spawnSync, type SpawnSyncReturns } from "node:child_process";
import {
  cpSync,
  existsSync,
  mkdirSync,
  mkdtempSync,
  readFileSync,
  readdirSync,
  rmSync,
  statSync,
  writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";

const packageRoot = join(dirname(fileURLToPath(import.meta.url)), "..", "..");
const cli = join(packageRoot, "dist", "index.js");
const bundledPacks = join(packageRoot, "packs");
const PROCESS_TIMEOUT_MS = 30_000;
const DATA_FILES = ["manifest.json", "concepts.json"] as const;
/** The bundled latest version of each pack, asserted where an install picks it. */
const LATEST_VERSIONS: Record<string, string> = { rust: "1.2.0", typescript: "1.1.0" };

interface CliResult {
  status: number | null;
  signal: NodeJS.Signals | null;
  stdout: string;
  stderr: string;
}

const temporaryRoots: string[] = [];

function temporaryDirectory(label: string): string {
  const path = mkdtempSync(join(tmpdir(), label));
  temporaryRoots.push(path);
  return path;
}

test.after(() => {
  for (const root of temporaryRoots.splice(0)) {
    rmSync(root, { recursive: true, force: true });
  }
});

function environment(home: string, extra: NodeJS.ProcessEnv = {}): NodeJS.ProcessEnv {
  const env: NodeJS.ProcessEnv = { ...process.env };
  for (const name of [
    "NODE_OPTIONS",
    "NODE_TEST_CONTEXT",
    "ROCKY_HOME",
    "ROCKY_PACK_SOURCE_DIR",
    "ROCKY_TEST_SEAMS",
  ]) {
    delete env[name];
  }
  Object.assign(env, { ROCKY_HOME: home }, extra);
  return env;
}

function runPack(
  home: string,
  args: readonly string[],
  extra: NodeJS.ProcessEnv = {},
  preload?: string,
): SpawnSyncReturns<string> {
  const nodeArgs = preload === undefined ? [cli] : ["--require", preload, cli];
  return spawnSync(process.execPath, [...nodeArgs, "pack", ...args], {
    cwd: packageRoot,
    env: environment(home, extra),
    encoding: "utf8",
    timeout: PROCESS_TIMEOUT_MS,
    windowsHide: true,
  });
}

function spawnPack(home: string, args: readonly string[], extra: NodeJS.ProcessEnv = {}): Promise<CliResult> {
  return new Promise((resolve, reject) => {
    const child = spawn(process.execPath, [cli, "pack", ...args], {
      cwd: packageRoot,
      env: environment(home, extra),
      stdio: ["ignore", "pipe", "pipe"],
      windowsHide: true,
    });
    let stdout = "";
    let stderr = "";
    child.stdout.setEncoding("utf8");
    child.stderr.setEncoding("utf8");
    child.stdout.on("data", (chunk: string) => { stdout += chunk; });
    child.stderr.on("data", (chunk: string) => { stderr += chunk; });
    child.on("error", reject);
    child.on("close", (status, signal) => resolve({ status, signal, stdout, stderr }));
  });
}

function markerPath(home: string): string {
  return join(home, "packs", "installed.json");
}

function readMarker(home: string): unknown {
  return JSON.parse(readFileSync(markerPath(home), "utf8")) as unknown;
}

function versionDirectory(home: string, id: string, version: string): string {
  return join(home, "packs", id, version);
}

function sortedEntries(path: string): string[] {
  return readdirSync(path).sort();
}

function copyBundledPacks(): string {
  const copy = join(temporaryDirectory("rocky-pack-source-"), "packs");
  cpSync(bundledPacks, copy, { recursive: true });
  return copy;
}

function writeDevSource(
  root: string,
  manifest: string,
  concepts = '{"schema":1,"entries":[]}\n',
): string {
  const source = join(root, "dev-pack");
  mkdirSync(source, { recursive: true });
  writeFileSync(join(source, "manifest.json"), manifest, "utf8");
  writeFileSync(join(source, "concepts.json"), concepts, "utf8");
  return source;
}

function validDevManifest(id: string, version = "9.9.9"): string {
  return `${JSON.stringify({
    schema: 1,
    id,
    version,
    files: ["concepts.json"],
  }, null, 2)}\n`;
}

/**
 * A test-only Node preload that fails the atomic marker rename and/or a managed
 * directory cleanup. The CLI imports these as ESM named bindings, so the patch
 * must be published through `syncBuiltinESMExports` before the entry loads.
 */
function failurePreload(options: { failMarkerRename?: boolean; removeSuffix?: string } = {}): string {
  const preload = join(temporaryDirectory("rocky-pack-preload-"), "fail-pack.cjs");
  writeFileSync(preload, [
    "const fs = require('node:fs');",
    "const { syncBuiltinESMExports } = require('node:module');",
    "const originalRename = fs.renameSync;",
    "const originalRemove = fs.rmSync;",
    `const failMarker = ${options.failMarkerRename === true ? "true" : "false"};`,
    `const removeSuffix = ${JSON.stringify(options.removeSuffix ?? "")};`,
    "fs.renameSync = (from, to, ...rest) => {",
    "  if (failMarker && String(to).endsWith('installed.json')) {",
    "    throw Object.assign(new Error('injected marker rename failure'), { code: 'EACCES' });",
    "  }",
    "  return originalRename(from, to, ...rest);",
    "};",
    "fs.rmSync = (path, ...rest) => {",
    "  if (removeSuffix !== '' && String(path).replaceAll('\\\\', '/').endsWith(removeSuffix)) {",
    "    throw Object.assign(new Error('injected cleanup failure'), { code: 'EACCES' });",
    "  }",
    "  return originalRemove(path, ...rest);",
    "};",
    "syncBuiltinESMExports();",
    "",
  ].join("\n"), "utf8");
  return preload;
}

function markerFailurePreload(): string {
  return failurePreload({ failMarkerRename: true });
}

function seedBundledVersion(home: string, id: string, version: string): string {
  const source = join(bundledPacks, id, version);
  const destination = versionDirectory(home, id, version);
  mkdirSync(destination, { recursive: true });
  cpSync(source, destination, { recursive: true });
  mkdirSync(join(home, "packs"), { recursive: true });
  writeFileSync(markerPath(home), `${JSON.stringify({
    schema: 1,
    packs: { [id]: { version, pinned: true } },
  }, null, 2)}\n`, "utf8");
  return destination;
}

function assertBundledBytes(home: string, id: string, version: string = LATEST_VERSIONS[id]): void {
  for (const name of DATA_FILES) {
    assert.deepEqual(
      readFileSync(join(versionDirectory(home, id, version), name)),
      readFileSync(join(bundledPacks, id, version, name)),
      `${id}@${version}/${name} does not match the bundled file`,
    );
  }
}

test("add installs the latest pinned version", () => {
  const home = temporaryDirectory("rocky-pack-home-");
  const result = runPack(home, ["add", "rust"]);

  assert.equal(result.status, 0, result.stderr);
  assert.equal(result.stdout, "");
  assert.equal(result.stderr, "rocky: Installed rust 1.2.0.\n");
  assert.deepEqual(readMarker(home), {
    schema: 1,
    packs: { rust: { version: "1.2.0", pinned: true } },
  });
  assert.deepEqual(sortedEntries(join(home, "packs", "rust")), ["1.2.0"]);
  assertBundledBytes(home, "rust");
});

test("add rejects a bundled file whose hash differs from the lock", () => {
  const home = temporaryDirectory("rocky-pack-home-");
  const source = copyBundledPacks();
  const concepts = join(source, "rust", "1.2.0", "concepts.json");
  const bytes = readFileSync(concepts);
  bytes[0] = bytes[0] ^ 0xff;
  writeFileSync(concepts, bytes);

  const result = runPack(home, ["add", "rust"], {
    ROCKY_TEST_SEAMS: "1",
    ROCKY_PACK_SOURCE_DIR: source,
  });

  assert.equal(result.status, 1, result.stderr);
  assert.match(result.stderr, /^rocky: Pack source failed verification\. Nothing changed\.$/mu);
  assert.match(result.stderr, /^rust@1\.2\.0\/concepts\.json$/mu);
  assert.equal(existsSync(markerPath(home)), false);
  assert.equal(existsSync(join(home, "packs", "rust")), false);
});

test("add rewrites a malformed installed.json", () => {
  const home = temporaryDirectory("rocky-pack-home-");
  mkdirSync(join(home, "packs"), { recursive: true });
  writeFileSync(markerPath(home), "{ this is not a marker\n", "utf8");

  const result = runPack(home, ["add", "rust"]);

  assert.equal(result.status, 0, result.stderr);
  assert.match(result.stderr, /^rocky: Installed rust 1\.2\.0\.$/mu);
  assert.match(result.stderr, /installed\.json was unreadable and was rebuilt/u);
  assert.deepEqual(readMarker(home), {
    schema: 1,
    packs: { rust: { version: "1.2.0", pinned: true } },
  });
});

test("add --from marks the pack unpinned with version dev", () => {
  const home = temporaryDirectory("rocky-pack-home-");
  const manifest = validDevManifest("rust");
  const source = writeDevSource(temporaryDirectory("rocky-pack-dev-"), manifest);

  const result = runPack(home, ["add", "rust", "--from", source]);

  assert.equal(result.status, 0, result.stderr);
  assert.match(result.stderr, /^rocky: Installed rust dev\.$/mu);
  assert.match(result.stderr, /^Unpinned development pack\.$/mu);
  assert.deepEqual(readMarker(home), {
    schema: 1,
    packs: { rust: { version: "dev", pinned: false } },
  });
  assert.deepEqual(sortedEntries(join(home, "packs", "rust")), ["dev"]);
  assert.equal(
    readFileSync(join(versionDirectory(home, "rust", "dev"), "manifest.json"), "utf8"),
    manifest,
    "a dev install keeps the source manifest bytes",
  );
});

test("remove deletes files and the installed entry", () => {
  const home = temporaryDirectory("rocky-pack-home-");
  assert.equal(runPack(home, ["add", "rust"]).status, 0);
  assert.equal(runPack(home, ["add", "typescript"]).status, 0);

  const result = runPack(home, ["remove", "rust"]);

  assert.equal(result.status, 0, result.stderr);
  assert.equal(result.stderr, "rocky: Removed rust.\n");
  assert.equal(existsSync(join(home, "packs", "rust")), false);
  assert.equal(existsSync(join(home, "packs", "typescript")), true);
  assert.deepEqual(readMarker(home), {
    schema: 1,
    packs: { typescript: { version: "1.1.0", pinned: true } },
  });

  const again = runPack(home, ["remove", "rust"]);
  assert.equal(again.status, 0, again.stderr);
  assert.equal(again.stderr, "rocky: Pack rust is not installed.\n");
});

test("unknown pack id lists available packs", () => {
  const home = temporaryDirectory("rocky-pack-home-");
  for (const subcommand of ["add", "remove"] as const) {
    const result = runPack(home, [subcommand, "php"]);
    assert.equal(result.status, 1, result.stderr);
    assert.equal(result.stderr, 'rocky: Unknown pack "php". Available: rust, typescript.\n');
  }
});

test("a tampered bundled copy leaves the installed pack untouched", () => {
  const home = temporaryDirectory("rocky-pack-home-");
  assert.equal(runPack(home, ["add", "rust"]).status, 0);
  const installedConcepts = readFileSync(join(versionDirectory(home, "rust", "1.2.0"), "concepts.json"));
  const source = copyBundledPacks();
  const concepts = join(source, "rust", "1.2.0", "concepts.json");
  const bytes = readFileSync(concepts);
  bytes[bytes.length - 1] = bytes[bytes.length - 1] ^ 0x01;
  writeFileSync(concepts, bytes);

  const result = runPack(home, ["add", "rust"], {
    ROCKY_TEST_SEAMS: "1",
    ROCKY_PACK_SOURCE_DIR: source,
  });

  assert.equal(result.status, 1, result.stderr);
  assert.deepEqual(readMarker(home), {
    schema: 1,
    packs: { rust: { version: "1.2.0", pinned: true } },
  });
  assert.deepEqual(
    readFileSync(join(versionDirectory(home, "rust", "1.2.0"), "concepts.json")),
    installedConcepts,
  );
  assert.deepEqual(sortedEntries(join(home, "packs", "rust")), ["1.2.0"]);
});

test("a same-version re-install repairs changed bytes", () => {
  const home = temporaryDirectory("rocky-pack-home-");
  assert.equal(runPack(home, ["add", "rust"]).status, 0);
  const installed = join(versionDirectory(home, "rust", "1.2.0"), "concepts.json");
  const bytes = readFileSync(installed);
  bytes[0] = bytes[0] ^ 0x01;
  writeFileSync(installed, bytes);

  const result = runPack(home, ["add", "rust"]);

  assert.equal(result.status, 0, result.stderr);
  assertBundledBytes(home, "rust");
  assert.deepEqual(sortedEntries(join(home, "packs", "rust")), ["1.2.0"]);
});

test("add replaces a version directory with a tampered layout", () => {
  const home = temporaryDirectory("rocky-pack-home-");
  const destination = seedBundledVersion(home, "rust", "1.2.0");
  rmSync(join(destination, "manifest.json"));
  mkdirSync(join(destination, "manifest.json"));
  writeFileSync(join(destination, "unexpected.txt"), "left over\n", "utf8");

  const result = runPack(home, ["add", "rust"]);

  assert.equal(result.status, 0, result.stderr);
  assert.equal(statSync(join(destination, "manifest.json")).isFile(), true);
  assert.equal(existsSync(join(destination, "unexpected.txt")), false);
  assertBundledBytes(home, "rust");
});

test("an unreadable installed.json fails without changing pack data", () => {
  const home = temporaryDirectory("rocky-pack-home-");
  const destination = seedBundledVersion(home, "rust", "1.0.0");
  const before = readFileSync(join(destination, "concepts.json"));
  rmSync(markerPath(home));
  mkdirSync(markerPath(home));

  const result = runPack(home, ["add", "typescript"]);

  assert.equal(result.status, 1, result.stderr);
  assert.match(result.stderr, /^rocky: Pack state could not be read\. Nothing changed\.$/mu);
  assert.equal(statSync(markerPath(home)).isDirectory(), true);
  assert.deepEqual(readFileSync(join(destination, "concepts.json")), before);
  assert.equal(existsSync(join(home, "packs", "typescript")), false);
});

test("overlapping add and remove serialize and leave a coherent state", async () => {
  const home = temporaryDirectory("rocky-pack-home-");
  const [added, removed] = await Promise.all([
    spawnPack(home, ["add", "rust"]),
    spawnPack(home, ["remove", "rust"]),
  ]);

  assert.equal(added.signal, null, added.stderr);
  assert.equal(removed.signal, null, removed.stderr);
  assert.equal(added.status, 0, added.stderr);
  assert.equal(removed.status, 0, removed.stderr);

  const marker = existsSync(markerPath(home))
    ? readMarker(home) as { packs: Record<string, { version: string; pinned: boolean }> }
    : { packs: {} };
  const installed = marker.packs.rust;
  if (installed === undefined) {
    assert.equal(existsSync(join(home, "packs", "rust")), false, "no entry must leave no pack files");
  } else {
    assert.deepEqual(installed, { version: "1.2.0", pinned: true });
    assertBundledBytes(home, "rust");
  }

  const retry = runPack(home, ["add", "rust"]);
  assert.equal(retry.status, 0, retry.stderr);
  assert.deepEqual(readMarker(home), {
    schema: 1,
    packs: { rust: { version: "1.2.0", pinned: true } },
  });
});

test("a stale lock from an exited process does not block the next add", () => {
  const home = temporaryDirectory("rocky-pack-home-");
  const exited = spawnSync(process.execPath, ["-e", ""], { windowsHide: true });
  assert.equal(exited.status, 0);
  assert.ok(exited.pid > 0);
  const lock = join(home, "packs", ".lock");
  mkdirSync(lock, { recursive: true });
  writeFileSync(join(lock, `${exited.pid}-0123456789ab`), "", "utf8");

  const result = runPack(home, ["add", "rust"]);

  assert.equal(result.status, 0, result.stderr);
  assert.equal(existsSync(lock), false);
  assertBundledBytes(home, "rust");
});

test("an abandoned empty lock directory does not block the next add", () => {
  const home = temporaryDirectory("rocky-pack-home-");
  const lock = join(home, "packs", ".lock");
  mkdirSync(lock, { recursive: true });

  const result = runPack(home, ["add", "rust"]);

  assert.equal(result.status, 0, result.stderr);
  assert.equal(existsSync(lock), false);
  assertBundledBytes(home, "rust");
});

test("an unrecognized lock shape is refused without deleting it", () => {
  const home = temporaryDirectory("rocky-pack-home-");
  const lock = join(home, "packs", ".lock");
  mkdirSync(join(home, "packs"), { recursive: true });
  writeFileSync(lock, "legacy lock file\n", "utf8");

  const fileResult = runPack(home, ["add", "rust"]);

  assert.equal(fileResult.status, 1, fileResult.stderr);
  assert.match(fileResult.stderr, /^rocky: Pack state is not writable\. Nothing changed\.$/mu);
  assert.match(fileResult.stderr, /lock path is not a regular directory$/mu);
  assert.equal(statSync(lock).isFile(), true);
  assert.equal(existsSync(markerPath(home)), false);

  rmSync(lock);
  mkdirSync(lock);
  writeFileSync(join(lock, "first"), "", "utf8");
  writeFileSync(join(lock, "second"), "", "utf8");

  const directoryResult = runPack(home, ["add", "rust"]);

  assert.equal(directoryResult.status, 1, directoryResult.stderr);
  assert.match(directoryResult.stderr, /^rocky: Pack state is not writable\. Nothing changed\.$/mu);
  assert.match(directoryResult.stderr, /lock directory holds more than one entry$/mu);
  assert.deepEqual(sortedEntries(lock), ["first", "second"]);
  assert.equal(existsSync(markerPath(home)), false);
});

test("a reclaimer leaves a successor generation published mid-handoff", () => {
  const home = temporaryDirectory("rocky-pack-home-");
  const exited = spawnSync(process.execPath, ["-e", ""], { windowsHide: true });
  assert.equal(exited.status, 0);
  assert.ok(exited.pid > 0);
  const lock = join(home, "packs", ".lock");
  const staleOwner = `${exited.pid}-0123456789ab`;
  const successorOwner = `${process.pid}-fedcba987654`;
  mkdirSync(lock, { recursive: true });
  writeFileSync(join(lock, staleOwner), "", "utf8");
  const preload = join(temporaryDirectory("rocky-pack-preload-"), "successor-lock.cjs");
  writeFileSync(preload, [
    "const fs = require('node:fs');",
    "const { syncBuiltinESMExports } = require('node:module');",
    "const originalRemove = fs.rmSync;",
    `const stalePath = ${JSON.stringify(join(lock, staleOwner))};`,
    `const successorPath = ${JSON.stringify(join(lock, successorOwner))};`,
    "fs.rmSync = (path, ...rest) => {",
    "  const result = originalRemove(path, ...rest);",
    "  if (String(path) === stalePath) fs.writeFileSync(successorPath, '');",
    "  return result;",
    "};",
    "syncBuiltinESMExports();",
    "",
  ].join("\n"), "utf8");

  const result = runPack(home, ["add", "rust"], {}, preload);

  assert.equal(result.status, 1, result.stderr);
  assert.match(result.stderr, /^rocky: Pack state is busy\. Another pack command is running\. Try again\.$/mu);
  assert.deepEqual(sortedEntries(lock), [successorOwner], "the live successor generation must stay");
  assert.deepEqual(sortedEntries(join(home, "packs")), [".lock"], "the staged generation must be cleaned up");
  assert.equal(existsSync(markerPath(home)), false);
});

test("two commands contending after an exited owner keep both marker entries", async () => {
  const home = temporaryDirectory("rocky-pack-home-");
  const exited = spawnSync(process.execPath, ["-e", ""], { windowsHide: true });
  assert.equal(exited.status, 0);
  assert.ok(exited.pid > 0);
  const lock = join(home, "packs", ".lock");
  mkdirSync(lock, { recursive: true });
  writeFileSync(join(lock, `${exited.pid}-0123456789ab`), "", "utf8");

  const [rust, typescript] = await Promise.all([
    spawnPack(home, ["add", "rust"]),
    spawnPack(home, ["add", "typescript"]),
  ]);

  assert.equal(rust.signal, null, rust.stderr);
  assert.equal(typescript.signal, null, typescript.stderr);
  assert.equal(rust.status, 0, rust.stderr);
  assert.equal(typescript.status, 0, typescript.stderr);
  assert.equal(existsSync(lock), false);
  assert.deepEqual(readMarker(home), {
    schema: 1,
    packs: {
      rust: { version: "1.2.0", pinned: true },
      typescript: { version: "1.1.0", pinned: true },
    },
  });
  assert.deepEqual(sortedEntries(join(home, "packs")), ["installed.json", "rust", "typescript"]);
  assertBundledBytes(home, "rust");
  assertBundledBytes(home, "typescript");
});

test("remove deletes a version directory with extra entries", () => {
  const home = temporaryDirectory("rocky-pack-home-");
  const destination = seedBundledVersion(home, "rust", "1.0.0");
  writeFileSync(join(destination, "notes.txt"), "extra\n", "utf8");
  mkdirSync(join(destination, "nested"));
  writeFileSync(join(destination, "nested", "file.bin"), Buffer.from([0, 1, 2]));

  const result = runPack(home, ["remove", "rust"]);

  assert.equal(result.status, 0, result.stderr);
  assert.equal(result.stderr, "rocky: Removed rust.\n");
  assert.equal(existsSync(join(home, "packs", "rust")), false);
});

test("a dev source needs exactly two files and the matching manifest id", () => {
  const home = temporaryDirectory("rocky-pack-home-");
  const wrongId = writeDevSource(temporaryDirectory("rocky-pack-dev-"), validDevManifest("typescript"));

  const mismatch = runPack(home, ["add", "rust", "--from", wrongId]);
  assert.equal(mismatch.status, 1, mismatch.stderr);
  assert.match(mismatch.stderr, /manifest\.json id "typescript" does not match "rust"/u);
  assert.equal(existsSync(markerPath(home)), false);

  const extraRoot = temporaryDirectory("rocky-pack-dev-");
  const extra = writeDevSource(extraRoot, validDevManifest("rust"));
  writeFileSync(join(extra, "notes.txt"), "extra\n", "utf8");
  const extraResult = runPack(home, ["add", "rust", "--from", extra]);
  assert.equal(extraResult.status, 1, extraResult.stderr);
  assert.match(extraResult.stderr, /^rocky: Pack source must hold exactly manifest\.json and concepts\.json\.$/mu);

  const large = writeDevSource(
    temporaryDirectory("rocky-pack-dev-"),
    validDevManifest("rust"),
    "x".repeat(64 * 1024 + 1),
  );
  const largeResult = runPack(home, ["add", "rust", "--from", large]);
  assert.equal(largeResult.status, 1, largeResult.stderr);
  assert.match(largeResult.stderr, /^rocky: Pack source file is larger than 65536 bytes\.$/mu);
});

test("pack list prints one detail line per installed pack", () => {
  const emptyHome = temporaryDirectory("rocky-pack-home-");
  const empty = runPack(emptyHome, ["list"]);
  assert.equal(empty.status, 0, empty.stderr);
  assert.equal(empty.stdout, "");
  assert.match(empty.stderr, /^rocky: No syntax packs installed\.$/mu);
  assert.match(empty.stderr, /^Available: rust, typescript\.$/mu);

  const home = temporaryDirectory("rocky-pack-home-");
  assert.equal(runPack(home, ["add", "rust"]).status, 0);
  assert.equal(runPack(home, ["add", "typescript"]).status, 0);
  const listed = runPack(home, ["list"]);
  assert.equal(listed.status, 0, listed.stderr);
  assert.equal(listed.stdout, "");
  assert.match(listed.stderr, /^rocky: Installed syntax packs: 2\.$/mu);
  assert.match(listed.stderr, /^rust 1\.2\.0 \(pinned\)$/mu);
  assert.match(listed.stderr, /^typescript 1\.1\.0 \(pinned\)$/mu);
});

test("dynamic pack text cannot insert terminal control characters", () => {
  const home = temporaryDirectory("rocky-pack-home-");
  const result = runPack(home, ["add", "php\u0007\u001b[31m"]);

  assert.equal(result.status, 1, result.stderr);
  assert.equal(result.stderr.includes("\u0007"), false, "the bell must not reach the terminal");
  assert.equal(result.stderr.includes("\u001b"), false, "escape sequences must not reach the terminal");
  assert.match(result.stderr, /Unknown pack "php"\./u);
});

test("pack needs a known subcommand", () => {
  const home = temporaryDirectory("rocky-pack-home-");
  const result = runPack(home, []);
  assert.equal(result.status, 2, result.stderr);
  assert.match(result.stderr, /usage: rocky pack add <id> \[--from <dir>\] \| list \| remove <id>/u);
});

test("prototype-named packs follow the unknown-id contract and change nothing", () => {
  for (const id of ["constructor", "toString", "__proto__"]) {
    for (const verb of ["add", "remove"] as const) {
      const home = temporaryDirectory("rocky-pack-home-");
      const result = runPack(home, [verb, id]);
      assert.equal(result.status, 1, `${verb} ${id}: ${result.stderr}`);
      assert.equal(
        result.stderr,
        `rocky: Unknown pack "${id}". Available: rust, typescript.\n`,
        `${verb} ${id}: inherited properties must not resolve a pack`,
      );
      assert.equal(existsSync(join(home, "packs")), false, `${verb} ${id} must not touch pack state`);
    }
  }

  const home = temporaryDirectory("rocky-pack-home-");
  const source = writeDevSource(temporaryDirectory("rocky-pack-dev-"), validDevManifest("rust"));
  const result = runPack(home, ["add", "constructor", "--from", source]);
  assert.equal(result.status, 1, result.stderr);
  assert.equal(result.stderr, 'rocky: Unknown pack "constructor". Available: rust, typescript.\n');
  assert.equal(existsSync(join(home, "packs")), false, "an unknown id must be refused before reading the source");
});

test("a corrupted lock id is refused before any pack state is created", () => {
  const home = temporaryDirectory("rocky-pack-home-");
  const source = copyBundledPacks();
  const lockPath = join(source, "packs.lock.json");
  const lock = JSON.parse(readFileSync(lockPath, "utf8")) as {
    packs: Record<string, unknown>;
  };
  lock.packs["../escape"] = lock.packs.rust;
  Object.defineProperty(lock.packs, "__proto__", {
    value: lock.packs.rust,
    enumerable: true,
    configurable: true,
    writable: true,
  });
  writeFileSync(lockPath, `${JSON.stringify(lock, null, 2)}\n`, "utf8");

  const result = runPack(home, ["add", "rust"], {
    ROCKY_TEST_SEAMS: "1",
    ROCKY_PACK_SOURCE_DIR: source,
  });

  assert.equal(result.status, 1, result.stderr);
  assert.match(result.stderr, /^rocky: Pack lock is invalid\. Reinstall Rocky to restore it\.$/mu);
  assert.match(result.stderr, /packs\.lock\.json$/mu);
  assert.equal(existsSync(join(home, "packs")), false);
});

test("remove commits installed.json before deleting and changes nothing when the marker fails", () => {
  const home = temporaryDirectory("rocky-pack-home-");
  const destination = seedBundledVersion(home, "rust", "1.0.0");
  const before = readFileSync(join(destination, "concepts.json"));

  const result = runPack(home, ["remove", "rust"], {}, markerFailurePreload());

  assert.equal(result.status, 1, result.stderr);
  assert.match(result.stderr, /^rocky: Pack state was not updated\. Nothing was removed\.$/mu);
  assert.deepEqual(readMarker(home), {
    schema: 1,
    packs: { rust: { version: "1.0.0", pinned: true } },
  });
  assert.deepEqual(readFileSync(join(destination, "concepts.json")), before);
  assert.deepEqual(sortedEntries(join(home, "packs")), ["installed.json", "rust"]);
  assert.deepEqual(sortedEntries(join(home, "packs", "rust")), ["1.0.0"]);

  const retry = runPack(home, ["remove", "rust"]);
  assert.equal(retry.status, 0, retry.stderr);
  assert.equal(retry.stderr, "rocky: Removed rust.\n");
  assert.equal(existsSync(join(home, "packs", "rust")), false);
});

test("remove rejects an invalid managed entry before deleting valid siblings", () => {
  const home = temporaryDirectory("rocky-pack-home-");
  const destination = seedBundledVersion(home, "rust", "1.0.0");
  writeFileSync(join(home, "packs", "rust", "dev"), "not a pack directory\n", "utf8");

  const result = runPack(home, ["remove", "rust"]);

  assert.equal(result.status, 1, result.stderr);
  assert.match(result.stderr, /^rocky: Pack directory is not a regular directory\. Nothing was removed\.$/mu);
  assertBundledBytes(home, "rust", "1.0.0");
  assert.deepEqual(sortedEntries(join(home, "packs", "rust")), ["1.0.0", "dev"]);
  assert.deepEqual(readMarker(home), {
    schema: 1,
    packs: { rust: { version: "1.0.0", pinned: true } },
  });

  rmSync(join(home, "packs", "rust", "dev"));
  const retry = runPack(home, ["remove", "rust"]);
  assert.equal(retry.status, 0, retry.stderr);
  assert.equal(existsSync(join(home, "packs", "rust")), false);
});

test("a dev-to-dev change restores the previous bytes when the marker write fails", () => {
  const home = temporaryDirectory("rocky-pack-home-");
  const manifest = validDevManifest("rust");
  const first = writeDevSource(temporaryDirectory("rocky-pack-dev-"), manifest, '{"schema":1,"entries":[{"marker":"first"}]}\n');
  assert.equal(runPack(home, ["add", "rust", "--from", first]).status, 0);
  const installedManifest = readFileSync(join(versionDirectory(home, "rust", "dev"), "manifest.json"));
  const installedConcepts = readFileSync(join(versionDirectory(home, "rust", "dev"), "concepts.json"));

  const second = writeDevSource(temporaryDirectory("rocky-pack-dev-"), manifest, '{"schema":1,"entries":[{"marker":"second"}]}\n');
  const failed = runPack(home, ["add", "rust", "--from", second], {}, markerFailurePreload());

  assert.equal(failed.status, 1, failed.stderr);
  assert.match(failed.stderr, /^rocky: installed\.json could not be updated\. The previous pack state remains\.$/mu);
  assert.deepEqual(readMarker(home), {
    schema: 1,
    packs: { rust: { version: "dev", pinned: false } },
  });
  assert.deepEqual(readFileSync(join(versionDirectory(home, "rust", "dev"), "manifest.json")), installedManifest);
  assert.deepEqual(readFileSync(join(versionDirectory(home, "rust", "dev"), "concepts.json")), installedConcepts);
  assert.deepEqual(sortedEntries(join(home, "packs", "rust")), ["dev"]);

  const retry = runPack(home, ["add", "rust", "--from", second]);
  assert.equal(retry.status, 0, retry.stderr);
  assert.match(
    readFileSync(join(versionDirectory(home, "rust", "dev"), "concepts.json"), "utf8"),
    /"marker":"second"/u,
  );
  assert.deepEqual(sortedEntries(join(home, "packs", "rust")), ["dev"]);
});

test("a failed first install removes the unreferenced version and leaves no marker", () => {
  const home = temporaryDirectory("rocky-pack-home-");
  const source = writeDevSource(temporaryDirectory("rocky-pack-dev-"), validDevManifest("rust"));

  const failed = runPack(home, ["add", "rust", "--from", source], {}, markerFailurePreload());

  assert.equal(failed.status, 1, failed.stderr);
  assert.match(failed.stderr, /^rocky: installed\.json could not be updated\. The previous pack state remains\.$/mu);
  assert.equal(existsSync(join(home, "packs", "rust")), false);
  assert.equal(existsSync(markerPath(home)), false);

  const retry = runPack(home, ["add", "rust", "--from", source]);
  assert.equal(retry.status, 0, retry.stderr);
  assert.deepEqual(readMarker(home), {
    schema: 1,
    packs: { rust: { version: "dev", pinned: false } },
  });
  assert.deepEqual(sortedEntries(join(home, "packs", "rust")), ["dev"]);
});

test("remove reports a cleanup failure after the commit and a rerun finishes it", () => {
  const home = temporaryDirectory("rocky-pack-home-");
  seedBundledVersion(home, "rust", "1.0.0");

  const result = runPack(home, ["remove", "rust"], {}, failurePreload({ removeSuffix: "rust/1.0.0" }));

  assert.equal(result.status, 1, result.stderr);
  assert.match(
    result.stderr,
    /^rocky: Pack rust was removed from installed\.json, but some files could not be deleted\. Run rocky pack remove rust again\.$/mu,
  );
  assert.deepEqual(readMarker(home), { schema: 1, packs: {} });
  assertBundledBytes(home, "rust", "1.0.0");

  const retry = runPack(home, ["remove", "rust"]);
  assert.equal(retry.status, 0, retry.stderr);
  assert.equal(retry.stderr, "rocky: Pack rust is not installed.\n");
  assert.equal(existsSync(join(home, "packs", "rust")), false);
});

test("a failed rollback keeps both recoverable paths and a retry finishes the add", () => {
  const home = temporaryDirectory("rocky-pack-home-");
  const manifest = validDevManifest("rust");
  const first = writeDevSource(temporaryDirectory("rocky-pack-dev-"), manifest, '{"schema":1,"entries":[{"marker":"first"}]}\n');
  assert.equal(runPack(home, ["add", "rust", "--from", first]).status, 0);
  const second = writeDevSource(temporaryDirectory("rocky-pack-dev-"), manifest, '{"schema":1,"entries":[{"marker":"second"}]}\n');

  const failed = runPack(home, ["add", "rust", "--from", second], {}, failurePreload({
    failMarkerRename: true,
    removeSuffix: "rust/dev",
  }));

  assert.equal(failed.status, 1, failed.stderr);
  assert.match(
    failed.stderr,
    /^rocky: installed\.json could not be updated and the previous pack files could not be restored\. Run rocky pack add rust again\.$/mu,
  );
  assert.match(failed.stderr, /^previous files: .+[/\\]dev\.old-[0-9a-z-]+; new files: .+[/\\]dev$/mu);
  const entries = sortedEntries(join(home, "packs", "rust"));
  assert.equal(entries.includes("dev"), true);
  assert.equal(entries.some((name) => /^dev\.old-[0-9a-z-]+$/u.test(name)), true);

  const retry = runPack(home, ["add", "rust", "--from", second]);
  assert.equal(retry.status, 0, retry.stderr);
  assert.match(
    readFileSync(join(versionDirectory(home, "rust", "dev"), "concepts.json"), "utf8"),
    /"marker":"second"/u,
  );
  assert.deepEqual(sortedEntries(join(home, "packs", "rust")), ["dev"]);
});
