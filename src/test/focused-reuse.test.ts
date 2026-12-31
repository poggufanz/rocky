import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import {
  copyFileSync, existsSync, mkdirSync, mkdtempSync, readFileSync,
  rmSync, symlinkSync, writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import test, { type TestContext } from "node:test";
import { fileURLToPath } from "node:url";

function fixture(t: TestContext) {
  const parent = mkdtempSync(join(tmpdir(), "rocky focused reuse "));
  const root = join(parent, "checkout");
  t.after(() => rmSync(parent, { recursive: true, force: true }));
  function write(name: string, text: string) {
    const path = join(root, name);
    mkdirSync(dirname(path), { recursive: true });
    writeFileSync(path, text);
  }
  write("package.json", '{"type":"module"}');
  for (const file of ["package-lock.json", "tsconfig.json", "tsconfig.test.json", "tsconfig.build.json"]) {
    write(file, "{}");
  }
  write("src/shell/fixture.sh", "echo ok\n");
  write("src/main.ts", "export {};");
  write("src/test/alpha.test.ts", 'import { appendFileSync } from "node:fs"; appendFileSync("events", "test ");');
  const scripts = fileURLToPath(new URL("../../scripts/", import.meta.url));
  mkdirSync(join(root, "scripts"));
  for (const file of ["test.mjs", "test-files.mjs", "test-cache.mjs", "copy-assets.mjs"]) {
    copyFileSync(join(scripts, file), join(root, "scripts", file));
  }
  // A tiny stand-in compiler keeps this runner integration test independent
  // of the outer build and makes extra invocations observable without a timer.
  write("scripts/build.mjs", `
    import { appendFileSync, mkdirSync, rmSync, writeFileSync } from "node:fs";
    appendFileSync("events", "build ");
    rmSync("dist", { recursive: true, force: true });
    mkdirSync("dist");
    writeFileSync("dist/index.js", "export {};");
  `);
  write("node_modules/typescript/bin/tsc", `
    const fs = require("node:fs");
    fs.mkdirSync(".test-dist/test", { recursive: true });
    fs.copyFileSync("src/test/alpha.test.ts", ".test-dist/test/alpha.test.js");
    if (process.env.FAIL_COMPILE) process.exit(17);
  `);
  return { parent, root, write };
}

test("focused reuse checks all selected paths, build inputs and both output trees", async (t) => {
  const { root, write } = fixture(t);
  write("dist/index.js", "export {};");
  write(".test-dist/test/alpha.test.js", "export {};");
  const { focusedBuildCache } = await import(new URL("../../scripts/test-cache.mjs", import.meta.url).href) as {
    focusedBuildCache(root: string, paths: string[], env: NodeJS.ProcessEnv):
      { current(): boolean; save(): void } | undefined;
  };
  const cache = () => focusedBuildCache(root, ["alpha"], {})!;
  assert.equal(cache().current(), false);
  cache().save();
  assert.equal(cache().current(), true);
  assert.equal(focusedBuildCache(root, ["beta"], {})!.current(), false);
  for (const key of ["NODE_PATH", "NODE_OPTIONS", "CI"]) {
    assert.equal(focusedBuildCache(root, ["alpha"], { [key]: "1" }), undefined);
  }
  for (const file of [
    "src/main.ts", "src/test/alpha.test.ts", "src/shell/fixture.sh", "tsconfig.test.json",
    "package-lock.json", "scripts/build.mjs", "node_modules/typescript/bin/tsc",
    "dist/index.js", ".test-dist/test/alpha.test.js",
  ]) {
    const original = readFileSync(join(root, file), "utf8");
    write(file, "x".repeat(original.length));
    assert.equal(cache().current(), false, file);
    write(file, original);
  }
  assert.equal(cache().current(), true);
  write(".test-dist/extra.js", "");
  assert.equal(cache().current(), false);
  rmSync(join(root, ".test-dist", "extra.js"));
  const stamp = join(root, ".test-dist", ".focused-build");
  const receipt = readFileSync(stamp, "utf8");
  writeFileSync(stamp, "corrupt");
  assert.equal(cache().current(), false);
  writeFileSync(stamp, receipt);
  assert.equal(cache().current(), true);
  rmSync(join(root, "dist", "index.js"));
  assert.equal(cache().current(), false);
  if (process.platform !== "win32") {
    symlinkSync(join(root, ".test-dist", "test", "alpha.test.js"), join(root, "dist", "index.js"));
    assert.equal(cache().current(), false);
  }
  const duringBuild = cache();
  write("src/new.ts", "");
  assert.throws(() => duringBuild.save(), /inputs changed/u);
});

test("only explicit focused reuse skips compilation and every invocation still runs tests", (t) => {
  const { parent, root, write } = fixture(t);
  function run(args: string[], env = {}, expected = 0) {
    const result = spawnSync(process.execPath, ["scripts/test.mjs", ...args], {
      cwd: root, encoding: "utf8",
      env: {
        ...process.env, CI: undefined, NODE_OPTIONS: undefined, NODE_PATH: undefined,
        NODE_TEST_CONTEXT: undefined, FAIL_COMPILE: undefined, ...env,
      },
    });
    assert.equal(result.status, expected, result.stderr || result.stdout);
  }
  const args = ["--reuse", "alpha"];
  const events = () => readFileSync(join(root, "events"), "utf8");
  run(args);
  run(["--reuse"], {}, 1);
  run(["--reuse", "does-not-exist"], {}, 1);
  run(args);
  assert.equal(events(), "build test test ");
  write(".test-dist/test/alpha.test.js", 'throw Error("stale code ran");');
  run(args);
  assert.equal(events(), "build test test build test ");
  run(["alpha"]);
  assert.equal(events(), "build test test build test build test ");
  assert.equal(existsSync(join(root, ".test-dist")), false);
  run(args, { FAIL_COMPILE: "1" }, 17);
  assert.equal(existsSync(join(root, ".test-dist")), false);
  run(args);
  run(args, { CI: "true" });
  assert.ok(events().endsWith("build build test build test "));
  assert.equal(existsSync(join(root, ".test-dist")), false);
  run(args);
  assert.equal(existsSync(join(root, ".test-dist", ".focused-build")), true);
  // TypeScript automatically discovers ambient declarations above the checkout.
  mkdirSync(join(parent, "node_modules", "@types", "external"), { recursive: true });
  writeFileSync(join(parent, "node_modules", "@types", "external", "index.d.ts"), "declare const x: number;");
  const before = events();
  run(args);
  assert.equal(events(), before + "build test ");
  assert.equal(existsSync(join(root, ".test-dist")), false);
});
