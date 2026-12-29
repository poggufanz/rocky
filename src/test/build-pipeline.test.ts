import test from "node:test";
import assert from "node:assert/strict";
import { mkdtempSync, mkdirSync, readFileSync, readdirSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";
import { spawnSync } from "node:child_process";

const repoRoot = join(dirname(fileURLToPath(import.meta.url)), "..", "..");

test("focused compilation keeps production and helpers and matches emitted paths", async (t) => {
  const root = mkdtempSync(join(tmpdir(), "rocky focused "));
  t.after(() => rmSync(root, { recursive: true, force: true }));
  const { focusedTests } = await import(new URL("../../scripts/test-files.mjs", import.meta.url).href) as {
    focusedTests(root: string, filters: string[]): { config: object; selected: string[] };
  };
  for (const path of ["main.ts", "test/helper.ts", "test/alpha.test.ts", "test/nested/beta.test.ts", "test/other.test.ts"]) {
    const file = join(root, "src", path);
    mkdirSync(dirname(file), { recursive: true });
    writeFileSync(file, "export {};\n");
  }
  const output = join(root, ".test-dist");
  const { config, selected } = focusedTests(root, ["nested\\beta.test.js", "test/alpha", "test/alpha.test.js"]);
  assert.deepEqual(selected, [join(output, "test", "alpha.test.js"), join(output, "test", "nested", "beta.test.js")]);
  assert.throws(() => focusedTests(root, ["other.test.ts"]), /no tests match: other\.test\.ts/);

  // Ask the compiler to resolve the actual extends/include/exclude rules without emitting.
  for (const name of ["tsconfig.json", "tsconfig.test.json"]) {
    writeFileSync(join(root, name), readFileSync(join(repoRoot, name)));
  }
  mkdirSync(output);
  const project = join(output, "focused.json");
  writeFileSync(project, JSON.stringify(config));
  const result = spawnSync(process.execPath, [
    join(repoRoot, "node_modules", "typescript", "bin", "tsc"), "-p", project, "--showConfig",
  ], { cwd: root, encoding: "utf8" });
  assert.equal(result.status, 0, result.stderr || result.stdout);
  const parsed = JSON.parse(result.stdout) as { compilerOptions: { strict: boolean }; files: string[] };
  assert.equal(parsed.compilerOptions.strict, true);
  assert.deepEqual(parsed.files.map((path) => path.replaceAll("\\", "/")).sort(), [
    "../src/main.ts", "../src/test/alpha.test.ts", "../src/test/helper.ts", "../src/test/nested/beta.test.ts",
  ]);
});

test("CI invokes the shared release-truth gate without a version literal", () => {
  const workflow = readFileSync(join(repoRoot, ".github", "workflows", "ci.yml"), "utf8");
  assert.match(workflow, /fetch-depth:\s*0/);
  assert.match(workflow, /npm run release:check -- --truth-only --report/);
  assert.doesNotMatch(workflow, /0\.5\.0/);
});

test("CI runs once per PR revision and keeps main, tags and manual runs independent", () => {
  const workflow = readFileSync(join(repoRoot, ".github", "workflows", "ci.yml"), "utf8");
  const triggers = workflow.slice(workflow.indexOf("on:"), workflow.indexOf("permissions:"));
  assert.match(triggers, /^  push:\s+branches: \[main\]\s+tags: \["\*\*"\]/mu);
  assert.match(triggers, /^  pull_request: *\r?$/mu);
  assert.match(triggers, /^  workflow_dispatch: *\r?$/mu);
  assert.match(workflow, /group: .*github\.event\.pull_request\.number \|\| github\.run_id/u);
  assert.match(workflow, /cancel-in-progress: \$\{\{ github\.event_name == 'pull_request' \}\}/u);
});

test("copy-assets copies only LF shell assets through Node", (t) => {
  const root = mkdtempSync(join(tmpdir(), "rocky assets "));
  t.after(() => rmSync(root, { recursive: true, force: true }));
  const source = join(root, "source");
  const destination = join(root, "destination");
  mkdirSync(source, { recursive: true });
  writeFileSync(join(source, "z.sh"), "z\n", "utf8");
  writeFileSync(join(source, "a.bash"), "a\n", "utf8");
  writeFileSync(join(source, "m.zsh"), "m\n", "utf8");
  writeFileSync(join(source, "ignored.txt"), "no\n", "utf8");

  const result = spawnSync(process.execPath, [
    join(repoRoot, "scripts", "copy-assets.mjs"),
    "--from", source,
    "--to", destination,
  ], { encoding: "utf8" });

  assert.equal(result.status, 0, result.stderr);
  assert.equal(readFileSync(join(destination, "a.bash"), "utf8"), "a\n");
  assert.equal(readFileSync(join(destination, "m.zsh"), "utf8"), "m\n");
  assert.equal(readFileSync(join(destination, "z.sh"), "utf8"), "z\n");
  assert.throws(() => readFileSync(join(destination, "ignored.txt"), "utf8"));

  writeFileSync(join(source, "bad.sh"), "bad\r\n", "utf8");
  const rejected = spawnSync(process.execPath, [
    join(repoRoot, "scripts", "copy-assets.mjs"),
    "--from", source,
    "--to", destination,
  ], { encoding: "utf8" });
  assert.notEqual(rejected.status, 0);
  assert.match(rejected.stderr, /shell asset contains CR: bad\.sh/);
});

test(".gitattributes pins every shell asset extension to LF for Windows checkouts", () => {
  const attrs = readFileSync(join(repoRoot, ".gitattributes"), "utf8");
  for (const ext of [".sh", ".bash", ".zsh", ".ps1"]) {
    assert.match(
      attrs,
      new RegExp(`^\\*\\${ext}\\s+text\\s+eol=lf\\r?$`, "m"),
      `.gitattributes must pin *${ext} to eol=lf so core.autocrlf=true on Windows does not inject CR`,
    );
  }
});

test("shell assets pass Bash syntax when Bash is available", (t) => {
  if (process.platform === "win32") {
    t.skip("Windows has no guaranteed Bash path bridge; Linux CI owns Bash syntax coverage");
    return;
  }
  const probe = spawnSync("bash", ["--version"], { stdio: "ignore" });
  if (probe.error !== undefined || probe.status !== 0) {
    if (process.platform === "linux") assert.fail("Bash executable unavailable on Linux; shell syntax was not evaluated");
    t.skip("Bash executable unavailable; shell syntax was not evaluated");
    return;
  }
  const assets = [
    ...[join(repoRoot, "src", "shell"), join(repoRoot, "dist", "shell")].flatMap((directory) => {
      const names = readdirSync(directory).filter((name) => name.endsWith(".bash") || name.endsWith(".sh"));
      assert.ok(names.length > 0, `${directory} has no shell assets`);
      return names.map((name) => join(directory, name));
    }),
    join(repoRoot, "test", "hook-smoke.bash"),
  ];
  for (const asset of assets) {
    assert.equal(readFileSync(asset).includes(13), false, `${asset} contains CR bytes`);
    const result = spawnSync("bash", ["-n", asset], { encoding: "utf8" });
    assert.equal(result.status, 0, `${asset}: ${result.stderr}`);
  }
});

test("benchmark CI builds once and runs the same checks as standalone benchmarks", () => {
  const workflow = readFileSync(join(repoRoot, ".github", "workflows", "benchmarks.yml"), "utf8");
  const { scripts } = JSON.parse(readFileSync(join(repoRoot, "package.json"), "utf8"));
  const commands = [...workflow.matchAll(/npm run (build|benchmark:[\w:-]+)\b([^\n]*)/gu)];
  const suites = ["warm-reads", "attempts", "mcp", "memory-query", "memory-budget"];
  assert.deepEqual(commands.map(([, name]) => name), ["build", ...suites.map((name) => `benchmark:${name}:built`)]);
  for (const [, name, options] of commands.slice(1)) {
    const standalone = name.slice(0, -":built".length);
    assert.equal(scripts[standalone], `npm run build --silent && npm run ${name} --silent --`);
    assert.match(scripts[name], /^node /u);
    assert.match(options, /--silent\b/u, "npm banners would corrupt JSON scorecards");
  }
});

test("memory fixture chunks count UTF-8 bytes and flush whole records and the final tail", async () => {
  const url = pathToFileURL(join(repoRoot, "scripts", "benchmark-memory-writer.mjs")).href;
  const { createFixtureWriter } = await import(url) as {
    createFixtureWriter(write: (value: Buffer) => void): {
      append(record: string): void;
      flush(): void;
      readonly bytes: number;
    };
  };
  const chunks: Buffer[] = [];
  const writer = createFixtureWriter((chunk) => chunks.push(chunk));
  const multibyte = `${JSON.stringify("猫é")}\n`;
  const head = `${JSON.stringify("x".repeat(64 * 1024 - Buffer.byteLength(multibyte) - 3))}\n`;
  const oversized = `${JSON.stringify("a".repeat(64 * 1024))}\n`;
  writer.append(head);
  assert.equal(chunks.length, 0);
  assert.equal(writer.bytes, Buffer.byteLength(head));
  writer.append(multibyte);
  assert.deepEqual(chunks, [Buffer.from(head + multibyte)]);
  writer.append(oversized);
  writer.append(multibyte);
  assert.equal(chunks.length, 2);
  writer.flush();
  writer.flush();
  assert.deepEqual(chunks, [Buffer.from(head + multibyte), Buffer.from(oversized), Buffer.from(multibyte)]);
  assert.equal(writer.bytes, Buffer.byteLength(head + multibyte + oversized + multibyte));
});
