import test from "node:test";
import assert from "node:assert/strict";
import { mkdirSync, mkdtempSync, realpathSync, rmSync, statSync, utimesSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { findDeclaringFilesForSymbol, readBoundedFile, type CachedFileRead } from "../core/anchor-status.js";

test("the next query sees an in-place edit, although the declaration index is shared", () => {
  const root = realpathSync.native(mkdtempSync(join(tmpdir(), "rocky-live-edit-")));
  try {
    const repo = join(root, "repo");
    const src = join(repo, "src");
    mkdirSync(join(repo, ".git"), { recursive: true });
    mkdirSync(src, { recursive: true });
    const file = join(src, "live.ts");
    writeFileSync(file, "export function oldSymbol(){ return 1; }\n");
    assert.deepEqual(findDeclaringFilesForSymbol(repo, "oldSymbol", new Map()), ["src/live.ts"]);
    const sourceDirMtime = statSync(src).mtimeMs;

    writeFileSync(file, "export function newSymbol(){ return 2; }\nexport function wrapperEdge(){ return newSymbol(); }\n");
    utimesSync(src, sourceDirMtime / 1000, sourceDirMtime / 1000);

    // Every query brings its own file cache.
    const cache = new Map<string, CachedFileRead>();
    assert.match(readBoundedFile(repo, "src/live.ts", cache).content, /newSymbol/u);
    assert.deepEqual(findDeclaringFilesForSymbol(repo, "newSymbol", cache), ["src/live.ts"]);
    assert.deepEqual(findDeclaringFilesForSymbol(repo, "wrapperEdge", cache), ["src/live.ts"]);
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});
