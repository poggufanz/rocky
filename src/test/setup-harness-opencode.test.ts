import test, { type TestContext } from "node:test";
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { copyFileSync, existsSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, realpathSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { createHarnessOpencodeAdapter, toOpencodeEntry } from "../setup/harness-opencode.js";
import type { McpRegistration } from "../setup/clients.js";
import type { PlatformServices } from "../setup/platform.js";

const REGISTRATION: McpRegistration = {
  name: "rocky",
  command: "/usr/local/bin/node",
  args: ["/home/user/.rocky/dist/index.js", "mcp"],
  env: { ROCKY_HOME: "/home/user/.rocky", ROCKY_MCP_EXPOSURE: "sanitized" },
};

function fakePlatform(home: string, executables: Record<string, string> = {}): PlatformServices {
  return {
    platform: "linux" as const,
    home,
    isWsl: false,
    resolveExecutable: (name: string) => executables[name],
    fileExists: () => true,
    hasClaudeDesktop: () => false,
    hasBashHook: () => false,
  } as unknown as PlatformServices;
}

function fakeRunner(handlers: Record<string, { status: number | null; stdout: string }>) {
  return {
    run: (command: string, args: readonly string[]) => {
      const key = `${command} ${args.join(" ")}`;
      const hit = handlers[key] ?? { status: 1, stdout: "" };
      return Promise.resolve({ ...hit, stderr: "" });
    },
    openSession: () => Promise.reject(new Error("protocol transport unavailable")),
  };
}

function tempDir(t: TestContext): string {
  const dir = mkdtempSync(join(tmpdir(), "rocky-harness-opencode-"));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  return dir;
}

function fakeOpencodeBin(home: string): string {
  const binPath = join(home, "opencode");
  writeFileSync(binPath, "");
  return binPath;
}

test("not-found binary writes nothing and reports skipped", async (t) => {
  const dir = tempDir(t);
  const configPath = join(dir, "opencode.json");
  const adapter = createHarnessOpencodeAdapter({
    runner: fakeRunner({}),
    platform: fakePlatform(dir),
    home: dir,
    configPath,
  });
  assert.equal((await adapter.inspect(REGISTRATION)).state, "blocked");
  assert.equal((await adapter.configure(REGISTRATION, false)).status, "skipped");
});

test("merge preserves foreign mcp servers and detects identical", async (t) => {
  const dir = tempDir(t);
  const configPath = join(dir, "opencode.json");
  writeFileSync(configPath, JSON.stringify({
    mcp: {
      other: { type: "local", command: ["/bin/other"], environment: {} },
      rocky: {
        type: "local",
        command: [REGISTRATION.command, ...REGISTRATION.args],
        environment: { ...REGISTRATION.env },
      },
    },
  }));
  const bin = fakeOpencodeBin(dir);
  const adapter = createHarnessOpencodeAdapter({
    runner: fakeRunner({ [`${bin} --version`]: { status: 0, stdout: "opencode 1.2.0" } }),
    platform: fakePlatform(dir, { opencode: bin }),
    home: dir,
    configPath,
  });
  assert.equal((await adapter.inspect(REGISTRATION)).state, "identical");
  const before = readFileSync(configPath, "utf8");
  assert.match(before, /other/);
});

test("conflict without replace leaves the file untouched", async (t) => {
  const dir = tempDir(t);
  const configPath = join(dir, "opencode.json");
  const original = JSON.stringify({ mcp: { rocky: { type: "local", command: ["/bin/impostor"], environment: {} } } });
  writeFileSync(configPath, original);
  const bin = fakeOpencodeBin(dir);
  const adapter = createHarnessOpencodeAdapter({
    runner: fakeRunner({ [`${bin} --version`]: { status: 0, stdout: "opencode 1.2.0" } }),
    platform: fakePlatform(dir, { opencode: bin }),
    home: dir,
    configPath,
  });
  assert.equal((await adapter.configure(REGISTRATION, false)).status, "requires-confirmation");
  assert.equal(readFileSync(configPath, "utf8"), original);
});

test("configure writes atomically with a backup and preserves order", async (t) => {
  const dir = tempDir(t);
  const configPath = join(dir, "opencode.json");
  writeFileSync(configPath, JSON.stringify({ mcp: { aaa: { type: "local", command: ["/bin/a"], environment: {} } } }));
  const bin = fakeOpencodeBin(dir);
  const adapter = createHarnessOpencodeAdapter({
    runner: fakeRunner({ [`${bin} --version`]: { status: 0, stdout: "opencode 1.2.0" } }),
    platform: fakePlatform(dir, { opencode: bin }),
    home: dir,
    configPath,
  });
  const result = await adapter.configure(REGISTRATION, false);
  assert.equal(result.status, "failed");
  assert.match(result.detail ?? "", /configured; MCP unverified/);
  const after = JSON.parse(readFileSync(configPath, "utf8")) as { mcp: Record<string, unknown> };
  assert.deepEqual(Object.keys(after.mcp), ["aaa", "rocky"]);
  const backups = readdirSync(dir).filter((f) => f !== "opencode.json" && f !== "opencode");
  assert.equal(backups.length >= 1, true);
});

test("remove deletes only rocky and keeps foreign servers", async (t) => {
  const dir = tempDir(t);
  const configPath = join(dir, "opencode.json");
  writeFileSync(configPath, JSON.stringify({
    mcp: {
      keep: { type: "local", command: ["/bin/keep"], environment: {} },
      rocky: {
        type: "local",
        command: [REGISTRATION.command, ...REGISTRATION.args],
        environment: { ...REGISTRATION.env },
      },
    },
  }));
  const bin = fakeOpencodeBin(dir);
  const adapter = createHarnessOpencodeAdapter({
    runner: fakeRunner({ [`${bin} --version`]: { status: 0, stdout: "opencode 1.2.0" } }),
    platform: fakePlatform(dir, { opencode: bin }),
    home: dir,
    configPath,
  });
  const result = await adapter.remove(REGISTRATION);
  assert.equal(result.status, "removed");
  const after = JSON.parse(readFileSync(configPath, "utf8")) as { mcp: Record<string, unknown> };
  assert.deepEqual(Object.keys(after.mcp), ["keep"]);
});

test("JSONC removal preserves every byte of sibling numbers and comments", async (t) => {
  const dir = tempDir(t);
  const configPath = join(dir, "opencode.jsonc");
  const before = '// user settings\r\n{\r\n  "mcp": {\r\n    "keep": {"quota": 9007199254740993}, /* sibling */\r\n    ';
  const after = ',\r\n  },\r\n  "quota": 9007199254740993, // exact integer\r\n}\r\n';
  writeFileSync(configPath, before + '"rocky": ' + JSON.stringify(toOpencodeEntry(REGISTRATION)) + after);
  const bin = fakeOpencodeBin(dir);
  const adapter = createHarnessOpencodeAdapter({
    runner: fakeRunner({}),
    platform: fakePlatform(dir, { opencode: bin }),
    env: { OPENCODE_CONFIG: configPath },
  });
  assert.equal((await adapter.inspect(REGISTRATION)).state, "identical");
  assert.equal((await adapter.remove(REGISTRATION)).status, "removed");
  assert.equal(readFileSync(configPath, "utf8"), before.replace(", /* sibling */", " /* sibling */") + after);
});

test("a foreign script using Rocky's Node cannot be replaced or removed", async (t) => {
  const dir = tempDir(t);
  const configPath = join(dir, "opencode.json");
  const foreign = toOpencodeEntry({ ...REGISTRATION, args: ["/home/user/other/index.js", "mcp"] });
  const original = JSON.stringify({ mcp: { rocky: foreign } });
  writeFileSync(configPath, original);
  const bin = fakeOpencodeBin(dir);
  const adapter = createHarnessOpencodeAdapter({
    runner: fakeRunner({}),
    platform: fakePlatform(dir, { opencode: bin }),
    configPath,
  });
  assert.match((await adapter.configure(REGISTRATION, true)).detail ?? "", /refusing to replace/);
  assert.match((await adapter.remove(REGISTRATION)).detail ?? "", /refusing to remove/);
  assert.equal(readFileSync(configPath, "utf8"), original);
});

test("malformed config is unreadable and blocks mutation", async (t) => {
  const dir = tempDir(t);
  const configPath = join(dir, "opencode.json");
  writeFileSync(configPath, "{ broken");
  const bin = fakeOpencodeBin(dir);
  const adapter = createHarnessOpencodeAdapter({
    runner: fakeRunner({ [`${bin} --version`]: { status: 0, stdout: "opencode 1.2.0" } }),
    platform: fakePlatform(dir, { opencode: bin }),
    home: dir,
    configPath,
  });
  assert.equal((await adapter.inspect(REGISTRATION)).state, "unreadable");
  assert.equal((await adapter.configure(REGISTRATION, false)).status, "failed");
});

test("explicit setup installs, checks and removes the plugin beside an existing disabled MCP entry", (t) => {
  const home = realpathSync.native(tempDir(t));
  const rockyHome = join(home, "rocky-home");
  const configDir = join(home, ".config", "opencode");
  const configPath = join(configDir, "opencode.json");
  const plugin = join(configDir, "plugins", "rocky-opencode.js");
  const entry = fileURLToPath(new URL("../index.js", import.meta.url));
  mkdirSync(configDir, { recursive: true });
  const mcp = toOpencodeEntry({
    name: "rocky", command: process.execPath, args: [entry, "mcp"],
    env: { ROCKY_HOME: rockyHome, ROCKY_MCP_EXPOSURE: "sanitized" },
  }, { enabled: false });
  writeFileSync(configPath, JSON.stringify({ mcp: { rocky: mcp } }));
  if (process.platform === "win32") copyFileSync(process.execPath, join(home, "opencode.exe"));
  else writeFileSync(join(home, "opencode"), "#!/bin/sh\necho 'opencode v2.3.2'\n", { mode: 0o700 });
  const pathKey = Object.keys(process.env).find((key) => key.toUpperCase() === "PATH") ?? "PATH";
  const run = (...args: string[]) => spawnSync(process.execPath, [entry, "setup", "--harness", "opencode", ...args], {
    cwd: home, encoding: "utf8", timeout: 20_000,
    env: {
      ...process.env, HOME: home, USERPROFILE: home, ROCKY_HOME: rockyHome, [pathKey]: home,
      OPENCODE_CONFIG: configPath, OPENCODE_CONFIG_DIR: configDir,
    },
  });
  const mcpOnly = run("--mcp", "--yes");
  assert.equal(mcpOnly.status, 0, mcpOnly.stderr);
  assert.equal(existsSync(plugin), false);
  const installed = run("--yes");
  assert.equal(installed.status, 0, installed.stderr);
  assert.match(readFileSync(plugin, "utf8"), /Managed by Rocky setup/u);
  assert.equal(JSON.parse(readFileSync(configPath, "utf8")).mcp.rocky.enabled, false);
  assert.match(run("--check").stderr, /OpenCode plugin ok at/u);
  const removed = run("--remove", "--yes");
  assert.equal(removed.status, 0, removed.stderr);
  assert.equal(existsSync(plugin), false);
});

test("replacing owned OpenCode MCP settings preserves enabled false", async (t) => {
  const dir = tempDir(t);
  const configPath = join(dir, "opencode.json");
  const bin = fakeOpencodeBin(dir);
  const ownedDisabled = toOpencodeEntry({
    ...REGISTRATION, env: { ...REGISTRATION.env, ROCKY_MCP_EXPOSURE: "raw" },
  }, { enabled: false });
  writeFileSync(configPath, JSON.stringify({ mcp: { rocky: ownedDisabled } }));
  const adapter = createHarnessOpencodeAdapter({ runner: fakeRunner({}), platform: fakePlatform(dir, { opencode: bin }), configPath });
  const result = await adapter.configure(REGISTRATION, true);
  assert.match(result.detail ?? "", /configured; MCP unverified/);
  assert.deepEqual(JSON.parse(readFileSync(configPath, "utf8")).mcp.rocky, toOpencodeEntry(REGISTRATION, { enabled: false }));
});
