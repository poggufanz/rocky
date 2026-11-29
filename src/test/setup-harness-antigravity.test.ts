import test from "node:test";
import assert from "node:assert/strict";
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { createHarnessAntigravityAdapter } from "../setup/harness-antigravity.js";
import { createPlatformServices } from "../setup/platform.js";
import { resolveMcpRegistration } from "../setup/registration.js";

test("explicit Antigravity MCP setup uses the requested config and preserves its foreign entries", async (t) => {
  const home = mkdtempSync(join(tmpdir(), "rocky-antigravity-mcp-"));
  t.after(() => rmSync(home, { recursive: true, force: true }));
  const bin = join(home, process.platform === "win32" ? "agy.exe" : "agy");
  writeFileSync(bin, "");
  const config = join(home, ".gemini", "antigravity", "mcp_config.json");
  mkdirSync(dirname(config), { recursive: true });
  const foreign = '/* keep server */ "other": { "command" : "local-server" }';
  writeFileSync(config, `{ "mcpServers": { ${foreign} } }`);
  const calls: string[][] = [];
  const adapter = createHarnessAntigravityAdapter({
    platform: { ...createPlatformServices({ home }), resolveExecutable: (name) => name === "agy" ? bin : undefined },
    runner: {
      async run(executable, args) {
        calls.push([executable, ...args]);
        return { status: 0, stdout: "1.5.17", stderr: "" };
      },
      async openSession() { throw new Error("protocol transport unavailable"); },
    },
  });
  const registration = resolveMcpRegistration({ exposure: "sanitized", home });
  assert.equal((await adapter.inspect(registration)).state, "absent");
  assert.match((await adapter.configure(registration, false)).detail ?? "", /configured; MCP unverified/u);
  assert.equal((await adapter.inspect(registration)).state, "identical");
  assert.equal((await adapter.remove(registration)).status, "removed");
  assert.ok(readFileSync(config, "utf8").includes(foreign));
  assert.deepEqual(calls, Array.from({ length: 4 }, () => [bin, "--version"]));
});
