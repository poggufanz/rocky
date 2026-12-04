import { spawnSync } from "node:child_process";
import { chmodSync, copyFileSync, existsSync, lstatSync, readFileSync, writeFileSync } from "node:fs";
import { join, resolve } from "node:path";

export const CODEX_MODEL = "gpt-6-luna";
export const CODEX_REASONING_EFFORT = "high";

// Standard short-context rates, with 30-minute cache writes.
// https://developers.openai.com/api/docs/models/gpt-6-luna
// https://developers.openai.com/api/docs/models/gpt-6.2-sol (kept to rescore earlier batches)
const PRICING_TABLE_VERSION = "codex-api-rates-v2";
export const CODEX_API_RATES_USD_PER_1M = Object.freeze({
  "gpt-6-luna": Object.freeze({ input: 0.1, cacheRead: 0.01, cacheWrite: 0.125, output: 0.5 }),
  "gpt-6.2-sol": Object.freeze({ input: 2, cacheRead: 0.1, cacheWrite: 2.5, output: 10 }),
});

function codexUsage(rawUsage, model) {
  const tokensOrNull = (value) => Number.isFinite(value) && value >= 0 ? value : null;
  const totalInput = tokensOrNull(rawUsage?.input_tokens);
  const cacheReadTokens = tokensOrNull(rawUsage?.cached_input_tokens);
  const cacheWriteTokens = tokensOrNull(rawUsage?.cache_write_input_tokens);
  const outputTokens = tokensOrNull(rawUsage?.output_tokens);
  const reasoningOutputTokens = tokensOrNull(rawUsage?.reasoning_output_tokens);
  const cacheRead = cacheReadTokens ?? 0;
  const cacheWrite = cacheWriteTokens ?? 0;
  // The Responses API includes both cache buckets in total input.
  const inputTokens = totalInput === null ? null : Math.max(0, totalInput - cacheRead - cacheWrite);
  const rates = Object.hasOwn(CODEX_API_RATES_USD_PER_1M, model) ? CODEX_API_RATES_USD_PER_1M[model] : null;
  // Codex carries Responses API totals, so output already includes reasoning.
  const billableOutput = Math.max(outputTokens ?? 0, reasoningOutputTokens ?? 0);
  const totalCostUsd = inputTokens === null || outputTokens === null || rates === null ? null : (
    inputTokens * rates.input + cacheRead * rates.cacheRead + cacheWrite * rates.cacheWrite + billableOutput * rates.output
  ) / 1_000_000;
  return {
    inputTokens, cacheReadTokens, cacheWriteTokens, outputTokens, reasoningOutputTokens,
    totalCostUsd, costSource: "estimated_api_rates",
  };
}

export function estimateCodexCostUsd(rawUsage, model = CODEX_MODEL) {
  return codexUsage(rawUsage, model).totalCostUsd;
}

// Keep in sync with the frozen Codex harness capture in README.md.
function codexFlags(taskDir, model, platform, rockyHome) {
  const flags = [
    "--json",
    "-C",
    taskDir,
    "-s",
    "workspace-write",
    "--ephemeral",
    "-c",
    "features.skip_host_skill_discovery=true",
    "-c",
    "skills.include_instructions=false",
    "-c",
    "features.skill_search=false",
    "-c",
    `model_reasoning_effort=${CODEX_REASONING_EFFORT}`,
  ];
  if (platform === "win32") {
    flags.push("-c", "windows.sandbox=unelevated");
  } else if (platform === "linux") {
    // Codex Linux workspace-write seccomp blocks getsockname() on pipes in Node 24,
    // causing child process.stdout/stderr to drop bytes; network_access=true disables that filter.
    flags.push("-c", "sandbox_workspace_write.network_access=true");
    if (typeof rockyHome === "string" && rockyHome.length > 0) {
      flags.push("--add-dir", rockyHome);
    }
  }
  flags.push("-m", model);
  return flags;
}

export const CODEX_FLAGS = Object.freeze(codexFlags("<taskDir>", CODEX_MODEL, process.platform));
const OWNER_FILES = ["config.toml", "hooks.json", "auth.json"];
const TOKEN_ENV_NAMES = Object.freeze(["ROCKY_EVAL_CODEX_API_KEY", "ROCKY_EVAL_OPENAI_API_KEY"]);

