import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { cpSync, existsSync, mkdtempSync, readFileSync, realpathSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { test } from "node:test";

test("generic setup prints manual MCP and agent instructions without writing files", (t) => {
  const root = realpathSync.native(mkdtempSync(join(tmpdir(), "rocky-setup-generic-")));
  t.after(() => rmSync(root, { recursive: true, force: true }));
  // Use the installed entry layout so a regular setup could persist cli.json.
  const installed = join(root, "node_modules", "@poggufanz", "rocky-cli");
  cpSync(join(process.cwd(), "dist"), join(installed, "dist"), { recursive: true });
  writeFileSync(join(installed, "package.json"), '{"type":"module"}');
  const entry = join(installed, "dist", "index.js");
  const rockyHome = join(root, "rocky home");
  const agents = join(root, "AGENTS.md");
  writeFileSync(agents, "Existing project instructions.\n");

  const result = spawnSync(process.execPath, [entry, "setup", "--harness", "generic"], {
    cwd: root,
    env: { ...process.env, ROCKY_HOME: rockyHome },
    encoding: "utf8",
    timeout: 15_000,
  });
  assert.equal(result.status, 0, result.stderr);
  assert.equal(result.stdout, "");
  const config = /\n(\{\n[\s\S]*?\n\})\n/.exec(result.stderr);
  assert.ok(config, result.stderr);
  assert.deepEqual(JSON.parse(config[1]), {
    mcpServers: {
      rocky: {
        type: "stdio",
        command: process.execPath,
        args: [entry, "mcp"],
        env: { ROCKY_MCP_EXPOSURE: "sanitized", ROCKY_HOME: rockyHome },
      },
    },
  });
  assert.match(result.stderr, /rocky: Add these instructions to your project's AGENTS\.md\./);
  assert.match(result.stderr, /rocky run/);
  assert.match(result.stderr, /rocky wrap \[--harness <name>\] -- <cmd> \[args\.\.\.\]/);
  assert.equal(readFileSync(agents, "utf8"), "Existing project instructions.\n");
  assert.equal(existsSync(rockyHome), false);
});
