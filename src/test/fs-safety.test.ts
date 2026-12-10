import { test } from "node:test";
import assert from "node:assert/strict";
import { mkdtempSync, mkdirSync, realpathSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

import {
  confineCanonicalPath,
  isSameOrUnder,
  readConfinedFile,
  readRegularFileBounded,
} from "../core/fs-safety.js";

function trySymlink(target: string, linkPath: string, type: "file" | "dir" = "file"): boolean {
  try {
    symlinkSync(target, linkPath, type);
    return true;
  } catch (error) {
    if (process.platform === "win32" && (error as NodeJS.ErrnoException).code === "EPERM") {
      return false;
    }
    throw error;
  }
}

test("isSameOrUnder handles POSIX containment and rejects sibling-prefix escapes", () => {
  assert.equal(isSameOrUnder("/tmp/repo", "/tmp/repo", "linux"), true);
  assert.equal(isSameOrUnder("/tmp/repo/src/index.ts", "/tmp/repo", "linux"), true);
  assert.equal(isSameOrUnder("/tmp/repo2/src/index.ts", "/tmp/repo", "linux"), false);
  assert.equal(isSameOrUnder("/tmp/Repo/src/index.ts", "/tmp/repo", "linux"), false);
  assert.equal(isSameOrUnder("/etc/passwd", "/tmp/repo", "linux"), false);
  assert.equal(isSameOrUnder("/tmp", "/tmp/repo", "linux"), false);
});

test("isSameOrUnder handles Windows case-folding and drive-letter boundaries", () => {
  assert.equal(isSameOrUnder("c:\\users\\dev\\repo\\src\\a.ts", "C:\\Users\\Dev\\Repo", "win32"), true);
  assert.equal(isSameOrUnder("C:\\USERS\\DEV\\REPO", "c:\\users\\dev\\repo", "win32"), true);
  assert.equal(isSameOrUnder("C:\\Users\\Dev\\Repo2\\src\\a.ts", "C:\\Users\\Dev\\Repo", "win32"), false);
  assert.equal(isSameOrUnder("D:\\Users\\Dev\\Repo\\src\\a.ts", "C:\\Users\\Dev\\Repo", "win32"), false);
  assert.equal(isSameOrUnder("C:\\Users\\Dev", "C:\\Users\\Dev\\Repo", "win32"), false);
});

test("confineCanonicalPath folds case on win32 and rejects escaping canonical targets", () => {
  const winReal = (p: string): string => {
    const map: Record<string, string> = {
      "C:\\Users\\Dev\\Repo": "C:\\Users\\Dev\\Repo",
      "C:\\Users\\Dev\\Repo\\src\\ok.ts": "c:\\users\\dev\\repo\\src\\ok.ts",
      "C:\\Users\\Dev\\Repo\\src\\escape.ts": "C:\\Users\\Dev\\outside.txt",
    };
    const found = map[p];
    if (found === undefined) throw new Error("ENOENT");
    return found;
  };
  assert.equal(
    confineCanonicalPath("C:\\Users\\Dev\\Repo", "src\\ok.ts", { platform: "win32", resolveRealpath: winReal }),
    "c:\\users\\dev\\repo\\src\\ok.ts",
  );
  assert.equal(
    confineCanonicalPath("C:\\Users\\Dev\\Repo", "src\\escape.ts", { platform: "win32", resolveRealpath: winReal }),
    undefined,
  );
  assert.equal(
    confineCanonicalPath("C:\\Users\\Dev\\Repo", "src\\missing.ts", { platform: "win32", resolveRealpath: winReal }),
    undefined,
  );
});

test("confineCanonicalPath allows files under a symlinked workspace root while blocking escapes", (t) => {
  const base = mkdtempSync(join(tmpdir(), "rocky-fs-safety-"));
  t.after(() => rmSync(base, { recursive: true, force: true, maxRetries: 5, retryDelay: 50 }));

  const realRoot = join(base, "private-root");
  const aliasRoot = join(base, "var-root");
  mkdirSync(join(realRoot, "src"), { recursive: true });
  writeFileSync(join(realRoot, "src", "ok.ts"), "export const ok = 1;\n");
  writeFileSync(join(base, "outside.txt"), "CANARY_OUTSIDE_SECRET\n");

  if (!trySymlink(realRoot, aliasRoot, "dir")) {
    t.skip("symlinks require elevated privileges on this Windows host");
    return;
  }
  if (!trySymlink(join(base, "outside.txt"), join(realRoot, "src", "escape.ts"), "file")) {
    t.skip("symlinks require elevated privileges on this Windows host");
    return;
  }
  trySymlink(join(base, "does-not-exist.txt"), join(realRoot, "src", "dangling.ts"), "file");

  const confinedOk = confineCanonicalPath(aliasRoot, "src/ok.ts");
  assert.equal(confinedOk, realpathSync(join(realRoot, "src", "ok.ts")));
  assert.equal(readConfinedFile(aliasRoot, "src/ok.ts", 1024), "export const ok = 1;\n");

  assert.equal(confineCanonicalPath(aliasRoot, "src/escape.ts"), undefined);
  assert.equal(readConfinedFile(aliasRoot, "src/escape.ts", 1024), undefined);

  assert.equal(confineCanonicalPath(aliasRoot, "src/dangling.ts"), undefined);
  assert.equal(readConfinedFile(aliasRoot, "src/dangling.ts", 1024), undefined);

  assert.equal(confineCanonicalPath(aliasRoot, "../outside.txt"), undefined);
});

test("readRegularFileBounded enforces size cap and rejects symlinks and directories", (t) => {
  const base = mkdtempSync(join(tmpdir(), "rocky-fs-bounded-"));
  t.after(() => rmSync(base, { recursive: true, force: true, maxRetries: 5, retryDelay: 50 }));

  const exact = join(base, "exact.txt");
  writeFileSync(exact, "12345");
  assert.equal(readRegularFileBounded(exact, 5), "12345");
  assert.equal(readRegularFileBounded(exact, 4), undefined);

  const empty = join(base, "empty.txt");
  writeFileSync(empty, "");
  assert.equal(readRegularFileBounded(empty, 0), "");

  assert.equal(readRegularFileBounded(base, 1024), undefined);

  const link = join(base, "witness-swapped.txt");
  if (trySymlink(exact, link, "file")) {
    assert.equal(readRegularFileBounded(link, 1024), undefined);
  }
});