function decodeCommand(command) {
  const match = /^(?:"([^"]+)"|'([^']+)'|(\S+))\s+([\s\S]+)$/.exec(command);
  if (!match) return { name: "Bash", command };
  const executable = (match[1] ?? match[2] ?? match[3]).split(/[\\/]/).at(-1).toLowerCase();
  const args = match[4];
  const isPowerShell = /^(?:pwsh|powershell)(?:\.exe)?$/.test(executable);
  let inner;
  if (isPowerShell) {
    inner = /^(?:(?:-NoLogo|-NoProfile|-NonInteractive|-Login)\s+)*-(?:Command|c)\s+([\s\S]+)$/i.exec(args)?.[1];
  } else if (/^cmd(?:\.exe)?$/.test(executable)) {
    inner = /^(?:(?:\/d|\/s)\s+)*\/[ck]\s+([\s\S]+)$/i.exec(args)?.[1];
  } else if (/^(?:bash|sh|zsh)(?:\.exe)?$/.test(executable)) {
    inner = /^-(?:l?c|cl)\s+([\s\S]+)$/.exec(args)?.[1];
    // The shell's display form escapes literal single quotes between quoted spans.
    if (inner?.startsWith("'") && inner.endsWith("'")) {
      return { name: "Bash", command: inner.slice(1, -1).replaceAll("'\\''", "'") };
    }
    if (inner?.startsWith('"') && inner.endsWith('"')) {
      return { name: "Bash", command: inner.slice(1, -1).replace(/\\(["\\$`])/g, "$1") };
    }
  }
  if (inner && ((inner.startsWith('"') && inner.endsWith('"')) || (inner.startsWith("'") && inner.endsWith("'")))) {
    inner = inner.slice(1, -1);
  }
  return { name: isPowerShell ? "PowerShell" : "Bash", command: inner ?? command };
}

function collectAuthSecrets(value, out) {
  if (!value || typeof value !== "object") return;
  if (Array.isArray(value)) {
    for (const item of value) collectAuthSecrets(item, out);
    return;
  }
  for (const [key, entry] of Object.entries(value)) {
    if (typeof entry === "string" && entry.length >= 12 && /token|key|secret/i.test(key)) {
      out.add(entry);
    } else if (entry && typeof entry === "object") {
      collectAuthSecrets(entry, out);
    }
  }
}

export function extractCodexAuthSecrets(authPath) {
  if (typeof authPath !== "string" || authPath.length === 0) return [];
  return parseCodexAuthSecrets(readFileSync(authPath, "utf8"));
}

export function parseCodexAuthSecrets(raw) {
  let parsed;
  try {
    parsed = JSON.parse(raw);
  } catch {
    throw new Error("Codex credentials file contains invalid JSON");
  }
  const secrets = new Set();
  collectAuthSecrets(parsed, secrets);
  return [...secrets];
}

function protectWindowsAuthDirectory(source, configDir, env) {
  const systemRoot = env.SystemRoot ?? process.env.SystemRoot ?? process.env.windir;
  const powershell = join(systemRoot, "System32", "WindowsPowerShell", "v1.0", "powershell.exe");
  // Auth files written by a provider refresh must inherit the same restrictions as the copy.
  const script = `
    $ErrorActionPreference = 'Stop'
    $sourceAcl = [System.IO.File]::GetAccessControl($env:EVAL_AUTH_SOURCE, 'Access')
    $acl = [System.IO.Directory]::GetAccessControl($env:EVAL_AUTH_DIRECTORY, 'Access')
    $acl.SetAccessRuleProtection($true, $false)
    foreach ($rule in $acl.GetAccessRules($true, $false, [System.Security.Principal.SecurityIdentifier])) {
      $acl.RemoveAccessRuleSpecific($rule)
    }
    foreach ($rule in $sourceAcl.GetAccessRules($true, $true, [System.Security.Principal.SecurityIdentifier])) {
      $acl.AddAccessRule([System.Security.AccessControl.FileSystemAccessRule]::new(
        $rule.IdentityReference, $rule.FileSystemRights, 'ContainerInherit,ObjectInherit', 'None', $rule.AccessControlType))
    }
    [System.IO.Directory]::SetAccessControl($env:EVAL_AUTH_DIRECTORY, $acl)
  `;
  const result = spawnSync(powershell, ["-NoProfile", "-NonInteractive", "-OutputFormat", "Text", "-EncodedCommand", Buffer.from(script, "utf16le").toString("base64")], {
    env: { ...env, EVAL_AUTH_SOURCE: source, EVAL_AUTH_DIRECTORY: configDir },
    stdio: ["ignore", "ignore", "pipe"],
    encoding: "utf8",
    windowsHide: true,
    timeout: 10_000,
  });
  if (result.status !== 0) {
    const detail = result.error?.message ?? result.stderr.trim();
    throw new Error(`Could not restrict the Windows Codex credentials directory: ${detail}`);
  }
}

export function normalizeCodexMcpEnvConfig(configPath, rockyHome) {
  if (!existsSync(configPath) || !lstatSync(configPath).isFile()) return false;
  const raw = readFileSync(configPath, "utf8");
  const lines = raw.split(/\r?\n/);
  const out = [];
  /** @type {Record<string, string>} */
  const extractedEnv = {};
  let inRockyServer = false;
  let seenRockyServer = false;
  let hasRockyEnvTable = false;

  for (const line of lines) {
    const section = /^\s*\[([^\]]+)\]\s*$/.exec(line);
    if (section) {
      const name = section[1].trim();
      inRockyServer = name === "mcp_servers.rocky";
      if (inRockyServer) seenRockyServer = true;
      if (name === "mcp_servers.rocky.env") hasRockyEnvTable = true;
      out.push(line);
      continue;
    }
    if (inRockyServer) {
      const envMatch = /^\s*env_([A-Za-z0-9_]+)\s*=\s*(.+?)\s*$/.exec(line);
      if (envMatch) {
        extractedEnv[envMatch[1]] = envMatch[2];
        continue;
      }
    }
    out.push(line);
  }

  if (!seenRockyServer) return false;

  if (typeof rockyHome === "string" && rockyHome.length > 0 && !Object.hasOwn(extractedEnv, "ROCKY_HOME")) {
    extractedEnv.ROCKY_HOME = JSON.stringify(rockyHome);
  }
  const envKeys = Object.keys(extractedEnv);
  if (envKeys.length === 0 || hasRockyEnvTable) {
    const joined = `${out.join("\n").replace(/\n*$/, "")}\n`;
    if (joined === raw) return false;
    writeFileSync(configPath, joined, "utf8");
    return true;
  }

  const body = out.join("\n").replace(/\n*$/, "");
  const envBlock = ["[mcp_servers.rocky.env]", ...envKeys.map((key) => `${key} = ${extractedEnv[key]}`)].join("\n");
  writeFileSync(configPath, `${body}\n\n${envBlock}\n`, "utf8");
  return true;
}

/** @type {import("./index.mjs").EvalDriver} */
export const codexDriver = Object.freeze({
  id: "codex",
  instructionFile: "AGENTS.md",
  configDirName: ".codex",
  configEnvName: "CODEX_HOME",
  tokenEnvNames: TOKEN_ENV_NAMES,
  lanes: Object.freeze(["lane1", "mcp"]),
  defaultModel: CODEX_MODEL,
  defaultFlags: CODEX_FLAGS,
  pricingTableVersion: PRICING_TABLE_VERSION,

  buildCommand(prompt, model = CODEX_MODEL, { taskDir = ".", platform = process.platform, rockyHome } = {}) {
    return { file: "codex", args: ["exec", ...codexFlags(taskDir, model, platform, rockyHome), "--", prompt] };
  },

  extractAuthSecrets(auth) {
    if (auth?.kind === "copy-credentials") {
      return extractCodexAuthSecrets(auth.from);
    }
    return [];
  },

  setupSandbox({ configDir, env, sandboxEnv, auth, platform, installRocky }) {
    if (auth?.kind === "copy-credentials") {
      if (typeof auth.from !== "string" || auth.from.length === 0) {
        throw new Error("copy-credentials auth requires a 'from' file path");
      }
      if (!existsSync(auth.from) || !lstatSync(auth.from).isFile()) {
        throw new Error(`Credentials file does not exist or is not a file: ${auth.from}`);
      }
      // Keep credentials out of the package install and MCP registration children.
      const installed = installRocky();
      if (installed) normalizeCodexMcpEnvConfig(join(configDir, "config.toml"), sandboxEnv.ROCKY_HOME);
      const dest = join(configDir, "auth.json");
      if (platform === "win32") protectWindowsAuthDirectory(auth.from, configDir, sandboxEnv);
      copyFileSync(auth.from, dest);
      if (platform !== "win32") chmodSync(dest, 0o600);
      return;
    }
    if (auth !== undefined && auth.kind !== "token") {
      throw new Error(`Unsupported Codex auth kind: ${String(auth.kind)}`);
    }
    const key = TOKEN_ENV_NAMES.map((name) => env[name]).find((value) => Boolean(value));
    if (auth?.kind === "token" && !key) {
      throw new Error("Missing ROCKY_EVAL_CODEX_API_KEY or ROCKY_EVAL_OPENAI_API_KEY in harness environment");
    }

    // Keep the key out of the package install and MCP registration children.
    const installed = installRocky();
    if (installed) normalizeCodexMcpEnvConfig(join(configDir, "config.toml"), sandboxEnv.ROCKY_HOME);
    if (key) sandboxEnv.CODEX_API_KEY = key;
  },

  ownerConfigPaths(home, env) {
    const dirs = [join(home, ".codex")];
    const custom = env.CODEX_HOME;
    if (typeof custom === "string" && custom.trim().length > 0) dirs.push(resolve(custom));
    return dirs.flatMap((dir) => OWNER_FILES.map((file) => join(dir, file)));
  },

  summarizeResult(event) {
    if (event?.type === "turn.completed") return { subtype: "success", is_error: false };
    if (event?.type === "turn.failed") return { subtype: "turn_failed", is_error: true };
    return null;
  },

  createReducer(model = CODEX_MODEL) {
    const commands = new Map();
    const fileEdits = [];
    const mcpCalls = new Map();
    const toolOutputs = [];
    const orderedToolEvents = [];
    const completedIds = new Set();
    const editStarts = new Map();
    let eventPosition = 0;
    let numTurns = 0;
    let resultEvent = null;

    return {
      consume(event) {
        if (event?.type === "turn.started") numTurns += 1;
        if (event?.type === "turn.completed" || event?.type === "turn.failed") {
          resultEvent = event;
        }
        const started = event?.type === "item.started";
        const completed = event?.type === "item.completed";
        const item = event?.item;
        if ((!started && !completed) || typeof item?.id !== "string" || !item.id) return;
        if (completedIds.has(item.id)) return;

        const position = ++eventPosition;
        const index = orderedToolEvents.length + 1;
        let toolEvent;
        if (item.type === "command_execution") {
          const previous = commands.get(item.id);
          const shell = typeof item.command === "string"
            ? decodeCommand(item.command)
            : previous?.shell;
          if (!shell) return;
          const turn = previous?.turn ?? numTurns;
          const startPosition = previous?.startPosition ?? position;
          const output = typeof item.aggregated_output === "string" ? item.aggregated_output : "";
          const exitCode = typeof item.exit_code === "number" ? item.exit_code : null;
          commands.set(item.id, {
            turn, shell, completed, output, exitCode, toolIndex: completed ? index : null,
            startPosition, resultPosition: position,
          });
          if (completed) {
            toolOutputs.push(output);
            toolEvent = { index, turn, kind: "shell", ...shell, startPosition };
          }
        } else if (item.type === "file_change") {
          // Completion is the only observed position in transcripts without start events.
          const startPosition = editStarts.get(item.id) ?? position;
          if (started) {
            editStarts.set(item.id, startPosition);
            return;
          }
          editStarts.delete(item.id);
          const paths = [];
          if (item.status === "completed" && Array.isArray(item.changes)) {
            for (const change of item.changes) {
              if (typeof change?.path === "string") {
                paths.push(change.path);
                fileEdits.push(change.path);
              }
            }
          }
          toolEvent = { index, turn: numTurns, kind: "edit", name: item.type, paths, startPosition };
          if (item.status === "completed") toolEvent.appliedPosition = position;
        } else if (item.type === "mcp_tool_call") {
          const previous = mcpCalls.get(item.id);
          const server = typeof item.server === "string" ? item.server : previous?.server;
          const tool = item.tool ?? previous?.tool;
          if (server === undefined) return;
          mcpCalls.set(item.id, { server, tool });
          if (completed) {
            const name = typeof tool === "string" ? `mcp__${server}__${tool}` : item.type;
            toolEvent = { index, turn: numTurns, kind: "mcp", name };
          }
        }
        if (toolEvent) {
          completedIds.add(item.id);
          orderedToolEvents.push(toolEvent);
        }
      },

      finish() {
        const shellUses = [];
        const toolCalls = [];
        for (const { turn, shell, completed, output, exitCode, toolIndex, startPosition, resultPosition } of commands.values()) {
          shellUses.push(shell);
          if (completed) {
            toolCalls.push({
              turn, ...shell, output, exitCode, isError: exitCode === null ? null : exitCode !== 0,
              toolIndex, startPosition, resultPosition,
            });
          }
        }
        return {
          toolCalls, fileEdits, mcpCalls: [...mcpCalls.values()], numTurns, wallMs: null, resultEvent, shellUses, toolOutputs,
          usage: codexUsage(resultEvent?.usage, model),
          totalToolCalls: orderedToolEvents.length,
          orderedToolEvents,
        };
      },
    };
  },
});
