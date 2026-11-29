import test from "node:test";
import assert from "node:assert/strict";
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import {
  createJsonMcpAdapter,
  mergeRockyMcpServer,
  removeRockyMcpServer,
  parseVersionOutput,
  notFoundDetection,
  verifyMcpAfterWrite,
} from "../setup/harness-mcp-shared.js";
import type { McpRegistration } from "../setup/clients.js";
import { createPlatformServices } from "../setup/platform.js";
import { processRunner, type ProcessRunner } from "../setup/process.js";

const REGISTRATION: McpRegistration = {
  name: "rocky",
  command: "/usr/local/bin/node",
  args: ["/home/user/.rocky/dist/index.js", "mcp"],
  env: { ROCKY_HOME: "/home/user/.rocky", ROCKY_MCP_EXPOSURE: "sanitized" },
};

function stdioEntry(r: McpRegistration): Record<string, unknown> {
  return { type: "stdio", command: r.command, args: [...r.args], env: { ...r.env } };
}

test("merge preserves foreign servers and key order, appends rocky last", () => {
  const existing = { mcpServers: { other: { command: "x" } } };
  const { value, changed } = mergeRockyMcpServer(existing, "mcpServers", REGISTRATION, stdioEntry, { mode: "exact" });
  assert.equal(changed, true);
  assert.deepEqual(Object.keys((value.mcpServers as Record<string, unknown>)), ["other", "rocky"]);
  assert.deepEqual((value.mcpServers as Record<string, unknown>).other, { command: "x" });
});

test("merge is a no-op when an identical rocky entry already exists", () => {
  const existing = { mcpServers: { rocky: stdioEntry(REGISTRATION) } };
  const { changed } = mergeRockyMcpServer(existing, "mcpServers", REGISTRATION, stdioEntry, { mode: "exact" });
  assert.equal(changed, false);
});

test("remove deletes only the rocky-owned entry and reports ownership", () => {
  const existing = {
    mcpServers: { other: { command: "x" }, rocky: { command: "impostor" } },
  };
  const { value, changed, owned } = removeRockyMcpServer(existing, "mcpServers", REGISTRATION, { mode: "exact" });
  assert.equal(changed, false);
  assert.equal(owned, false);
  assert.deepEqual(Object.keys((value.mcpServers as Record<string, unknown>)), ["other", "rocky"]);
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
  assert.equal(readFileSync(configPath, "utf8"), jsonBytes(foreign));

  const malformed = jsonBytes({ servers: null });
  writeFileSync(configPath, malformed);
  assert.equal((await adapter.remove(registration)).status, "failed");
  assert.equal(readFileSync(configPath, "utf8"), malformed);
});
