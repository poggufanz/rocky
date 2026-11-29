import test from "node:test";
import assert from "node:assert/strict";
import fs, { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { syncBuiltinESMExports } from "node:module";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { createHarnessCursorAdapter } from "../setup/harness-cursor.js";
import {
  createJsonMcpAdapter,
  parseVersionOutput,
  notFoundDetection,
  verifyMcpAfterWrite,
  writeRockyMcpEntry,
} from "../setup/harness-mcp-shared.js";
import { readJsoncObject } from "../setup/json-config.js";
import type { McpRegistration } from "../setup/clients.js";
import { createPlatformServices } from "../setup/platform.js";
import { processRunner, type ProcessRunner } from "../setup/process.js";

const REGISTRATION: McpRegistration = {
  name: "rocky",
  command: "/usr/local/bin/node",
  args: ["/home/user/.rocky/dist/index.js", "mcp"],
  env: { ROCKY_HOME: "/home/user/.rocky", ROCKY_MCP_EXPOSURE: "sanitized" },
};

test("Cursor's MCP adapter registers Rocky in the global JSONC config", async (t) => {
  const home = mkdtempSync(join(tmpdir(), "rocky-cursor-mcp-"));
  t.after(() => rmSync(home, { recursive: true, force: true }));
  const dir = join(home, ".cursor");
  const config = join(dir, "mcp.json");
  const binary = join(home, "cursor-agent");
  mkdirSync(dir);
  writeFileSync(binary, "");
  writeFileSync(config, '{ "mcpServers": { /* keep server */ "other": { "url": "https://example.invalid" } } }');
  const adapter = createHarnessCursorAdapter({
    runner: {
      async run(command, args) {
        assert.equal(command, binary);
        assert.deepEqual(args, ["--version"]);
        return { status: 0, stdout: "1.2.3", stderr: "" };
      },
      openSession: processRunner.openSession,
    },
    platform: { ...createPlatformServices({ home }), resolveExecutable: (name) => name === "cursor-agent" ? binary : undefined },
  });
  const registration: McpRegistration = {
    ...REGISTRATION,
    command: process.execPath,
    args: [fileURLToPath(new URL("../../dist/index.js", import.meta.url)), "mcp"],
    env: { ...REGISTRATION.env, ROCKY_HOME: home },
  };
  assert.deepEqual(await adapter.configure(registration, false), { client: "cursor", status: "configured" });
  assert.deepEqual(await adapter.inspect(registration), { state: "identical" });
  assert.deepEqual(await adapter.remove(registration), { client: "cursor", status: "removed" });
  assert.match(readFileSync(config, "utf8"), /\/\* keep server \*\/ "other"/);
});

test("Cursor's MCP adapter only probes the agent alias from a Cursor installation", async (t) => {
  const home = mkdtempSync(join(tmpdir(), "rocky-agent-mcp-"));
  t.after(() => rmSync(home, { recursive: true, force: true }));
  const configDir = join(home, ".cursor");
  const config = join(configDir, "mcp.json");
  const original = '{ "mcpServers": {} }';
  mkdirSync(configDir);
  writeFileSync(config, original);
  const unrelated = join(home, "agent");
  writeFileSync(unrelated, "");
  const cursorDir = join(home, "cursor-agent");
  const cursor = join(cursorDir, "agent");
  mkdirSync(cursorDir);
  writeFileSync(cursor, "");
  let binary = unrelated;
  const probes: string[] = [];
  const adapter = createHarnessCursorAdapter({
    runner: {
      async run(command) {
        probes.push(command);
        return { status: 0, stdout: "1.2.3", stderr: "" };
      },
      openSession: processRunner.openSession,
    },
    platform: { ...createPlatformServices({ home }), resolveExecutable: (name) => name === "agent" ? binary : undefined },
  });

  assert.equal((await adapter.inspect(REGISTRATION)).state, "blocked");
  assert.equal((await adapter.configure(REGISTRATION, false)).status, "skipped");
  assert.deepEqual(probes, []);
  assert.equal(readFileSync(config, "utf8"), original);
  binary = cursor;
  assert.deepEqual(await adapter.inspect(REGISTRATION), { state: "absent" });
  assert.deepEqual(probes, [cursor]);
});

test("Cursor's MCP adapter does not probe an agent from the cursor user's home directory", async (t) => {
  const home = "/home/cursor";
  const agent = "/home/cursor/.local/bin/agent";
  const resolve = t.mock.method(fs, "realpathSync", (path: string) => {
    assert.equal(path, agent);
    return agent;
  });
  syncBuiltinESMExports();
  try {
    const probes: string[] = [];
    const adapter = createHarnessCursorAdapter({
      runner: {
        async run(command) {
          probes.push(command);
          throw new Error("Unexpected executable probe");
        },
        openSession: processRunner.openSession,
      },
      platform: { ...createPlatformServices({ home, platform: "linux" }), resolveExecutable: (name) => name === "agent" ? agent : undefined },
    });
    assert.equal((await adapter.inspect(REGISTRATION)).state, "blocked");
    assert.deepEqual(probes, []);
    assert.equal(resolve.mock.callCount(), 1);
  } finally {
    resolve.mock.restore();
    syncBuiltinESMExports();
  }
});

function stdioEntry(r: McpRegistration): Record<string, unknown> {
  return { type: "stdio", command: r.command, args: [...r.args], env: { ...r.env } };
}

test("writing an MCP entry refuses a config changed since ownership was checked", (t) => {
  const home = mkdtempSync(join(tmpdir(), "rocky-json-mcp-"));
  t.after(() => rmSync(home, { recursive: true, force: true }));
  const path = join(home, "mcp.json");
  writeFileSync(path, JSON.stringify({ mcpServers: { rocky: stdioEntry(REGISTRATION) } }));
  const prior = readJsoncObject(path);
  assert.equal(prior.status, "valid");
  const foreign = '{"mcpServers":{"rocky":{"command":"other"}}}';
  writeFileSync(path, foreign);
  assert.equal(writeRockyMcpEntry(path, "mcpServers", undefined, prior, false).status, "changed");
  assert.equal(readFileSync(path, "utf8"), foreign);
});

test("parseVersionOutput takes the first semver token and never invents one", () => {
  assert.equal(parseVersionOutput("gemini version 0.9.0 (darwin)"), "0.9.0");
  assert.equal(parseVersionOutput("no version here"), undefined);
});

test("notFound writes-nothing contract carries tried names and hint", () => {
  const detection = notFoundDetection("gemini-cli", ["gemini"], "~/.gemini/settings.json");
  assert.equal(detection.status, "not-found");
  assert.equal(detection.executable, undefined);
  assert.equal(detection.configPath, undefined);
  assert.match(detection.detail, /gemini/);
});

function fakeRunner(listOutput: { status: number | null; stdout: string }): {
  run: (command: string, args: readonly string[]) => Promise<{ status: number | null; stdout: string; stderr: string }>;
} {
  return {
    run: () => Promise.resolve({ status: listOutput.status, stdout: listOutput.stdout, stderr: "" }),
  };
}

test("verify reports unverified when the list probe hides rocky", async () => {
  const outcome = await verifyMcpAfterWrite({
    runner: fakeRunner({ status: 0, stdout: "other-server" }) as never,
    registration: REGISTRATION,
    listCommand: { command: "/bin/gemini", args: ["mcp", "list"], timeoutMs: 5000 },
    mustContain: "rocky",
  });
  assert.equal(outcome.verified, false);
  assert.match(outcome.detail, /does not show rocky/);
});

test("verify reports unverified when the list probe exits nonzero", async () => {
  const outcome = await verifyMcpAfterWrite({
    runner: fakeRunner({ status: 1, stdout: "" }) as never,
    registration: REGISTRATION,
    listCommand: { command: "/bin/copilot", args: ["mcp", "list"], timeoutMs: 5000 },
  });
  assert.equal(outcome.verified, false);
  assert.match(outcome.detail, /failed/);
});

test("JSON adapter uses its declared container, entry format, and list command", async (t) => {
  const home = mkdtempSync(join(tmpdir(), "rocky-json-mcp-"));
  t.after(() => rmSync(home, { recursive: true, force: true }));
  const binary = join(home, "cursor-agent");
  writeFileSync(binary, "");
  const configPath = join(home, "mcp.json");
  const foreign = { theme: "dark", servers: { other: { command: "keep" } } };
  const jsonBytes = (value: unknown) => JSON.stringify(value, null, 2) + "\n";
  writeFileSync(configPath, jsonBytes(foreign));
  const registration: McpRegistration = {
    ...REGISTRATION,
    command: process.execPath,
    args: [fileURLToPath(new URL("../../dist/index.js", import.meta.url)), "mcp"],
    env: { ...REGISTRATION.env, ROCKY_HOME: home },
  };
  const listArgs = ["list", "--user"];
  let listProbes = 0;
  const runner: ProcessRunner = {
    async run(command, args, options) {
      assert.equal(command, binary);
      if (args[0] === "--version") {
        assert.equal(options?.timeoutMs, 5_000);
        return { status: 0, stdout: "1.2.3", stderr: "" };
      }
      assert.deepEqual(args, listArgs);
      assert.equal(options?.timeoutMs, 10_000);
      listProbes++;
      return { status: 0, stdout: "rocky", stderr: "" };
    },
    openSession: processRunner.openSession,
  };
  const adapter = createJsonMcpAdapter({
    runner,
    platform: { ...createPlatformServices({ home }), resolveExecutable: (name) => name === "cursor-agent" ? binary : undefined },
  }, {
    id: "cursor", label: "Cursor", executableNames: ["cursor-agent"], target: configPath,
    containerKey: "servers", toEntry: stdioEntry, listArgs,
  });

  assert.deepEqual(await adapter.inspect(registration), { state: "absent" });
  assert.deepEqual(await adapter.configure(registration, false), { client: "cursor", status: "configured" });
  const configured = jsonBytes({ ...foreign, servers: { ...foreign.servers, rocky: stdioEntry(registration) } });
  assert.equal(readFileSync(configPath, "utf8"), configured);
  assert.deepEqual(await adapter.check(registration), { client: "cursor", status: "healthy", healthRegistration: registration });
  assert.deepEqual(await adapter.configure(registration, false), { client: "cursor", status: "already-configured" });

  const different = { ...registration, command: join(home, "different-node") };
  assert.equal((await adapter.configure(different, false)).status, "requires-confirmation");
  assert.match((await adapter.configure(different, true)).detail ?? "", /refusing to replace/);
  assert.match((await adapter.remove(different)).detail ?? "", /refusing to remove/);
  assert.equal(readFileSync(configPath, "utf8"), configured);
  assert.equal(listProbes, 1);

  const updated = { ...registration, env: { ...registration.env, extra: "value" } };
  assert.equal((await adapter.configure(updated, true)).status, "configured");
  assert.equal(readFileSync(configPath, "utf8"), jsonBytes({
    ...foreign, servers: { ...foreign.servers, rocky: stdioEntry(updated) },
  }));
  assert.equal(listProbes, 2);

  assert.deepEqual(await adapter.remove(registration), { client: "cursor", status: "removed" });
  assert.deepEqual(JSON.parse(readFileSync(configPath, "utf8")), foreign);

  const malformed = jsonBytes({ servers: null });
  writeFileSync(configPath, malformed);
  assert.equal((await adapter.remove(registration)).status, "failed");
  assert.equal(readFileSync(configPath, "utf8"), malformed);
});
