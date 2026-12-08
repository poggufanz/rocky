import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { mkdtempSync, readFileSync, rmSync, statSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";
import { CONFIG_PATCH_MAX_BYTES, configCommand } from "../commands/config.js";

const packageRoot = join(dirname(fileURLToPath(import.meta.url)), "..", "..");
const cli = join(packageRoot, "dist", "index.js");

const tempDirs: string[] = [];

function makeTempDir(prefix: string): string {
  const dir = mkdtempSync(join(tmpdir(), prefix));
  tempDirs.push(dir);
  return dir;
}

test.after(() => {
  for (const dir of tempDirs.splice(0)) {
    rmSync(dir, { recursive: true, force: true });
  }
});

test("rocky config get and set via stdin write 0600 gui.json and never return raw secrets", async () => {
  const home = makeTempDir("rocky-config-cmd-");
  const env: NodeJS.ProcessEnv = { ...process.env, ROCKY_HOME: home };
  delete env.TYPESAFE_API_KEY;
  delete env.OPENROUTER_API_KEY;

  const getLines: string[] = [];
  const getCode = await configCommand(["get", "--json"], {
    env,
    out: (line) => getLines.push(line),
  });
  assert.equal(getCode, 0);
  const initial = JSON.parse(getLines[0]!) as Record<string, unknown>;
  assert.equal(initial.ai_enabled, false);
  assert.equal(initial.ai_provider, "none");
  assert.equal(initial.has_byok_key, false);
  assert.equal(initial.has_jev_key, false);
  assert.equal(initial.has_openrouter_key, false);

  const byokSecret = "sk-test-byok-987654";
  const jevSecret = "ts-test-jev-123456";
  const setLines: string[] = [];
  const setCode = await configCommand(["set", "--stdin", "--json"], {
    env,
    stdinBytes: Buffer.from(JSON.stringify({
      ai_enabled: true,
      ai_model: "qwen3:0.6b",
      ai_exposure: "sanitized",
      decision_engine: "jev",
      jev_provider: "openrouter",
      watch_notify: false,
      check_registry: true,
      byok_provider: "openrouter",
      byok_model: "anthropic/claude-sonnet",
      set_byok_key: byokSecret,
      set_jev_key: jevSecret,
    }), "utf8"),
    out: (line) => setLines.push(line),
  });
  assert.equal(setCode, 0);
  const rawOutput = setLines.join("\n");
  assert.ok(!rawOutput.includes(byokSecret), "raw BYOK key must never appear in stdout");
  assert.ok(!rawOutput.includes(jevSecret), "raw Jev key must never appear in stdout");

  const updated = JSON.parse(rawOutput) as Record<string, unknown>;
  assert.equal(updated.ai_enabled, true);
  assert.equal(updated.ai_provider, "ollama");
  assert.equal(updated.ai_model, "qwen3:0.6b");
  assert.equal(updated.decision_engine, "jev");
  assert.equal(updated.jev_provider, "openrouter");
  assert.equal(updated.watch_notify, false);
  assert.equal(updated.check_registry, true);
  assert.equal(updated.byok_provider, "openrouter");
  assert.equal(updated.has_byok_key, true);
  assert.equal(updated.has_jev_key, true);
  assert.equal(updated.has_openrouter_key, false);

  const guiText = readFileSync(join(home, "gui.json"), "utf8");
  assert.ok(guiText.includes(byokSecret));
  assert.ok(guiText.includes(jevSecret));

  if (process.platform !== "win32") {
    const mode = statSync(join(home, "gui.json")).mode & 0o777;
    assert.equal(mode, 0o600);
  }

  // Clear secret via clear_byok_key
  const clearLines: string[] = [];
  const clearCode = await configCommand(["set", "--stdin", "--json"], {
    env,
    stdinBytes: Buffer.from(JSON.stringify({ clear_byok_key: true }), "utf8"),
    out: (line) => clearLines.push(line),
  });
  assert.equal(clearCode, 0);
  const cleared = JSON.parse(clearLines[0]!) as Record<string, unknown>;
  assert.equal(cleared.has_byok_key, false);
  assert.equal(cleared.has_jev_key, true);
});

test("rocky config set rejects oversized stdin, invalid enums, and CLI secret flags", async () => {
  const home = makeTempDir("rocky-config-reject-");
  const env: NodeJS.ProcessEnv = { ...process.env, ROCKY_HOME: home };

  // Oversized stdin (> 16 KiB)
  const overCode = await configCommand(["set", "--stdin", "--json"], {
    env,
    stdinBytes: Buffer.alloc(CONFIG_PATCH_MAX_BYTES + 1, " "),
  });
  assert.equal(overCode, 1);

  // Invalid enum
  const badEnumCode = await configCommand(["set", "--stdin", "--json"], {
    env,
    stdinBytes: Buffer.from(JSON.stringify({ decision_engine: "magic" }), "utf8"),
  });
  assert.equal(badEnumCode, 1);

  // Reject secret or arbitrary flags in argv
  const argvFlagCode = await configCommand(["set", "--stdin", "--json", "--api-key", "sk-leak"], {
    env,
    stdinBytes: Buffer.from("{}", "utf8"),
  });
  assert.equal(argvFlagCode, 2);
});

test("rocky config set --stdin --json runs cleanly over child stdin pipe", () => {
  const home = makeTempDir("rocky-config-cli-");
  const env: NodeJS.ProcessEnv = { ...process.env, ROCKY_HOME: home, TYPESAFE_API_KEY: "env-ts-key" };
  delete env.NODE_TEST_CONTEXT;

  const secret = "sk-or-child-pipe-secret";
  const res = spawnSync(
    process.execPath,
    [cli, "config", "set", "--stdin", "--json"],
    {
      cwd: packageRoot,
      env,
      input: JSON.stringify({ set_openrouter_key: secret }),
      encoding: "utf8",
      windowsHide: true,
    },
  );
  assert.equal(res.status, 0, res.stderr);
  assert.ok(!res.stdout.includes(secret));
  const parsed = JSON.parse(res.stdout) as Record<string, unknown>;
  assert.equal(parsed.has_openrouter_key, true);
  assert.equal(parsed.jev_key_env_override, true);
});
