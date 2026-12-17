import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import {
  existsSync,
  mkdirSync,
  mkdtempSync,
  readdirSync,
  readFileSync,
  realpathSync,
  rmSync,
  utimesSync,
  writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import test, { type TestContext } from "node:test";
import { fileURLToPath } from "node:url";
import type { OllamaClient } from "../ai/ollama.js";
import { ORPHAN_AGE_MS } from "../agent/spool.js";
import { CliUsageError } from "../commands/cli-args.js";
import {
  doctorCommand,
  parseDoctorArgs,
  runDoctor,
  type DoctorDependencies,
  type DoctorReport,
} from "../commands/doctor.js";
import { ROCKY_HOOK_PROTOCOL_VERSION } from "../commands/hook.js";
import { addHookBlockBytes, powershellHookBlockCodec } from "../core/hook-block.js";
import { canonicalPath } from "../core/memory-read.js";
import { consentsPath } from "../listening/store-paths.js";
import { MODERN_PROTOCOL_VERSION } from "../mcp/protocol.js";
import { MCP_TOOL_CATALOG_CONTRACT } from "../mcp/tools.js";
import {
  buildClaudeHookEntries,
  rockyHookCommand,
  rockySessionStartHookCommand,
  rockyToolResultHookCommand,
} from "../setup/agent-hooks.js";
import type { McpRegistration, SetupClientAdapter, SetupResult } from "../setup/clients.js";
import { createPlatformServices } from "../setup/platform.js";
import type { ProcessRunner } from "../setup/process.js";

const packageRoot = join(dirname(fileURLToPath(import.meta.url)), "..", "..");

function makeTempDir(t: TestContext, prefix: string): string {
  // Canonicalize tmpdir (e.g. macOS /var -> /private/var) so read-only symlink-ancestor guards accept test homes.
  const dir = realpathSync(mkdtempSync(join(tmpdir(), prefix)));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  return dir;
}

function fakeExecutable(dir: string, name: string): string {
  const file = join(dir, name);
  writeFileSync(file, "#!/usr/bin/env node\n", "utf8");
  return file;
}

function stubAdapter(id: SetupClientAdapter["id"], result: SetupResult): SetupClientAdapter {
  return {
    id,
    async inspect() {
      return { state: "absent" };
    },
    async configure() {
      throw new Error("doctor must never call configure()");
    },
    async check() {
      return result;
    },
    async remove() {
      throw new Error("doctor must never call remove()");
    },
  };
}

function stubHealthyRunner(): ProcessRunner {
  return {
    async run() {
      return { status: 0, stdout: "", stderr: "" };
    },
    async openSession() {
      const responses: string[] = [];
      let resolveWait!: (result: { status: number; stdout: string; stderr: string }) => void;
      const waitPromise = new Promise<{ status: number; stdout: string; stderr: string }>((resolve) => {
        resolveWait = resolve;
      });
      return {
        async writeLine(line: string) {
          const msg = JSON.parse(line) as { id?: string; method?: string };
          if (msg.method === "server/discover") {
            responses.push(JSON.stringify({
              jsonrpc: "2.0",
              id: msg.id,
              result: {
                supportedVersions: [MODERN_PROTOCOL_VERSION],
                capabilities: { tools: {} },
              },
            }));
          } else if (msg.method === "tools/list") {
            responses.push(JSON.stringify({
              jsonrpc: "2.0",
              id: msg.id,
              result: {
                tools: MCP_TOOL_CATALOG_CONTRACT.tools.map((name) => ({ name })),
              },
            }));
          }
        },
        async readLine() {
          return responses.shift();
        },
        end() {
          resolveWait({ status: 0, stdout: "", stderr: "" });
        },
        kill() {
          resolveWait({ status: 1, stdout: "", stderr: "" });
        },
        wait() {
          return waitPromise;
        },
      };
    },
  };
}

function stubOllama(models: string[], hang = false): OllamaClient {
  return {
    async listInstalledModels(signal) {
      if (hang) {
        return new Promise((_, reject) => {
          signal?.addEventListener("abort", () => reject(new Error("aborted")), { once: true });
        });
      }
      return models.map((name) => ({ name, size: 100 }));
    },
    async probeModel() {
      throw new Error("doctor must not probe/load models");
    },
    async generateStructured() {
      throw new Error("doctor must not generate");
    },
  };
}

function writeInstalledBashHook(home: string, rockyHome: string, version = ROCKY_HOOK_PROTOCOL_VERSION): void {
  const bashrc = join(home, ".bashrc");
  writeFileSync(bashrc, addHookBlockBytes(Buffer.from("# user bashrc\n", "utf8")));
  mkdirSync(rockyHome, { recursive: true });
  writeFileSync(join(rockyHome, "rocky-hook.bash"), `ROCKY_HOOK_VERSION="${version}"\n`, "utf8");
}

function writeClaudeAgentHooks(home: string, nodePath: string, entryPath: string): void {
  const claudeDir = join(home, ".claude");
  mkdirSync(claudeDir, { recursive: true });
  const hooks = buildClaudeHookEntries({
    agent: rockyHookCommand("claude-code", nodePath, entryPath),
    session: rockySessionStartHookCommand(nodePath, entryPath),
    toolResult: rockyToolResultHookCommand(nodePath, entryPath),
  });
  writeFileSync(join(claudeDir, "settings.json"), JSON.stringify({ hooks }, null, 2), "utf8");
}

function makeGitRepo(dir: string): string {
  const repo = join(dir, "sample-repo");
  mkdirSync(join(repo, ".git"), { recursive: true });
  return repo;
}

function allowRepoConsent(repo: string, rockyHome: string): void {
  const path = consentsPath(rockyHome);
  mkdirSync(dirname(path), { recursive: true });
  const key = canonicalPath(repo);
  writeFileSync(path, JSON.stringify({ [key]: true }, null, 2), "utf8");
}

test("parseDoctorArgs accepts defaults, --json, --repo, and rejects --fix and unknown args", () => {
  assert.deepEqual(parseDoctorArgs([]), { json: false });
  assert.deepEqual(parseDoctorArgs(["--json"]), { json: true });
  assert.deepEqual(parseDoctorArgs(["--repo", "/tmp/my-repo", "--json"]), { json: true, repo: "/tmp/my-repo" });

  assert.throws(
    () => parseDoctorArgs(["--fix"]),
    (err: unknown) => err instanceof CliUsageError && /read-only/i.test(err.message),
  );
  assert.throws(() => parseDoctorArgs(["--unknown"]), CliUsageError);
  assert.throws(() => parseDoctorArgs(["--repo"]), CliUsageError);
});

test("runDoctor aggregates all-pass state across all five diagnostic categories", async (t) => {
  const root = makeTempDir(t, "rocky-doctor-pass-");
  const home = join(root, "home");
  const rockyHome = join(home, ".rocky");
  const binDir = join(root, "bin");
  mkdirSync(home, { recursive: true });
  mkdirSync(binDir, { recursive: true });

  const nodePath = fakeExecutable(binDir, "node");
  const entryPath = fakeExecutable(binDir, "index.js");
  const repo = makeGitRepo(root);

  writeInstalledBashHook(home, rockyHome);
  writeClaudeAgentHooks(home, nodePath, entryPath);
  allowRepoConsent(repo, rockyHome);
  writeFileSync(
    join(rockyHome, "config.json"),
    JSON.stringify({
      version: 1,
      ai: { enabled: true, provider: "ollama", model: "qwen3:0.6b-q4_K_M", exposure: "sanitized" },
    }),
    "utf8",
  );

  const healthRegistration: McpRegistration = {
    name: "rocky",
    command: nodePath,
    args: [entryPath, "mcp"],
    env: { ROCKY_HOME: rockyHome, ROCKY_MCP_EXPOSURE: "sanitized" },
  };

  const deps: DoctorDependencies = {
    platform: createPlatformServices({ home, env: { HOME: home } }),
    runner: stubHealthyRunner(),
    adapters: [
      stubAdapter("codex", { client: "codex", status: "healthy", healthRegistration }),
    ],
    ollama: stubOllama(["qwen3:0.6b-q4_K_M"]),
    detectPowerShellHosts: () => [],
    env: { HOME: home, ROCKY_HOME: rockyHome },
    cwd: repo,
    nodePath,
    entryPath,
    rockyHome,
  };

  const lines: string[] = [];
  const exitCode = await doctorCommand(["--json"], { ...deps, out: (line) => lines.push(line) });
  assert.equal(exitCode, 0, lines[0]);
  assert.equal(lines.length, 1);

  const report = JSON.parse(lines[0]!) as DoctorReport;
  assert.equal(report.readOnly, true);
  assert.equal(report.status, "pass");
  assert.equal(report.summary.fail, 0);
  assert.equal(report.summary.warn, 0);
  assert.ok(report.summary.pass >= 5);
  assert.deepEqual(
    report.categories.map((c) => c.id),
    ["host_mcp", "shell_hooks", "spool", "repo_capture", "model"],
  );
  for (const cat of report.categories) {
    assert.equal(cat.status, "pass", `expected category ${cat.id} to pass`);
  }
});

test("runDoctor aggregates warnings and attaches exact remediation commands to every warning", async (t) => {
  const root = makeTempDir(t, "rocky-doctor-warn-");
  const home = join(root, "home");
  const rockyHome = join(home, ".rocky");
  const binDir = join(root, "bin");
  mkdirSync(home, { recursive: true });
  mkdirSync(rockyHome, { recursive: true });
  mkdirSync(binDir, { recursive: true });

  const nodePath = fakeExecutable(binDir, "node");
  const entryPath = fakeExecutable(binDir, "index.js");
  const repo = makeGitRepo(root);

  // Stale spool file (> ORPHAN_AGE_MS) and desk quarantined file
  const spoolDir = join(rockyHome, "spool");
  mkdirSync(spoolDir, { recursive: true });
  const staleBatch = join(spoolDir, "stale-key.jsonl");
  writeFileSync(staleBatch, "{}\n", "utf8");
  const staleTime = new Date(Date.now() - ORPHAN_AGE_MS - 60_000);
  utimesSync(staleBatch, staleTime, staleTime);

  const deskBadDir = join(rockyHome, "desk", "spool", "bad");
  mkdirSync(deskBadDir, { recursive: true });
  writeFileSync(join(deskBadDir, "corrupt.json"), "{bad", "utf8");

  const deps: DoctorDependencies = {
    platform: createPlatformServices({ home, env: { HOME: home } }),
    runner: stubHealthyRunner(),
    adapters: [
      stubAdapter("codex", { client: "codex", status: "not-configured", detail: "Codex is not configured" }),
    ],
    ollama: stubOllama([]),
    detectPowerShellHosts: () => [],
    env: { HOME: home, ROCKY_HOME: rockyHome },
    cwd: repo,
    nodePath,
    entryPath,
    rockyHome,
  };

  const report = await runDoctor({ json: false }, deps);
  assert.equal(report.status, "warn");
  assert.equal(report.summary.fail, 0);
  assert.ok(report.summary.warn >= 5);

  // Every warning check must provide an exact copy-paste remediation command.
  const warnings = report.categories.flatMap((c) => c.checks).filter((c) => c.status === "warn");
  for (const check of warnings) {
    assert.ok(
      typeof check.remediation === "string" && check.remediation.startsWith("rocky "),
      `warning ${check.id} must have a rocky remediation command, got: ${JSON.stringify(check.remediation)}`,
    );
  }

  // Verify specific remediation commands
  const byId = new Map(report.categories.flatMap((c) => c.checks).map((c) => [c.id, c]));
  assert.equal(byId.get("mcp-codex")?.remediation, "rocky setup --harness codex --yes");
  assert.equal(byId.get("agent-hooks-claude")?.remediation, "rocky setup --agent-hooks --harness claude-code");
  assert.equal(byId.get("shell-hook-bash")?.remediation, "rocky hook install");
  assert.equal(byId.get("spool-agent")?.remediation, "rocky setup --status");
  assert.equal(byId.get("spool-desk-quarantine")?.remediation, "rocky setup --status");
  assert.match(byId.get("repo-capture-current")?.remediation ?? "", /^rocky setup --repo .+ --allow-capture$/);

  // Strictly read-only: stale spool file was NOT deleted and no lock files were created.
  assert.equal(existsSync(staleBatch), true);
  assert.deepEqual(readdirSync(spoolDir), ["stale-key.jsonl"]);
});

test("runDoctor aggregates failures with exit code 1 and remediation commands", async (t) => {
  const root = makeTempDir(t, "rocky-doctor-fail-");
  const home = join(root, "home");
  const rockyHome = join(home, ".rocky");
  const binDir = join(root, "bin");
  mkdirSync(home, { recursive: true });
  mkdirSync(rockyHome, { recursive: true });
  mkdirSync(binDir, { recursive: true });

  const nodePath = fakeExecutable(binDir, "node");
  const entryPath = fakeExecutable(binDir, "index.js");

  // Corrupt .bashrc markers
  writeFileSync(join(home, ".bashrc"), "# >>> rocky hook >>>\nunclosed block\n", "utf8");
  // Spool path is a regular file instead of directory
  writeFileSync(join(rockyHome, "spool"), "not-a-directory", "utf8");
  // Invalid config.json
  writeFileSync(join(rockyHome, "config.json"), "{invalid-json", "utf8");

  const deps: DoctorDependencies = {
    platform: createPlatformServices({ home, env: { HOME: home } }),
    runner: stubHealthyRunner(),
    adapters: [
      stubAdapter("claude-code", { client: "claude-code", status: "failed", detail: "Conflicting entry" }),
    ],
    ollama: stubOllama([]),
    detectPowerShellHosts: () => [],
    env: { HOME: home, ROCKY_HOME: rockyHome },
    cwd: root,
    nodePath,
    entryPath,
    rockyHome,
  };

  const lines: string[] = [];
  const exitCode = await doctorCommand(["--json", "--repo", join(root, "missing-repo")], {
    ...deps,
    out: (line) => lines.push(line),
  });
  assert.equal(exitCode, 1);

  const report = JSON.parse(lines[0]!) as DoctorReport;
  assert.equal(report.status, "fail");
  assert.ok(report.summary.fail >= 5);

  const byId = new Map(report.categories.flatMap((c) => c.checks).map((c) => [c.id, c]));
  assert.equal(byId.get("mcp-claude-code")?.status, "fail");
  assert.equal(byId.get("mcp-claude-code")?.remediation, "rocky setup --check");
  assert.equal(byId.get("shell-hook-bash")?.status, "fail");
  assert.equal(byId.get("shell-hook-bash")?.remediation, "rocky hook status");
  assert.equal(byId.get("spool-agent")?.status, "fail");
  assert.equal(byId.get("spool-agent")?.remediation, "rocky setup --status");
  assert.equal(byId.get("repo-capture-target")?.status, "fail");
  assert.match(byId.get("repo-capture-target")?.remediation ?? "", /^rocky setup --repo .+ --check-capture$/);
  assert.equal(byId.get("model-config")?.status, "fail");
  assert.equal(byId.get("model-config")?.remediation, "rocky model status");
});

test("runDoctor stays strictly read-only when a pending .bashrc transaction exists", async (t) => {
  const root = makeTempDir(t, "rocky-doctor-tx-");
  const home = join(root, "home");
  const rockyHome = join(home, ".rocky");
  const binDir = join(root, "bin");
  mkdirSync(home, { recursive: true });
  mkdirSync(binDir, { recursive: true });

  const nodePath = fakeExecutable(binDir, "node");
  const entryPath = fakeExecutable(binDir, "index.js");

  // Create a pending file-transaction directory next to .bashrc (matching file-transaction.ts naming).
  const txDir = join(home, "..bashrc.transaction-pending-test");
  mkdirSync(txDir, { recursive: true });
  writeFileSync(join(txDir, "displaced"), "# previous bashrc\n", "utf8");

  const deps: DoctorDependencies = {
    platform: createPlatformServices({ home, env: { HOME: home } }),
    runner: stubHealthyRunner(),
    adapters: [],
    ollama: stubOllama([]),
    detectPowerShellHosts: () => [],
    env: { HOME: home, ROCKY_HOME: rockyHome },
    cwd: root,
    nodePath,
    entryPath,
    rockyHome,
  };

  const report = await runDoctor({ json: false }, deps);
  const bashCheck = report.categories
    .find((c) => c.id === "shell_hooks")
    ?.checks.find((c) => c.id === "shell-hook-bash");
  assert.equal(bashCheck?.status, "warn");
  assert.equal(bashCheck?.remediation, "rocky hook status");

  // Neither .bashrc nor rockyHome was created, and the pending tx dir is untouched.
  assert.equal(existsSync(join(home, ".bashrc")), false);
  assert.equal(existsSync(rockyHome), false);
  assert.equal(existsSync(txDir), true);
  assert.equal(readFileSync(join(txDir, "displaced"), "utf8"), "# previous bashrc\n");
});

test("runDoctor enforces bounded timeouts on hung MCP and Ollama probes", async (t) => {
  const root = makeTempDir(t, "rocky-doctor-timeout-");
  const home = join(root, "home");
  const rockyHome = join(home, ".rocky");
  const binDir = join(root, "bin");
  mkdirSync(home, { recursive: true });
  mkdirSync(rockyHome, { recursive: true });
  mkdirSync(binDir, { recursive: true });

  const nodePath = fakeExecutable(binDir, "node");
  const entryPath = fakeExecutable(binDir, "index.js");
  writeFileSync(
    join(rockyHome, "config.json"),
    JSON.stringify({
      version: 1,
      ai: { enabled: true, provider: "ollama", model: "qwen3:0.6b-q4_K_M", exposure: "sanitized" },
    }),
    "utf8",
  );

  const hangingAdapter: SetupClientAdapter = {
    id: "codex",
    async inspect() {
      return { state: "absent" };
    },
    async configure() {
      throw new Error("read-only");
    },
    async check() {
      return new Promise(() => {});
    },
    async remove() {
      throw new Error("read-only");
    },
  };

  const startedAt = Date.now();
  const report = await runDoctor(
    { json: true },
    {
      platform: createPlatformServices({ home, env: { HOME: home } }),
      runner: stubHealthyRunner(),
      adapters: [hangingAdapter],
      ollama: stubOllama([], true),
      detectPowerShellHosts: () => [],
      env: { HOME: home, ROCKY_HOME: rockyHome },
      cwd: root,
      nodePath,
      entryPath,
      rockyHome,
      hostTimeoutMs: 50,
      ollamaTimeoutMs: 50,
    },
  );
  const elapsedMs = Date.now() - startedAt;
  assert.ok(elapsedMs < 3_000, `doctor took ${elapsedMs}ms, expected bounded timeout`);

  const byId = new Map(report.categories.flatMap((c) => c.checks).map((c) => [c.id, c]));
  assert.equal(byId.get("mcp-codex")?.status, "fail");
  assert.equal(byId.get("mcp-codex")?.remediation, "rocky setup --check");
  assert.equal(byId.get("model-ollama")?.status, "fail");
  assert.equal(byId.get("model-ollama")?.remediation, "rocky model status");
});

test("doctor --json redacts secrets from check summaries and remediation output", async (t) => {
  const root = makeTempDir(t, "rocky-doctor-redact-");
  const home = join(root, "home");
  const rockyHome = join(home, ".rocky");
  const binDir = join(root, "bin");
  mkdirSync(home, { recursive: true });
  mkdirSync(binDir, { recursive: true });

  const nodePath = fakeExecutable(binDir, "node");
  const entryPath = fakeExecutable(binDir, "index.js");
  const fakeGhToken = "ghp_1234567890abcdef1234567890abcdef1234";
  const fakeAwsKey = "AKIAIOSFODNN7EXAMPLE";
  const fakeOpenAiKey = "sk-proj1234567890abcdef1234567890";

  const lines: string[] = [];
  await doctorCommand(["--json"], {
    platform: createPlatformServices({ home, env: { HOME: home } }),
    runner: stubHealthyRunner(),
    adapters: [
      stubAdapter("codex", {
        client: "codex",
        status: "failed",
        detail: `failed with ${fakeGhToken} and ${fakeAwsKey} and ${fakeOpenAiKey}`,
      }),
    ],
    ollama: stubOllama([]),
    detectPowerShellHosts: () => [],
    env: { HOME: home, ROCKY_HOME: rockyHome },
    cwd: root,
    nodePath,
    entryPath,
    rockyHome,
    out: (line) => lines.push(line),
  });

  assert.equal(lines.length, 1);
  const rawJson = lines[0]!;
  const parsed = JSON.parse(rawJson) as DoctorReport;
  assert.equal(parsed.readOnly, true);
  assert.equal(rawJson.includes(fakeGhToken), false, "GitHub token leaked into doctor JSON");
  assert.equal(rawJson.includes(fakeAwsKey), false, "AWS key leaked into doctor JSON");
  assert.equal(rawJson.includes(fakeOpenAiKey), false, "OpenAI key leaked into doctor JSON");
});

test("runDoctor checks PowerShell hosts read-only including execution policy and stale hook version", async (t) => {
  const root = makeTempDir(t, "rocky-doctor-ps-");
  const home = join(root, "home");
  const rockyHome = join(home, ".rocky");
  const binDir = join(root, "bin");
  mkdirSync(home, { recursive: true });
  mkdirSync(rockyHome, { recursive: true });
  mkdirSync(binDir, { recursive: true });

  const nodePath = fakeExecutable(binDir, "node");
  const entryPath = fakeExecutable(binDir, "index.js");
  writeInstalledBashHook(home, rockyHome);

  const psProfile = join(home, "Microsoft.PowerShell_profile.ps1");
  writeFileSync(psProfile, powershellHookBlockCodec.add(Buffer.from("# ps profile\n", "utf8")));
  writeFileSync(join(rockyHome, "rocky-hook.ps1"), `ROCKY_HOOK_VERSION="${ROCKY_HOOK_PROTOCOL_VERSION}"\n`, "utf8");

  const report = await runDoctor(
    { json: false },
    {
      platform: createPlatformServices({ home, env: { HOME: home } }),
      runner: stubHealthyRunner(),
      adapters: [],
      ollama: stubOllama([]),
      detectPowerShellHosts: () => [
        { label: "Windows PowerShell", profile: psProfile, version: "5.1.19041", policy: "Restricted" },
      ],
      env: { HOME: home, ROCKY_HOME: rockyHome },
      cwd: root,
      nodePath,
      entryPath,
      rockyHome,
    },
  );

  const psCheck = report.categories
    .find((c) => c.id === "shell_hooks")
    ?.checks.find((c) => c.id === "shell-hook-windows-powershell");
  assert.equal(psCheck?.status, "warn");
  assert.equal(psCheck?.remediation, "Set-ExecutionPolicy -Scope CurrentUser RemoteSigned");
});

test("compiled CLI supports rocky doctor --json read-only and rejects rocky doctor --fix", (t) => {
  const root = makeTempDir(t, "rocky-doctor-cli-");
  const home = join(root, "home");
  const rockyHome = join(home, ".rocky");
  mkdirSync(home, { recursive: true });

  const env: NodeJS.ProcessEnv = {
    HOME: home,
    USERPROFILE: home,
    PATH: dirname(process.execPath),
    SHELL: "/bin/bash",
    ROCKY_HOME: rockyHome,
    ROCKY_TEST_POWERSHELL_HOSTS: "[]",
  };

  const jsonRun = spawnSync(process.execPath, [join(packageRoot, "dist", "index.js"), "doctor", "--json"], {
    cwd: root,
    encoding: "utf8",
    env,
  });
  assert.ok(jsonRun.status === 0 || jsonRun.status === 1, `unexpected exit ${jsonRun.status}: ${jsonRun.stderr}`);
  const parsed = JSON.parse(jsonRun.stdout) as DoctorReport;
  assert.equal(parsed.readOnly, true);
  assert.deepEqual(
    parsed.categories.map((c) => c.id),
    ["host_mcp", "shell_hooks", "spool", "repo_capture", "model"],
  );
  // Strictly read-only: running doctor did not create ~/.rocky
  assert.equal(existsSync(rockyHome), false);

  const fixRun = spawnSync(process.execPath, [join(packageRoot, "dist", "index.js"), "doctor", "--fix"], {
    cwd: root,
    encoding: "utf8",
    env,
  });
  assert.equal(fixRun.status, 2);
  assert.match(fixRun.stderr, /read-only/i);
});
